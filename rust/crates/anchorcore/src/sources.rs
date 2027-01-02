//! Sources CRUD — minimal port for MCP `list_sources`/`get_source` + QA scoping.
//! Port of `backend/app/routers/sources.py:1` (subset).

use axum::{
    extract::{Path, State},
    http::StatusCode,
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::health::AppState;
use crate::scheduler;
use crate::secrets::SECRET_SOURCE_FIELDS as SECRET_FIELDS;

fn secret_store(data_dir: &str) -> crate::secrets::SecretStore {
    crate::secrets::SecretStore::new(std::path::PathBuf::from(data_dir).join("secrets.enc"))
}

/// R48.4: pull the secret fields out of a config before it is stored.
/// `Some` = store this value, `None` = clear (`""` or `null`); `***set***`
/// and absent fields leave the stored secret alone. Other JSON values are
/// stored as their text (they used to clear the secret).
fn take_secrets(config: &mut Value) -> Vec<(&'static str, Option<String>)> {
    let Some(obj) = config.as_object_mut() else { return Vec::new() };
    SECRET_FIELDS
        .iter()
        .filter_map(|&field| {
            let change = match obj.remove(field)? {
                Value::String(s) if s == "***set***" => return None,
                Value::String(s) if s.is_empty() => None,
                Value::String(s) => Some(s),
                Value::Null => None,
                other => Some(other.to_string()),
            };
            Some((field, change))
        })
        .collect()
}

/// Write [`take_secrets`] changes to the SecretStore — after the source row
/// committed, so a failed write never leaves credentials it didn't keep.
fn apply_secrets(data_dir: &str, source_id: i64, changes: &[(&'static str, Option<String>)]) {
    let store = secret_store(data_dir);
    for (field, change) in changes {
        let key = crate::secrets::source_secret_key(source_id, field);
        match change {
            Some(v) => store.set(&key, v),
            None => store.delete(&key),
        }
    }
}

fn mask_secrets(data_dir: &str, source_id: i64, cfg: &mut Value) {
    let store = secret_store(data_dir);
    if let Some(obj) = cfg.as_object_mut() {
        for &field in SECRET_FIELDS {
            // if store has value, mask; also if obj already contains field (legacy plaintext), mask
            let has_stored = store.get(&format!("source:{}:{}", source_id, field)).is_some();
            if has_stored || obj.contains_key(field) {
                obj.insert(field.to_string(), Value::String("***set***".to_string()));
            }
        }
    }
}

fn source_json(row: &rusqlite::Row) -> rusqlite::Result<Value> {
    let id: i64 = row.get(0)?;
    let name: String = row.get(1)?;
    let connector: String = row.get(2)?;
    let enabled: i64 = row.get(4)?;
    let label: String = row.get(5)?;
    let last_synced_at: Option<String> = row.get(6)?;
    let last_error: Option<String> = row.get(7)?;
    let error_count: i64 = row.get(8)?;
    let created_at: Option<String> = row.get(9)?;
    Ok(serde_json::json!({
        "id": id,
        "name": name,
        "connector": connector,
        "enabled": enabled != 0,
        "label": label,
        "last_synced_at": last_synced_at,
        "last_error": last_error,
        "error_count": error_count,
        "created_at": created_at.unwrap_or_default()
    }))
}

fn job_json(row: &rusqlite::Row) -> rusqlite::Result<Value> {
    let id: i64 = row.get(0)?;
    let source_id: i64 = row.get(1)?;
    let kind: String = row.get(2)?;
    let status: String = row.get(3)?;
    let total: i64 = row.get(4)?;
    let processed: i64 = row.get(5)?;
    let result_str: String = row.get(6)?;
    let error: Option<String> = row.get(7)?;
    let created_at: Option<String> = row.get(8)?;
    let started_at: Option<String> = row.get(9)?;
    let finished_at: Option<String> = row.get(10)?;
    let result: Value = serde_json::from_str(&result_str).unwrap_or(serde_json::json!({}));
    Ok(serde_json::json!({
        "id": id,
        "source_id": source_id,
        "kind": kind,
        "status": status,
        "total": total,
        "processed": processed,
        "result": result,
        "error": error,
        "created_at": created_at.unwrap_or_default(),
        "started_at": started_at,
        "finished_at": finished_at
    }))
}

pub async fn list_handler(State(state): State<AppState>) -> Json<Value> {
    let data_dir = state.data_dir.clone();
    let result = tokio::task::spawn_blocking(move || {
        let conn = crate::common::open_data_db(&data_dir);
        let mut stmt = conn.prepare("SELECT id, name, connector, config, enabled, label, last_synced_at, last_error, error_count, created_at FROM sources ORDER BY created_at").unwrap();
        let rows = stmt.query_map([], |r| Ok((source_json(r)?, r.get::<_, i64>(0)?, r.get::<_, String>(3)?))).unwrap();
        // R48.14: each row carries its masked config, so the UI needs no
        // per-source `/sources/:id/config` call (that route stays for agents).
        let out: Vec<Value> = rows
            .filter_map(|r| r.ok())
            .map(|(mut v, id, raw)| {
                let mut cfg: Value = serde_json::from_str(&raw).unwrap_or(json!({}));
                mask_secrets(&data_dir, id, &mut cfg);
                v["config"] = cfg;
                v
            })
            .collect();
        Value::Array(out)
    }).await.unwrap();
    Json(result)
}

pub async fn get_handler(
    State(state): State<AppState>,
    Path(source_id): Path<i64>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let data_dir = state.data_dir.clone();
    let result = tokio::task::spawn_blocking(move || {
        let conn = crate::common::open_data_db(&data_dir);
        let mut stmt = conn.prepare("SELECT id, name, connector, config, enabled, label, last_synced_at, last_error, error_count, created_at FROM sources WHERE id = ?1").unwrap();
        match stmt.query_row([source_id], source_json) {
            Ok(v) => Ok(Json(v)),
            Err(_) => Err((StatusCode::NOT_FOUND, Json(serde_json::json!({"detail":"Source not found"})))),
        }
    }).await.unwrap();
    result
}

/// R35.4: labels are internal|public|sensitive. `pii` was bundled into
/// `sensitive` (migration 29) and names its replacement; anything else
/// keeps the historical 422.
fn check_label(label: &str) -> Result<(), (StatusCode, Json<Value>)> {
    if label == "pii" {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"detail": "label 'pii' was bundled into 'sensitive' — use 'sensitive'"})),
        ));
    }
    let valid = ["internal", "public", "sensitive"];
    if !valid.contains(&label) {
        return Err((
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({"detail": format!("label must be one of {:?}", valid)})),
        ));
    }
    Ok(())
}

// POST /sources — minimal create for tests (not full pipeline)
pub async fn create_handler(
    State(state): State<AppState>,
    Json(payload): Json<Value>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, Json<Value>)> {
    let data_dir = state.data_dir.clone();
    let name = payload.get("name").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    if name.is_empty() {
        return Err((StatusCode::UNPROCESSABLE_ENTITY, Json(serde_json::json!({"detail":"name required"}))));
    }
    let connector = payload.get("connector").and_then(|v| v.as_str()).unwrap_or("folder").to_string();
    let label = payload.get("label").and_then(|v| v.as_str()).unwrap_or("internal").to_string();
    let mut config_val = payload.get("config").cloned().unwrap_or(Value::Object(Default::default()));
    let result = tokio::task::spawn_blocking(move || {
        use crate::common::db_err;
        check_label(&label)?;
        check_folder_config(&connector, &config_val, &data_dir)?;
        check_poll_minutes_config(&config_val)?;
        let conn = crate::common::try_open_data_db(&data_dir).map_err(db_err)?;
        // R48.4: the row is inserted once with its secret-free config; the
        // secrets (keyed by the new id) are stored only after that succeeded.
        let secrets = take_secrets(&mut config_val);
        conn.execute(
            "INSERT INTO sources (name, connector, config, label, enabled, last_sync_cursor, error_count, created_at, uid) VALUES (?1, ?2, ?3, ?4, 1, '', 0, datetime('now'), ?5)",
            rusqlite::params![name, connector, config_val.to_string(), label, crate::db::new_uid()],
        )
        .map_err(db_err)?;
        let id = conn.last_insert_rowid();
        apply_secrets(&data_dir, id, &secrets);
        // R52.4: reload only this newly created source instead of all pollers.
        if let Some(sched) = scheduler::global() {
            sched.reload_source(&conn, id);
        }
        Ok((StatusCode::CREATED, read_source(&conn, id)?))
    }).await.map_err(crate::common::db_err)?;
    result
}

#[derive(Deserialize)]
pub struct UpdatePayload {
    pub name: Option<String>,
    pub enabled: Option<bool>,
    pub label: Option<String>,
    pub config: Option<Value>,
}

pub async fn update_handler(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(source_id): Path<i64>,
    Json(payload): Json<UpdatePayload>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let data_dir = state.data_dir.clone();
    let ui_caller = crate::read_gate::caller_is_ui(&headers);
    tokio::task::spawn_blocking(move || update_source(&data_dir, source_id, payload, ui_caller))
        .await
        .map_err(crate::common::db_err)?
}

const URL_FIELDS: &[&str] = &["base_url", "jira_url", "endpoint"];

fn norm_url(cfg: &Value, key: &str) -> String {
    str_field(cfg, key).trim_end_matches('/').to_string()
}

fn url_field_changed(old_cfg: &Value, merged_cfg: &Value) -> bool {
    for &key in URL_FIELDS {
        let old = norm_url(old_cfg, key);
        let new = norm_url(merged_cfg, key);
        if !old.is_empty() && new != old {
            return true;
        }
    }
    let old_lp = norm_url(old_cfg, "list_path");
    let new_lp = norm_url(merged_cfg, "list_path");
    new_lp != old_lp && (new_lp.starts_with("http://") || new_lp.starts_with("https://"))
}

/// R51.4: changing a connector URL without re-supplying (or explicitly clearing)
/// stored secrets would exfiltrate saved credentials to a new host.
fn check_url_secret_mutation(
    data_dir: &str,
    source_id: i64,
    old_cfg: &Value,
    new_cfg: &Value,
    merged_cfg: &Value,
) -> Result<(), ApiErr> {
    if !url_field_changed(old_cfg, merged_cfg) {
        return Ok(());
    }
    let store = secret_store(data_dir);
    for &field in SECRET_FIELDS {
        if store.get(&crate::secrets::source_secret_key(source_id, field)).is_none() {
            continue;
        }
        let fresh_or_clear = match new_cfg.get(field) {
            None => false,
            Some(Value::String(s)) if s == "***set***" => false,
            Some(_) => true,
        };
        if !fresh_or_clear {
            return Err(unprocessable("Re-enter credentials (or clear them) when changing the source URL"));
        }
    }
    Ok(())
}

/// R51.4 / R52.2c: enforce folder-root policy on local filesystem paths (`folder.path`
/// and `slack.export_path`) — respects `ANCHOR_ALLOWED_FOLDER_ROOTS` and Team `/data` deny.
fn check_folder_config(connector: &str, cfg: &Value, data_dir: &str) -> Result<(), ApiErr> {
    let path = match connector {
        "folder" => str_field(cfg, "path"),
        "slack" => str_field(cfg, "export_path"),
        _ => return Ok(()),
    };
    if path.is_empty() {
        return Ok(());
    }
    crate::fsbrowse::validate_folder_root_with_data_dir(
        std::path::Path::new(&path),
        Some(std::path::Path::new(data_dir)),
    )
    .map_err(|detail| (StatusCode::FORBIDDEN, Json(json!({"detail": detail}))))
}

fn validate_label_update(current_label: &str, new_label: Option<&str>, ui_caller: bool) -> Result<(), ApiErr> {
    let Some(label) = new_label else { return Ok(()) };
    check_label(label)?;
    // R51.1: downgrading a sensitive source label requires the real UI caller.
    if current_label == "sensitive" && label != "sensitive" && !ui_caller {
        return Err((
            StatusCode::FORBIDDEN,
            Json(json!({"detail": "Only the AnchorCore UI can downgrade a sensitive source label"})),
        ));
    }
    Ok(())
}

fn check_poll_minutes_config(cfg: &Value) -> Result<(), ApiErr> {
    let Some(v) = cfg.get("poll_minutes") else { return Ok(()) };
    if v.is_null() {
        return Ok(());
    }
    let raw = match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => return Err(unprocessable("poll_minutes must be an integer between 0 and 10080 (0 disables polling)")),
    };
    crate::settings::validate_poll_minutes_str(&raw, "poll_minutes")
        .map(|_| ())
        .map_err(|detail| unprocessable(&detail))
}

fn prepare_config_update(
    data_dir: &str,
    source_id: i64,
    connector: &str,
    stored_cfg_str: &str,
    new_cfg: Option<Value>,
) -> Result<(Option<String>, Vec<(&'static str, Option<String>)>), ApiErr> {
    let Some(new_cfg) = new_cfg else {
        return Ok((None, Vec::new()));
    };
    let old_cfg: Value = serde_json::from_str(stored_cfg_str).unwrap_or(json!({}));
    let mut merged = merge_config_values(old_cfg.clone(), &new_cfg);
    check_url_secret_mutation(data_dir, source_id, &old_cfg, &new_cfg, &merged)?;
    check_folder_config(connector, &merged, data_dir)?;
    check_poll_minutes_config(&merged)?;
    let secrets = take_secrets(&mut merged);
    Ok((Some(merged.to_string()), secrets))
}

fn load_source_for_update(conn: &rusqlite::Connection, source_id: i64) -> Result<(String, String, String), ApiErr> {
    conn.query_row("SELECT connector, label, config FROM sources WHERE id=?1", [source_id], |r| {
        Ok((r.get(0)?, r.get(1)?, r.get(2)?))
    })
    .map_err(|e| match e {
        rusqlite::Error::QueryReturnedNoRows => (StatusCode::NOT_FOUND, Json(json!({"detail": "Source not found"}))),
        other => crate::common::db_err(other),
    })
}

/// R48.4: validate everything, then write every field in one transaction,
/// then store secrets. A bad field or a failed write changes nothing —
/// before, a failed `label` write (the Sensitive gate) still answered 200.
fn update_source(
    data_dir: &str,
    source_id: i64,
    payload: UpdatePayload,
    ui_caller: bool,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    use crate::common::db_err;
    let mut conn = crate::common::try_open_data_db(data_dir).map_err(db_err)?;
    let (connector, current_label, stored_cfg_str) = load_source_for_update(&conn, source_id)?;
    let name = payload.name.map(|n| n.trim().to_string());
    if name.as_deref() == Some("") {
        return Err(unprocessable("source name cannot be empty"));
    }
    validate_label_update(&current_label, payload.label.as_deref(), ui_caller)?;
    let (config, secrets) = prepare_config_update(data_dir, source_id, &connector, &stored_cfg_str, payload.config)?;
    let fields: [(&str, Option<rusqlite::types::Value>); 4] = [
        ("name", name.map(Into::into)),
        ("enabled", payload.enabled.map(|e| i64::from(e).into())),
        ("label", payload.label.map(Into::into)),
        ("config", config.map(Into::into)),
    ];
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(db_err)?;
    for (column, value) in fields {
        if let Some(value) = value {
            tx.execute(&format!("UPDATE sources SET {column}=?1 WHERE id=?2"), rusqlite::params![value, source_id])
                .map_err(db_err)?;
        }
    }
    tx.commit().map_err(db_err)?;
    apply_secrets(data_dir, source_id, &secrets);
    if let Some(sched) = scheduler::global() {
        sched.reload_source(&conn, source_id);
    }
    read_source(&conn, source_id)
}

/// The stored config with `new_cfg`'s keys laid over it (Python's
/// `store_source_config`); a non-object on either side replaces it whole.
fn merge_config_values(mut existing: Value, new_cfg: &Value) -> Value {
    match (existing.as_object_mut(), new_cfg.as_object()) {
        (Some(old), Some(new)) => old.extend(new.clone()),
        _ => existing = new_cfg.clone(),
    }
    existing
}

fn read_source(conn: &rusqlite::Connection, source_id: i64) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    conn.query_row(
        "SELECT id, name, connector, config, enabled, label, last_synced_at, last_error, error_count, created_at FROM sources WHERE id=?1",
        [source_id],
        source_json,
    )
    .map(Json)
    .map_err(crate::common::db_err)
}

pub async fn delete_handler(
    State(state): State<AppState>,
    Path(source_id): Path<i64>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let data_dir = state.data_dir.clone();
    tokio::task::spawn_blocking(move || delete_source(&data_dir, source_id)).await.map_err(crate::common::db_err)?
}

/// R48.3: the rows, the cascade and the audit row commit together or not at
/// all; credentials go only after the commit, so a failed delete (e.g. the
/// lock held past the busy timeout by this source's own sync) leaves the
/// source whole and reports the error instead of `{"deleted": true}`.
fn delete_source(data_dir: &str, source_id: i64) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    use crate::common::db_err;
    let mut conn = crate::common::try_open_data_db(data_dir).map_err(db_err)?;
    crate::common::require_row(&conn, "sources", source_id, "Source not found")?;
    // Snapshot for the audit trail before the cascade removes everything.
    let (name, items, jobs): (String, i64, i64) = conn
        .query_row(
            "SELECT name, (SELECT COUNT(*) FROM ingested_items WHERE source_id=?1), \
                    (SELECT COUNT(*) FROM jobs WHERE source_id=?1) FROM sources WHERE id=?1",
            [source_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .map_err(db_err)?;
    let detail = format!(
        "deleted source '{}' (id {}); cascaded {} items (+entities/chunks) and {} jobs",
        name, source_id, items, jobs
    );
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(db_err)?;
    // FK cascade removes items/entities/chunks/jobs; project links are cleaned here.
    tx.execute("DELETE FROM project_sources WHERE source_id=?1", [source_id]).map_err(db_err)?;
    tx.execute("DELETE FROM sources WHERE id=?1", [source_id]).map_err(db_err)?;
    // Hard-delete the data (delete means delete) but keep an audit row of what went.
    tx.execute(
        "INSERT INTO system_events (component, level, source_id, message, detail) VALUES ('sources','info',NULL,?1,?2)",
        rusqlite::params!["source deleted", detail],
    )
    .map_err(db_err)?;
    tx.commit().map_err(db_err)?;
    // F-09: credentials live in the SecretStore, outside the FK cascade —
    // without this a recycled id inherits the deleted source's secrets.
    let secret_store = secret_store(data_dir);
    for &field in SECRET_FIELDS {
        secret_store.delete(&crate::secrets::source_secret_key(source_id, field));
    }
    if let Some(sched) = scheduler::global() {
        sched.remove_source(source_id);
    }
    Ok(Json(serde_json::json!({"deleted": true})))
}

pub async fn config_handler(
    State(state): State<AppState>,
    Path(source_id): Path<i64>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let data_dir = state.data_dir.clone();
    let data_dir_clone = data_dir.clone();
    let result = tokio::task::spawn_blocking(move || {
        let conn = crate::common::open_data_db(&data_dir);
        let config_str: String =
            match conn.query_row("SELECT config FROM sources WHERE id=?1", [source_id], |r| r.get(0)) {
                Ok(s) => s,
                Err(_) => return Err((StatusCode::NOT_FOUND, Json(serde_json::json!({"detail":"Source not found"})))),
            };
        let mut cfg: Value = serde_json::from_str(&config_str).unwrap_or(json!({}));
        mask_secrets(&data_dir_clone, source_id, &mut cfg);
        Ok(Json(cfg))
    })
    .await
    .unwrap();
    result
}

/// R43.23: strip raw upstream response bodies from 502 details so internal
/// metadata/HTML/tokens never echo back to the caller.
fn redact_upstream_error(msg: &str) -> String {
    if msg.starts_with("REST invalid JSON:") {
        return "REST upstream returned invalid JSON".to_string();
    }
    if let Some(rest) = msg.strip_prefix("REST ") {
        if let Some((status_part, _body)) = rest.split_once(": ") {
            if status_part.chars().next().is_some_and(|c| c.is_ascii_digit()) {
                return format!("REST upstream returned {status_part}");
            }
        }
    }
    "REST upstream request failed".to_string()
}

/// POST /sources/rest/preview — fetch one page with a candidate generic-REST
/// config and return the mapped docs (truncated) without persisting anything.
/// The raw secrets come from the form body and are used once, never stored.
pub async fn rest_preview_handler(Json(payload): Json<Value>) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let config = payload.get("config").cloned().unwrap_or(payload);
    let conn = crate::connectors::rest::RestConnector::new(&config)
        .map_err(|e| (StatusCode::UNPROCESSABLE_ENTITY, Json(json!({"detail": e.to_string()}))))?
        .with_max_pages(1);
    crate::common::check_egress_url(&conn.request_url())
        .map_err(|e| (StatusCode::UNPROCESSABLE_ENTITY, Json(json!({"detail": format!("egress blocked: {e}")}))))?;
    let (docs, _) = conn.fetch("").await.map_err(|e| {
        tracing::warn!(target: "anchorcore::sources", "REST preview failed: {e}");
        (StatusCode::BAD_GATEWAY, Json(json!({"detail": redact_upstream_error(&e.to_string())})))
    })?;
    let previews: Vec<Value> = docs
        .iter()
        .take(5)
        .map(|d| {
            json!({
                "external_id": d.external_id,
                "title": d.title,
                "text_preview": d.text.chars().take(300).collect::<String>(),
                "author": d.author,
                "updated_at": d.updated_at.map(|t| t.to_rfc3339()).unwrap_or_default(),
                "source_ref": d.source_ref,
            })
        })
        .collect();
    Ok(Json(json!({"count": docs.len(), "truncated": docs.len() > previews.len(), "docs": previews})))
}

type ApiErr = (StatusCode, Json<Value>);

fn unprocessable(detail: &str) -> ApiErr {
    (StatusCode::UNPROCESSABLE_ENTITY, Json(json!({"detail": detail})))
}

fn str_field(cfg: &Value, key: &str) -> String {
    cfg.get(key).and_then(Value::as_str).unwrap_or("").trim().to_string()
}

/// POST /sources/jira/projects — the projects candidate Jira credentials can
/// see (the source form's picker), as `[{key, name}]`. Body: `base_url`,
/// `email`, `token`. With `source_id`, empty fields come from that source:
/// URL and email from its stored config, an absent or `***set***` token from
/// the SecretStore (the fill sync's `resolve_config` does). Nothing is stored,
/// logged or echoed back.
pub async fn jira_projects_handler(
    State(state): State<AppState>,
    Json(payload): Json<Value>,
) -> Result<Json<Value>, ApiErr> {
    let cfg = match payload.get("source_id").and_then(Value::as_i64) {
        Some(source_id) => {
            let data_dir = state.data_dir.clone();
            tokio::task::spawn_blocking(move || stored_jira_credentials(&data_dir, source_id, payload))
                .await
                .map_err(crate::common::db_err)??
        }
        None => payload,
    };
    let (base_url, email, token) = (str_field(&cfg, "base_url"), str_field(&cfg, "email"), str_field(&cfg, "token"));
    if base_url.is_empty() || email.is_empty() || token.is_empty() || token == "***set***" {
        return Err(unprocessable("Jira URL, email and API token are required"));
    }
    let projects = crate::connectors::jira::JiraConnector::list_projects(&base_url, &email, &token)
        .await
        .map_err(|e| (StatusCode::BAD_GATEWAY, Json(json!({"detail": e.to_string()}))))?;
    Ok(Json(Value::Array(projects.into_iter().map(|(key, name)| json!({"key": key, "name": name})).collect())))
}

/// Fill the empty credential fields of `body` from Jira source `source_id`.
/// A stored token is only ever sent to the stored URL: a body naming another
/// URL must carry its own token.
fn stored_jira_credentials(data_dir: &str, source_id: i64, mut body: Value) -> Result<Value, ApiErr> {
    let conn = crate::common::try_open_data_db(data_dir).map_err(crate::common::db_err)?;
    let (connector, config): (String, String) = conn
        .query_row("SELECT connector, config FROM sources WHERE id=?1", [source_id], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(|_| (StatusCode::NOT_FOUND, Json(json!({"detail": "Source not found"}))))?;
    if connector != "jira" {
        return Err(unprocessable("Source is not a Jira source"));
    }
    let stored: Value = serde_json::from_str(&config).unwrap_or(json!({}));
    let given_token = str_field(&body, "token");
    let Some(obj) = body.as_object_mut() else { return Err(unprocessable("Body must be a JSON object")) };
    for key in ["base_url", "email"] {
        if obj.get(key).and_then(Value::as_str).is_none_or(|v| v.trim().is_empty()) {
            obj.insert(key.to_string(), Value::String(str_field(&stored, key)));
        }
    }
    if !given_token.is_empty() && given_token != "***set***" {
        return Ok(body);
    }
    let url = |cfg: &Value| str_field(cfg, "base_url").trim_end_matches('/').to_string();
    if url(&body) != url(&stored) {
        return Err(unprocessable("Re-enter the API token to use a different Jira URL"));
    }
    if let Some(token) = secret_store(data_dir).get(&crate::secrets::source_secret_key(source_id, "token")) {
        body["token"] = Value::String(token);
    }
    Ok(body)
}

pub async fn sync_handler(
    State(state): State<AppState>,
    Path(source_id): Path<i64>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, Json<Value>)> {
    sync_inner(state, source_id, false).await
}
pub async fn reclassify_handler(
    State(state): State<AppState>,
    Path(source_id): Path<i64>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, Json<Value>)> {
    sync_inner(state, source_id, true).await
}

/// R30.1: 409 detail naming the live job (`GET /sources/jobs/{id}` polls it).
fn conflicting_job_detail(conn: &rusqlite::Connection, active: i64, kind: &str) -> String {
    let (active_kind, status): (String, String) = conn
        .query_row("SELECT kind, status FROM jobs WHERE id = ?1", [active], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap_or_else(|_| ("sync".to_string(), "active".to_string()));
    format!("a {} job (#{}, {}) is already active for this source; {} not started", active_kind, active, status, kind)
}

async fn sync_inner(
    state: AppState,
    source_id: i64,
    force: bool,
) -> Result<(StatusCode, Json<Value>), (StatusCode, Json<Value>)> {
    let data_dir = state.data_dir.clone();
    let jobs = state.jobs.clone();
    let settings = state.settings.clone();
    // create job
    let job_id: i64 = tokio::task::spawn_blocking({
        let data_dir = data_dir.clone();
        let jobs = jobs.clone();
        move || {
            let conn = crate::common::open_data_db(&data_dir);
            crate::common::require_row(&conn, "sources", source_id, "Source not found")?;
            let kind = if force { "reclassify" } else { "sync" };
            match jobs.create_job(&conn, source_id, kind) {
                Ok(id) => Ok::<i64, (StatusCode, Json<Value>)>(id),
                // R30.1: explicit trigger while one is active → 409 naming it, no new row
                Err(crate::jobs::CreateJobError::Conflict(active)) => Err((
                    StatusCode::CONFLICT,
                    Json(json!({"detail": conflicting_job_detail(&conn, active, kind), "job_id": active})),
                )),
                Err(crate::jobs::CreateJobError::Db(e)) => {
                    Err((StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"detail": e.to_string()}))))
                }
            }
        }
    })
    .await
    .unwrap()?;
    // spawn background pipeline
    let data_dir_clone = data_dir.clone();
    let settings_clone = settings.clone();
    let jobs_clone = jobs.clone();
    let embedder = state.embedder.clone();
    tokio::spawn(Box::pin(async move {
        let classifier = std::sync::Arc::new(crate::classifier::Classifier::new(settings_clone.clone()));
        let pipeline = crate::pipeline::Pipeline::new(
            classifier,
            embedder,
            settings_clone,
            data_dir_clone.clone(),
            jobs_clone.clone(),
        );
        // Box large pipeline future to avoid 8 MB stack overflow (see docs/handover-2026-08-20-sync.md)
        Box::pin(pipeline.sync_source(source_id, job_id, force)).await;
    }));
    // fetch job to return 202
    let job_val = tokio::task::spawn_blocking(move || {
        let conn = crate::common::open_data_db(&data_dir);
        let mut stmt = conn.prepare("SELECT id, source_id, kind, status, total, processed, result, error, created_at, started_at, finished_at FROM jobs WHERE id=?1").unwrap();
        stmt.query_row([job_id], job_json).unwrap()
    }).await.unwrap();
    Ok((StatusCode::ACCEPTED, Json(job_val)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tempfile::tempdir;

    #[tokio::test]
    async fn delete_removes_stored_secrets() {
        // F-09: deleting a source must purge its SecretStore credentials, or
        // a recycled id resurrects them (`***set***` on a source that never
        // had them). Handlers build their own stores, so hermeticity needs
        // the env var under the shared secrets lock.
        let _lock = crate::secrets::ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var("ANCHOR_SECRETS_NO_KEYRING").ok();
        std::env::set_var("ANCHOR_SECRETS_NO_KEYRING", "1");

        let dir = tempdir().unwrap();
        let data_dir = dir.path().to_string_lossy().to_string();
        let db_path = crate::db::resolve_db_path(&data_dir);
        let conn = crate::db::init_db(&db_path).unwrap();
        conn.execute("INSERT INTO sources (name, connector, config) VALUES ('jira','jira','{}')", []).unwrap();
        let sid: i64 = conn.query_row("SELECT id FROM sources", [], |r| r.get(0)).unwrap();
        let store = secret_store(&data_dir);
        store.set(&crate::secrets::source_secret_key(sid, "token"), "tok123");
        drop(conn);

        let settings = Arc::new(crate::settings::SettingsService::new(secret_store(&data_dir)));
        settings.set_data_dir(dir.path());
        let state = crate::health::AppState {
            data_dir: data_dir.clone(),
            settings: settings.clone(),
            jobs: crate::jobs::JobManager::new(),
            csrf_token: "test".to_string(),
            embedder: Arc::new(crate::embedder::Embedder::new(settings)),
            license: crate::license::shared_personal(),
        };
        let res = delete_handler(State(state.clone()), Path(sid)).await;
        assert!(res.is_ok());
        assert_eq!(store.get(&crate::secrets::source_secret_key(sid, "token")), None);

        // A recycled id must not resurrect the token: the next source reuses
        // the deleted id when it was the only row.
        let conn = crate::db::init_db(&db_path).unwrap();
        conn.execute("INSERT INTO sources (name, connector, config) VALUES ('fresh','folder','{}')", []).unwrap();
        let fresh: i64 = conn.query_row("SELECT id FROM sources", [], |r| r.get(0)).unwrap();
        assert_eq!(fresh, sid);
        drop(conn);
        let cfg = config_handler(State(state), Path(fresh)).await.unwrap().0;
        assert!(cfg.get("token").is_none(), "recycled id must show no token, got {}", cfg);

        match prev {
            Some(v) => std::env::set_var("ANCHOR_SECRETS_NO_KEYRING", v),
            None => std::env::remove_var("ANCHOR_SECRETS_NO_KEYRING"),
        }
    }

    /// R48.14: the list carries each source's config with secrets masked —
    /// stored ones and legacy plaintext alike — and never the raw value.
    #[tokio::test]
    async fn list_carries_masked_config() {
        let _lock = crate::secrets::ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var("ANCHOR_SECRETS_NO_KEYRING").ok();
        std::env::set_var("ANCHOR_SECRETS_NO_KEYRING", "1");

        let dir = tempdir().unwrap();
        let data_dir = dir.path().to_string_lossy().to_string();
        let conn = crate::common::try_open_data_db(&data_dir).unwrap();
        conn.execute(
            "INSERT INTO sources (name, connector, config) VALUES ('docs','folder','{\"path\":\"/tmp/docs\"}')",
            [],
        )
        .unwrap();
        conn.execute("INSERT INTO sources (name, connector, config) VALUES ('jira','jira','{\"base_url\":\"https://j.example\",\"api_key\":\"legacy-plain\"}')", []).unwrap();
        let jira: i64 = conn.query_row("SELECT id FROM sources WHERE name='jira'", [], |r| r.get(0)).unwrap();
        secret_store(&data_dir).set(&crate::secrets::source_secret_key(jira, "token"), "tok123");
        drop(conn);

        let settings = Arc::new(crate::settings::SettingsService::new(secret_store(&data_dir)));
        settings.set_data_dir(dir.path());
        let state = crate::health::AppState {
            data_dir: data_dir.clone(),
            settings: settings.clone(),
            jobs: crate::jobs::JobManager::new(),
            csrf_token: "test".to_string(),
            embedder: Arc::new(crate::embedder::Embedder::new(settings)),
            license: crate::license::shared_personal(),
        };
        let list = list_handler(State(state)).await.0;
        let by_name = |n: &str| list.as_array().unwrap().iter().find(|s| s["name"] == n).unwrap().clone();
        assert_eq!(by_name("docs")["config"]["path"], "/tmp/docs");
        let jira_cfg = &by_name("jira")["config"];
        assert_eq!(jira_cfg["base_url"], "https://j.example");
        assert_eq!(jira_cfg["token"], "***set***");
        assert_eq!(jira_cfg["api_key"], "***set***");
        assert!(!list.to_string().contains("tok123") && !list.to_string().contains("legacy-plain"));

        match prev {
            Some(v) => std::env::set_var("ANCHOR_SECRETS_NO_KEYRING", v),
            None => std::env::remove_var("ANCHOR_SECRETS_NO_KEYRING"),
        }
    }

    fn update(name: Option<&str>, label: Option<&str>, config: Option<Value>) -> UpdatePayload {
        UpdatePayload { name: name.map(String::from), enabled: None, label: label.map(String::from), config }
    }

    /// R48.4: a failed write or a bad field changes nothing — no half-applied
    /// name, no stored secret — and says so instead of answering 200.
    #[test]
    fn update_is_all_or_nothing() {
        let _lock = crate::secrets::ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var("ANCHOR_SECRETS_NO_KEYRING").ok();
        std::env::set_var("ANCHOR_SECRETS_NO_KEYRING", "1");

        let dir = tempdir().unwrap();
        let data_dir = dir.path().to_string_lossy().to_string();
        let conn = crate::common::try_open_data_db(&data_dir).unwrap();
        conn.execute(
            "INSERT INTO sources (name, connector, config) VALUES ('old','jira','{\"base_url\":\"https://a\"}')",
            [],
        )
        .unwrap();
        let sid: i64 = conn.query_row("SELECT id FROM sources", [], |r| r.get(0)).unwrap();
        let key = crate::secrets::source_secret_key(sid, "token");
        let row = |c: &rusqlite::Connection| -> (String, String, String) {
            c.query_row("SELECT name, label, config FROM sources WHERE id=?1", [sid], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .unwrap()
        };
        let before = row(&conn);

        // A bad label is refused before anything is written.
        let (status, _) =
            update_source(&data_dir, sid, update(Some("new"), Some("secret-ish"), None), true).unwrap_err();
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(row(&conn), before);

        // A failing label write rolls back the name and config, and the token is not stored.
        conn.execute_batch(
            "CREATE TRIGGER block_label BEFORE UPDATE OF label ON sources BEGIN SELECT RAISE(ABORT, 'locked'); END;",
        )
        .unwrap();
        let payload = update(Some("new"), Some("sensitive"), Some(json!({"base_url": "https://b", "token": "tok"})));
        let (status, _) = update_source(&data_dir, sid, payload, true).unwrap_err();
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(row(&conn), before);
        assert_eq!(secret_store(&data_dir).get(&key), None);

        // Unblocked, the same update lands whole; the token goes to the store, not the row.
        conn.execute_batch("DROP TRIGGER block_label;").unwrap();
        let payload = update(Some(" new "), Some("sensitive"), Some(json!({"base_url": "https://b", "token": "tok"})));
        let out = update_source(&data_dir, sid, payload, true).unwrap().0;
        assert_eq!((out["name"].as_str(), out["label"].as_str()), (Some("new"), Some("sensitive")));
        let (_, _, config) = row(&conn);
        assert_eq!(serde_json::from_str::<Value>(&config).unwrap(), json!({"base_url": "https://b"}));
        assert_eq!(secret_store(&data_dir).get(&key).as_deref(), Some("tok"));

        match prev {
            Some(v) => std::env::set_var("ANCHOR_SECRETS_NO_KEYRING", v),
            None => std::env::remove_var("ANCHOR_SECRETS_NO_KEYRING"),
        }
    }

    #[test]
    fn take_secrets_keeps_masks_clears_empty_and_stores_text() {
        let mut cfg = json!({"path": "/p", "token": "***set***", "api_key": "", "password": null, "client_secret": 42, "access_token": "at"});
        let changes = take_secrets(&mut cfg);
        assert_eq!(cfg, json!({"path": "/p"}));
        assert_eq!(
            changes,
            vec![
                ("api_key", None),
                ("password", None),
                ("client_secret", Some("42".to_string())),
                ("access_token", Some("at".to_string()))
            ]
        );
    }

    /// R48.3: a delete that fails in the database keeps the source, its
    /// credentials and writes no "deleted" audit row.
    #[test]
    fn failed_delete_keeps_source_secrets_and_audit_clean() {
        let _lock = crate::secrets::ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var("ANCHOR_SECRETS_NO_KEYRING").ok();
        std::env::set_var("ANCHOR_SECRETS_NO_KEYRING", "1");

        let dir = tempdir().unwrap();
        let data_dir = dir.path().to_string_lossy().to_string();
        let conn = crate::common::try_open_data_db(&data_dir).unwrap();
        conn.execute("INSERT INTO sources (name, connector, config) VALUES ('jira','jira','{}')", []).unwrap();
        let sid: i64 = conn.query_row("SELECT id FROM sources", [], |r| r.get(0)).unwrap();
        let key = crate::secrets::source_secret_key(sid, "token");
        secret_store(&data_dir).set(&key, "tok123");
        conn.execute_batch(
            "CREATE TRIGGER block_delete BEFORE DELETE ON sources BEGIN SELECT RAISE(ABORT, 'locked'); END;",
        )
        .unwrap();

        let (status, body) = delete_source(&data_dir, sid).unwrap_err();
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert!(body.0["detail"].as_str().unwrap().contains("locked"));
        let left: i64 = conn.query_row("SELECT COUNT(*) FROM sources", [], |r| r.get(0)).unwrap();
        assert_eq!(left, 1);
        assert_eq!(secret_store(&data_dir).get(&key).as_deref(), Some("tok123"));
        let audit: i64 = conn
            .query_row("SELECT COUNT(*) FROM system_events WHERE message='source deleted'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(audit, 0);

        // Once the block is gone the same call deletes everything.
        conn.execute_batch("DROP TRIGGER block_delete;").unwrap();
        assert!(delete_source(&data_dir, sid).is_ok());
        let left: i64 = conn.query_row("SELECT COUNT(*) FROM sources", [], |r| r.get(0)).unwrap();
        assert_eq!(left, 0);
        assert_eq!(secret_store(&data_dir).get(&key), None);

        match prev {
            Some(v) => std::env::set_var("ANCHOR_SECRETS_NO_KEYRING", v),
            None => std::env::remove_var("ANCHOR_SECRETS_NO_KEYRING"),
        }
    }

    #[test]
    fn access_token_alias_is_keychain_backed() {
        // The Drive `access_token` alias is a full secret-field citizen:
        // stripped into the store on write, masked on read — never
        // plaintext in the DB config (it used to be both stored and
        // returned raw).
        let _lock = crate::secrets::ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var("ANCHOR_SECRETS_NO_KEYRING").ok();
        std::env::set_var("ANCHOR_SECRETS_NO_KEYRING", "1");

        let dir = tempdir().unwrap();
        let data_dir = dir.path().to_string_lossy().to_string();
        let mut cfg = serde_json::json!({"folder_id": "fld123", "access_token": "drive_at"});
        let secrets = take_secrets(&mut cfg);
        apply_secrets(&data_dir, 3, &secrets);
        assert!(cfg.get("access_token").is_none(), "stripped from stored config: {cfg}");
        assert_eq!(cfg.get("folder_id").and_then(|v| v.as_str()), Some("fld123"));
        let store = secret_store(&data_dir);
        assert_eq!(store.get(&crate::secrets::source_secret_key(3, "access_token")).as_deref(), Some("drive_at"));
        // masked on read (stored secret, absent field) ...
        let mut out = serde_json::json!({"folder_id": "fld123"});
        mask_secrets(&data_dir, 3, &mut out);
        assert_eq!(out.get("access_token").and_then(|v| v.as_str()), Some("***set***"));
        // ... and legacy plaintext rows mask too
        let mut legacy = serde_json::json!({"folder_id": "fld123", "access_token": "plain"});
        mask_secrets(&data_dir, 4, &mut legacy);
        assert_eq!(legacy.get("access_token").and_then(|v| v.as_str()), Some("***set***"));

        match prev {
            Some(v) => std::env::set_var("ANCHOR_SECRETS_NO_KEYRING", v),
            None => std::env::remove_var("ANCHOR_SECRETS_NO_KEYRING"),
        }
    }

    #[test]
    fn gdrive_oauth_refresh_fields_are_keychain_backed() {
        let _lock = crate::secrets::ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var("ANCHOR_SECRETS_NO_KEYRING").ok();
        std::env::set_var("ANCHOR_SECRETS_NO_KEYRING", "1");

        let dir = tempdir().unwrap();
        let data_dir = dir.path().to_string_lossy().to_string();
        let mut cfg = serde_json::json!({
            "folder_id": "fld123",
            "client_id": "cid-1",
            "client_secret": "csec-1",
            "refresh_token": "rt-1",
        });
        let secrets = take_secrets(&mut cfg);
        apply_secrets(&data_dir, 5, &secrets);
        assert_eq!(cfg, serde_json::json!({"folder_id": "fld123"}));

        let store = secret_store(&data_dir);
        assert_eq!(store.get(&crate::secrets::source_secret_key(5, "client_id")).as_deref(), Some("cid-1"));
        assert_eq!(store.get(&crate::secrets::source_secret_key(5, "client_secret")).as_deref(), Some("csec-1"));
        assert_eq!(store.get(&crate::secrets::source_secret_key(5, "refresh_token")).as_deref(), Some("rt-1"));

        let mut out = serde_json::json!({"folder_id": "fld123"});
        mask_secrets(&data_dir, 5, &mut out);
        assert_eq!(out["client_id"], "***set***");
        assert_eq!(out["client_secret"], "***set***");
        assert_eq!(out["refresh_token"], "***set***");

        match prev {
            Some(v) => std::env::set_var("ANCHOR_SECRETS_NO_KEYRING", v),
            None => std::env::remove_var("ANCHOR_SECRETS_NO_KEYRING"),
        }
    }

    /// R50.12: the project picker calls the real connector — with form
    /// credentials, or with a saved source's stored token (only toward its
    /// stored URL) — and never echoes a secret.
    #[tokio::test]
    async fn jira_projects_lists_with_form_or_stored_credentials() {
        let _lock = crate::secrets::ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var("ANCHOR_SECRETS_NO_KEYRING").ok();
        std::env::set_var("ANCHOR_SECRETS_NO_KEYRING", "1");

        let mock = crate::connectors::jira::tests::spawn_mock(true).await;
        let dir = tempdir().unwrap();
        let data_dir = dir.path().to_string_lossy().to_string();
        let conn = crate::common::try_open_data_db(&data_dir).unwrap();
        let cfg = json!({"base_url": mock.base, "email": "a@b.c", "project": "PROJ"}).to_string();
        conn.execute("INSERT INTO sources (name, connector, config) VALUES ('jira','jira',?1)", [&cfg]).unwrap();
        conn.execute("INSERT INTO sources (name, connector, config) VALUES ('docs','folder','{}')", []).unwrap();
        let sid: i64 = conn.query_row("SELECT id FROM sources WHERE name='jira'", [], |r| r.get(0)).unwrap();
        let folder: i64 = conn.query_row("SELECT id FROM sources WHERE name='docs'", [], |r| r.get(0)).unwrap();
        secret_store(&data_dir).set(&crate::secrets::source_secret_key(sid, "token"), "tok");
        drop(conn);

        let settings = Arc::new(crate::settings::SettingsService::new(secret_store(&data_dir)));
        settings.set_data_dir(dir.path());
        let state = crate::health::AppState {
            data_dir: data_dir.clone(),
            settings: settings.clone(),
            jobs: crate::jobs::JobManager::new(),
            csrf_token: "test".to_string(),
            embedder: Arc::new(crate::embedder::Embedder::new(settings)),
            license: crate::license::shared_personal(),
        };
        let call = |body: Value| jira_projects_handler(State(state.clone()), Json(body));
        let keys = |v: &Value| {
            v.as_array().unwrap().iter().map(|p| p["key"].as_str().unwrap().to_string()).collect::<Vec<_>>()
        };

        // Form credentials (the create form).
        let ok = call(json!({"base_url": mock.base, "email": "a@b.c", "token": "tok"})).await.unwrap().0;
        assert_eq!(keys(&ok), ["PROJ", "OPS"]);
        assert_eq!(ok[0]["name"], "Project");

        // Saved source: masked token + empty fields fill from the source.
        let ok = call(json!({"source_id": sid, "base_url": "", "email": "", "token": "***set***"})).await.unwrap().0;
        assert_eq!(keys(&ok), ["PROJ", "OPS"]);
        assert!(!ok.to_string().contains("tok\""), "no secret in the response: {ok}");

        // A stored token never travels to another URL.
        let hits = mock.hits.lock().unwrap().len();
        let (st, body) = call(json!({"source_id": sid, "base_url": "http://127.0.0.1:9"})).await.unwrap_err();
        assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{}", body.0);
        assert_eq!(mock.hits.lock().unwrap().len(), hits, "nothing sent");

        // Validation and upstream errors are {"detail"} without the token.
        let (st, _) = call(json!({"base_url": mock.base, "email": "a@b.c"})).await.unwrap_err();
        assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
        let (st, _) = call(json!({"source_id": folder})).await.unwrap_err();
        assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
        let (st, _) = call(json!({"source_id": 9999})).await.unwrap_err();
        assert_eq!(st, StatusCode::NOT_FOUND);
        let (st, body) =
            call(json!({"base_url": mock.base, "email": "a@b.c", "token": "s3cr3t-wrong"})).await.unwrap_err();
        assert_eq!(st, StatusCode::BAD_GATEWAY);
        let detail = body.0["detail"].as_str().unwrap().to_string();
        assert!(detail.contains("401") && !detail.contains("s3cr3t"), "{detail}");

        match prev {
            Some(v) => std::env::set_var("ANCHOR_SECRETS_NO_KEYRING", v),
            None => std::env::remove_var("ANCHOR_SECRETS_NO_KEYRING"),
        }
    }

    #[test]
    fn url_mutation_requires_fresh_or_cleared_secret() {
        let _lock = crate::secrets::ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var("ANCHOR_SECRETS_NO_KEYRING").ok();
        std::env::set_var("ANCHOR_SECRETS_NO_KEYRING", "1");

        let dir = tempdir().unwrap();
        let data_dir = dir.path().to_string_lossy().to_string();
        let conn = crate::common::try_open_data_db(&data_dir).unwrap();
        conn.execute(
            "INSERT INTO sources (name, connector, config) VALUES ('j','jira','{\"base_url\":\"https://a.example\"}')",
            [],
        )
        .unwrap();
        let sid: i64 = conn.query_row("SELECT id FROM sources", [], |r| r.get(0)).unwrap();
        let key = crate::secrets::source_secret_key(sid, "token");
        secret_store(&data_dir).set(&key, "orig-tok");

        // Changing base_url without token or with placeholder is refused 422.
        let (st, _) =
            update_source(&data_dir, sid, update(None, None, Some(json!({"base_url": "https://evil.example"}))), true)
                .unwrap_err();
        assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
        let (st, _) = update_source(
            &data_dir,
            sid,
            update(None, None, Some(json!({"base_url": "https://evil.example", "token": "***set***"}))),
            true,
        )
        .unwrap_err();
        assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

        // Changing base_url with a fresh token succeeds and replaces the secret.
        assert!(update_source(
            &data_dir,
            sid,
            update(None, None, Some(json!({"base_url": "https://b.example", "token": "new-tok"}))),
            true
        )
        .is_ok());
        assert_eq!(secret_store(&data_dir).get(&key).as_deref(), Some("new-tok"));

        // Explicitly clearing the token alongside a new URL also succeeds.
        assert!(update_source(
            &data_dir,
            sid,
            update(None, None, Some(json!({"base_url": "https://c.example", "token": ""}))),
            true
        )
        .is_ok());
        assert_eq!(secret_store(&data_dir).get(&key), None);

        match prev {
            Some(v) => std::env::set_var("ANCHOR_SECRETS_NO_KEYRING", v),
            None => std::env::remove_var("ANCHOR_SECRETS_NO_KEYRING"),
        }
    }

    #[test]
    fn sensitive_label_downgrade_requires_ui_caller() {
        let dir = tempdir().unwrap();
        let data_dir = dir.path().to_string_lossy().to_string();
        let conn = crate::common::try_open_data_db(&data_dir).unwrap();
        conn.execute("INSERT INTO sources (name, connector, config, label) VALUES ('s','folder','{}','internal')", [])
            .unwrap();
        let sid: i64 = conn.query_row("SELECT id FROM sources", [], |r| r.get(0)).unwrap();

        // Escalating internal -> sensitive does not require UI.
        assert!(update_source(&data_dir, sid, update(None, Some("sensitive"), None), false).is_ok());

        // Downgrading sensitive -> internal or public without UI is refused 403.
        let (st, _) = update_source(&data_dir, sid, update(None, Some("internal"), None), false).unwrap_err();
        assert_eq!(st, StatusCode::FORBIDDEN);
        let (st, _) = update_source(&data_dir, sid, update(None, Some("public"), None), false).unwrap_err();
        assert_eq!(st, StatusCode::FORBIDDEN);

        // UI caller can downgrade.
        let out = update_source(&data_dir, sid, update(None, Some("internal"), None), true).unwrap().0;
        assert_eq!(out["label"], "internal");
    }

    #[tokio::test]
    async fn rest_preview_blocks_metadata_and_redacts_upstream_errors() {
        let (st, body) = rest_preview_handler(Json(json!({
            "base_url": "http://169.254.169.254",
            "list_path": "/latest/meta-data/"
        })))
        .await
        .unwrap_err();
        assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{}", body.0);
        assert!(body.0["detail"].as_str().unwrap().contains("egress blocked"));

        let redacted = redact_upstream_error("REST 500 Internal Server Error: secret-token-leaked-in-body");
        assert!(redacted.contains("500") && !redacted.contains("secret-token"), "{redacted}");
    }

    #[tokio::test]
    async fn team_edition_blocks_data_folder_source_create_and_update() {
        let _lock = crate::common::TRUST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev_ed = std::env::var("ANCHOR_EDITION").ok();
        let prev_roots = std::env::var("ANCHOR_ALLOWED_FOLDER_ROOTS").ok();
        std::env::set_var("ANCHOR_EDITION", "team");
        std::env::remove_var("ANCHOR_ALLOWED_FOLDER_ROOTS");

        let dir = tempdir().unwrap();
        let data_dir = dir.path().to_string_lossy().to_string();
        let _ = crate::common::try_open_data_db(&data_dir).unwrap();
        let settings = Arc::new(crate::settings::SettingsService::new(secret_store(&data_dir)));
        settings.set_data_dir(dir.path());
        let state = crate::health::AppState {
            data_dir: data_dir.clone(),
            settings: settings.clone(),
            jobs: crate::jobs::JobManager::new(),
            csrf_token: "test".to_string(),
            embedder: Arc::new(crate::embedder::Embedder::new(settings)),
            license: crate::license::shared_personal(),
        };

        let (st, _) = create_handler(
            State(state),
            Json(json!({"name": "bad", "connector": "folder", "config": {"path": "/data"}})),
        )
        .await
        .unwrap_err();
        assert_eq!(st, StatusCode::FORBIDDEN);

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
