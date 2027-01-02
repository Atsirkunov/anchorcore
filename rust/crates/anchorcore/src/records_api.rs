//! R45.9: decision log + action tracker over the R45.8 record columns.
//!
//! REST is the contract (`GET /decisions`, `GET /actions`); the MCP
//! `decisions`/`actions` tools wrap these exact endpoints — no feature is
//! MCP-only. Scope and gating mirror `/qa/search` for the same caller:
//! `project_id` + `public_only` resolve through `answer::project_scope`,
//! stale (and, per `ANCHOR_QA_EXCLUDE_DISPUTED`, disputed) rows drop via
//! `retrieval::status_ok` (`disputed=true` lists only the disputed rows
//! instead), and Sensitive rows (source label or
//! per-document override, R35.4) drop for gated callers — every caller but
//! the UI under an untrusted provider, plus `public_only` whatever the
//! caller or provider (R35.5) (`blocked`, `refusal: "gated_provider"`).

use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

use crate::common::ApiError;
use crate::health::AppState;

const DEFAULT_LIMIT: usize = 100;
const MAX_LIMIT: usize = 500;

#[derive(Debug, Default, Clone, Deserialize)]
pub struct RecordQuery {
    /// Case-insensitive substring over the summary/task.
    pub q: Option<String>,
    /// Decisions: effective status (`accepted`, `superseded`, …) or
    /// `current` (neither superseded nor rejected).
    pub status: Option<String>,
    /// Actions: case-insensitive owner name.
    pub owner: Option<String>,
    /// Actions: `open` (default), `done` or `all`.
    pub state: Option<String>,
    /// Actions: only open items whose ISO `due` date is before today.
    pub overdue: Option<bool>,
    /// R45.25: only rows a person disputed (left out of answers), so they
    /// can be reviewed and restored.
    pub disputed: Option<bool>,
    /// Comma list of source ids (intersected with the project scope).
    pub source_ids: Option<String>,
    pub project_id: Option<i64>,
    pub public_only: Option<bool>,
    pub limit: Option<usize>,
    pub offset: Option<usize>,
}

#[derive(Debug, Clone)]
struct Row {
    id: i64,
    summary: String,
    review_status: String,
    owner: String,
    record_id: String,
    record_status: String,
    due: String,
    done: bool,
    supersedes: Vec<String>,
    superseded_by: String,
    item_id: i64,
    path: String,
    title: String,
    source_id: i64,
    label: String,
    chunk_id: Option<i64>,
    created_at: String,
    /// R35.4: the row's item carries the Sensitive override.
    sensitive_override: bool,
}

/// Text column, NULL/absent read as empty (record columns default to '').
fn text(r: &rusqlite::Row, i: usize) -> String {
    r.get::<_, Option<String>>(i).ok().flatten().unwrap_or_default()
}

fn row_from_sql(r: &rusqlite::Row) -> rusqlite::Result<Row> {
    Ok(Row {
        id: r.get(0)?,
        summary: text(r, 1),
        review_status: text(r, 2),
        owner: text(r, 3),
        record_id: text(r, 4),
        record_status: text(r, 5),
        due: text(r, 6),
        done: r.get::<_, Option<i64>>(7).ok().flatten().unwrap_or(0) != 0,
        supersedes: text(r, 8).split(',').map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect(),
        superseded_by: text(r, 9),
        item_id: r.get(10)?,
        path: text(r, 11),
        title: text(r, 12),
        source_id: r.get(13)?,
        label: crate::common::gate_label(r, 14),
        chunk_id: r.get::<_, Option<i64>>(15).ok().flatten(),
        created_at: text(r, 16),
        sensitive_override: crate::common::gate_marked(r, 17),
    })
}

const BASE_SQL: &str = "SELECT e.id, e.summary, e.status, e.owner, e.record_id, e.record_status, e.due, e.done, \
     e.supersedes, e.superseded_by, e.item_id, i.external_id, i.title, i.source_id, s.label, \
     (SELECT c.id FROM chunks c WHERE c.entity_id = e.id ORDER BY c.id LIMIT 1), e.created_at, i.sensitive_override \
     FROM entities e JOIN ingested_items i ON i.id = e.item_id JOIN sources s ON s.id = i.source_id \
     WHERE e.kind = ?";

/// Requested source ids ∩ the search scope (`None` = everything). R50.11:
/// a failed scope query is an error, never "unscoped" or silently empty.
fn resolve_scope(conn: &Connection, q: &RecordQuery) -> rusqlite::Result<Option<HashSet<i64>>> {
    let scope = crate::answer::project_scope(conn, q.project_id, q.public_only.unwrap_or(false))?;
    let requested: Option<HashSet<i64>> = q
        .source_ids
        .as_deref()
        .map(|s| s.split(',').filter_map(|p| p.trim().parse().ok()).collect())
        .filter(|s: &HashSet<i64>| !s.is_empty());
    Ok(match (scope, requested) {
        (Some(a), Some(b)) => Some(a.intersection(&b).copied().collect()),
        (a, b) => a.or(b),
    })
}

fn push_filters(sql: &mut String, params: &mut Vec<rusqlite::types::Value>, kind: &str, q: &RecordQuery) {
    use rusqlite::types::Value as V;
    params.push(V::Text(kind.to_string()));
    if let Some(text) = q.q.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        let esc = text.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_");
        sql.push_str(" AND e.summary LIKE ? ESCAPE '\\'");
        params.push(V::Text(format!("%{esc}%")));
    }
    if q.disputed.unwrap_or(false) {
        sql.push_str(" AND e.status = 'disputed'");
    }
    if kind != "action" {
        return;
    }
    if let Some(owner) = q.owner.as_deref().map(str::trim).filter(|o| !o.is_empty()) {
        sql.push_str(" AND lower(e.owner) = lower(?)");
        params.push(V::Text(owner.to_string()));
    }
    let overdue = q.overdue.unwrap_or(false);
    match q.state.as_deref().unwrap_or("open") {
        "all" if !overdue => {}
        "done" if !overdue => sql.push_str(" AND e.done = 1"),
        _ => sql.push_str(" AND e.done = 0"),
    }
    if overdue {
        sql.push_str(
            " AND e.due GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]*' AND substr(e.due,1,10) < date('now')",
        );
    }
}

/// Rows of one kind in scope. Records join their source (`JOIN sources`),
/// so a source-less row never lists; a failed query is an error (R50.11).
fn load_rows(conn: &Connection, kind: &str, q: &RecordQuery) -> rusqlite::Result<Vec<Row>> {
    let mut sql = BASE_SQL.to_string();
    let mut params = Vec::new();
    push_filters(&mut sql, &mut params, kind, q);
    if let Some(scope) = resolve_scope(conn, q)? {
        if scope.is_empty() {
            return Ok(Vec::new());
        }
        sql.push_str(&format!(" AND i.source_id IN ({})", crate::common::placeholders(scope.len())));
        params.extend(scope.into_iter().map(rusqlite::types::Value::Integer));
    }
    sql.push_str(" ORDER BY e.id");
    let mut stmt = conn.prepare(&sql)?;
    let exclude_disputed = qa_exclude_disputed() && !q.disputed.unwrap_or(false);
    let rows = stmt
        .query_map(rusqlite::params_from_iter(params.iter()), row_from_sql)?
        .collect::<rusqlite::Result<Vec<Row>>>()?;
    Ok(rows.into_iter().filter(|r| crate::retrieval::status_ok(Some(&r.review_status), exclude_disputed)).collect())
}

fn qa_exclude_disputed() -> bool {
    std::env::var("ANCHOR_QA_EXCLUDE_DISPUTED").map(|v| v != "0" && v.to_lowercase() != "false").unwrap_or(true)
}

/// Inverse supersession: D0012 listing `supersedes: D0005` marks D0005 as
/// superseded by D0012 even when D0005's own record never says so.
fn link_supersession(rows: &mut [Row]) {
    let mut by_target: HashMap<String, String> = HashMap::new();
    for r in rows.iter() {
        for target in &r.supersedes {
            by_target.entry(target.clone()).or_insert_with(|| r.record_id.clone());
        }
    }
    for r in rows.iter_mut() {
        if r.superseded_by.is_empty() && !r.record_id.is_empty() {
            if let Some(newer) = by_target.get(&r.record_id).filter(|n| !n.is_empty()) {
                r.superseded_by = newer.clone();
            }
        }
    }
}

fn effective_status(r: &Row) -> &str {
    if r.superseded_by.is_empty() {
        &r.record_status
    } else {
        "superseded"
    }
}

fn status_matches(r: &Row, wanted: Option<&str>) -> bool {
    match wanted.map(str::trim).filter(|w| !w.is_empty()) {
        None => true,
        Some(w) if w.eq_ignore_ascii_case("current") => !matches!(effective_status(r), "superseded" | "rejected"),
        Some(w) => effective_status(r).eq_ignore_ascii_case(w),
    }
}

/// Gated caller → withhold Sensitive rows (same rule as
/// `answer::gate_answer_hits`, R35.4). Returns the blocked labels
/// (`item_sensitive` for an override-marked item).
fn gate_rows(rows: &mut Vec<Row>, gated: bool) -> Vec<String> {
    if !gated {
        return Vec::new();
    }
    let mut blocked = Vec::new();
    rows.retain(|r| match crate::common::cloud_gate_reason(&r.label, r.sensitive_override) {
        Some(reason) => {
            blocked.push(reason);
            false
        }
        None => true,
    });
    blocked
}

fn provenance(r: &Row) -> Value {
    json!({"item_id": r.item_id, "source_id": r.source_id, "path": r.path, "title": r.title, "chunk_id": r.chunk_id})
}

fn decision_json(r: &Row) -> Value {
    json!({
        "entity_id": r.id,
        "record_id": r.record_id,
        "summary": r.summary,
        "status": effective_status(r),
        "current": !matches!(effective_status(r), "superseded" | "rejected"),
        "owner": r.owner,
        "supersedes": r.supersedes,
        "superseded_by": r.superseded_by,
        "review_status": r.review_status,
        "created_at": r.created_at,
        "provenance": provenance(r),
    })
}

fn action_json(r: &Row) -> Value {
    json!({
        "entity_id": r.id,
        "task": r.summary,
        "owner": r.owner,
        "due": r.due,
        "done": r.done,
        "review_status": r.review_status,
        "created_at": r.created_at,
        "provenance": provenance(r),
    })
}

/// One listing, gated + paged. `blocked` carries the withheld labels so the
/// handler can record the gate event outside the blocking section.
pub struct Listing {
    pub body: Value,
    pub blocked: Vec<String>,
}

fn page(rows: Vec<Value>, q: &RecordQuery, key: &str, blocked: &[String]) -> Value {
    let total = rows.len();
    let offset = q.offset.unwrap_or(0);
    let limit = q.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    let items: Vec<Value> = rows.into_iter().skip(offset).take(limit).collect();
    let refusal = (!blocked.is_empty() && total == 0).then_some("gated_provider");
    json!({key: items, "total": total, "blocked": blocked.len(), "refusal": refusal})
}

pub fn list_decisions(conn: &Connection, q: &RecordQuery, open: bool) -> rusqlite::Result<Listing> {
    let mut rows = load_rows(conn, "decision", q)?;
    link_supersession(&mut rows);
    rows.retain(|r| status_matches(r, q.status.as_deref()));
    // R35.5: `public_only` drops Sensitive whatever the caller or provider.
    let blocked = gate_rows(&mut rows, !open || q.public_only.unwrap_or(false));
    rows.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(b.id.cmp(&a.id)));
    let items = rows.iter().map(decision_json).collect();
    Ok(Listing { body: page(items, q, "decisions", &blocked), blocked })
}

/// ISO-dated actions first (soonest due), then undated, then by id.
fn action_order(a: &Row, b: &Row) -> std::cmp::Ordering {
    let key = |r: &Row| (!is_iso_date(&r.due), r.due.clone(), r.id);
    key(a).cmp(&key(b))
}

fn is_iso_date(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 10
        && b[4] == b'-'
        && b[7] == b'-'
        && s[..4].bytes().chain(s[5..7].bytes()).chain(s[8..10].bytes()).all(|c| c.is_ascii_digit())
}

pub fn list_actions(conn: &Connection, q: &RecordQuery, open: bool) -> rusqlite::Result<Listing> {
    let mut rows = load_rows(conn, "action", q)?;
    let blocked = gate_rows(&mut rows, !open || q.public_only.unwrap_or(false));
    rows.sort_by(action_order);
    let items = rows.iter().map(action_json).collect();
    Ok(Listing { body: page(items, q, "actions", &blocked), blocked })
}

type ListFn = fn(&Connection, &RecordQuery, bool) -> rusqlite::Result<Listing>;

/// R50.11: a listing that can't be computed (DB unopenable, scope or row
/// query failed, task panicked) is a 500 `{"detail"}`, never a 200.
async fn serve(state: AppState, q: RecordQuery, headers: HeaderMap, list: ListFn) -> Result<Json<Value>, ApiError> {
    let open = crate::read_gate::Gate::from_request(&headers, &state.settings).open();
    let data_dir = state.data_dir.clone();
    let listing = tokio::task::spawn_blocking(move || {
        let conn = crate::common::try_open_data_db(&data_dir)?;
        list(&conn, &q, open).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("listing task failed: {e}"))
    .and_then(|r| r)
    .map_err(|e| {
        tracing::error!(target: "anchorcore::records", "listing failed: {e}");
        (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"detail": format!("listing failed: {e}")})))
    })?;
    if !listing.blocked.is_empty() {
        crate::answer::record_gate_event(&state.data_dir, &listing.blocked).await;
    }
    Ok(Json(listing.body))
}

pub async fn decisions_handler(
    State(state): State<AppState>,
    Query(q): Query<RecordQuery>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    serve(state, q, headers, list_decisions).await
}

pub async fn actions_handler(
    State(state): State<AppState>,
    Query(q): Query<RecordQuery>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    serve(state, q, headers, list_actions).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tempfile::tempdir;

    struct Fixture {
        _dir: tempfile::TempDir,
        state: AppState,
        conn: Connection,
        sensitive: i64,
    }

    fn insert_item(conn: &Connection, sid: i64, path: &str) -> i64 {
        conn.execute(
            "INSERT INTO ingested_items (source_id, external_id, content_hash, title, text) VALUES (?1,?2,'h',?2,'body')",
            rusqlite::params![sid, path],
        )
        .unwrap();
        conn.last_insert_rowid()
    }

    fn insert_record(conn: &Connection, item: i64, kind: &str, summary: &str, cols: &[(&str, &str)]) -> i64 {
        conn.execute(
            "INSERT INTO entities (item_id, kind, summary) VALUES (?1,?2,?3)",
            rusqlite::params![item, kind, summary],
        )
        .unwrap();
        let id = conn.last_insert_rowid();
        for (col, val) in cols {
            conn.execute(&format!("UPDATE entities SET {col} = ?1 WHERE id = ?2"), rusqlite::params![val, id]).unwrap();
        }
        id
    }

    /// Two sources: `team` (internal) with D0005 superseded by D0012 and
    /// three actions; `vault` (sensitive) with one decision + one action.
    fn fixture(untrusted: bool) -> Fixture {
        let dir = tempdir().unwrap();
        let store = crate::secrets::SecretStore::new(dir.path().join("secrets.enc"));
        let settings = Arc::new(crate::settings::SettingsService::new(store));
        settings.set_data_dir(dir.path());
        let db_path = crate::db::resolve_db_path(&dir.path().to_string_lossy());
        let conn = crate::db::init_db(&db_path).unwrap();
        let base = if untrusted { "https://untrusted.example.invalid/v1" } else { "http://127.0.0.1:11434/v1" };
        settings.set("answer_base_url", base, &conn).unwrap();
        if !untrusted {
            settings.set("sensitive_share_agents", "1", &conn).unwrap(); // R35.6: agents allowed
        }
        conn.execute("INSERT INTO sources (connector, name, label) VALUES ('folder','team','internal')", []).unwrap();
        let team = conn.last_insert_rowid();
        conn.execute("INSERT INTO sources (connector, name, label) VALUES ('folder','vault','sensitive')", []).unwrap();
        let sensitive = conn.last_insert_rowid();
        let old = insert_item(&conn, team, "decisions/d5.md");
        let new = insert_item(&conn, team, "decisions/d12.md");
        let retro = insert_item(&conn, team, "meetings/retro.md");
        let vault = insert_item(&conn, sensitive, "vault/moonvault.md");
        insert_record(
            &conn,
            old,
            "decision",
            "Stripe provider",
            &[("record_id", "D0005"), ("record_status", "accepted"), ("owner", "Maya")],
        );
        insert_record(
            &conn,
            new,
            "decision",
            "Adyen provider",
            &[("record_id", "D0012"), ("record_status", "accepted"), ("supersedes", "D0005")],
        );
        insert_record(&conn, retro, "action", "draft spec", &[("owner", "Alex"), ("due", "2000-01-02")]);
        insert_record(&conn, retro, "action", "sign contract", &[("owner", "alex"), ("done", "1")]);
        insert_record(&conn, retro, "action", "close alerting gaps", &[("owner", "Mike")]);
        insert_record(&conn, vault, "decision", "moonvault sealed", &[("record_status", "accepted")]);
        insert_record(&conn, vault, "action", "moonvault rotate keys", &[("owner", "Alex")]);
        let embedder = Arc::new(crate::embedder::Embedder::new(settings.clone()));
        let state = AppState {
            data_dir: dir.path().to_string_lossy().to_string(),
            settings,
            jobs: crate::jobs::JobManager::new(),
            csrf_token: String::new(),
            embedder,
            license: crate::license::shared_personal(),
        };
        Fixture { _dir: dir, state, conn, sensitive }
    }

    fn tasks(v: &Value) -> Vec<String> {
        v["actions"].as_array().unwrap().iter().map(|a| a["task"].as_str().unwrap().to_string()).collect()
    }

    #[tokio::test]
    async fn rest_open_actions_by_owner() {
        let f = fixture(false);
        let q = RecordQuery { owner: Some("ALEX".into()), ..Default::default() };
        let Json(v) = actions_handler(State(f.state.clone()), Query(q), HeaderMap::default()).await.unwrap();
        assert_eq!(
            tasks(&v),
            ["draft spec", "moonvault rotate keys"],
            "open only, owner case-insensitive, dated first"
        );
        let a = &v["actions"][0];
        assert_eq!(a["due"], "2000-01-02");
        assert_eq!(a["provenance"]["path"], "meetings/retro.md");
        assert!(a["provenance"]["item_id"].as_i64().is_some());
        let q = RecordQuery { owner: Some("alex".into()), state: Some("done".into()), ..Default::default() };
        let Json(v) = actions_handler(State(f.state.clone()), Query(q), HeaderMap::default()).await.unwrap();
        assert_eq!(tasks(&v), ["sign contract"]);
        let q = RecordQuery { overdue: Some(true), ..Default::default() };
        let Json(v) = actions_handler(State(f.state), Query(q), HeaderMap::default()).await.unwrap();
        assert_eq!(tasks(&v), ["draft spec"], "only ISO-dated open items before today");
    }

    #[tokio::test]
    async fn rest_decisions_show_supersession() {
        let f = fixture(false);
        let Json(v) = decisions_handler(State(f.state.clone()), Query(RecordQuery::default()), HeaderMap::default())
            .await
            .unwrap();
        let d5 = v["decisions"].as_array().unwrap().iter().find(|d| d["record_id"] == "D0005").unwrap().clone();
        assert_eq!(d5["status"], "superseded");
        assert_eq!(d5["superseded_by"], "D0012");
        assert_eq!(d5["current"], false);
        let q = RecordQuery { status: Some("current".into()), q: Some("provider".into()), ..Default::default() };
        let Json(v) = decisions_handler(State(f.state), Query(q), HeaderMap::default()).await.unwrap();
        let ids: Vec<&str> =
            v["decisions"].as_array().unwrap().iter().map(|d| d["record_id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["D0012"]);
        assert_eq!(v["decisions"][0]["supersedes"], json!(["D0005"]));
    }

    #[tokio::test]
    async fn gate_and_scope_mirror_search() {
        // Untrusted provider: /qa/search withholds the sensitive source —
        // so do decisions/actions, with the same refusal + blocked count.
        let f = fixture(true);
        let req = crate::answer::SearchRequest {
            query: "moonvault".into(),
            k: Some(8),
            project_id: None,
            public_only: None,
            fields: None,
            cursor: None,
            limit: None,
            include_content: None,
            env: None,
            kind: None,
            path_prefix: None,
            symbol: None,
            mode: None,
        };
        // Index the sensitive item so search has something to withhold.
        let vault_item: i64 = f
            .conn
            .query_row("SELECT id FROM ingested_items WHERE external_id='vault/moonvault.md'", [], |r| r.get(0))
            .unwrap();
        f.conn.execute("INSERT INTO chunks (item_id, kind, source_ref, content) VALUES (?1,'document','vault/moonvault.md','moonvault sealed text')", [vault_item]).unwrap();
        let search =
            crate::answer::search(&f.state.settings, &f.state.embedder, req, &f.state.data_dir, false).await.unwrap();
        assert_eq!(search.refusal.as_deref(), Some("gated_provider"));
        let q = RecordQuery { q: Some("moonvault".into()), ..Default::default() };
        let Json(d) = decisions_handler(State(f.state.clone()), Query(q.clone()), HeaderMap::default()).await.unwrap();
        let Json(a) = actions_handler(State(f.state.clone()), Query(q), HeaderMap::default()).await.unwrap();
        for v in [&d, &a] {
            assert_eq!(v["refusal"], "gated_provider", "{v}");
            assert_eq!(v["blocked"], 1);
            assert_eq!(v["total"], 0);
        }
        // R35.5: the UI caller lists the sensitive rows on the same fixture.
        let ui = crate::read_gate::ui_headers();
        let Json(du) = decisions_handler(
            State(f.state.clone()),
            Query(RecordQuery { q: Some("moonvault".into()), ..Default::default() }),
            ui,
        )
        .await
        .unwrap();
        assert_eq!(du["total"], 1, "{du}");
        assert!(du["refusal"].is_null(), "{du}");
        // Trusted path + explicit scope: the sensitive source is listable,
        // and a source_ids filter outside the scope yields nothing.
        let t = fixture(false);
        let q = RecordQuery { source_ids: Some(t.sensitive.to_string()), ..Default::default() };
        let Json(v) = actions_handler(State(t.state.clone()), Query(q), HeaderMap::default()).await.unwrap();
        assert_eq!(tasks(&v), ["moonvault rotate keys"]);
        let q =
            RecordQuery { source_ids: Some(t.sensitive.to_string()), public_only: Some(true), ..Default::default() };
        let Json(v) = actions_handler(State(t.state), Query(q), HeaderMap::default()).await.unwrap();
        assert_eq!(v["total"], 0, "public_only intersects like search");
    }

    /// R50.11: a scope that can't be resolved fails the listing (500
    /// `{"detail"}`) — never an unscoped or silently empty 200.
    #[tokio::test]
    async fn failed_scope_query_is_an_error() {
        let f = fixture(false);
        f.conn.execute("INSERT INTO projects (name) VALUES ('p1')", []).unwrap();
        let pid = f.conn.last_insert_rowid();
        f.conn
            .execute_batch("PRAGMA foreign_keys=OFF; ALTER TABLE project_sources RENAME TO project_sources_moved;")
            .unwrap();
        let q = RecordQuery { project_id: Some(pid), ..Default::default() };
        let Err((status, Json(body))) =
            decisions_handler(State(f.state.clone()), Query(q.clone()), HeaderMap::default()).await
        else {
            panic!("decisions must fail")
        };
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert!(body["detail"].as_str().unwrap_or("").starts_with("listing failed"), "{body}");
        assert!(actions_handler(State(f.state.clone()), Query(q), HeaderMap::default()).await.is_err());
        // Unscoped listings never read `project_sources` and still work.
        assert!(decisions_handler(State(f.state), Query(RecordQuery::default()), HeaderMap::default()).await.is_ok());
    }

    #[tokio::test]
    async fn stale_rows_drop_like_search() {
        let f = fixture(false);
        f.conn.execute("UPDATE entities SET status='stale' WHERE summary='close alerting gaps'", []).unwrap();
        let Json(v) = actions_handler(
            State(f.state),
            Query(RecordQuery { owner: Some("Mike".into()), ..Default::default() }),
            HeaderMap::default(),
        )
        .await
        .unwrap();
        assert_eq!(v["total"], 0);
    }
}
