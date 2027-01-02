//! AnchorCore MCP mode — stdio transport, 6 read-only tools.
//! R20.8: this is a mode of the single `anchorcore` binary, not a separate
//! sidecar: `anchorcore mcp` (or a copy named `anchorcore-mcp`).
//! Port of `backend/anchorcore_mcp.py` + `backend/app/mcp/server.py` + `tools.py`.
//! Talks to the running app over 127.0.0.1 (single DB owner), like the browser UI.
//!
//! Usage:
//!   anchorcore mcp
//!   claude mcp add anchorcore -- /path/to/anchorcore mcp

use std::sync::OnceLock;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

const DEFAULT_URL: &str = "http://127.0.0.1:8000";

static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
fn http_client() -> &'static reqwest::Client {
    CLIENT
        .get_or_init(|| reqwest::Client::builder().timeout(std::time::Duration::from_secs(10)).build().expect("client"))
}

/// R43.7 follow-up: the MCP hop must outlast a legitimately slow backend.
/// The shared client times out at 10 s, but answer generation honors the
/// backend's `answer_timeout` setting (default 120 s) — without an override
/// every slow answer fails at the MCP hop first. Ask calls (`POST /qa` and
/// `POST /qa/public`) get their own budget, default 180 s; every other
/// tool keeps the fast 10 s default.
fn ask_timeout_secs() -> u64 {
    std::env::var("ANCHOR_MCP_ASK_TIMEOUT")
        .ok()
        .and_then(|v| v.parse::<f64>().ok())
        .filter(|t| t.is_finite() && *t > 0.0)
        .map(|t| t.min(3600.0) as u64)
        .filter(|t| *t > 0)
        .unwrap_or(180)
}

static CSRF_TOKEN: OnceLock<tokio::sync::Mutex<Option<String>>> = OnceLock::new();
fn csrf_cache() -> &'static tokio::sync::Mutex<Option<String>> {
    CSRF_TOKEN.get_or_init(|| tokio::sync::Mutex::new(None))
}
async fn get_csrf_token() -> Option<String> {
    {
        let guard = csrf_cache().lock().await;
        if let Some(t) = &*guard {
            return Some(t.clone());
        }
    }
    // fetch fresh
    let base = backend_url().await;
    let url = format!("{}/csrf", base.trim_end_matches('/'));
    let resp = http_client().get(&url).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let v: Value = resp.json().await.ok()?;
    let token = v.get("csrf_token")?.as_str()?.to_string();
    let mut guard = csrf_cache().lock().await;
    *guard = Some(token.clone());
    Some(token)
}

/// R20.4: the data dir `anchorcore mcp` shares with the app (same order:
/// `--data-dir` → `ANCHOR_DATA_DIR` → `ANCHOR_DATABASE_URL` parent → `~/.anchorcore`).
fn mcp_data_dir() -> std::path::PathBuf {
    crate::runtime::resolve_data_dir(&crate::runtime::data_dir_arg(std::env::args().skip(1)))
}

fn env_backend_url() -> Option<String> {
    std::env::var("ANCHOR_BACKEND_URL").ok().filter(|u| !u.is_empty())
}

static RESOLVED_URL: OnceLock<tokio::sync::Mutex<Option<String>>> = OnceLock::new();
fn resolved_cache() -> &'static tokio::sync::Mutex<Option<String>> {
    RESOLVED_URL.get_or_init(|| tokio::sync::Mutex::new(None))
}

/// R20.4 discovery order: `ANCHOR_BACKEND_URL` (wins, never cached) →
/// `runtime.json` in the data dir when its server answers `/health` →
/// `DEFAULT_URL`. The discovered URL is cached until a call fails to
/// connect (`forget_backend`), so an app restarted on a new port is found
/// again without restarting the MCP client.
async fn backend_url() -> String {
    if let Some(u) = env_backend_url() {
        return u;
    }
    let mut guard = resolved_cache().lock().await;
    if let Some(u) = &*guard {
        return u.clone();
    }
    let url = resolve_backend(None, &mcp_data_dir()).await;
    *guard = Some(url.clone());
    url
}

async fn resolve_backend(env: Option<String>, data_dir: &std::path::Path) -> String {
    if let Some(u) = env.filter(|u| !u.is_empty()) {
        return u;
    }
    if let Some(info) = crate::runtime::read(data_dir) {
        let url = info.base_url();
        if probe_health(&url).await {
            return url;
        }
    }
    DEFAULT_URL.to_string()
}

/// Stale-file guard: a crashed app leaves `runtime.json` behind; trust it
/// only when something answers `/health` with a status there.
async fn probe_health(base: &str) -> bool {
    let url = format!("{}/health", base.trim_end_matches('/'));
    let req = http_client().get(&url).timeout(std::time::Duration::from_millis(1500));
    let Ok(resp) = req.send().await else { return false };
    // R41.7: 503 `starting`/`failed` is our app mid-upgrade — still the port.
    if !resp.status().is_success() && resp.status() != 503 {
        return false;
    }
    resp.json::<Value>().await.is_ok_and(|v| v.get("status").is_some())
}

/// Connection failed: re-discover next call (the app may have moved ports)
/// and drop the per-session CSRF token of the old process.
async fn forget_backend() {
    *resolved_cache().lock().await = None;
    *csrf_cache().lock().await = None;
}

/// Origin only (never a path/query that could carry a credential).
fn url_origin(base: &str) -> String {
    reqwest::Url::parse(base)
        .map(|u| u.origin().ascii_serialization())
        .unwrap_or_else(|_| "the configured backend".to_string())
}

fn unreachable_message(base: &str, err: &str) -> String {
    format!(
        "backend unreachable at {} ({err}). Is the app running? Start AnchorCore (open the app, or run `anchorcore --port <N>`); `anchorcore mcp` finds its port via {}, or set ANCHOR_BACKEND_URL.",
        url_origin(base),
        crate::runtime::path_in(&mcp_data_dir()).display()
    )
}
fn backend_token() -> String {
    std::env::var("ANCHOR_MCP_TOKEN").unwrap_or_default()
}

async fn http_call(method: &str, path: &str, body: Option<Value>) -> Result<Value, String> {
    let base = backend_url().await;
    let token = backend_token();
    let url = format!("{}{}", base.trim_end_matches('/'), path);
    let client = http_client();
    let mut req = match method {
        "GET" => client.get(&url),
        "POST" => client.post(&url),
        _ => return Err(format!("unsupported method {method}")),
    };
    if method == "POST" && (path == "/qa" || path == "/qa/public") {
        req = req.timeout(std::time::Duration::from_secs(ask_timeout_secs()));
    }
    if let Some(b) = body {
        req = req.json(&b);
    }
    if !token.is_empty() {
        req = req.header("Authorization", format!("Bearer {}", token));
    }
    // R35.5: the proxy never sends `X-Anchor-Client: ui` — MCP is an agent
    // caller, so Sensitive reads stay gated exactly like a skill's curl.
    // CSRF for local POST when auth disabled (R7.1)
    if method == "POST" {
        if let Some(csrf) = get_csrf_token().await {
            req = req.header("X-CSRF-Token", csrf);
        }
    }
    // token never appears in URL/path, but redact base if it ever contains token param
    let resp = match req.send().await {
        Ok(r) => r,
        Err(e) => {
            if e.is_connect() {
                forget_backend().await;
            }
            return Err(unreachable_message(&base, &e.to_string()));
        }
    };
    if resp.status() == 404 {
        return Err("not found".to_string());
    }
    // R41.7: the app is up but still upgrading its database (or the upgrade
    // failed) — say so plainly instead of a raw 503.
    if resp.status() == 503 {
        let body = resp.json::<Value>().await.unwrap_or(Value::Null);
        return Err(startup_message(&base, body).await);
    }
    if !resp.status().is_success() {
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        return Err(format!("backend {method} {path} failed ({status}): {}", crate::common::truncate(&text, 500)));
    }
    resp.json::<Value>().await.map_err(|e| e.to_string())
}

enum CallCtx {
    /// Stdio proxy mode: talks to the running app over HTTP.
    Stdio,
    /// Streamable HTTP `/mcp` mode: dispatches to the server's own local
    /// loopback URL without UI headers, preserving the caller's auth.
    LocalHttp { state: crate::health::AppState, auth_header: Option<String> },
}

fn local_loopback_base(data_dir: &str) -> String {
    if let Some(port) = crate::security::listen_port() {
        return format!("http://127.0.0.1:{port}");
    }
    if let Some(info) = crate::runtime::read(std::path::Path::new(data_dir)) {
        return info.base_url();
    }
    DEFAULT_URL.to_string()
}

async fn local_http_call(
    state: &crate::health::AppState,
    auth_header: Option<&str>,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> Result<Value, String> {
    let base = local_loopback_base(&state.data_dir);
    let url = format!("{}{}", base.trim_end_matches('/'), path);
    let client = http_client();
    let mut req = match method {
        "GET" => client.get(&url),
        "POST" => client.post(&url),
        _ => return Err(format!("unsupported method {method}")),
    };
    if method == "POST" && (path == "/qa" || path == "/qa/public") {
        req = req.timeout(std::time::Duration::from_secs(ask_timeout_secs()));
    }
    if let Some(b) = body {
        req = req.json(&b);
    }
    if let Some(auth) = auth_header {
        req = req.header("Authorization", auth);
    }
    if method == "POST" {
        req = req.header("X-CSRF-Token", state.csrf_token.as_str());
    }
    let resp = req.send().await.map_err(|e| unreachable_message(&base, &e.to_string()))?;
    if resp.status() == 404 {
        return Err("not found".to_string());
    }
    if resp.status() == 503 {
        let body = resp.json::<Value>().await.unwrap_or(Value::Null);
        return Err(startup_message(&base, body).await);
    }
    if !resp.status().is_success() {
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        return Err(format!("backend {method} {path} failed ({status}): {}", crate::common::truncate(&text, 500)));
    }
    resp.json::<Value>().await.map_err(|e| e.to_string())
}

async fn call_backend(ctx: &CallCtx, method: &str, path: &str, body: Option<Value>) -> Result<Value, String> {
    match ctx {
        CallCtx::Stdio => http_call(method, path, body).await,
        CallCtx::LocalHttp { state, auth_header } => {
            local_http_call(state, auth_header.as_deref(), method, path, body).await
        }
    }
}

// --- tool implementations (mirrors backend/app/mcp/tools.py) ---

fn audit_mcp(ctx: &CallCtx, tool: &str, detail: &str) {
    // best-effort audit to system_events (component=mcp) — like Python backend's system_events for MCP
    let data_dir = match ctx {
        CallCtx::Stdio => mcp_data_dir().to_string_lossy().into_owned(),
        CallCtx::LocalHttp { state, .. } => state.data_dir.clone(),
    };
    let db_path = crate::db::resolve_db_path(&data_dir);
    if let Ok(conn) = crate::db::open_db(&db_path) {
        crate::common::best_effort(
            "audit_mcp",
            conn.execute(
                "INSERT INTO system_events (component, level, message, detail) VALUES ('mcp','info',?1,?2)",
                rusqlite::params![format!("mcp tool {}", tool), detail.chars().take(800).collect::<String>()],
            ),
        );
    }
}

/// R53.6: write text body (`content` when present; else `summary`/`snippet`),
/// avoiding redundant 500-char previews alongside verbatim chunk bytes.
fn push_compact_body(map: &mut serde_json::Map<String, Value>, src: &Value, is_citation: bool) {
    let raw_content = src.get("content").and_then(|v| v.as_str()).unwrap_or("");
    let truncated =
        raw_content.chars().count() > 4000 || src.get("content_truncated").and_then(|v| v.as_bool()).unwrap_or(false);
    let content: String = raw_content.chars().take(4000).collect();
    if !content.is_empty() {
        map.insert("content".to_string(), json!(content));
        if truncated {
            map.insert("content_truncated".to_string(), json!(true));
        }
        return;
    }
    let summary: String = src.get("summary").and_then(|v| v.as_str()).unwrap_or("").chars().take(500).collect();
    if !summary.is_empty() {
        map.insert("summary".to_string(), json!(summary));
    }
    if is_citation {
        let snippet: String = src.get("snippet").and_then(|v| v.as_str()).unwrap_or("").chars().take(500).collect();
        if !snippet.is_empty() && snippet != summary {
            map.insert("snippet".to_string(), json!(snippet));
        }
    }
}

/// R53.6: write provenance & non-default metadata, omitting null/empty/default
/// noise (`entity_id: null`, `conflicts_with: []`, `images: []`, `kind: document`).
fn push_compact_meta(map: &mut serde_json::Map<String, Value>, src: &Value) {
    for key in ["chunk_id", "entity_id", "section_id", "source_id", "item_id", "score"] {
        if let Some(v) = src.get(key).filter(|v| !v.is_null()) {
            map.insert(key.to_string(), v.clone());
        }
    }
    for (key, default_val) in [("kind", "document"), ("env", "live")] {
        let val = src.get(key).and_then(|v| v.as_str()).unwrap_or(default_val);
        if val != default_val {
            map.insert(key.to_string(), json!(val));
        }
    }
    let breadcrumb = src.get("breadcrumb").and_then(|v| v.as_str()).unwrap_or("");
    let path = src.get("path").and_then(|v| v.as_str()).unwrap_or("");
    map.insert("breadcrumb".to_string(), json!(breadcrumb));
    if !path.is_empty() && path != breadcrumb {
        map.insert("path".to_string(), json!(path));
    }
    for key in ["source_ref", "item_title", "doc_type"] {
        if let Some(s) = src.get(key).and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
            map.insert(key.to_string(), json!(s));
        }
    }
    let line_start = src.get("line_start").and_then(|v| v.as_i64()).unwrap_or(0);
    let line_end = src.get("line_end").and_then(|v| v.as_i64()).unwrap_or(0);
    if line_start > 0 || line_end > 0 {
        map.insert("line_start".to_string(), json!(line_start));
        map.insert("line_end".to_string(), json!(line_end));
    }
    for key in ["conflicts_with", "images"] {
        if let Some(arr) = src.get(key).and_then(|v| v.as_array()).filter(|a| !a.is_empty()) {
            map.insert(key.to_string(), Value::Array(arr.clone()));
        }
    }
}

fn push_compact_common(map: &mut serde_json::Map<String, Value>, src: &Value, is_citation: bool) {
    push_compact_meta(map, src);
    push_compact_body(map, src, is_citation);
}

/// MCP citation projection: caps bytes but says so ("unknown" backends
/// have no content key — empty string, never truncated). R36.3 passes the
/// parent-return shape through (`chunk_id`/`section_id`/`breadcrumb`).
fn citation_json(c: &Value) -> Value {
    let mut map = serde_json::Map::new();
    push_compact_common(&mut map, c, true);
    Value::Object(map)
}

/// MCP search-hit projection: context budget caps chunk bytes but says so
/// ("verbatim" must not silently lose the tail — content_truncated lets the
/// agent re-fetch the entity for the rest). R36.3 passes the parent-return
/// shape through (`section_id`/`breadcrumb`).
fn search_hit_json(h: &Value) -> Value {
    let mut map = serde_json::Map::new();
    push_compact_common(&mut map, h, false);
    Value::Object(map)
}

async fn tool_ask(
    ctx: &CallCtx,
    question: &str,
    project_id: Option<i64>,
    public_only: bool,
    include_content: bool,
) -> Result<Value, String> {
    if question.trim().is_empty() {
        return Err("question must be a non-empty string".to_string());
    }
    let mut payload = json!({"question": question.trim()});
    if let Some(pid) = project_id {
        payload["project_id"] = json!(pid);
    }
    if public_only {
        payload["public_only"] = json!(true);
    }
    if include_content {
        payload["include_content"] = json!(true);
    }
    let path = if public_only { "/qa/public" } else { "/qa" };
    let result = call_backend(ctx, "POST", path, Some(payload)).await?;
    audit_mcp(
        ctx,
        "ask",
        &format!(
            "q={} public_only={} hits={}",
            question.chars().take(80).collect::<String>(),
            public_only,
            result.get("citations").and_then(|v| v.as_array()).map(|a| a.len()).unwrap_or(0)
        ),
    );
    let answer = result.get("answer").and_then(|v| v.as_str()).unwrap_or("").chars().take(4000).collect::<String>();
    let refusal = result.get("refusal").and_then(|v| v.as_str()).map(|s| s.to_string());
    // B58: pass degradation flags through ("unknown" against an older backend).
    let mode = result.get("mode").and_then(|v| v.as_str()).unwrap_or("unknown").to_string();
    let retrieval = result.get("retrieval").and_then(|v| v.as_str()).unwrap_or("unknown").to_string();
    // R23.4: the server warns in plain language whenever no model composed
    // the text; older backends without the field get the local fallback —
    // either way a degraded ask never leaves here without a warning.
    let warning = result
        .get("warning")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .or_else(|| fallback_ask_warning(&mode));
    let citations: Vec<Value> = result
        .get("citations")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .map(|c| citation_json(&c))
        .collect();
    Ok(
        json!({"answer": answer, "citations": citations, "refusal": refusal, "mode": mode, "retrieval": retrieval, "warning": warning}),
    )
}

/// R23.4: MCP-side fallback when the server predates `AskResponse.warning`
/// (or omits it) — any non-composed mode warns in plain language, never
/// silent. Mirrors `answer::degraded_warning` for harness agents.
fn fallback_ask_warning(mode: &str) -> Option<String> {
    // R45.2: agent_compose is the agent-writes-it mode, not a degradation.
    if mode == "composed" || mode == "agent_compose" {
        return None;
    }
    if mode == "none" {
        return Some("No answer was composed — no relevant knowledge matched (or it was gated from the answer provider). Do not treat the text as an answer; prefer the `search` tool and compose from cited chunks with your own model.".to_string());
    }
    if mode == "context_only" {
        return Some("This is NOT a composed answer — no answer model ran on the server. Do not quote the text as an answer; use the citations, or prefer `search` + your own model.".to_string());
    }
    Some("Answer mode is unknown (older server?) — treat the text as uncomposed context, not an answer. Prefer `search` + your own model.".to_string())
}

/// R36.6: optional `/qa/search` filters, shared by the MCP tool and its
/// payload builder (one struct keeps both under clippy's arity lint).
struct SearchFilterArgs<'a> {
    env: Option<&'a str>,
    kind: Option<&'a str>,
    path_prefix: Option<&'a str>,
    symbol: Option<&'a str>,
}

/// R36.6: `/qa/search` body for MCP search — filters pass through
/// verbatim; the server normalizes (unknown kinds unfilter, like `env`).
/// R33.5: `mode` passes through the same way (unknown modes stay ranked).
fn build_search_payload(
    query: &str,
    k: usize,
    project_id: Option<i64>,
    public_only: bool,
    filters: &SearchFilterArgs,
    mode: Option<&str>,
) -> Value {
    // The agent composes from these bytes, so opt back into full content
    // (server default is compact citable hits; verbatim drill-down is get_entity).
    let mut payload = json!({"query": query.trim(), "k": k, "fields": "all"});
    if let Some(pid) = project_id {
        payload["project_id"] = json!(pid);
    }
    if public_only {
        payload["public_only"] = json!(true);
    }
    if let Some(m) = mode {
        payload["mode"] = json!(m);
    }
    if let Some(e) = filters.env {
        payload["env"] = json!(e);
    }
    if let Some(k) = filters.kind {
        payload["kind"] = json!(k);
    }
    if let Some(p) = filters.path_prefix {
        payload["path_prefix"] = json!(p);
    }
    if let Some(s) = filters.symbol {
        payload["symbol"] = json!(s);
    }
    payload
}

async fn tool_search(
    ctx: &CallCtx,
    query: &str,
    k: usize,
    project_id: Option<i64>,
    public_only: bool,
    filters: SearchFilterArgs<'_>,
    mode: Option<&str>,
) -> Result<Value, String> {
    if query.trim().is_empty() {
        return Err("query must be a non-empty string".to_string());
    }
    if !(1..=50).contains(&k) {
        return Err("k must be between 1 and 50".to_string());
    }
    let payload = build_search_payload(query, k, project_id, public_only, &filters, mode);
    let result = call_backend(ctx, "POST", "/qa/search", Some(payload)).await?;
    audit_mcp(
        ctx,
        "search",
        &format!(
            "q={} k={} public_only={} hits={}",
            query.chars().take(80).collect::<String>(),
            k,
            public_only,
            result.get("hits").and_then(|v| v.as_array()).map(|a| a.len()).unwrap_or(0)
        ),
    );
    let hits: Vec<Value> = result
        .get("hits")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .map(|h| search_hit_json(&h))
        .collect();
    let refusal = result.get("refusal").and_then(|v| v.as_str()).map(|s| s.to_string());
    let blocked = result.get("blocked").and_then(|v| v.as_u64()).unwrap_or(0);
    let retrieval = result.get("retrieval").and_then(|v| v.as_str()).unwrap_or("unknown").to_string();
    let mut out = serde_json::Map::new();
    out.insert("query".to_string(), json!(query));
    out.insert("hits".to_string(), json!(hits));
    if blocked > 0 {
        out.insert("blocked".to_string(), json!(blocked));
    }
    if let Some(r) = refusal {
        out.insert("refusal".to_string(), json!(r));
    }
    out.insert("retrieval".to_string(), json!(retrieval));
    Ok(Value::Object(out))
}

/// R46.10: one image through the REST agent form (`/media/:uid?format=json`)
/// — same gate and size cap as a direct REST caller.
async fn tool_get_asset(ctx: &CallCtx, asset_id: &str) -> Result<Value, String> {
    let id = asset_id.trim();
    if id.is_empty() || id.len() > 64 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("asset_id must be the hex asset_id from a search hit's images".to_string());
    }
    let v = call_backend(ctx, "GET", &format!("/media/{id}?format=json"), None).await?;
    audit_mcp(ctx, "get_asset", &format!("asset={id} size={}", v.get("size").and_then(|s| s.as_u64()).unwrap_or(0)));
    Ok(v)
}

/// MCP result content for `get_asset`: an image block the model can see,
/// plus the metadata as text. SVG is not an MCP image type — its markup
/// goes back as text (it is text). The base64 never repeats in the text.
fn asset_content(v: &Value) -> Value {
    let mime = v.get("mime").and_then(|m| m.as_str()).unwrap_or("");
    let data = v.get("data_base64").and_then(|d| d.as_str()).unwrap_or("");
    let mut meta = v.clone();
    if let Some(obj) = meta.as_object_mut() {
        obj.remove("data_base64");
    }
    let meta_text = json!({"type": "text", "text": serde_json::to_string_pretty(&meta).unwrap_or_default()});
    if mime == "image/svg+xml" {
        let markup = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, data)
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .unwrap_or_default();
        return json!([meta_text, {"type": "text", "text": markup}]);
    }
    json!([{"type": "image", "data": data, "mimeType": mime}, meta_text])
}

async fn tool_get_entity(ctx: &CallCtx, entity_id: i64) -> Result<Value, String> {
    // R35.5: entity reads are gated like every other byte surface — a
    // Sensitive item under an untrusted provider fails with gated_provider
    // (the 403 reaches the agent as a tool error). Sensitivity still rides
    // along as the parent item's effective Sensitive state.
    let v = call_backend(ctx, "GET", &format!("/entities/{}", entity_id), None).await.map_err(|e| {
        if e == "not found" {
            format!("entity {entity_id} not found")
        } else {
            e
        }
    })?;
    Ok(json!({
        "id": v.get("id"),
        "item_id": v.get("item_id"),
        "chunk_id": v.get("chunk_id"),
        "item_sensitive": v.get("item_sensitive"),
        "kind": v.get("kind").and_then(|x| x.as_str()).unwrap_or(""),
        "summary": v.get("summary").and_then(|x| x.as_str()).unwrap_or("").chars().take(1000).collect::<String>(),
        "reasoning": v.get("reasoning").and_then(|x| x.as_str()).unwrap_or("").chars().take(1000).collect::<String>(),
        "confidence": v.get("confidence"),
        "status": v.get("status").and_then(|x| x.as_str()).unwrap_or(""),
        "author": v.get("author").and_then(|x| x.as_str()).unwrap_or(""),
        "owner": v.get("owner").and_then(|x| x.as_str()).unwrap_or(""),
        "source_ref": v.get("source_ref").and_then(|x| x.as_str()).unwrap_or(""),
        "doc_type": v.get("doc_type").and_then(|x| x.as_str()).unwrap_or(""),
        "window_text": v.get("window_text").and_then(|x| x.as_str()).unwrap_or("").chars().take(4000).collect::<String>(),
        "dispute_count": v.get("dispute_count"),
        "created_at": v.get("created_at")
    }))
}

async fn tool_get_source(ctx: &CallCtx, source_id: i64) -> Result<Value, String> {
    call_backend(ctx, "GET", &format!("/sources/{}", source_id), None).await.map_err(|e| {
        if e == "not found" {
            format!("source {source_id} not found")
        } else {
            e
        }
    })
}

async fn tool_list_sources(ctx: &CallCtx) -> Result<Value, String> {
    let v = call_backend(ctx, "GET", "/sources", None).await?;
    let arr = v.as_array().cloned().unwrap_or_default();
    let sources: Vec<Value> = arr.into_iter().map(|s| json!({
        "id": s.get("id"),
        "name": s.get("name").and_then(|x| x.as_str()).unwrap_or(""),
        "connector": s.get("connector").and_then(|x| x.as_str()).unwrap_or(""),
        "enabled": s.get("enabled"),
        "last_synced_at": s.get("last_synced_at"),
        "last_error": s.get("last_error").and_then(|x| x.as_str()).unwrap_or("").chars().take(300).collect::<String>(),
        "error_count": s.get("error_count")
    })).collect();
    Ok(json!({"sources": sources}))
}

/// R41.7: a gated route's 503 carries step/of; `/health` adds the step's
/// wording, so ask it for the full line (best-effort).
async fn startup_message(base: &str, body: Value) -> String {
    let url = format!("{}/health", base.trim_end_matches('/'));
    let req = http_client().get(&url).timeout(std::time::Duration::from_millis(1500));
    let health = match req.send().await {
        Ok(r) => r.json::<Value>().await.ok(),
        Err(_) => None,
    };
    let health = health.filter(|h| matches!(h.get("status").and_then(Value::as_str), Some("starting" | "failed")));
    crate::startup::agent_message(health.as_ref().unwrap_or(&body))
}

/// R41.7: while the app upgrades its database, `memory_status` answers with
/// the step instead of failing.
async fn tool_memory_status(ctx: &CallCtx) -> Result<Value, String> {
    match call_backend(ctx, "GET", "/system/status", None).await {
        Err(msg) if msg.starts_with("AnchorCore is upgrading") || msg.starts_with("AnchorCore could not upgrade") => {
            let status = if msg.starts_with("AnchorCore is upgrading") { "starting" } else { "failed" };
            Ok(json!({"status": status, "message": msg}))
        }
        other => other,
    }
}

/// R45.9: percent-encode one query value (RFC 3986 unreserved pass through).
fn encode_query_value(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    for b in v.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// R45.9: MCP args → query string for `GET /decisions` / `GET /actions`.
/// Only the keys the REST endpoint understands are forwarded, so the MCP
/// tools can never diverge from the REST contract.
fn record_query_path(base: &str, args: &Value, keys: &[&str]) -> String {
    let mut parts = Vec::new();
    for key in keys {
        let Some(v) = args.get(*key) else { continue };
        let text = match v {
            Value::String(s) if !s.trim().is_empty() => s.trim().to_string(),
            Value::Number(n) => n.to_string(),
            Value::Bool(b) => b.to_string(),
            Value::Array(a) => a.iter().filter_map(|x| x.as_i64()).map(|x| x.to_string()).collect::<Vec<_>>().join(","),
            _ => continue,
        };
        if !text.is_empty() {
            parts.push(format!("{key}={}", encode_query_value(&text)));
        }
    }
    if parts.is_empty() {
        base.to_string()
    } else {
        format!("{base}?{}", parts.join("&"))
    }
}

const DECISION_KEYS: &[&str] = &["q", "status", "source_ids", "project_id", "public_only", "limit", "offset"];
const ACTION_KEYS: &[&str] =
    &["q", "owner", "state", "overdue", "source_ids", "project_id", "public_only", "limit", "offset"];

async fn tool_decisions(ctx: &CallCtx, args: &Value) -> Result<Value, String> {
    call_backend(ctx, "GET", &record_query_path("/decisions", args, DECISION_KEYS), None).await
}

async fn tool_actions(ctx: &CallCtx, args: &Value) -> Result<Value, String> {
    call_backend(ctx, "GET", &record_query_path("/actions", args, ACTION_KEYS), None).await
}

// --- R36.15: item + outline reads (REST first: each tool forwards only the
// REST query keys, so the ask-docs skill reaches the same data) ---

const LIST_ITEMS_KEYS: &[&str] = &["path_prefix", "source_id", "public_only", "limit", "offset"];
const GET_ITEM_KEYS: &[&str] = &["lines", "public_only"];
const OUTLINE_KEYS: &[&str] = &["depth", "public_only"];
const NODE_KEYS: &[&str] = &["include", "max_chars", "public_only"];

/// MCP cap on one `get_item` result: a whole large file would flood the
/// agent's context. Over it the content is cut and `content_truncated` +
/// `total_chars` say so — page with `lines` instead.
const GET_ITEM_MAX_CHARS: usize = 32_000;

fn positive_id(args: &Value, key: &str) -> Result<i64, String> {
    match args.get(key).and_then(|v| v.as_i64()) {
        Some(id) if id > 0 => Ok(id),
        _ => Err(format!("{key} must be a positive integer")),
    }
}

fn not_found_as(what: String) -> impl Fn(String) -> String {
    move |e| if e == "not found" { format!("{what} not found") } else { e }
}

async fn tool_list_items(ctx: &CallCtx, args: &Value) -> Result<Value, String> {
    call_backend(ctx, "GET", &record_query_path("/items", args, LIST_ITEMS_KEYS), None).await
}

/// Item read for MCP: `text` (the REST alias) is dropped so the bytes travel
/// once; long content is capped (see `GET_ITEM_MAX_CHARS`).
fn item_for_mcp(mut v: Value) -> Value {
    let content = v.get("content").and_then(|c| c.as_str()).unwrap_or("").to_string();
    let total = content.chars().count();
    if let Some(o) = v.as_object_mut() {
        o.remove("text");
        o.insert("total_chars".to_string(), json!(total));
        o.insert("content_truncated".to_string(), json!(total > GET_ITEM_MAX_CHARS));
        if total > GET_ITEM_MAX_CHARS {
            o.insert("content".to_string(), json!(content.chars().take(GET_ITEM_MAX_CHARS).collect::<String>()));
        }
    }
    v
}

async fn tool_get_item(ctx: &CallCtx, args: &Value) -> Result<Value, String> {
    let id = positive_id(args, "item_id")?;
    let path = record_query_path(&format!("/items/{id}"), args, GET_ITEM_KEYS);
    let v = call_backend(ctx, "GET", &path, None).await.map_err(not_found_as(format!("item {id}")))?;
    audit_mcp(
        ctx,
        "get_item",
        &format!("item={id} lines={}", args.get("lines").and_then(|l| l.as_str()).unwrap_or("-")),
    );
    Ok(item_for_mcp(v))
}

/// Owner call 2026-10-19: nodes fold into the outline tool — `node_id`
/// reads one node (`GET /nodes/:id`, with `include` links/text), otherwise
/// the item's tree (`GET /items/:id/outline`).
async fn tool_get_outline(ctx: &CallCtx, args: &Value) -> Result<Value, String> {
    if args.get("node_id").is_some() {
        let nid = positive_id(args, "node_id")?;
        let path = record_query_path(&format!("/nodes/{nid}"), args, NODE_KEYS);
        return call_backend(ctx, "GET", &path, None).await.map_err(not_found_as(format!("node {nid}")));
    }
    let id = positive_id(args, "item_id").map_err(|_| "item_id (or node_id) must be a positive integer".to_string())?;
    let path = record_query_path(&format!("/items/{id}/outline"), args, OUTLINE_KEYS);
    call_backend(ctx, "GET", &path, None).await.map_err(not_found_as(format!("item {id}")))
}

fn read_tool_defs() -> Vec<Value> {
    vec![
        json!({
            "name": "list_items",
            "description": "List indexed items (files/documents) — metadata only: id, source_id, title, path, sensitive_override, is_glossary, pdf_quality, plus total. Use to find a file by folder before reading it. A malformed path_prefix (wildcards, '..', './', '~', URLs) is an error naming the expected form, never an empty list. Same contract as REST GET /items.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path_prefix": {"type": "string", "description": "Relative item path prefix as listed (docs/, cfg/routing) or an absolute path under a folder source's root"},
                    "source_id": {"type": "integer"},
                    "public_only": {"type": "boolean", "description": "If true, only items of public sources"},
                    "limit": {"type": "integer", "default": 100, "minimum": 1, "maximum": 1000},
                    "offset": {"type": "integer", "default": 0}
                }
            }
        }),
        json!({
            "name": "get_item",
            "description": "Read one item's stored text (content) with metadata and its images (assets). lines='a-b' (1-based, inclusive), 'a' or 'a-' returns just that window plus lines {start, end, total}; an end past the last line clamps, an invalid range or a start past the end is an error. The whole file and windows are refused for Sensitive items under an untrusted provider (gated_provider error). Content over 32000 chars is cut (content_truncated, total_chars) — page with lines. Same contract as REST GET /items/{id}?lines=a-b.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "item_id": {"type": "integer", "description": "item_id from a search hit or list_items"},
                    "lines": {"type": "string", "description": "Line window: 'a-b', 'a' or 'a-'"},
                    "public_only": {"type": "boolean", "description": "If true, items of non-public sources read as not found"}
                },
                "required": ["item_id"]
            }
        }),
        json!({
            "name": "get_outline",
            "description": "Section structure before bytes. With item_id: the item's section tree (id, parent_id, level, title, path, chunk_count, total_chars, line_start/line_end) — REST GET /items/{id}/outline. With node_id (a section id from the outline or a hit's section_id): that node, plus include= any of parent, children, siblings, text — text is the section's ordered leaf text (own + descendants) with text_truncated, text_chars, capped by max_chars (default 32000); text is gated like search (gated_provider) — REST GET /nodes/{id}?include=...",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "item_id": {"type": "integer"},
                    "depth": {"type": "integer", "description": "Outline only: keep sections with level <= depth"},
                    "node_id": {"type": "integer", "description": "Read one node instead of the whole outline"},
                    "include": {"type": "string", "description": "Node only: comma list from parent,children,siblings,text"},
                    "max_chars": {"type": "integer", "description": "Node text cap (default 32000)"},
                    "public_only": {"type": "boolean"}
                }
            }
        }),
    ]
}

/// Everything `tools/list` advertises: the core set plus the R36.15 reads.
fn all_tool_defs() -> Value {
    let mut defs = tool_defs().as_array().cloned().unwrap_or_default();
    defs.extend(read_tool_defs());
    Value::Array(defs)
}

// --- MCP JSON-RPC handling ---

#[derive(Deserialize)]
struct Request {
    #[allow(dead_code)] // required on input (a request without it fails to parse), never read
    jsonrpc: String,
    id: Option<Value>,
    method: String,
    params: Option<Value>,
}

#[derive(Serialize)]
struct Response {
    jsonrpc: String,
    id: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<Value>,
}

fn tool_defs() -> Value {
    json!([
        {
            "name": "ask",
            "description": "Policy-gated answer from AnchorCore memory, with citations. In local LLM mode the server's configured answer model (the user's own — local Ollama or their OpenAI-compatible endpoint) writes it (mode=composed). In agent mode no server model runs: mode=agent_compose, the citations carry content, and you compose the answer from them yourself — by design, no warning. Use when the material may be Sensitive or you want the server to enforce Sensitive/provider policy before you see bytes. Otherwise prefer search so your own model composes from verbatim cited chunks. Any other mode (context_only, none) carries a plain-language warning — never quote warned text as an answer.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "question": {"type": "string", "description": "Question to answer"},
                    "project_id": {"type": "integer", "description": "Optional project id to scope retrieval"},
                    "public_only": {"type": "boolean", "description": "If true, only public sources are searched — share-safe"},
                    "include_content": {"type": "boolean", "description": "If true, citations carry full chunk bytes (capped at 4000 chars; content_truncated says so)"}
                },
                "required": ["question"]
            }
        },
        {
            "name": "search",
            "description": "Search the user's own or team's indexed documents, code, tickets and notes (their company memory). Use for any question about their material in their own words — what our docs or specs say, where X is documented, how our system handles X — even when they don't name AnchorCore; not for general knowledge. Default extraction: gated, cited chunks (with provenance, item title/path and scores) for a query. Prefer this — your model composes the answer from the returned bytes. Long chunks are capped at 4000 chars and set content_truncated=true. A \"refusal\" field carries \"gated_provider\" when sensitive content was withheld; \"blocked\" counts withheld hits.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": {"type": "string"},
                    "k": {"type": "integer", "default": 8, "minimum": 1, "maximum": 50},
                    "project_id": {"type": "integer"},
                    "public_only": {"type": "boolean", "description": "If true, only public sources are searched"},
                    "env": {"type": "string", "description": "Optional env class filter: 'live' or 'test' (path- or header-derived; test fixtures rank below live hits by default, not hidden)"},
                    "kind": {"type": "string", "description": "Optional chunk-kind filter: comma list from document,entity (unknown values unfilter)"},
                    "path_prefix": {"type": "string", "description": "Optional item-path prefix filter: relative (cfg/) or absolute (/data/corpus/cfg) via the owning folder source's root"},
                    "symbol": {"type": "string", "description": "Optional code-symbol filter: keeps hits whose section title/path names the symbol"},
                    "mode": {"type": "string", "description": "Optional retrieval mode: 'exact' matches the query as a literal case-sensitive substring in document order (unranked, score 1.0); omit for ranked hybrid"}
                },
                "required": ["query"]
            }
        },
        {
            "name": "get_asset",
            "description": "Fetch one image the memory stores (asset_id from a search hit's or citation's `images`) so you can look at it. Returns the image plus its metadata (mime, w, h, size). SVG comes back as markup text. Same provider gate as search (refusal gated_provider); images over 1.5 MB are refused with their size and raw url. REST equivalent: GET /media/{asset_id}?format=json.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "asset_id": {"type": "string", "description": "asset_id from a hit's images[]"}
                },
                "required": ["asset_id"]
            }
        },
        {
            "name": "get_entity",
            "description": "Fetch one entity with provenance (summary, confidence, status, window_text, source_ref, parent item's Sensitive state). Refused with a gated_provider error when its item is Sensitive and the provider is untrusted.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "entity_id": {"type": "integer"}
                },
                "required": ["entity_id"]
            }
        },
        {
            "name": "get_source",
            "description": "Fetch one source's details (connector, label, sync status, recent errors). Config and secrets are not returned.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "source_id": {"type": "integer"}
                },
                "required": ["source_id"]
            }
        },
        {
            "name": "list_sources",
            "description": "List all connected sources.",
            "inputSchema": {
                "type": "object",
                "properties": {}
            }
        },
        {
            "name": "memory_status",
            "description": "Memory health: version, model availability, pending embeddings.",
            "inputSchema": {
                "type": "object",
                "properties": {}
            }
        },
        {
            "name": "decisions",
            "description": "Use for 'what did we decide about X?' and 'is that still current?'. Decision log parsed from record structure (Decision: headings/fields, Status:, Owner:, ADR front matter). Each row has record_id, status (superseded when a newer record supersedes it), current, owner, supersedes/superseded_by and provenance (item_id, path, chunk_id). Same scope and provider gate as search: refusal=gated_provider + blocked when sensitive rows were withheld. Same contract as REST GET /decisions.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "q": {"type": "string", "description": "Substring filter over the decision summary"},
                    "status": {"type": "string", "description": "accepted | superseded | rejected | deferred | proposed, or 'current' (neither superseded nor rejected)"},
                    "source_ids": {"type": "string", "description": "Comma list of source ids"},
                    "project_id": {"type": "integer"},
                    "public_only": {"type": "boolean"},
                    "limit": {"type": "integer", "default": 100, "minimum": 1, "maximum": 500},
                    "offset": {"type": "integer", "default": 0}
                }
            }
        },
        {
            "name": "actions",
            "description": "Use for 'who owns X?' and 'what's open or overdue for <person>?'. Action tracker parsed from 'Action items' sections and checkbox bullets: task, owner, due, done, provenance (item_id, path, chunk_id). Defaults to open items; owner match is case-insensitive; overdue=true keeps open items with an ISO due date before today. Same scope and provider gate as search. Same contract as REST GET /actions.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "owner": {"type": "string", "description": "Owner name, case-insensitive"},
                    "state": {"type": "string", "description": "open (default) | done | all"},
                    "overdue": {"type": "boolean"},
                    "q": {"type": "string", "description": "Substring filter over the task"},
                    "source_ids": {"type": "string", "description": "Comma list of source ids"},
                    "project_id": {"type": "integer"},
                    "public_only": {"type": "boolean"},
                    "limit": {"type": "integer", "default": 100, "minimum": 1, "maximum": 500},
                    "offset": {"type": "integer", "default": 0}
                }
            }
        }
    ])
}

/// R47.3: sent on `initialize` so harnesses route questions phrased in the
/// user's own words here, not only ones that name the product. Keep in step
/// with the `ask-docs` skill's description (no MCP-only behaviour).
const SERVER_INSTRUCTIONS: &str = "AnchorCore is the user's local company memory: their own and their team's indexed documents, code, tickets and notes. \
Use these tools whenever the user asks about that material, in any words — they rarely say \"AnchorCore\". \
Decisions (\"what did we decide about X, is it still current?\") → decisions; owners and open or overdue work → actions; \
everything else → search, then get_item or get_outline to read the passage before you cite it. \
Cite path and lines or section for each claim; if nothing indexed matches, say so rather than answering from general knowledge.";

/// R51.15: force the API token's `project_id` / `public_only` scope onto MCP
/// tool arguments so a scoped token can never widen its scope.
fn apply_token_scope(args: &mut Value, user: Option<&crate::auth::AuthUser>) {
    let Some(u) = user.filter(|u| u.via_api_token) else {
        return;
    };
    let Some(obj) = args.as_object_mut() else {
        return;
    };
    if let Some(pid) = u.token_project_id {
        obj.insert("project_id".to_string(), json!(pid));
        obj.remove("source_ids");
    }
    if u.token_public_only {
        obj.insert("public_only".to_string(), json!(true));
    }
}

async fn dispatch_tool(ctx: &CallCtx, name: &str, args: &Value) -> Result<Value, String> {
    match name {
        "ask" => {
            let q = args.get("question").and_then(|v| v.as_str()).unwrap_or("");
            let pid = args.get("project_id").and_then(|v| v.as_i64());
            let pub_only = args.get("public_only").and_then(|v| v.as_bool()).unwrap_or(false);
            let want_content = args.get("include_content").and_then(|v| v.as_bool()).unwrap_or(false);
            tool_ask(ctx, q, pid, pub_only, want_content).await
        }
        "search" => {
            let q = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
            let k = args.get("k").and_then(|v| v.as_u64()).unwrap_or(8) as usize;
            let pid = args.get("project_id").and_then(|v| v.as_i64());
            let pub_only = args.get("public_only").and_then(|v| v.as_bool()).unwrap_or(false);
            let filters = SearchFilterArgs {
                env: args.get("env").and_then(|v| v.as_str()),
                kind: args.get("kind").and_then(|v| v.as_str()),
                path_prefix: args.get("path_prefix").and_then(|v| v.as_str()),
                symbol: args.get("symbol").and_then(|v| v.as_str()),
            };
            let mode = args.get("mode").and_then(|v| v.as_str());
            tool_search(ctx, q, k, pid, pub_only, filters, mode).await
        }
        "get_entity" => {
            let eid = args.get("entity_id").and_then(|v| v.as_i64()).unwrap_or(0);
            tool_get_entity(ctx, eid).await
        }
        "get_asset" => tool_get_asset(ctx, args.get("asset_id").and_then(|v| v.as_str()).unwrap_or("")).await,
        "get_source" => {
            let sid = args.get("source_id").and_then(|v| v.as_i64()).unwrap_or(0);
            tool_get_source(ctx, sid).await
        }
        "list_sources" => tool_list_sources(ctx).await,
        "memory_status" => tool_memory_status(ctx).await,
        "decisions" => tool_decisions(ctx, args).await,
        "actions" => tool_actions(ctx, args).await,
        "list_items" => tool_list_items(ctx, args).await,
        "get_item" => tool_get_item(ctx, args).await,
        "get_outline" => tool_get_outline(ctx, args).await,
        _ => Err(format!("unknown tool {name}")),
    }
}

async fn handle_request_with(ctx: &CallCtx, req: Request, user: Option<&crate::auth::AuthUser>) -> Option<Response> {
    let id = req.id.clone().unwrap_or(Value::Null);
    let is_notification = req.id.is_none();
    match req.method.as_str() {
        "initialize" => {
            let result = json!({
                "protocolVersion": "2024-11-05",
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "anchorcore", "version": env!("CARGO_PKG_VERSION")},
                "instructions": SERVER_INSTRUCTIONS
            });
            Some(Response { jsonrpc: "2.0".to_string(), id, result: Some(result), error: None })
        }
        "notifications/initialized" | "initialized" => None,
        "ping" => Some(Response { jsonrpc: "2.0".to_string(), id, result: Some(json!({})), error: None }),
        "tools/list" => {
            let result = json!({"tools": all_tool_defs()});
            Some(Response { jsonrpc: "2.0".to_string(), id, result: Some(result), error: None })
        }
        "tools/call" => {
            let params = req.params.unwrap_or(json!({}));
            let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let mut args = match params.get("arguments") {
                Some(v) if v.is_object() => v.clone(),
                _ => json!({}),
            };
            apply_token_scope(&mut args, user);
            let res = dispatch_tool(ctx, name, &args).await;
            match res {
                Ok(val) => {
                    let content = if name == "get_asset" {
                        asset_content(&val)
                    } else {
                        json!([{"type": "text", "text": serde_json::to_string_pretty(&val).unwrap_or_default()}])
                    };
                    let result = json!({"content": content, "isError": false});
                    Some(Response { jsonrpc: "2.0".to_string(), id, result: Some(result), error: None })
                }
                Err(e) => {
                    let result = json!({"content": [{"type": "text", "text": e}], "isError": true});
                    Some(Response { jsonrpc: "2.0".to_string(), id, result: Some(result), error: None })
                }
            }
        }
        _ => {
            if is_notification {
                None
            } else {
                Some(Response {
                    jsonrpc: "2.0".to_string(),
                    id,
                    result: None,
                    error: Some(json!({"code": -32601, "message": format!("Method not found: {}", req.method)})),
                })
            }
        }
    }
}

async fn handle_request(req: Request) -> Option<Response> {
    handle_request_with(&CallCtx::Stdio, req, None).await
}

/// B14.2 / R51.15: Streamable HTTP MCP endpoint (`POST /mcp`).
/// Accepts a JSON-RPC 2.0 request, returns JSON-RPC 2.0 response as
/// `application/json`, or `202 Accepted` for notifications with no `id`.
pub async fn http_handler(
    axum::extract::State(state): axum::extract::State<crate::health::AppState>,
    headers: axum::http::HeaderMap,
    user: Option<axum::Extension<crate::auth::AuthUser>>,
    body: axum::body::Bytes,
) -> axum::response::Response {
    use axum::http::StatusCode;
    use axum::response::IntoResponse;
    let req: Request = match serde_json::from_slice(&body) {
        Ok(r) => r,
        Err(e) => {
            let err = json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": format!("Parse error: {e}")}});
            return (StatusCode::BAD_REQUEST, axum::Json(err)).into_response();
        }
    };
    let auth_header = headers.get("authorization").and_then(|v| v.to_str().ok()).map(str::to_string);
    let ctx = CallCtx::LocalHttp { state, auth_header };
    match handle_request_with(&ctx, req, user.as_ref().map(|e| &e.0)).await {
        Some(resp) => (StatusCode::OK, axum::Json(resp)).into_response(),
        None => StatusCode::ACCEPTED.into_response(),
    }
}

pub async fn run() {
    let stdin = tokio::io::stdin();
    let mut reader = tokio::io::BufReader::new(stdin);
    let mut stdout = tokio::io::stdout();
    let mut line = String::new();
    loop {
        line.clear();
        let n = {
            use tokio::io::AsyncBufReadExt;
            match reader.read_line(&mut line).await {
                Ok(0) => break,
                Ok(n) => n,
                Err(_) => break,
            }
        };
        if n == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let req: Result<Request, _> = serde_json::from_str(trimmed);
        let req = match req {
            Ok(r) => r,
            Err(e) => {
                let err =
                    json!({"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":format!("Parse error: {e}")}});
                use tokio::io::AsyncWriteExt;
                let _ = stdout.write_all(format!("{}\n", err).as_bytes()).await;
                let _ = stdout.flush().await;
                continue;
            }
        };
        if let Some(resp) = handle_request(req).await {
            let out = serde_json::to_string(&resp).unwrap();
            use tokio::io::AsyncWriteExt;
            let _ = stdout.write_all(format!("{}\n", out).as_bytes()).await;
            let _ = stdout.flush().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_payload_passes_filters_through() {
        let full = SearchFilterArgs {
            env: Some("live"),
            kind: Some("document,entity"),
            path_prefix: Some("cfg/"),
            symbol: Some("fetch_user"),
        };
        let v = build_search_payload("  acme ledger ", 5, Some(3), true, &full, None);
        assert_eq!(v.get("query").and_then(|q| q.as_str()), Some("acme ledger"));
        assert_eq!(v.get("k").and_then(|k| k.as_u64()), Some(5));
        assert_eq!(v.get("fields").and_then(|f| f.as_str()), Some("all"));
        assert_eq!(v.get("project_id").and_then(|p| p.as_i64()), Some(3));
        assert_eq!(v.get("public_only").and_then(|p| p.as_bool()), Some(true));
        assert_eq!(v.get("env").and_then(|e| e.as_str()), Some("live"));
        assert_eq!(v.get("kind").and_then(|k| k.as_str()), Some("document,entity"));
        assert_eq!(v.get("path_prefix").and_then(|p| p.as_str()), Some("cfg/"));
        assert_eq!(v.get("symbol").and_then(|s| s.as_str()), Some("fetch_user"));
        // Absent filters stay absent — the server reads missing as unfiltered.
        let none = SearchFilterArgs { env: None, kind: None, path_prefix: None, symbol: None };
        let bare = build_search_payload("q", 8, None, false, &none, None);
        for key in ["project_id", "public_only", "env", "kind", "path_prefix", "symbol", "mode"] {
            assert!(bare.get(key).is_none(), "{key} must stay absent");
        }
    }

    #[test]
    fn search_payload_passes_mode_through() {
        // R33.5: exact mode rides the same payload (gating parity comes
        // from the shared server path — public_only still travels with it).
        let none = SearchFilterArgs { env: None, kind: None, path_prefix: None, symbol: None };
        let v = build_search_payload("connectTimeout", 8, None, true, &none, Some("exact"));
        assert_eq!(v.get("mode").and_then(|m| m.as_str()), Some("exact"));
        assert_eq!(v.get("public_only").and_then(|p| p.as_bool()), Some(true));
        assert_eq!(
            v.get("fields").and_then(|f| f.as_str()),
            Some("all"),
            "exact hits still carry bytes for the composing model"
        );
        let bare = build_search_payload("q", 8, None, false, &none, None);
        assert!(bare.get("mode").is_none(), "absent mode stays absent (ranked)");
    }

    #[test]
    fn mappers_pass_parent_shape_through() {
        // R36.3: the parent-return fields flow through both projections;
        // legacy backends without the keys project to null/"" (never panic).
        let h = json!({"chunk_id": 7, "section_id": 3, "breadcrumb": "A > B", "path": "A > B", "content": "bytes"});
        let out = search_hit_json(&h);
        assert_eq!(out.get("chunk_id").and_then(|v| v.as_i64()), Some(7));
        assert_eq!(out.get("section_id").and_then(|v| v.as_i64()), Some(3));
        assert_eq!(out.get("breadcrumb").and_then(|v| v.as_str()), Some("A > B"));
        let legacy = search_hit_json(&json!({"content": "bytes"}));
        assert!(legacy.get("section_id").is_none_or(|v| v.is_null()), "missing keys stay null");
        assert_eq!(legacy.get("breadcrumb").and_then(|v| v.as_str()), Some(""));
        let c = json!({"chunk_id": 7, "section_id": 3, "breadcrumb": "A > B", "content": "bytes"});
        let cout = citation_json(&c);
        assert_eq!(cout.get("chunk_id").and_then(|v| v.as_i64()), Some(7));
        assert_eq!(cout.get("section_id").and_then(|v| v.as_i64()), Some(3));
        assert_eq!(cout.get("breadcrumb").and_then(|v| v.as_str()), Some("A > B"));
        let clegacy = citation_json(&json!({}));
        assert!(clegacy.get("chunk_id").is_none_or(|v| v.is_null()));
        assert_eq!(clegacy.get("breadcrumb").and_then(|v| v.as_str()), Some(""));
    }

    #[test]
    fn fallback_ask_warning_only_composed_is_silent() {
        // R23.4: older backends without `warning` still warn locally —
        // composed stays quiet, every other mode (incl. unknown) warns.
        assert!(fallback_ask_warning("composed").is_none());
        // R45.2: agent mode is by design, never a degradation.
        assert!(fallback_ask_warning("agent_compose").is_none());
        let ctx = fallback_ask_warning("context_only").expect("context_only must warn");
        assert!(ctx.contains("NOT a composed answer"), "ctx: {ctx}");
        let none = fallback_ask_warning("none").expect("none must warn");
        assert!(none.contains("No answer was composed"), "none: {none}");
        let unknown = fallback_ask_warning("unknown").expect("unknown mode must warn");
        assert!(unknown.contains("unknown"), "unknown: {unknown}");
        for w in [ctx, none, unknown] {
            assert!(w.contains("search"), "fallback must point at search: {w}");
        }
    }

    #[test]
    fn ask_tool_description_states_warning_contract() {
        // R23.4: harness agents learn the contract from the tool itself.
        let defs = tool_defs();
        let ask = defs
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t.get("name").and_then(|n| n.as_str()) == Some("ask"))
            .expect("ask tool");
        let desc = ask.get("description").and_then(|d| d.as_str()).unwrap_or("");
        assert!(desc.contains("warning"), "ask description must name the warning: {desc}");
        assert!(desc.contains("server's configured answer model"), "ask description must name BYOM: {desc}");
        assert!(desc.contains("agent_compose"), "ask description must name agent mode: {desc}");
    }

    #[test]
    fn question_shaped_descriptions_and_instructions() {
        // R47.3: people ask in their own words; the routing hints must say so.
        let defs = tool_defs();
        let desc = |name: &str| {
            defs.as_array()
                .unwrap()
                .iter()
                .find(|t| t["name"] == name)
                .and_then(|t| t["description"].as_str())
                .unwrap_or("")
                .to_string()
        };
        assert!(desc("search").contains("in their own words"), "{}", desc("search"));
        assert!(desc("decisions").contains("what did we decide"), "{}", desc("decisions"));
        assert!(desc("actions").contains("who owns"), "{}", desc("actions"));
        for name in ["decisions", "actions", "search", "get_item"] {
            assert!(SERVER_INSTRUCTIONS.contains(name), "instructions route to {name}");
        }
    }

    #[tokio::test]
    async fn initialize_carries_instructions() {
        let req: Request =
            serde_json::from_value(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}})).unwrap();
        let resp = handle_request(req).await.expect("initialize answers");
        assert_eq!(resp.result.unwrap()["instructions"], SERVER_INSTRUCTIONS);
    }

    #[test]
    fn ask_timeout_secs_default_and_clamp() {
        let _guard = crate::retrieval::ENV_LOCK.lock().unwrap();
        let saved = std::env::var("ANCHOR_MCP_ASK_TIMEOUT").ok();
        std::env::remove_var("ANCHOR_MCP_ASK_TIMEOUT");
        assert_eq!(ask_timeout_secs(), 180);
        for (raw, want) in [("30", 30), ("1.9", 1), ("0.5", 180), ("99999", 3600)] {
            std::env::set_var("ANCHOR_MCP_ASK_TIMEOUT", raw);
            assert_eq!(ask_timeout_secs(), want, "{raw}");
        }
        for raw in ["0", "-5", "soon", "NaN", "inf"] {
            std::env::set_var("ANCHOR_MCP_ASK_TIMEOUT", raw);
            assert_eq!(ask_timeout_secs(), 180, "{raw}");
        }
        if let Some(v) = saved {
            std::env::set_var("ANCHOR_MCP_ASK_TIMEOUT", v);
        } else {
            std::env::remove_var("ANCHOR_MCP_ASK_TIMEOUT");
        }
    }

    /// Guard that stops the mock server when the test ends (including on
    /// assertion failure) — an accept loop never returns on its own, and a
    /// live `spawn_blocking` server wedges `#[tokio::test]` runtime shutdown
    /// forever (the tests passed; only teardown hung).
    struct MockGuard {
        base: String,
        task: tokio::task::JoinHandle<()>,
    }
    impl Drop for MockGuard {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    /// Raw-socket mock backend: `/csrf` answers fast with a token, `/qa`
    /// answers fast or slow per `slow_qa`.
    async fn spawn_ask_mock(slow_qa: bool) -> MockGuard {
        spawn_ask_mock_with(slow_qa, "{\"answer\":\"ok\"}").await
    }

    /// Same mock, with a caller-chosen `/qa` JSON body.
    async fn spawn_ask_mock_with(slow_qa: bool, qa_body: &'static str) -> MockGuard {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind mock");
        let addr = listener.local_addr().expect("mock addr");
        let task = tokio::spawn(async move {
            loop {
                let (mut s, _) = match listener.accept().await {
                    Ok(x) => x,
                    Err(_) => break,
                };
                let mut buf = [0u8; 4096];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]).into_owned();
                if slow_qa && head.contains("POST /qa ") {
                    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                }
                let body = if head.contains("/csrf") { "{\"csrf_token\":\"t\"}" } else { qa_body };
                let _ = s
                    .write_all(
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        )
                        .as_bytes(),
                    )
                    .await;
            }
        });
        MockGuard { base: format!("http://{}", addr), task }
    }

    #[tokio::test]
    async fn qa_path_uses_ask_timeout_override() {
        let _guard = crate::retrieval::ENV_LOCK.lock().unwrap();
        let mock = spawn_ask_mock(true).await;
        let base = mock.base.clone();
        let saved_url = std::env::var("ANCHOR_BACKEND_URL").ok();
        let saved_to = std::env::var("ANCHOR_MCP_ASK_TIMEOUT").ok();
        std::env::set_var("ANCHOR_BACKEND_URL", &base);
        std::env::set_var("ANCHOR_MCP_ASK_TIMEOUT", "1");
        let err = http_call("POST", "/qa", Some(serde_json::json!({"q": "x"})))
            .await
            .expect_err("slow /qa must hit the 1 s override");
        assert!(err.contains("backend unreachable"), "{err}");
        if let Some(v) = saved_url {
            std::env::set_var("ANCHOR_BACKEND_URL", v);
        } else {
            std::env::remove_var("ANCHOR_BACKEND_URL");
        }
        if let Some(v) = saved_to {
            std::env::set_var("ANCHOR_MCP_ASK_TIMEOUT", v);
        } else {
            std::env::remove_var("ANCHOR_MCP_ASK_TIMEOUT");
        }
    }

    #[tokio::test]
    async fn tool_ask_passes_agent_compose_through_without_warning() {
        // R45.2: agent mode is by design — the MCP projection must not
        // invent a degradation warning, and citations keep their content.
        let _guard = crate::retrieval::ENV_LOCK.lock().unwrap();
        let body = r#"{"answer":"Compose the answer yourself","mode":"agent_compose","retrieval":"hybrid","warning":null,"refusal":null,"citations":[{"chunk_id":7,"kind":"document","content":"the passage","source_ref":"f.md"}]}"#;
        let mock = spawn_ask_mock_with(false, body).await;
        let saved_url = std::env::var("ANCHOR_BACKEND_URL").ok();
        std::env::set_var("ANCHOR_BACKEND_URL", &mock.base);
        let v = tool_ask(&CallCtx::Stdio, "q", None, false, false).await;
        if let Some(u) = saved_url {
            std::env::set_var("ANCHOR_BACKEND_URL", u);
        } else {
            std::env::remove_var("ANCHOR_BACKEND_URL");
        }
        let v = v.expect("ask ok");
        assert_eq!(v.get("mode").and_then(|m| m.as_str()), Some("agent_compose"));
        assert!(v.get("warning").is_none_or(|w| w.is_null()), "no warning in agent mode: {v}");
        let c = &v["citations"][0];
        assert_eq!(c.get("content").and_then(|x| x.as_str()), Some("the passage"));
    }

    #[tokio::test]
    async fn qa_path_fast_backend_ok() {
        let _guard = crate::retrieval::ENV_LOCK.lock().unwrap();
        let mock = spawn_ask_mock(false).await;
        let base = mock.base.clone();
        let saved_url = std::env::var("ANCHOR_BACKEND_URL").ok();
        let saved_to = std::env::var("ANCHOR_MCP_ASK_TIMEOUT").ok();
        std::env::set_var("ANCHOR_BACKEND_URL", &base);
        std::env::set_var("ANCHOR_MCP_ASK_TIMEOUT", "30");
        let v = http_call("POST", "/qa", Some(serde_json::json!({"q": "x"}))).await.expect("fast /qa must succeed");
        assert_eq!(v.get("answer").and_then(|a| a.as_str()), Some("ok"));
        if let Some(v) = saved_url {
            std::env::set_var("ANCHOR_BACKEND_URL", v);
        } else {
            std::env::remove_var("ANCHOR_BACKEND_URL");
        }
        if let Some(v) = saved_to {
            std::env::set_var("ANCHOR_MCP_ASK_TIMEOUT", v);
        } else {
            std::env::remove_var("ANCHOR_MCP_ASK_TIMEOUT");
        }
    }

    #[test]
    fn search_tool_schema_advertises_filters() {
        let defs = tool_defs();
        let search = defs
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t.get("name").and_then(|n| n.as_str()) == Some("search"))
            .expect("search tool");
        let props = search.pointer("/inputSchema/properties").and_then(|p| p.as_object()).expect("properties");
        for key in ["query", "k", "project_id", "public_only", "env", "kind", "path_prefix", "symbol", "mode"] {
            assert!(props.contains_key(key), "schema must advertise {key}");
        }
    }

    #[test]
    fn record_query_path_forwards_known_keys_encoded() {
        let args = serde_json::json!({"owner": "Mary Ann", "state": "open", "overdue": true, "project_id": 3, "bogus": "x", "q": ""});
        assert_eq!(
            record_query_path("/actions", &args, ACTION_KEYS),
            "/actions?owner=Mary%20Ann&state=open&overdue=true&project_id=3"
        );
        assert_eq!(record_query_path("/decisions", &serde_json::json!({}), DECISION_KEYS), "/decisions");
        assert_eq!(encode_query_value("a&b=c/é"), "a%26b%3Dc%2F%C3%A9");
    }

    #[test]
    fn record_tools_schema_matches_rest_keys() {
        // No feature MCP-only: every advertised arg is a REST query key.
        let defs = tool_defs();
        for (name, keys) in [("decisions", DECISION_KEYS), ("actions", ACTION_KEYS)] {
            let tool = defs
                .as_array()
                .unwrap()
                .iter()
                .find(|t| t.get("name").and_then(|n| n.as_str()) == Some(name))
                .expect("tool");
            let props = tool.pointer("/inputSchema/properties").and_then(|p| p.as_object()).expect("properties");
            for key in props.keys() {
                assert!(keys.contains(&key.as_str()), "{name}.{key} is not a REST key");
            }
        }
    }

    /// Mock backend that answers every GET with the request target it saw.
    async fn spawn_path_echo_mock() -> MockGuard {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind mock");
        let addr = listener.local_addr().expect("mock addr");
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = listener.accept().await else { break };
                let mut buf = [0u8; 4096];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]).into_owned();
                let target = head.split_whitespace().nth(1).unwrap_or("").to_string();
                let body = serde_json::json!({"path": target, "actions": [{"task": "draft spec", "owner": "Alex"}]})
                    .to_string();
                let _ = s
                    .write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).as_bytes())
                    .await;
            }
        });
        MockGuard { base: format!("http://{}", addr), task }
    }

    #[tokio::test]
    async fn mcp_actions_tool_lists_open_actions_by_owner_over_rest() {
        let _guard = crate::retrieval::ENV_LOCK.lock().unwrap();
        let mock = spawn_path_echo_mock().await;
        let saved_url = std::env::var("ANCHOR_BACKEND_URL").ok();
        std::env::set_var("ANCHOR_BACKEND_URL", &mock.base);
        let v = tool_actions(&CallCtx::Stdio, &serde_json::json!({"owner": "Alex", "state": "open"})).await;
        if let Some(u) = saved_url {
            std::env::set_var("ANCHOR_BACKEND_URL", u);
        } else {
            std::env::remove_var("ANCHOR_BACKEND_URL");
        }
        let v = v.expect("actions ok");
        assert_eq!(v["path"], "/actions?owner=Alex&state=open", "MCP must call the REST endpoint");
        assert_eq!(v["actions"][0]["task"], "draft spec");
    }

    /// Mock backend answering every request with one fixed status + JSON body
    /// (and echoing nothing) — enough for a single REST round trip.
    async fn spawn_fixed_mock(status: &'static str, body: String) -> MockGuard {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind mock");
        let addr = listener.local_addr().expect("mock addr");
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = listener.accept().await else { break };
                let mut buf = [0u8; 4096];
                let _ = s.read(&mut buf).await;
                let _ = s
                    .write_all(format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).as_bytes())
                    .await;
            }
        });
        MockGuard { base: format!("http://{}", addr), task }
    }

    async fn get_asset_against(status: &'static str, body: Value, id: &str) -> Result<Value, String> {
        let mock = spawn_fixed_mock(status, body.to_string()).await;
        let saved_url = std::env::var("ANCHOR_BACKEND_URL").ok();
        std::env::set_var("ANCHOR_BACKEND_URL", &mock.base);
        let v = tool_get_asset(&CallCtx::Stdio, id).await;
        match saved_url {
            Some(u) => std::env::set_var("ANCHOR_BACKEND_URL", u),
            None => std::env::remove_var("ANCHOR_BACKEND_URL"),
        }
        v
    }

    #[tokio::test]
    async fn get_asset_returns_an_image_block_and_forwards_the_gate() {
        // R46.10: MCP rides the REST agent form, so its gate and cap are the
        // server's — a 403 gated_provider reaches the agent as a tool error.
        let _guard = crate::retrieval::ENV_LOCK.lock().unwrap();
        let ok = json!({"asset_id": "ab12", "mime": "image/png", "w": 1, "h": 1, "size": 3, "url": "/media/ab12", "data_base64": "AAAA"});
        let v = get_asset_against("200 OK", ok, "ab12").await.expect("asset ok");
        let content = asset_content(&v);
        assert_eq!(content[0], json!({"type": "image", "data": "AAAA", "mimeType": "image/png"}));
        assert!(!content[1]["text"].as_str().unwrap().contains("AAAA"), "base64 must not repeat as text");

        let gated = json!({"detail": "Asset withheld from an untrusted answer provider", "refusal": "gated_provider"});
        let err = get_asset_against("403 Forbidden", gated, "ab12").await.unwrap_err();
        assert!(err.contains("gated_provider"), "{err}");
        let err = get_asset_against("200 OK", json!({}), "../etc").await.unwrap_err();
        assert!(err.contains("asset_id"), "{err}");
    }

    #[test]
    fn svg_assets_come_back_as_markup_text() {
        let svg = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, "<svg><text>Hi</text></svg>");
        let content = asset_content(&json!({"mime": "image/svg+xml", "data_base64": svg}));
        assert!(content.as_array().unwrap().iter().all(|c| c["type"] == "text"));
        assert_eq!(content[1]["text"], "<svg><text>Hi</text></svg>");
    }

    #[test]
    fn hits_and_citations_pass_images_through_and_schema_has_get_asset() {
        let img = json!([{"asset_id": "ab12", "alt": "Map", "url": "/media/ab12"}]);
        assert_eq!(search_hit_json(&json!({"chunk_id": 1, "images": img}))["images"], img);
        assert!(
            search_hit_json(&json!({"chunk_id": 1})).get("images").is_none(),
            "empty images omitted for compact MCP payloads (R53.6)"
        );
        assert_eq!(citation_json(&json!({"chunk_id": 1, "images": img}))["images"], img);
        let defs = tool_defs();
        let tool = defs.as_array().unwrap().iter().find(|t| t["name"] == "get_asset").expect("get_asset tool");
        assert_eq!(tool.pointer("/inputSchema/required/0"), Some(&json!("asset_id")));
    }

    #[test]
    fn r53_6_compact_search_and_citation_omits_duplicates_and_noise() {
        let raw = json!({
            "chunk_id": 42,
            "entity_id": null,
            "section_id": 7,
            "kind": "document",
            "env": "live",
            "summary": "Duplicate 500-char preview of content",
            "snippet": "Duplicate snippet of content",
            "content": "Full verbatim section bytes.",
            "content_truncated": false,
            "path": "Runbook > Steps",
            "breadcrumb": "Runbook > Steps",
            "source_ref": "docs/runbook.md",
            "item_id": 9,
            "item_title": "runbook.md",
            "line_start": 10,
            "line_end": 22,
            "score": 0.032,
            "conflicts_with": [],
            "images": []
        });
        let hit = search_hit_json(&raw);
        assert_eq!(hit["content"], "Full verbatim section bytes.");
        assert!(hit.get("summary").is_none(), "summary must be omitted when content is present");
        assert!(hit.get("path").is_none(), "path omitted when identical to breadcrumb");
        assert!(hit.get("entity_id").is_none());
        assert!(hit.get("kind").is_none(), "default kind=document omitted");
        assert!(hit.get("env").is_none(), "default env=live omitted");
        assert!(hit.get("conflicts_with").is_none());
        assert!(hit.get("content_truncated").is_none());
        assert!(hit.get("images").is_none());
        assert_eq!(hit["line_start"], 10);
        assert_eq!(hit["breadcrumb"], "Runbook > Steps");

        // When content is absent (compact ask citation), summary is preserved.
        let compact_cit = citation_json(&json!({
            "chunk_id": 42,
            "summary": "Short summary",
            "snippet": "Short summary",
            "env": "test",
            "conflicts_with": [5]
        }));
        assert_eq!(compact_cit["summary"], "Short summary");
        assert!(compact_cit.get("snippet").is_none(), "identical snippet omitted");
        assert_eq!(compact_cit["env"], "test");
        assert_eq!(compact_cit["conflicts_with"], json!([5]));
    }

    fn runtime_for(base: &str) -> crate::runtime::RuntimeInfo {
        let port = base.rsplit(':').next().unwrap().parse().unwrap();
        crate::runtime::RuntimeInfo::current("127.0.0.1", port)
    }

    /// R20.4: env > live runtime.json > default.
    #[tokio::test]
    async fn backend_resolution_precedence_env_file_default() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(resolve_backend(None, dir.path()).await, DEFAULT_URL, "no file → default");
        let mock = spawn_fixed_mock("200 OK", "{\"status\":\"ok\"}".to_string()).await;
        crate::runtime::write(dir.path(), &runtime_for(&mock.base)).unwrap();
        assert_eq!(resolve_backend(None, dir.path()).await, mock.base, "live file wins over default");
        let env = Some("http://127.0.0.1:9999".to_string());
        assert_eq!(resolve_backend(env, dir.path()).await, "http://127.0.0.1:9999", "env wins over file");
        assert_eq!(resolve_backend(Some(String::new()), dir.path()).await, mock.base, "empty env is unset");
    }

    /// R20.4: a file left by a crashed app (nothing listening, or something
    /// that is not AnchorCore) falls back to the default port.
    #[tokio::test]
    async fn stale_runtime_file_falls_back_to_default() {
        let dir = tempfile::tempdir().unwrap();
        let dead = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        let mut info = crate::runtime::RuntimeInfo::current("127.0.0.1", dead);
        info.pid = u32::MAX - 1;
        crate::runtime::write(dir.path(), &info).unwrap();
        assert_eq!(resolve_backend(None, dir.path()).await, DEFAULT_URL);
        let not_us = spawn_fixed_mock("200 OK", "{\"hello\":1}".to_string()).await;
        crate::runtime::write(dir.path(), &runtime_for(&not_us.base)).unwrap();
        assert_eq!(resolve_backend(None, dir.path()).await, DEFAULT_URL, "no health status → stale");
    }

    #[test]
    fn unreachable_message_says_how_to_start_and_hides_url_path() {
        let msg = unreachable_message("http://127.0.0.1:8123/x?token=secret", "connection refused");
        assert!(msg.contains("backend unreachable at http://127.0.0.1:8123 "), "{msg}");
        assert!(msg.contains("anchorcore --port"), "{msg}");
        assert!(msg.contains("runtime.json"), "{msg}");
        assert!(msg.contains("ANCHOR_BACKEND_URL"), "{msg}");
        assert!(!msg.contains("secret"), "{msg}");
    }

    // --- R36.15: read tools ride the REST endpoints ---

    async fn with_backend(base: &str, tool: &str, args: Value) -> Result<Value, String> {
        let saved_url = std::env::var("ANCHOR_BACKEND_URL").ok();
        std::env::set_var("ANCHOR_BACKEND_URL", base);
        let v = match tool {
            "tool_list_items" => tool_list_items(&CallCtx::Stdio, &args).await,
            "tool_get_item" => tool_get_item(&CallCtx::Stdio, &args).await,
            _ => tool_get_outline(&CallCtx::Stdio, &args).await,
        };
        match saved_url {
            Some(u) => std::env::set_var("ANCHOR_BACKEND_URL", u),
            None => std::env::remove_var("ANCHOR_BACKEND_URL"),
        }
        v
    }

    #[tokio::test]
    async fn read_tools_call_the_rest_paths_with_only_rest_keys() {
        let _guard = crate::retrieval::ENV_LOCK.lock().unwrap();
        let mock = spawn_path_echo_mock().await;
        let base = mock.base.clone();
        let path = |v: Result<Value, String>| v.expect("tool ok")["path"].as_str().unwrap_or_default().to_string();
        let v = with_backend(&base, "tool_list_items", json!({"path_prefix": "cfg/", "public_only": true, "bogus": 1}))
            .await;
        assert_eq!(path(v), "/items?path_prefix=cfg%2F&public_only=true");
        let v = with_backend(&base, "tool_get_item", json!({"item_id": 7, "lines": "3-9"})).await;
        assert_eq!(path(v), "/items/7?lines=3-9");
        let v = with_backend(&base, "tool_get_outline", json!({"item_id": 7, "depth": 1, "include": "text"})).await;
        assert_eq!(path(v), "/items/7/outline?depth=1", "outline forwards outline keys only");
        let v = with_backend(
            &base,
            "tool_get_outline",
            json!({"item_id": 7, "node_id": 12, "include": "text,parent", "max_chars": 500}),
        )
        .await;
        assert_eq!(
            path(v),
            "/nodes/12?include=text%2Cparent&max_chars=500",
            "node_id folds nodes into the outline tool"
        );
        let err = with_backend(&base, "tool_get_item", json!({"item_id": 0})).await.unwrap_err();
        assert!(err.contains("item_id"), "{err}");
        let err = with_backend(&base, "tool_get_outline", json!({})).await.unwrap_err();
        assert!(err.contains("node_id"), "{err}");
    }

    #[tokio::test]
    async fn get_item_forwards_rest_errors_and_404s() {
        let _guard = crate::retrieval::ENV_LOCK.lock().unwrap();
        let bad = spawn_fixed_mock(
            "400 Bad Request",
            json!({"detail": "lines must be \"a-b\" (1-based, inclusive, a <= b)"}).to_string(),
        )
        .await;
        let err =
            with_backend(&bad.base.clone(), "tool_get_item", json!({"item_id": 3, "lines": "9-2"})).await.unwrap_err();
        assert!(err.contains("400") && err.contains("a-b"), "{err}");
        let gated =
            spawn_fixed_mock("403 Forbidden", json!({"detail": "withheld", "refusal": "gated_provider"}).to_string())
                .await;
        let err =
            with_backend(&gated.base.clone(), "tool_get_item", json!({"item_id": 3, "lines": "1"})).await.unwrap_err();
        assert!(err.contains("gated_provider"), "{err}");
        let missing = spawn_fixed_mock("404 Not Found", json!({"detail": "Item not found"}).to_string()).await;
        let err = with_backend(&missing.base.clone(), "tool_get_item", json!({"item_id": 3})).await.unwrap_err();
        assert_eq!(err, "item 3 not found");
    }

    #[test]
    fn item_for_mcp_drops_the_alias_and_caps_content() {
        let small = item_for_mcp(json!({"id": 1, "text": "abc", "content": "abc"}));
        assert!(small.get("text").is_none());
        assert_eq!(
            (small["content"].as_str(), small["content_truncated"].as_bool(), small["total_chars"].as_u64()),
            (Some("abc"), Some(false), Some(3))
        );
        let big = "x".repeat(GET_ITEM_MAX_CHARS + 5);
        let v = item_for_mcp(json!({"text": big.clone(), "content": big}));
        assert_eq!(v["content"].as_str().map(|c| c.len()), Some(GET_ITEM_MAX_CHARS));
        assert_eq!(
            (v["content_truncated"].as_bool(), v["total_chars"].as_u64()),
            (Some(true), Some((GET_ITEM_MAX_CHARS + 5) as u64))
        );
    }

    #[test]
    fn tools_list_advertises_the_read_tools_after_the_core_set() {
        let defs = all_tool_defs();
        let names: Vec<&str> = defs.as_array().unwrap().iter().filter_map(|d| d["name"].as_str()).collect();
        assert_eq!(names.len(), 12, "{names:?}");
        for t in [
            "ask",
            "search",
            "get_entity",
            "get_source",
            "list_sources",
            "memory_status",
            "list_items",
            "get_item",
            "get_outline",
        ] {
            assert!(names.contains(&t), "{t} missing: {names:?}");
        }
        let get_item = defs.as_array().unwrap().iter().find(|d| d["name"] == "get_item").unwrap();
        assert_eq!(get_item["inputSchema"]["required"], json!(["item_id"]));
        let outline = defs.as_array().unwrap().iter().find(|d| d["name"] == "get_outline").unwrap();
        for key in ["item_id", "node_id", "include", "max_chars", "depth", "public_only"] {
            assert!(outline["inputSchema"]["properties"].get(key).is_some(), "{key}");
        }
    }

    /// R41.7: mid-upgrade the app answers 503 `starting` — agents get "try
    /// again shortly" with the step, and `memory_status` reports it as a status.
    #[tokio::test]
    async fn upgrading_backend_reads_as_a_retry_message_not_a_connection_error() {
        let _guard = crate::retrieval::ENV_LOCK.lock().unwrap();
        let body = json!({"status": "starting", "phase": "migrations", "step": 2, "of": 4, "detail": "Migration 29: rewriting the search index"});
        let mock = spawn_fixed_mock("503 Service Unavailable", body.to_string()).await;
        let saved_url = std::env::var("ANCHOR_BACKEND_URL").ok();
        std::env::set_var("ANCHOR_BACKEND_URL", &mock.base);
        let status = tool_memory_status(&CallCtx::Stdio).await;
        let sources = tool_list_sources(&CallCtx::Stdio).await;
        match saved_url {
            Some(u) => std::env::set_var("ANCHOR_BACKEND_URL", u),
            None => std::env::remove_var("ANCHOR_BACKEND_URL"),
        }
        let status = status.expect("memory_status answers while upgrading");
        assert_eq!(status["status"], "starting");
        let msg = status["message"].as_str().unwrap();
        assert!(msg.contains("AnchorCore is upgrading its database (step 2 of 4: Migration 29"), "{msg}");
        assert!(msg.contains("try again shortly"), "{msg}");
        let err = sources.expect_err("other tools return the message as the tool error");
        assert!(err.starts_with("AnchorCore is upgrading its database (step 2 of 4"), "{err}");
        assert!(!err.contains("unreachable"), "{err}");
    }

    #[tokio::test]
    async fn multibyte_backend_error_truncates_on_utf8_boundary() {
        let _guard = crate::retrieval::ENV_LOCK.lock().unwrap();
        let saved_url = std::env::var("ANCHOR_BACKEND_URL").ok();

        // 4-byte emoji straddling byte 500 (498..502).
        let body4 = format!("{}🚀é中{}", "a".repeat(498), "z".repeat(100));
        let mock4 = spawn_fixed_mock("500 Internal Server Error", body4).await;
        std::env::set_var("ANCHOR_BACKEND_URL", &mock4.base);
        let err4 = http_call("GET", "/system/status", None).await.unwrap_err();

        // 2-byte char straddling byte 500 (499..501).
        let body2 = format!("{}é中🚀", "a".repeat(499));
        let mock2 = spawn_fixed_mock("500 Internal Server Error", body2).await;
        std::env::set_var("ANCHOR_BACKEND_URL", &mock2.base);
        let err2 = http_call("GET", "/system/status", None).await.unwrap_err();

        match saved_url {
            Some(u) => std::env::set_var("ANCHOR_BACKEND_URL", u),
            None => std::env::remove_var("ANCHOR_BACKEND_URL"),
        }

        assert!(err4.contains("500"), "{err4}");
        assert!(err4.ends_with(&"a".repeat(498)), "{err4}");
        assert!(!err4.contains('🚀') && !err4.contains("zzzz"), "{err4}");

        assert!(err2.contains("500"), "{err2}");
        assert!(err2.ends_with(&"a".repeat(499)), "{err2}");
        assert!(!err2.contains('é'), "{err2}");
    }
}
