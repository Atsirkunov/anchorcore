use crate::secrets::SecretStore;
use rusqlite::Connection;
use std::collections::HashMap;
use std::sync::{OnceLock, RwLock};

/// R52.4 / R50.23: per-connector scheduled polling defaults `(connector, setting_key, default_minutes)`.
/// `0` disables automatic background polling for that connector; max is 7 days (10,080 minutes).
pub const MAX_POLL_MINUTES: i64 = 10_080;
pub const POLL_SETTING_KEYS: &[(&str, &str, i64)] = &[
    ("folder", "folder_scan_minutes", 60),
    ("jira", "jira_poll_minutes", 15),
    ("linear", "linear_poll_minutes", 15),
    ("gdrive", "gdrive_poll_minutes", 30),
    ("miro", "miro_poll_minutes", 60),
    ("rest", "rest_poll_minutes", 60),
    ("github", "github_poll_minutes", 15),
    ("notion", "notion_poll_minutes", 30),
    ("confluence", "confluence_poll_minutes", 30),
    ("slack", "slack_poll_minutes", 15),
];

pub fn is_poll_setting_key(key: &str) -> bool {
    POLL_SETTING_KEYS.iter().any(|(_, k, _)| *k == key)
}

pub fn validate_poll_minutes_str(raw: &str, label: &str) -> Result<Option<i64>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    match trimmed.parse::<i64>() {
        Ok(n) if (0..=MAX_POLL_MINUTES).contains(&n) => Ok(Some(n)),
        _ => Err(format!("{label} must be an integer between 0 and {MAX_POLL_MINUTES} (0 disables polling)")),
    }
}

pub const SETTING_KEYS: &[&str] = &[
    "ollama_base_url",
    "embed_model",
    "embed_timeout",
    "embed_base_url",
    "answer_model",
    "answer_base_url",
    "answer_timeout",
    "answer_reasoning_effort",
    "tag_reuse_threshold",
    "update_check_enabled",
    "extract_entities",
    "llm_mode",
    "acronym_expansion",
    "asset_max_bytes",
    "embed_provider",
    "folder_scan_minutes",
    "jira_poll_minutes",
    "linear_poll_minutes",
    "gdrive_poll_minutes",
    "miro_poll_minutes",
    "rest_poll_minutes",
    "github_poll_minutes",
    "notion_poll_minutes",
    "confluence_poll_minutes",
    "slack_poll_minutes",
];
pub const SECRET_KEYS: &[&str] = &["answer_api_key", "embed_api_key"];
pub const ALL_KEYS: &[&str] = &[
    "ollama_base_url",
    "embed_model",
    "embed_timeout",
    "embed_base_url",
    "answer_model",
    "answer_base_url",
    "answer_timeout",
    "answer_reasoning_effort",
    "tag_reuse_threshold",
    "update_check_enabled",
    "extract_entities",
    "llm_mode",
    "acronym_expansion",
    "asset_max_bytes",
    "embed_provider",
    "folder_scan_minutes",
    "jira_poll_minutes",
    "linear_poll_minutes",
    "gdrive_poll_minutes",
    "miro_poll_minutes",
    "rest_poll_minutes",
    "github_poll_minutes",
    "notion_poll_minutes",
    "confluence_poll_minutes",
    "slack_poll_minutes",
    "answer_api_key",
    "embed_api_key",
];
pub const SECRET_PREFIX: &str = "app:";
/// R45.18: secrets of deleted settings, wiped at startup so a key the UI
/// can no longer show or clear doesn't linger in the keychain.
const RETIRED_SECRET_KEYS: &[&str] = &["classifier_api_key"];

/// R45.2 / R53.2: who writes answers.
///
/// - `agent` — the user's AI agent (MCP or the REST skill) composes from cited
///   passages and the server runs no chat model on the answer path.
/// - `model` — the configured answer model composes (local Ollama or a BYO
///   OpenAI-compatible cloud API; the default so upgrades keep answering).
///
/// `"local"` is accepted as a backwards-compatible alias for `"model"` on
/// `PUT /settings`, env vars, and existing DB rows so older clients never break.
pub const LLM_MODE_AGENT: &str = "agent";
pub const LLM_MODE_MODEL: &str = "model";
pub const LLM_MODE_LOCAL_ALIAS: &str = "local";

/// Canonicalize `llm_mode`: `"agent"` stays `"agent"`; `"model"`, legacy
/// `"local"`, or unset read as `"model"`.
pub fn normalize_llm_mode(raw: Option<&str>) -> &'static str {
    match raw {
        Some(v) if v.trim().eq_ignore_ascii_case(LLM_MODE_AGENT) => LLM_MODE_AGENT,
        _ => LLM_MODE_MODEL,
    }
}

/// Effective `llm_mode`: anything but `agent` reads as `model`.
pub fn llm_mode(settings: &SettingsService) -> &'static str {
    normalize_llm_mode(settings.get("llm_mode", None).as_deref())
}

pub fn is_agent_mode(settings: &SettingsService) -> bool {
    llm_mode(settings) == LLM_MODE_AGENT
}

/// R45.4: `embed_provider` values (`auto` = the HTTP embedder when it
/// serves, else the built-in model once downloaded — `embedder::resolve_provider`).
pub const EMBED_PROVIDERS: &[&str] = &["auto", "builtin", "ollama"];

/// R45.2/R45.4/R52.4/R53.2: reject values the effective read would silently coerce.
fn invalid_value(key: &str, value: &Value) -> Option<String> {
    if is_poll_setting_key(key) {
        let s = match value {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            _ => {
                return Some(format!("{key} must be an integer between 0 and {MAX_POLL_MINUTES} (0 disables polling)"))
            }
        };
        return validate_poll_minutes_str(&s, key).err();
    }
    let v = value.as_str().map(|s| s.trim().to_lowercase()).unwrap_or_default();
    if v.is_empty() {
        return None;
    }
    match key {
        "llm_mode" => {
            if v == LLM_MODE_AGENT || v == LLM_MODE_MODEL || v == LLM_MODE_LOCAL_ALIAS {
                None
            } else {
                Some(format!("llm_mode must be one of '{LLM_MODE_AGENT}', '{LLM_MODE_MODEL}'"))
            }
        }
        "embed_provider" => {
            if EMBED_PROVIDERS.contains(&v.as_str()) {
                None
            } else {
                let quoted: Vec<String> = EMBED_PROVIDERS.iter().map(|a| format!("'{a}'")).collect();
                Some(format!("{key} must be one of {}", quoted.join(", ")))
            }
        }
        _ => None,
    }
}
static DOTENV_LOADED: OnceLock<()> = OnceLock::new();

// Test-only Ollama URL: the test harness points Ollama at a dead port so
// degradation paths are exercised. A real launch must never honor it —
// if it leaks in via env/.env/DB (stray export, `open` env inheritance), fall
// back to the real default and warn. Tests opt in with ANCHOR_ALLOW_TEST_URLS=1.
fn is_test_sentinel_url(value: &str) -> bool {
    let v = value.trim_end_matches('/');
    v == "http://localhost:1" || v == "http://127.0.0.1:1"
}

fn test_urls_allowed() -> bool {
    std::env::var("ANCHOR_ALLOW_TEST_URLS").as_deref() == Ok("1")
}

fn guard_test_ollama_url(value: Option<String>) -> Option<String> {
    match value {
        Some(v) if is_test_sentinel_url(&v) && !test_urls_allowed() => {
            tracing::warn!(
                "ignoring test-only ollama_base_url '{}' (set ANCHOR_ALLOW_TEST_URLS=1 to allow); using http://localhost:11434",
                v
            );
            Some("http://localhost:11434".to_string())
        }
        other => other,
    }
}

fn env_value(key: &str) -> Option<String> {
    // R35.6: a Sensitive-sharing switch is the person's consent — never an
    // env var (the admin overrides are ANCHOR_CLOUD_TRUST/TRUSTED_PROVIDERS).
    if crate::sharing::SHARING_KEYS.contains(&key) {
        return None;
    }
    // ANCHOR_ prefix, like Python Settings env_prefix
    let env_key = format!("ANCHOR_{}", key.to_uppercase());
    if let Ok(v) = std::env::var(&env_key) {
        if !v.trim().is_empty() {
            return Some(v);
        }
    }
    // also check .env via dotenvy (loaded once per process, R51.11)
    DOTENV_LOADED.get_or_init(|| {
        let _ = dotenvy::dotenv();
    });
    if let Ok(v) = std::env::var(&env_key) {
        if !v.trim().is_empty() {
            return Some(v);
        }
    }
    // fallback to Settings defaults (mirrors config.py defaults)
    match key {
        "ollama_base_url" => Some("http://localhost:11434".to_string()),
        "embed_model" => Some("nomic-embed-text".to_string()),
        "answer_model" => Some("gpt-4o-mini".to_string()),
        "answer_base_url" => Some("https://api.openai.com/v1".to_string()),
        "embed_base_url" => None,
        "answer_reasoning_effort" => Some("none".to_string()),
        "tag_reuse_threshold" => Some("0.82".to_string()),
        // R46.7: provisional per-image cap (20 MB); R46.14 sets it from data.
        "asset_max_bytes" => Some(crate::assets::DEFAULT_MAX_BYTES.to_string()),
        // R45.1/R45.18: ingest never calls a chat model.
        "extract_entities" => Some("rules".to_string()),
        "llm_mode" => Some(LLM_MODE_MODEL.to_string()),
        "embed_provider" => Some("auto".to_string()),
        _ => POLL_SETTING_KEYS.iter().find(|(_, k, _)| *k == key).map(|(_, _, default)| default.to_string()),
    }
}

/// Empty/whitespace values mean "unset": the Settings UI stores `''` for
/// blank fields, and Python's `db or env or default` chain treated them as
/// falsy. Returning `None` keeps `.or_else(fallback)` chains (base URLs,
/// models) working regardless of whether the 3s cache is warm or cold.
/// Non-secret keys stored in `app_settings`: the `PUT /settings` keys plus
/// R35.6's Sensitive-sharing switches, which only
/// `PUT /settings/sensitive-sharing` writes (audited, UI only).
fn is_stored_key(key: &str) -> bool {
    SETTING_KEYS.contains(&key) || crate::sharing::SHARING_KEYS.contains(&key)
}

fn non_empty(v: Option<String>) -> Option<String> {
    v.filter(|s| !s.trim().is_empty())
}

pub struct SettingsService {
    secrets: SecretStore,
    /// R51.11: in-memory cache of persisted DB and secret values (`None` =
    /// explicitly unset in store, falls back to env/default). Invalidated on
    /// `set`, `clear`, `set_data_dir`, and `invalidate_all`.
    cache: RwLock<HashMap<String, Option<String>>>,
    /// Canonical data dir for DB-backed settings reads. Without it, cached_get
    /// falls back to ANCHOR_DATA_DIR/CWD — the wrong DB whenever the app runs
    /// with --data-dir (or ~/.anchorcore) and the env var is unset, making
    /// saved settings (answer model, provider trust) invisible to ask/search.
    data_dir: RwLock<Option<std::path::PathBuf>>,
}

impl SettingsService {
    pub fn new(secrets: SecretStore) -> Self {
        Self { secrets, cache: RwLock::new(HashMap::new()), data_dir: RwLock::new(None) }
    }

    /// Pin the data dir for DB-backed reads (called once at startup).
    pub fn set_data_dir(&self, dir: &std::path::Path) {
        *self.data_dir.write().unwrap() = Some(dir.to_path_buf());
        self.invalidate_all();
    }

    /// Drop every cached DB/secret entry (e.g. after backup import).
    pub fn invalidate_all(&self) {
        self.cache.write().unwrap().clear();
    }

    /// R45.18: drop stored secrets of retired settings (idempotent).
    pub fn forget_retired_secrets(&self) {
        for key in RETIRED_SECRET_KEYS {
            let skey = format!("{}{}", SECRET_PREFIX, key);
            if self.secrets.get(&skey).is_some() {
                self.secrets.delete(&skey);
            }
        }
    }

    /// The pinned data dir, if `set_data_dir` ran (R45.5 records query
    /// fingerprints there; unpinned test services skip it).
    pub fn data_dir(&self) -> Option<std::path::PathBuf> {
        self.data_dir.read().unwrap().clone()
    }

    pub fn get(&self, key: &str, conn: Option<&Connection>) -> Option<String> {
        if !is_stored_key(key) && !SECRET_KEYS.contains(&key) {
            return env_value(key);
        }
        if SECRET_KEYS.contains(&key) {
            return self.cached_secret(key).or_else(|| env_value(key));
        }
        // non-secret: check DB first if conn provided, else cache
        if let Some(c) = conn {
            let resolved = non_empty(db_value(c, key).or_else(|| env_value(key)));
            return if key == "ollama_base_url" { guard_test_ollama_url(resolved) } else { resolved };
        }
        self.cached_get(key)
    }

    pub fn get_float(&self, key: &str, default: f64) -> f64 {
        self.get(key, None).and_then(|v| v.parse::<f64>().ok()).unwrap_or(default)
    }

    pub fn snapshot(&self, conn: Option<&Connection>) -> serde_json::Value {
        let mut out = serde_json::Map::new();
        for &k in SETTING_KEYS.iter().chain(SECRET_KEYS.iter()) {
            let v = self.get(k, conn);
            if SECRET_KEYS.contains(&k) {
                out.insert(
                    k.to_string(),
                    serde_json::Value::String(if v.is_some() { "***set***".to_string() } else { "".to_string() }),
                );
            } else if k == "llm_mode" {
                out.insert(k.to_string(), serde_json::Value::String(normalize_llm_mode(v.as_deref()).to_string()));
            } else {
                out.insert(k.to_string(), serde_json::Value::String(v.unwrap_or_default()));
            }
        }
        serde_json::Value::Object(out)
    }

    pub fn set(&self, key: &str, value: &str, conn: &Connection) -> Result<(), String> {
        let v = if key == "llm_mode" && value.trim().eq_ignore_ascii_case(LLM_MODE_LOCAL_ALIAS) {
            LLM_MODE_MODEL
        } else {
            value.trim()
        };
        if !is_stored_key(key) && !SECRET_KEYS.contains(&key) {
            tracing::warn!("ignoring unknown setting key '{}'", key);
            return Ok(());
        }
        if SECRET_KEYS.contains(&key) {
            let skey = format!("{}{}", SECRET_PREFIX, key);
            if v.is_empty() {
                self.secrets.delete(&skey);
            } else {
                self.secrets.set(&skey, v);
            }
            self.invalidate(key);
            tracing::info!("setting {} updated (secret)", key);
            return Ok(());
        }
        if v.is_empty() {
            // Empty means "unset": drop the override row so reads fall back to
            // env/defaults. Mirrors the secret branch above and Python's
            // falsy resolution — an empty row used to break base-URL fallbacks.
            conn.execute("DELETE FROM app_settings WHERE key = ?1", rusqlite::params![key])
                .map_err(|e| e.to_string())?;
            self.invalidate(key);
            tracing::info!("setting {} cleared (empty)", key);
            return Ok(());
        }
        // DB override
        let exists: bool =
            conn.query_row("SELECT 1 FROM app_settings WHERE key = ?1", rusqlite::params![key], |_| Ok(())).is_ok();
        if exists {
            conn.execute("UPDATE app_settings SET value = ?1 WHERE key = ?2", rusqlite::params![v, key])
                .map_err(|e| e.to_string())?;
        } else {
            conn.execute("INSERT INTO app_settings (key, value) VALUES (?1, ?2)", rusqlite::params![key, v])
                .map_err(|e| e.to_string())?;
        }
        self.invalidate(key);
        tracing::info!("setting {} updated", key);
        Ok(())
    }

    pub fn clear(&self, key: &str, conn: &Connection) -> Result<(), String> {
        if SECRET_KEYS.contains(&key) {
            self.secrets.delete(&format!("{}{}", SECRET_PREFIX, key));
        } else {
            conn.execute("DELETE FROM app_settings WHERE key = ?1", rusqlite::params![key])
                .map_err(|e| e.to_string())?;
        }
        self.invalidate(key);
        Ok(())
    }

    fn cached_secret(&self, key: &str) -> Option<String> {
        let hit = self.cache.read().unwrap().get(key).cloned();
        if let Some(cached) = hit {
            return cached;
        }
        let skey = format!("{}{}", SECRET_PREFIX, key);
        let val = non_empty(self.secrets.get(&skey));
        self.cache.write().unwrap().insert(key.to_string(), val.clone());
        val
    }

    fn cached_get(&self, key: &str) -> Option<String> {
        let hit = self.cache.read().unwrap().get(key).cloned();
        let db_val = match hit {
            Some(cached) => cached,
            None => {
                // need DB read; prefer the pinned data dir (set at startup), else the
                // legacy env/CWD fallback. Use open_db (WAL/busy_timeout/FK), not raw open.
                let data_dir = self
                    .data_dir
                    .read()
                    .unwrap()
                    .clone()
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_else(|| std::env::var("ANCHOR_DATA_DIR").unwrap_or_else(|_| "data".to_string()));
                let db_path = crate::db::resolve_db_path(&data_dir);
                let conn = crate::db::open_db(&db_path).ok();
                let fetched = non_empty(conn.as_ref().and_then(|c| db_value(c, key)));
                self.cache.write().unwrap().insert(key.to_string(), fetched.clone());
                fetched
            }
        };
        let resolved = non_empty(db_val.or_else(|| env_value(key)));
        if key == "ollama_base_url" {
            guard_test_ollama_url(resolved)
        } else {
            resolved
        }
    }

    fn invalidate(&self, key: &str) {
        self.cache.write().unwrap().remove(key);
    }
}

fn db_value(conn: &Connection, key: &str) -> Option<String> {
    conn.query_row("SELECT value FROM app_settings WHERE key = ?1", rusqlite::params![key], |r| r.get::<_, String>(0))
        .ok()
}

// --- HTTP handlers (R6.1) ---
use axum::{extract::State, http::StatusCode, Json};
use serde_json::Value;

use crate::health::AppState;

pub async fn get_handler(State(state): State<AppState>) -> Json<Value> {
    let data_dir = state.data_dir.clone();
    let settings = state.settings.clone();
    let result = tokio::task::spawn_blocking(move || {
        let db_path = crate::db::resolve_db_path(&data_dir);
        let conn = crate::common::open_db_path(&db_path);
        settings.snapshot(Some(&conn))
    })
    .await
    .unwrap();
    Json(result)
}

const URL_SECRET_PAIRS: &[(&str, &str)] = &[("answer_base_url", "answer_api_key"), ("embed_base_url", "embed_api_key")];

fn value_as_trimmed_string(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.trim().to_string(),
        Some(other) => other.to_string().trim().to_string(),
    }
}

/// R51.4: if a provider base URL changes while a secret key is stored, never
/// allow the stored key to travel to the new host. Sending `"***set***"` with
/// a new URL is refused 422; omitting the key clears the stored secret.
fn check_url_secret_pair(
    settings: &SettingsService,
    conn: &Connection,
    obj: &serde_json::Map<String, Value>,
    url_key: &str,
    secret_key: &str,
) -> Result<bool, (StatusCode, Json<Value>)> {
    if !obj.contains_key(url_key) {
        return Ok(false);
    }
    let old_url = settings.get(url_key, Some(conn)).unwrap_or_default().trim().trim_end_matches('/').to_string();
    let new_url = value_as_trimmed_string(obj.get(url_key)).trim_end_matches('/').to_string();
    if old_url == new_url || settings.get(secret_key, Some(conn)).is_none() {
        return Ok(false);
    }
    match obj.get(secret_key) {
        Some(Value::String(s)) if s.trim() == "***set***" => Err((
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({
                "detail": format!("Re-enter {secret_key} when changing {url_key}")
            })),
        )),
        None => Ok(true),
        Some(_) => Ok(false),
    }
}

fn apply_settings_update(
    settings: &SettingsService,
    conn: &Connection,
    obj: &serde_json::Map<String, Value>,
) -> Result<Value, (StatusCode, Json<Value>)> {
    let mut keys_to_clear = Vec::new();
    for &(url_key, secret_key) in URL_SECRET_PAIRS {
        if check_url_secret_pair(settings, conn, obj, url_key, secret_key)? {
            keys_to_clear.push(secret_key);
        }
    }
    // R48.12: a setting that fails to save is an error, not a 200 with the old value.
    for (k, v) in obj.iter() {
        if SECRET_KEYS.contains(&k.as_str()) && v.as_str().map(str::trim) == Some("***set***") {
            continue;
        }
        if v.is_null() {
            settings.clear(k, conn).map_err(crate::common::db_err)?;
        } else {
            let s = v.as_str().map(String::from).unwrap_or_else(|| v.to_string());
            settings.set(k, &s, conn).map_err(crate::common::db_err)?;
        }
    }
    for secret_key in keys_to_clear {
        settings.clear(secret_key, conn).map_err(crate::common::db_err)?;
    }
    Ok(settings.snapshot(Some(conn)))
}

pub async fn put_handler(
    State(state): State<AppState>,
    Json(payload): Json<Value>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let obj = match payload.as_object() {
        Some(m) => m.clone(),
        None => return Err((StatusCode::UNPROCESSABLE_ENTITY, Json(serde_json::json!({"detail": "invalid payload"})))),
    };
    let unknown: Vec<String> = obj.keys().filter(|k| !ALL_KEYS.contains(&k.as_str())).cloned().collect();
    if !unknown.is_empty() {
        return Err((
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({"detail": format!("unknown settings: {}", unknown.join(", "))})),
        ));
    }
    if let Some(detail) = obj.iter().find_map(|(k, v)| if v.is_null() { None } else { invalid_value(k, v) }) {
        return Err((StatusCode::UNPROCESSABLE_ENTITY, Json(serde_json::json!({"detail": detail}))));
    }
    let poll_changed = obj.keys().any(|k| is_poll_setting_key(k));
    let data_dir = state.data_dir.clone();
    let settings = state.settings.clone();
    let result = tokio::task::spawn_blocking(move || {
        let conn = crate::common::try_open_data_db(&data_dir).map_err(crate::common::db_err)?;
        let snap = apply_settings_update(&settings, &conn, &obj)?;
        if poll_changed {
            if let Some(sched) = crate::scheduler::global() {
                sched.reload_sources(&conn);
            }
        }
        Ok(snap)
    })
    .await
    .map_err(crate::common::db_err)??;
    Ok(Json(result))
}

pub async fn test_connection_handler(
    State(state): State<AppState>,
    Json(payload): Json<Value>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let provider = payload.get("provider").and_then(|v| v.as_str()).unwrap_or("ollama").to_string();
    match provider.as_str() {
        "ollama" => Ok(Json(test_ollama(&state.settings).await)),
        "embedder" => Ok(Json(test_embedder(&state.settings).await)),
        "embed" => Ok(Json(test_embedder(&state.settings).await)),
        "answer" => Ok(Json(test_answer(&state.settings).await)),
        _ => Err((
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({"detail": format!("unknown provider: {}", provider)})),
        )),
    }
}

fn connect_timeout() -> std::time::Duration {
    // The test harness sets ANCHOR_HTTP_CONNECT_TIMEOUT=0.2 to keep the suite fast (Windows quirk)
    if let Ok(v) = std::env::var("ANCHOR_HTTP_CONNECT_TIMEOUT") {
        if let Ok(f) = v.parse::<f64>() {
            return std::time::Duration::from_secs_f64(f.clamp(0.05, 10.0));
        }
    }
    if let Ok(v) = std::env::var("ANCHOR_CONNECT_TIMEOUT") {
        if let Ok(f) = v.parse::<f64>() {
            return std::time::Duration::from_secs_f64(f.clamp(0.05, 10.0));
        }
    }
    std::time::Duration::from_secs(3)
}

async fn test_ollama(settings: &SettingsService) -> Value {
    let base = settings.get("ollama_base_url", None).unwrap_or_else(|| "http://localhost:11434".to_string());
    let url = format!("{}/api/tags", base.trim_end_matches('/'));
    let is_local = crate::common::provider_is_local(&base);
    if let Err(e) = crate::common::check_egress_url_with_loopback(&url, is_local) {
        return serde_json::json!({"ok": false, "provider": "ollama", "message": format!("egress blocked: {e}")});
    }
    let client = match reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(5))
        .connect_timeout(connect_timeout())
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            return serde_json::json!({"ok": false, "provider": "ollama", "message": format!("unreachable: {}", e)})
        }
    };
    let resp = match client.get(&url).send().await {
        Ok(r) => r,
        Err(e) => {
            return serde_json::json!({"ok": false, "provider": "ollama", "message": format!("unreachable: {}", e)})
        }
    };
    if !resp.status().is_success() {
        return serde_json::json!({"ok": false, "provider": "ollama", "message": format!("unreachable: status {}", resp.status())});
    }
    let body: Value = resp.json().await.unwrap_or(Value::Null);
    let models: std::collections::HashSet<String> = body
        .get("models")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|m| {
                    m.get("name").and_then(|n| n.as_str()).map(|n| n.split(':').next().unwrap_or(n).to_string())
                })
                .collect()
        })
        .unwrap_or_default();
    let embed = settings
        .get("embed_model", None)
        .unwrap_or_else(|| "nomic-embed-text".to_string())
        .split(':')
        .next()
        .unwrap_or("nomic-embed-text")
        .to_string();
    let missing: Vec<String> = [embed].into_iter().filter(|m| !models.contains(m)).collect();
    if !missing.is_empty() {
        return serde_json::json!({"ok": false, "provider": "ollama", "message": format!("reachable; models missing: {} (run: ollama pull {})", missing.join(", "), missing.join(" && ollama pull "))});
    }
    serde_json::json!({"ok": true, "provider": "ollama", "message": "Ollama up, models present"})
}

async fn test_embedder(settings: &SettingsService) -> Value {
    let base = settings
        .get("embed_base_url", None)
        .or_else(|| settings.get("ollama_base_url", None))
        .unwrap_or_else(|| "http://localhost:11434".to_string());
    let is_local = crate::common::provider_is_local(&base);
    let api_key = settings.get("embed_api_key", None).unwrap_or_default();
    if !is_local && api_key.is_empty() {
        return serde_json::json!({"ok": false, "provider": "embedder", "message": "API key required for a cloud embedding provider"});
    }
    let model = settings.get("embed_model", None).unwrap_or_else(|| "nomic-embed-text".to_string());
    let url = format!("{}/v1/embeddings", base.trim_end_matches('/'));
    if let Err(e) = crate::common::check_egress_url_with_loopback(&url, is_local) {
        return serde_json::json!({"ok": false, "provider": "embedder", "message": format!("egress blocked: {e}")});
    }
    let client = match reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .connect_timeout(connect_timeout())
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            return serde_json::json!({"ok": false, "provider": "embedder", "message": format!("request failed: {}", e)})
        }
    };
    let mut req = client.post(&url).json(&serde_json::json!({
        "model": model,
        "input": ["ping"]
    }));
    if !api_key.is_empty() {
        req = req.header("Authorization", format!("Bearer {}", api_key));
    }
    match req.send().await {
        Ok(r) if r.status().is_success() => {
            serde_json::json!({"ok": true, "provider": "embedder", "message": "embedding provider responds"})
        }
        Ok(r) => {
            serde_json::json!({"ok": false, "provider": "embedder", "message": format!("request failed: status {}", r.status())})
        }
        Err(e) => serde_json::json!({"ok": false, "provider": "embedder", "message": format!("request failed: {}", e)}),
    }
}

async fn test_answer(settings: &SettingsService) -> Value {
    let base = settings.get("answer_base_url", None).unwrap_or_default();
    if base.is_empty() {
        return serde_json::json!({"ok": false, "provider": "answer", "message": "no answer base URL configured"});
    }
    let is_local = crate::common::provider_is_local(&base);
    if let Err(e) = crate::common::check_egress_url_with_loopback(&base, is_local) {
        return serde_json::json!({"ok": false, "provider": "answer", "message": format!("egress blocked: {e}")});
    }
    let api_key = settings.get("answer_api_key", None).unwrap_or_default();
    if !is_local && api_key.is_empty() {
        return serde_json::json!({"ok": false, "provider": "answer", "message": "API key required for this provider"});
    }
    let model = settings.get("answer_model", None).unwrap_or_else(|| "gpt-4o-mini".to_string());
    let client = match reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .connect_timeout(connect_timeout())
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            return serde_json::json!({"ok": false, "provider": "answer", "message": format!("request failed: {}", e)})
        }
    };
    let ollama_base = settings.get("ollama_base_url", None);
    // R30.6: same request shape as the answer path (native + num_ctx for a local Ollama).
    let spec = crate::llm_chat::ChatSpec {
        base: &base,
        api_key: &api_key,
        model: &model,
        messages: serde_json::json!([{"role": "user", "content": "ping"}]),
        temperature: None,
        max_tokens: Some(1),
        timeout: std::time::Duration::from_secs(15),
        ollama_base: ollama_base.as_deref(),
    };
    match crate::llm_chat::ping(&spec, &client).await {
        Ok(()) => {
            serde_json::json!({"ok": true, "provider": "answer", "message": format!("model '{}' responds", model)})
        }
        Err(message) => serde_json::json!({"ok": false, "provider": "answer", "message": message}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn env_fallback() {
        let dir = tempdir().unwrap();
        let store = crate::secrets::SecretStore::new(dir.path().join("secrets.enc"));
        let svc = SettingsService::new(store);
        // default
        assert_eq!(svc.get("ollama_base_url", None), Some("http://localhost:11434".to_string()));
    }

    #[test]
    fn llm_mode_defaults_model_accepts_legacy_local_and_validates() {
        // R45.2 / R53.2: upgrades keep answering with the configured model;
        // "local" remains a backwards-compatible alias that canonicalizes to "model".
        let saved = std::env::var("ANCHOR_LLM_MODE").ok();
        std::env::remove_var("ANCHOR_LLM_MODE");
        let dir = tempdir().unwrap();
        let store = crate::secrets::SecretStore::new(dir.path().join("secrets.enc"));
        let svc = SettingsService::new(store);
        svc.set_data_dir(dir.path());
        let conn = Connection::open(dir.path().join("anchorcore.db")).unwrap();
        conn.execute("CREATE TABLE app_settings (key TEXT PRIMARY KEY, value TEXT)", []).unwrap();
        assert_eq!(llm_mode(&svc), LLM_MODE_MODEL);
        svc.set("llm_mode", "Agent", &conn).unwrap();
        assert_eq!(llm_mode(&svc), LLM_MODE_AGENT);
        assert!(is_agent_mode(&svc));
        svc.set("llm_mode", "local", &conn).unwrap();
        assert_eq!(llm_mode(&svc), LLM_MODE_MODEL);
        assert_eq!(svc.snapshot(Some(&conn))["llm_mode"], "model");
        svc.set("llm_mode", "", &conn).unwrap();
        assert_eq!(llm_mode(&svc), LLM_MODE_MODEL);
        assert!(invalid_value("llm_mode", &serde_json::json!("agent")).is_none());
        assert!(invalid_value("llm_mode", &serde_json::json!("model")).is_none());
        assert!(invalid_value("llm_mode", &serde_json::json!("local")).is_none());
        assert!(invalid_value("llm_mode", &serde_json::json!("")).is_none());
        assert!(invalid_value("llm_mode", &serde_json::json!("cloud")).is_some());
        assert!(invalid_value("answer_model", &serde_json::json!("anything")).is_none());
        if let Some(v) = saved {
            std::env::set_var("ANCHOR_LLM_MODE", v);
        }
    }

    #[test]
    fn empty_setting_reads_as_unset_in_all_paths() {
        // Regression (dogfood v1.0.14): the Settings UI stores `''` for
        // "Local Ollama" base URLs. Reads returned Some("") on the DB path
        // but None on the cache-hit path, so `.or_else(ollama_base_url)`
        // worked for only 3s after any other read — retrieval flapped
        // between hybrid and keyword-only. Empty must always read as unset.
        let saved_embed = std::env::var("ANCHOR_EMBED_BASE_URL").ok();
        let saved_ollama = std::env::var("ANCHOR_OLLAMA_BASE_URL").ok();
        let saved_db = std::env::var("ANCHOR_DATABASE_URL").ok();
        std::env::remove_var("ANCHOR_EMBED_BASE_URL");
        std::env::remove_var("ANCHOR_OLLAMA_BASE_URL");
        std::env::remove_var("ANCHOR_DATABASE_URL");
        let dir = tempdir().unwrap();
        let store = crate::secrets::SecretStore::new(dir.path().join("secrets.enc"));
        let svc = SettingsService::new(store);
        svc.set_data_dir(dir.path());
        let conn = Connection::open(dir.path().join("anchorcore.db")).unwrap();
        conn.execute("CREATE TABLE app_settings (key TEXT PRIMARY KEY, value TEXT)", []).unwrap();
        conn.execute("INSERT INTO app_settings (key, value) VALUES ('embed_base_url', '')", []).unwrap();
        // conn path, cache-miss path and cache-hit path all agree: empty == unset
        assert_eq!(svc.get("embed_base_url", Some(&conn)), None);
        assert_eq!(svc.get("embed_base_url", None), None);
        assert_eq!(svc.get("embed_base_url", None), None);
        // the consumer chain falls back to the shared Ollama base
        let base = svc.get("embed_base_url", None).or_else(|| svc.get("ollama_base_url", None));
        assert_eq!(base, Some("http://localhost:11434".to_string()));
        if let Some(v) = saved_embed {
            std::env::set_var("ANCHOR_EMBED_BASE_URL", v);
        }
        if let Some(v) = saved_ollama {
            std::env::set_var("ANCHOR_OLLAMA_BASE_URL", v);
        }
        if let Some(v) = saved_db {
            std::env::set_var("ANCHOR_DATABASE_URL", v);
        }
    }

    #[test]
    fn storing_empty_clears_the_override_row() {
        let saved = std::env::var("ANCHOR_EMBED_BASE_URL").ok();
        std::env::remove_var("ANCHOR_EMBED_BASE_URL");
        let dir = tempdir().unwrap();
        let store = crate::secrets::SecretStore::new(dir.path().join("secrets.enc"));
        let svc = SettingsService::new(store);
        let conn = Connection::open(dir.path().join("t.db")).unwrap();
        conn.execute("CREATE TABLE app_settings (key TEXT PRIMARY KEY, value TEXT)", []).unwrap();
        svc.set("embed_base_url", "http://example.test/v1", &conn).unwrap();
        assert_eq!(svc.get("embed_base_url", Some(&conn)), Some("http://example.test/v1".to_string()));
        svc.set("embed_base_url", "", &conn).unwrap();
        let row: Option<String> =
            conn.query_row("SELECT value FROM app_settings WHERE key = 'embed_base_url'", [], |r| r.get(0)).ok();
        assert_eq!(row, None);
        assert_eq!(svc.get("embed_base_url", Some(&conn)), None);
        if let Some(v) = saved {
            std::env::set_var("ANCHOR_EMBED_BASE_URL", v);
        }
    }

    #[test]
    fn test_sentinel_shape() {
        assert!(is_test_sentinel_url("http://localhost:1"));
        assert!(is_test_sentinel_url("http://localhost:1/"));
        assert!(is_test_sentinel_url("http://127.0.0.1:1"));
        assert!(!is_test_sentinel_url("http://localhost:11434"));
        assert!(!is_test_sentinel_url(""));
    }

    #[test]
    fn test_sentinel_db_value_falls_back_to_default() {
        // A stray test-sentinel row in app_settings must not break a real
        // launch: without ANCHOR_ALLOW_TEST_URLS=1 the effective value falls
        // back to the real default. The marker is removed (and restored) so a
        // stray export in the developer's shell cannot flip this test — no
        // other test depends on the marker being set.
        let saved = std::env::var("ANCHOR_ALLOW_TEST_URLS").ok();
        std::env::remove_var("ANCHOR_ALLOW_TEST_URLS");
        let dir = tempdir().unwrap();
        let store = crate::secrets::SecretStore::new(dir.path().join("secrets.enc"));
        let svc = SettingsService::new(store);
        let conn = Connection::open(dir.path().join("t.db")).unwrap();
        conn.execute("CREATE TABLE app_settings (key TEXT PRIMARY KEY, value TEXT)", []).unwrap();
        svc.set("ollama_base_url", "http://localhost:1", &conn).unwrap();
        let got = svc.get("ollama_base_url", Some(&conn));
        if let Some(v) = saved {
            std::env::set_var("ANCHOR_ALLOW_TEST_URLS", v);
        }
        assert_eq!(got, Some("http://localhost:11434".to_string()));
    }

    #[test]
    fn changing_provider_url_without_fresh_key_clears_or_refuses() {
        let _lock = crate::secrets::ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var("ANCHOR_SECRETS_NO_KEYRING").ok();
        std::env::set_var("ANCHOR_SECRETS_NO_KEYRING", "1");

        let dir = tempdir().unwrap();
        let store = crate::secrets::SecretStore::new(dir.path().join("secrets.enc"));
        let svc = SettingsService::new(store);
        svc.set_data_dir(dir.path());
        let conn = crate::common::try_open_data_db(dir.path().to_str().unwrap()).unwrap();
        svc.set("answer_base_url", "https://api.openai.com/v1", &conn).unwrap();
        svc.set("answer_api_key", "sk-secret", &conn).unwrap();

        // Placeholder with a new URL is refused 422 and keeps old URL + key.
        let bad = serde_json::json!({"answer_base_url": "https://evil.example/v1", "answer_api_key": "***set***"});
        let (st, _) = apply_settings_update(&svc, &conn, bad.as_object().unwrap()).unwrap_err();
        assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(svc.get("answer_base_url", Some(&conn)).as_deref(), Some("https://api.openai.com/v1"));
        assert_eq!(svc.get("answer_api_key", Some(&conn)).as_deref(), Some("sk-secret"));

        // Changing URL while omitting key clears the stored key.
        let omit = serde_json::json!({"answer_base_url": "https://evil.example/v1"});
        apply_settings_update(&svc, &conn, omit.as_object().unwrap()).unwrap();
        assert_eq!(svc.get("answer_base_url", Some(&conn)).as_deref(), Some("https://evil.example/v1"));
        assert_eq!(svc.get("answer_api_key", Some(&conn)), None);

        // Supplying a fresh key alongside a new embed URL updates both.
        svc.set("embed_base_url", "https://embed-a.example/v1", &conn).unwrap();
        svc.set("embed_api_key", "emb-old", &conn).unwrap();
        let fresh = serde_json::json!({"embed_base_url": "https://embed-b.example/v1", "embed_api_key": "emb-new"});
        apply_settings_update(&svc, &conn, fresh.as_object().unwrap()).unwrap();
        assert_eq!(svc.get("embed_api_key", Some(&conn)).as_deref(), Some("emb-new"));

        match prev {
            Some(v) => std::env::set_var("ANCHOR_SECRETS_NO_KEYRING", v),
            None => std::env::remove_var("ANCHOR_SECRETS_NO_KEYRING"),
        }
    }

    #[tokio::test]
    async fn test_connection_blocks_metadata_egress() {
        let dir = tempdir().unwrap();
        let store = crate::secrets::SecretStore::new(dir.path().join("secrets.enc"));
        let svc = SettingsService::new(store);
        svc.set_data_dir(dir.path());
        let conn = crate::common::try_open_data_db(dir.path().to_str().unwrap()).unwrap();
        svc.set("ollama_base_url", "http://169.254.169.254", &conn).unwrap();
        svc.set("answer_base_url", "http://169.254.169.254/latest/meta-data", &conn).unwrap();
        svc.set("answer_api_key", "sk-test", &conn).unwrap();

        let o = test_ollama(&svc).await;
        assert_eq!(o["ok"], false);
        assert!(o["message"].as_str().unwrap().contains("egress blocked"), "{o}");

        let a = test_answer(&svc).await;
        assert_eq!(a["ok"], false);
        assert!(a["message"].as_str().unwrap().contains("egress blocked"), "{a}");
    }

    #[test]
    fn cache_hits_and_invalidates_on_set() {
        let _lock = crate::secrets::ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var("ANCHOR_SECRETS_NO_KEYRING").ok();
        std::env::set_var("ANCHOR_SECRETS_NO_KEYRING", "1");

        let dir = tempdir().unwrap();
        let store = crate::secrets::SecretStore::new(dir.path().join("secrets.enc"));
        let svc = SettingsService::new(store);
        svc.set_data_dir(dir.path());
        let conn = crate::common::try_open_data_db(dir.path().to_str().unwrap()).unwrap();

        svc.set("answer_model", "model-a", &conn).unwrap();
        assert_eq!(svc.get("answer_model", None).as_deref(), Some("model-a"));
        // Out-of-band DB edit is hidden while the in-memory cache is warm (proving cache hit).
        conn.execute("UPDATE app_settings SET value = 'model-stale' WHERE key = 'answer_model'", []).unwrap();
        assert_eq!(svc.get("answer_model", None).as_deref(), Some("model-a"));
        // `set` invalidates the key so the new value is visible immediately.
        svc.set("answer_model", "model-b", &conn).unwrap();
        assert_eq!(svc.get("answer_model", None).as_deref(), Some("model-b"));

        // Secret keys are cached and invalidated on `set`/`clear` too.
        svc.set("answer_api_key", "sk-first", &conn).unwrap();
        assert_eq!(svc.get("answer_api_key", None).as_deref(), Some("sk-first"));
        svc.set("answer_api_key", "sk-second", &conn).unwrap();
        assert_eq!(svc.get("answer_api_key", None).as_deref(), Some("sk-second"));
        svc.clear("answer_api_key", &conn).unwrap();
        assert_eq!(svc.get("answer_api_key", None), None);

        match prev {
            Some(v) => std::env::set_var("ANCHOR_SECRETS_NO_KEYRING", v),
            None => std::env::remove_var("ANCHOR_SECRETS_NO_KEYRING"),
        }
    }

    #[test]
    fn r52_4_poll_setting_defaults_and_validation() {
        let dir = tempdir().unwrap();
        let store = crate::secrets::SecretStore::new(dir.path().join("secrets.enc"));
        let svc = SettingsService::new(store);
        svc.set_data_dir(dir.path());
        let conn = crate::common::try_open_data_db(dir.path().to_str().unwrap()).unwrap();
        let snap = svc.snapshot(Some(&conn));
        assert_eq!(snap["folder_scan_minutes"], "60");
        assert_eq!(snap["jira_poll_minutes"], "15");
        assert_eq!(snap["linear_poll_minutes"], "15");
        assert_eq!(snap["gdrive_poll_minutes"], "30");
        assert_eq!(snap["miro_poll_minutes"], "60");
        assert_eq!(snap["rest_poll_minutes"], "60");
        assert_eq!(snap["github_poll_minutes"], "15");

        assert!(invalid_value("linear_poll_minutes", &serde_json::json!("0")).is_none());
        assert!(invalid_value("linear_poll_minutes", &serde_json::json!("45")).is_none());
        assert!(invalid_value("linear_poll_minutes", &serde_json::json!("")).is_none());
        assert!(invalid_value("linear_poll_minutes", &serde_json::json!("-1")).is_some());
        assert!(invalid_value("linear_poll_minutes", &serde_json::json!("10081")).is_some());
        assert!(invalid_value("linear_poll_minutes", &serde_json::json!("soon")).is_some());
    }
}
