//! Local folder browsing for the "Browse…" folder picker (Sources add/edit
//! form + onboarding wizard).
//!
//! `GET /system/fs?path=<abs dir>` lists the *child directories* of `path`
//! (never files), so the UI can render a native-dialog-like folder browser.
//! Without `path`, it returns the shortcut view: home + drive roots.
//!
//! Local-first: the Axum process runs on the same machine as the browser
//! (Team: the container), so listing its filesystem is the point. Read-only —
//! directory names only, no file contents. Host/Origin + auth middleware apply
//! like every other `/system` route. Paths are returned as given and never
//! canonicalized (`canonicalize()` would leak the Windows `\\?\` verbatim
//! prefix into source configs — B53).

use axum::{extract::{Query, State}, http::StatusCode, Json};
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::{Component, Path, PathBuf};

/// Bound the listing so a giant directory cannot freeze the picker.
const MAX_DIRS: usize = 500;

#[derive(Deserialize)]
pub struct FsQuery {
    pub path: Option<String>,
}

fn is_team_edition() -> bool {
    std::env::var("ANCHOR_EDITION")
        .as_deref()
        .map(|s| s.eq_ignore_ascii_case(crate::license::TEAM_EDITION))
        .unwrap_or(false)
}

fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Canonicalize `path`, or its deepest existing ancestor + normalized tail when
/// the target does not exist yet (e.g. `/data` on a macOS host).
fn canonicalize_best_effort(path: &Path) -> PathBuf {
    let norm = lexical_normalize(path);
    if let Ok(c) = std::fs::canonicalize(&norm) {
        return c;
    }
    let mut tail = Vec::new();
    let mut cur = norm.as_path();
    while let Some(parent) = cur.parent() {
        if let Some(name) = cur.file_name() {
            tail.push(name.to_os_string());
        }
        if let Ok(mut base) = std::fs::canonicalize(parent) {
            for seg in tail.into_iter().rev() {
                base.push(seg);
            }
            return base;
        }
        cur = parent;
    }
    norm
}

fn raw_allowed_roots() -> Vec<PathBuf> {
    let Ok(raw) = std::env::var("ANCHOR_ALLOWED_FOLDER_ROOTS") else {
        return Vec::new();
    };
    #[cfg(unix)]
    let parts = raw.split([',', ':']);
    #[cfg(not(unix))]
    let parts = raw.split(',');
    parts
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .collect()
}

fn team_denied_roots(data_dir: Option<&Path>) -> Vec<PathBuf> {
    let mut roots = vec![canonicalize_best_effort(Path::new("/data"))];
    if let Ok(env_dir) = std::env::var("ANCHOR_DATA_DIR") {
        let trimmed = env_dir.trim();
        if !trimmed.is_empty() {
            roots.push(canonicalize_best_effort(Path::new(trimmed)));
        }
    }
    if let Some(dd) = data_dir {
        if !dd.as_os_str().is_empty() {
            roots.push(canonicalize_best_effort(dd));
        }
    }
    roots
}

/// R51.4: enforce `ANCHOR_ALLOWED_FOLDER_ROOTS` (when set) and deny `/data` +
/// `data_dir` by default in Team edition (`ANCHOR_EDITION=team`).
pub fn validate_folder_root(path: &Path) -> Result<(), String> {
    validate_folder_root_with_data_dir(path, None)
}

pub fn validate_folder_root_with_data_dir(path: &Path, data_dir: Option<&Path>) -> Result<(), String> {
    if !path.is_absolute() {
        return Err(format!("not an absolute path: {}", path.display()));
    }
    let canon = canonicalize_best_effort(path);
    let allowed: Vec<PathBuf> = raw_allowed_roots().iter().map(|p| canonicalize_best_effort(p)).collect();
    if !allowed.is_empty() {
        if allowed.iter().any(|root| canon.starts_with(root)) {
            return Ok(());
        }
        return Err("folder path is outside ANCHOR_ALLOWED_FOLDER_ROOTS".to_string());
    }
    if is_team_edition() {
        for denied in team_denied_roots(data_dir) {
            if canon.starts_with(&denied) {
                return Err(format!("folder path '{}' is not permitted in Team edition", path.display()));
            }
        }
    }
    Ok(())
}

fn home_dir() -> Option<PathBuf> {
    std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
}

#[cfg(windows)]
fn platform_roots() -> Vec<PathBuf> {
    (b'A'..=b'Z')
        .map(|c| PathBuf::from(format!("{}:\\", c as char)))
        .filter(|p| p.is_dir())
        .collect()
}

#[cfg(not(windows))]
fn platform_roots() -> Vec<PathBuf> {
    vec![PathBuf::from("/")]
}

fn entry_json(name: &str, path: &Path) -> Value {
    json!({ "name": name, "path": path.to_string_lossy() })
}

fn name_lower(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

/// Shortcut rows for the no-path view: allowed roots when configured, else
/// Home + platform roots filtered by the folder-root policy.
fn shortcut_rows(data_dir: Option<&Path>) -> Vec<Value> {
    let explicit = raw_allowed_roots();
    if !explicit.is_empty() {
        return explicit
            .iter()
            .map(|r| entry_json(&r.to_string_lossy(), r))
            .collect();
    }
    let mut rows = vec![];
    if let Some(home) = home_dir() {
        if validate_folder_root_with_data_dir(&home, data_dir).is_ok() {
            rows.push(entry_json("Home", &home));
        }
    }
    for root in platform_roots() {
        if validate_folder_root_with_data_dir(&root, data_dir).is_ok() {
            rows.push(entry_json(&root.to_string_lossy(), &root));
        }
    }
    rows
}

fn child_dirs(dir: &Path, data_dir: Option<&Path>) -> (Vec<Value>, bool) {
    let mut paths: Vec<PathBuf> = match std::fs::read_dir(dir) {
        Ok(rd) => rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir() && validate_folder_root_with_data_dir(p, data_dir).is_ok())
            .collect(),
        Err(_) => vec![],
    };
    paths.sort_by(|a, b| name_lower(a).cmp(&name_lower(b)));
    let truncated = paths.len() > MAX_DIRS;
    paths.truncate(MAX_DIRS);
    let rows = paths
        .iter()
        .map(|p| {
            entry_json(
                &p.file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default(),
                p,
            )
        })
        .collect();
    (rows, truncated)
}

enum BrowseError {
    BadRequest(String),
    Forbidden(String),
}

#[cfg(test)]
impl BrowseError {
    fn into_detail(self) -> String {
        match self {
            Self::BadRequest(s) | Self::Forbidden(s) => s,
        }
    }
}

/// Sync core (unit-testable): browse `path_arg`, or the shortcut view when it
/// is `None`/empty.
#[cfg(test)]
pub(crate) fn browse(path_arg: Option<&str>) -> Result<Value, String> {
    browse_with_data_dir(path_arg, None).map_err(BrowseError::into_detail)
}

fn browse_with_data_dir(path_arg: Option<&str>, data_dir: Option<&Path>) -> Result<Value, BrowseError> {
    let home = home_dir().map(|h| h.to_string_lossy().to_string());
    let requested = path_arg.map(str::trim).filter(|s| !s.is_empty());
    let Some(raw) = requested else {
        return Ok(json!({
            "path": Value::Null,
            "parent": Value::Null,
            "home": home,
            "dirs": shortcut_rows(data_dir),
            "truncated": false,
        }));
    };
    let dir = PathBuf::from(raw);
    if !dir.is_absolute() {
        return Err(BrowseError::BadRequest(format!("not an absolute path: {}", raw)));
    }
    validate_folder_root_with_data_dir(&dir, data_dir).map_err(BrowseError::Forbidden)?;
    if !dir.is_dir() {
        return Err(BrowseError::BadRequest(format!("not a folder: {}", raw)));
    }
    let (dirs, truncated) = child_dirs(&dir, data_dir);
    let parent = dir
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .filter(|p| validate_folder_root_with_data_dir(p, data_dir).is_ok())
        .map(|p| p.to_string_lossy().to_string());
    Ok(json!({
        "path": dir.to_string_lossy(),
        "parent": parent,
        "home": home,
        "dirs": dirs,
        "truncated": truncated,
    }))
}

pub async fn fs_browse_handler(
    State(state): State<crate::health::AppState>,
    Query(q): Query<FsQuery>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let path = q.path;
    let data_dir = PathBuf::from(state.data_dir);
    let result = tokio::task::spawn_blocking(move || browse_with_data_dir(path.as_deref(), Some(&data_dir)))
        .await
        .unwrap();
    match result {
        Ok(v) => Ok(Json(v)),
        Err(BrowseError::BadRequest(detail)) => Err((StatusCode::BAD_REQUEST, Json(json!({ "detail": detail })))),
        Err(BrowseError::Forbidden(detail)) => Err((StatusCode::FORBIDDEN, Json(json!({ "detail": detail })))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_only_child_directories_sorted() {
        let _lock = crate::common::TRUST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir(tmp.path().join("zeta")).unwrap();
        std::fs::create_dir(tmp.path().join("Alpha")).unwrap();
        std::fs::write(tmp.path().join("file.txt"), "x").unwrap();
        let v = browse(Some(tmp.path().to_str().unwrap())).unwrap();
        let names: Vec<&str> = v["dirs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|d| d["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, vec!["Alpha", "zeta"]);
        assert!(!v["truncated"].as_bool().unwrap());
        assert_eq!(v["path"].as_str().unwrap(), tmp.path().to_str().unwrap());
        // children are returned under the requested path, never canonicalized
        assert!(v["dirs"][0]["path"]
            .as_str()
            .unwrap()
            .starts_with(tmp.path().to_str().unwrap()));
    }

    #[test]
    fn rejects_relative_and_missing_paths() {
        let _lock = crate::common::TRUST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        assert!(browse(Some("relative/folder")).is_err());
        let missing = tempfile::tempdir().unwrap().path().join("nope");
        assert!(browse(Some(missing.to_str().unwrap())).is_err());
    }

    #[test]
    fn parent_is_reported_for_nested_dir() {
        let _lock = crate::common::TRUST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = tempfile::tempdir().unwrap();
        let child = tmp.path().join("child");
        std::fs::create_dir(&child).unwrap();
        let v = browse(Some(child.to_str().unwrap())).unwrap();
        assert_eq!(v["parent"].as_str().unwrap(), tmp.path().to_str().unwrap());
    }

    #[test]
    fn roots_view_lists_shortcuts_without_a_path() {
        let _lock = crate::common::TRUST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let v = browse(None).unwrap();
        assert!(v["path"].is_null());
        assert!(v["parent"].is_null());
        assert!(!v["dirs"].as_array().unwrap().is_empty());
    }

    #[test]
    fn team_edition_denies_data_and_data_dir_unless_allowed() {
        let _lock = crate::common::TRUST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev_ed = std::env::var("ANCHOR_EDITION").ok();
        let prev_roots = std::env::var("ANCHOR_ALLOWED_FOLDER_ROOTS").ok();
        std::env::set_var("ANCHOR_EDITION", "team");
        std::env::remove_var("ANCHOR_ALLOWED_FOLDER_ROOTS");

        let tmp = tempfile::tempdir().unwrap();
        let allowed_dir = tmp.path().join("docs");
        let data_dir = tmp.path().join("app-data");
        std::fs::create_dir(&allowed_dir).unwrap();
        std::fs::create_dir(&data_dir).unwrap();

        assert!(validate_folder_root(Path::new("/data")).is_err());
        assert!(validate_folder_root(Path::new("/data/secrets")).is_err());
        assert!(validate_folder_root_with_data_dir(&data_dir, Some(&data_dir)).is_err());
        assert!(validate_folder_root_with_data_dir(&allowed_dir, Some(&data_dir)).is_ok());
        assert!(browse_with_data_dir(Some("/data"), Some(&data_dir)).is_err());

        // ANCHOR_ALLOWED_FOLDER_ROOTS restricts to listed roots and blocks traversal.
        std::env::set_var("ANCHOR_ALLOWED_FOLDER_ROOTS", allowed_dir.to_str().unwrap());
        assert!(validate_folder_root(&allowed_dir).is_ok());
        assert!(validate_folder_root(&allowed_dir.join("..")).is_err());
        assert!(validate_folder_root(Path::new("/data")).is_err());

        // Explicitly listing /data overrides the default Team deny.
        std::env::set_var("ANCHOR_ALLOWED_FOLDER_ROOTS", "/data");
        assert!(validate_folder_root(Path::new("/data")).is_ok());
        assert!(validate_folder_root(Path::new("/data/sub")).is_ok());

        match prev_ed {
            Some(v) => std::env::set_var("ANCHOR_EDITION", v),
            None => std::env::remove_var("ANCHOR_EDITION"),
        }
        match prev_roots {
            Some(v) => std::env::set_var("ANCHOR_ALLOWED_FOLDER_ROOTS", v),
            None => std::env::remove_var("ANCHOR_ALLOWED_FOLDER_ROOTS"),
        }
    }
}
