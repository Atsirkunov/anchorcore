//! Bundled sample corpus (R50.21). The repo's `sample/` folder is embedded in
//! the binary with `include_dir!` (as `frontend/dist` is) and written to
//! `{data_dir}/sample` when a person asks for it (`POST /system/sample`, the
//! wizard's "Try the sample corpus"). That folder is the one place the sample
//! lives at run time — nothing probes the working directory or the build
//! machine's checkout any more.
//!
//! Overwrite rule: materializing only creates files that are missing. A file
//! that already exists is never touched, so edits a person made in their copy
//! survive; a file they deleted comes back on the next request (the request is
//! explicit, so that is what they asked for).

use axum::{extract::State, http::StatusCode, Json};
use include_dir::{include_dir, Dir};
use serde_json::{json, Value};
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::health::AppState;

static SAMPLE: Dir<'_> = include_dir!("$CARGO_MANIFEST_DIR/../../../sample");

/// Folder name under the data dir; the UI's sample-question detection
/// (`frontend/src/starters.ts`) keys on this basename.
const DIR_NAME: &str = "sample";

/// Where the sample lives for this data dir (materialized or not).
pub fn sample_path(data_dir: &str) -> PathBuf {
    Path::new(data_dir).join(DIR_NAME)
}

/// True when the binary carries a sample corpus.
pub fn available() -> bool {
    SAMPLE.entries().iter().next().is_some()
}

/// What one materialize call did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Materialized {
    pub written: usize,
    pub kept: usize,
}

/// Write every embedded file that is missing under `root`; keep existing ones.
pub fn materialize(root: &Path) -> std::io::Result<Materialized> {
    let mut out = Materialized::default();
    write_dir(&SAMPLE, root, &mut out)?;
    Ok(out)
}

/// Hidden entries (`.DS_Store`, editor swap files) are whatever happened to
/// sit in the build machine's checkout when `include_dir!` ran — never part
/// of the corpus, so they are never written.
fn is_hidden(path: &Path) -> bool {
    path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with('.'))
}

fn write_dir(dir: &Dir<'_>, root: &Path, out: &mut Materialized) -> std::io::Result<()> {
    std::fs::create_dir_all(root.join(dir.path()))?;
    for file in dir.files().filter(|f| !is_hidden(f.path())) {
        if write_new(&root.join(file.path()), file.contents())? {
            out.written += 1;
        } else {
            out.kept += 1;
        }
    }
    for sub in dir.dirs().filter(|d| !is_hidden(d.path())) {
        write_dir(sub, root, out)?;
    }
    Ok(())
}

/// `create_new` makes "never overwrite" race-free: an existing file is kept.
fn write_new(path: &Path, bytes: &[u8]) -> std::io::Result<bool> {
    let mut f = match std::fs::OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Ok(false),
        Err(e) => return Err(e),
    };
    f.write_all(bytes)?;
    Ok(true)
}

/// `POST /system/sample` — materialize the sample and return its folder path
/// for a folder source. Idempotent.
pub async fn materialize_handler(State(state): State<AppState>) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let root = sample_path(&state.data_dir);
    let target = root.clone();
    let res = tokio::task::spawn_blocking(move || materialize(&target))
        .await
        .map_err(|e| e.to_string())
        .and_then(|r| r.map_err(|e| e.to_string()));
    let m = res.map_err(|e| {
        tracing::warn!("sample corpus: {e}");
        (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"detail": format!("could not write the sample corpus: {e}")})))
    })?;
    Ok(Json(json!({
        "path": root.to_string_lossy(),
        "written": m.written,
        "kept": m.kept,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn count_files(dir: &Dir<'_>) -> usize {
        dir.files().filter(|f| !is_hidden(f.path())).count()
            + dir.dirs().filter(|d| !is_hidden(d.path())).map(count_files).sum::<usize>()
    }

    #[test]
    fn hidden_entries_are_never_written() {
        assert!(is_hidden(Path::new("sample/.DS_Store")));
        assert!(is_hidden(Path::new(".git")));
        assert!(!is_hidden(Path::new("decisions/d1.md")));
        let tmp = tempfile::tempdir().unwrap();
        let root = sample_path(&tmp.path().to_string_lossy());
        materialize(&root).unwrap();
        let hidden: Vec<_> = walk(&root).into_iter().filter(|p| is_hidden(p)).collect();
        assert!(hidden.is_empty(), "hidden files written: {hidden:?}");
    }

    fn walk(dir: &Path) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                out.extend(walk(&p));
            }
            out.push(p);
        }
        out
    }

    #[test]
    fn embedded_corpus_is_present() {
        assert!(available());
        assert!(SAMPLE.get_file("people.md").is_some(), "sample/people.md must be embedded");
    }

    #[test]
    fn materialize_writes_missing_and_keeps_edits() {
        let tmp = tempfile::tempdir().unwrap();
        let root = sample_path(&tmp.path().to_string_lossy());
        let total = count_files(&SAMPLE);
        assert_eq!(materialize(&root).unwrap(), Materialized { written: total, kept: 0 });
        let people = root.join("people.md");
        assert_eq!(std::fs::read(&people).unwrap(), SAMPLE.get_file("people.md").unwrap().contents());

        // A person's edit survives; a deleted file comes back.
        std::fs::write(&people, "edited").unwrap();
        let deleted = root.join("sprint12.md");
        std::fs::remove_file(&deleted).unwrap();
        assert_eq!(materialize(&root).unwrap(), Materialized { written: 1, kept: total - 1 });
        assert_eq!(std::fs::read_to_string(&people).unwrap(), "edited");
        assert!(deleted.exists());
    }
}
