//! Auth B40/R51.3 — Argon2id (legacy PBKDF2 verify) + HS256 JWT, single-user local vs hosted.
//! ANCHOR_AUTH_SECRET empty → auth disabled (local). Otherwise signup/login/me.

use axum::{
    extract::{ConnectInfo, Path, Request, State},
    http::{HeaderMap, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    Extension, Json,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use hmac::{Hmac, Mac};
use rand::RngCore;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use crate::health::AppState;

pub const MIN_AUTH_SECRET_LEN: usize = 32;
const MIN_PASSWORD_BYTES: usize = 8;
const MAX_PASSWORD_BYTES: usize = 256;
const DEFAULT_TOKEN_HOURS: i64 = 168;
const MAX_TOKEN_HOURS: i64 = 8_760;
const ARGON2_M_COST: u32 = 19_456; // 19 MiB (OWASP minimum)
const ARGON2_T_COST: u32 = 2;
const ARGON2_P_COST: u32 = 1;

// --- Brute-force limiter (R10.8, R43.21, R50.4) ---
//
// Two counters per failed attempt: one per (client, email) — 5 fails in a
// minute lock that pair for a minute — and one per client across every
// email — 50 fails lock the client. The client is the socket peer IP (or
// the rightmost X-Forwarded-For hop / X-Real-IP behind `ANCHOR_TRUSTED_PROXY=1`).
// So a stranger can't lock a known user out from another address, one
// user's typos never lock another, and a spray of random emails from one
// address stops at the client cap. The map holds at most `MAX_TRACKED`
// keys: when full it drops stale entries, then the oldest unlocked one.

const MAX_AUTH_FAILS: u32 = 5;
const MAX_CLIENT_FAILS: u32 = 50;
const AUTH_WINDOW: Duration = Duration::from_secs(60);
const AUTH_LOCKOUT: Duration = Duration::from_secs(60);
const MAX_TRACKED: usize = 4096;

#[derive(Clone, Copy)]
struct Attempts {
    fails: u32,
    last: Instant,
    locked_until: Option<Instant>,
}

impl Attempts {
    fn fresh(now: Instant) -> Self {
        Self { fails: 0, last: now, locked_until: None }
    }
    fn locked(&self, now: Instant) -> bool {
        self.locked_until.is_some_and(|until| now < until)
    }
    /// Neither locked nor inside the counting window — safe to forget.
    fn stale(&self, now: Instant) -> bool {
        !self.locked(now) && now.duration_since(self.last) > AUTH_WINDOW
    }
}

struct Limiter {
    map: HashMap<String, Attempts>,
    cap: usize,
}

fn client_key(client: &str) -> String {
    format!("c|{client}")
}

fn pair_key(client: &str, email: &str) -> String {
    format!("p|{client}|{}", email.trim().to_lowercase())
}

impl Limiter {
    fn new(cap: usize) -> Self {
        Self { map: HashMap::new(), cap }
    }

    fn key_locked(&mut self, key: &str, now: Instant) -> bool {
        let Some(a) = self.map.get(key).copied() else { return false };
        if a.stale(now) {
            self.map.remove(key);
        }
        a.locked(now)
    }

    fn limited(&mut self, client: &str, email: &str, now: Instant) -> bool {
        self.key_locked(&client_key(client), now) || self.key_locked(&pair_key(client, email), now)
    }

    fn fail(&mut self, client: &str, email: &str, now: Instant) {
        self.bump(client_key(client), MAX_CLIENT_FAILS, now);
        self.bump(pair_key(client, email), MAX_AUTH_FAILS, now);
    }

    /// A good password clears that pair only; the client's spray counter stays.
    fn success(&mut self, client: &str, email: &str) {
        self.map.remove(&pair_key(client, email));
    }

    fn bump(&mut self, key: String, limit: u32, now: Instant) {
        if !self.map.contains_key(&key) {
            self.make_room(now);
        }
        let entry = self.map.entry(key).or_insert_with(|| Attempts::fresh(now));
        if entry.stale(now) {
            *entry = Attempts::fresh(now);
        }
        entry.fails += 1;
        entry.last = now;
        if entry.fails >= limit {
            entry.locked_until = Some(now + AUTH_LOCKOUT);
        }
    }

    /// Global bound: drop stale keys, then (still full) the oldest unlocked
    /// one — locked keys go last so a spray can't flush a live lockout.
    fn make_room(&mut self, now: Instant) {
        if self.map.len() < self.cap {
            return;
        }
        self.map.retain(|_, a| !a.stale(now));
        if self.map.len() < self.cap {
            return;
        }
        let victim = self.map.iter().min_by_key(|(_, a)| (a.locked(now), a.last)).map(|(k, _)| k.clone());
        if let Some(k) = victim {
            self.map.remove(&k);
        }
    }
}

static LIMITER: OnceLock<Mutex<Limiter>> = OnceLock::new();

fn limiter() -> MutexGuard<'static, Limiter> {
    LIMITER.get_or_init(|| Mutex::new(Limiter::new(MAX_TRACKED))).lock().unwrap_or_else(|e| e.into_inner())
}

/// R51.3: extract the rightmost non-empty `X-Forwarded-For` hop (the hop
/// appended by the trusted proxy, never the client-spoofable leftmost hop),
/// falling back to `X-Real-IP`.
fn forwarded_client_ip(headers: &HeaderMap) -> Option<String> {
    let xff = headers
        .get_all("x-forwarded-for")
        .iter()
        .rev()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|s| s.split(',').rev())
        .map(str::trim)
        .find(|s| !s.is_empty());
    if let Some(ip) = xff {
        return Some(ip.to_string());
    }
    headers.get("x-real-ip").and_then(|v| v.to_str().ok()).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
}

/// R11.5 / R51.3: client-supplied XFF/X-Real-IP are spoofable, so they count
/// only behind `ANCHOR_TRUSTED_PROXY=1`; otherwise the socket peer IP.
fn client_id(peer: Option<SocketAddr>, headers: &HeaderMap) -> String {
    if std::env::var("ANCHOR_TRUSTED_PROXY").as_deref() == Ok("1") {
        if let Some(ip) = forwarded_client_ip(headers) {
            return ip;
        }
    }
    peer.map(|p| p.ip().to_string()).unwrap_or_else(|| "unknown".to_string())
}

fn too_many() -> (StatusCode, Json<Value>) {
    (StatusCode::TOO_MANY_REQUESTS, Json(json!({"detail": "Too many attempts, try again shortly"})))
}

pub fn auth_enabled() -> bool {
    std::env::var("ANCHOR_AUTH_SECRET").map(|s| !s.trim().is_empty()).unwrap_or(false)
}

/// R51.3: when `ANCHOR_AUTH_SECRET` is set (non-empty), require at least
/// `MIN_AUTH_SECRET_LEN` (32) chars so weak secrets fail closed at boot.
pub fn validate_auth_secret_value(raw: Option<&str>) -> Result<(), String> {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(());
    };
    if trimmed.len() < MIN_AUTH_SECRET_LEN {
        return Err(format!(
            "ANCHOR_AUTH_SECRET must be at least {MIN_AUTH_SECRET_LEN} characters (got {}): generate one with `openssl rand -hex 32`",
            trimmed.len()
        ));
    }
    Ok(())
}

pub fn validate_auth_secret() -> Result<(), String> {
    let raw = std::env::var("ANCHOR_AUTH_SECRET").ok();
    validate_auth_secret_value(raw.as_deref())
}

fn auth_secret_checked() -> Result<String, String> {
    let raw = std::env::var("ANCHOR_AUTH_SECRET").unwrap_or_default();
    if raw.trim().is_empty() {
        return Err("auth not enabled".to_string());
    }
    validate_auth_secret_value(Some(&raw))?;
    Ok(raw)
}

fn parse_token_hours(raw: Option<&str>) -> i64 {
    raw.and_then(|v| v.trim().parse::<i64>().ok()).map(|h| h.clamp(1, MAX_TOKEN_HOURS)).unwrap_or(DEFAULT_TOKEN_HOURS)
}

fn token_hours() -> i64 {
    parse_token_hours(std::env::var("ANCHOR_AUTH_TOKEN_HOURS").ok().as_deref())
}

fn token_expiry(now: i64, hours: i64) -> i64 {
    let clamped = hours.clamp(1, MAX_TOKEN_HOURS);
    now.saturating_add(clamped.saturating_mul(3600))
}

fn valid_email(s: &str) -> Option<String> {
    let v = s.trim().to_lowercase();
    let at = v.find('@')?;
    let dot = v[at..].find('.')?;
    if dot == 0 {
        return None;
    }
    if v.len() < 5 {
        return None;
    }
    Some(v)
}

fn argon2_instance() -> argon2::Argon2<'static> {
    let params = argon2::Params::new(ARGON2_M_COST, ARGON2_T_COST, ARGON2_P_COST, None).expect("valid Argon2id params");
    argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params)
}

// --- Password hashing (CPU-bound: callers run these inside `spawn_blocking`) ---
pub fn hash_password(password: &str) -> String {
    use argon2::password_hash::{PasswordHasher as _, SaltString};
    let mut salt_bytes = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut salt_bytes);
    let salt = SaltString::encode_b64(&salt_bytes).expect("valid salt bytes");
    argon2_instance().hash_password(password.as_bytes(), &salt).expect("argon2id hash").to_string()
}

fn verify_argon2(password: &str, stored: &str) -> bool {
    use argon2::password_hash::{PasswordHash, PasswordVerifier as _};
    let Ok(parsed) = PasswordHash::new(stored) else {
        return false;
    };
    argon2::Argon2::default().verify_password(password.as_bytes(), &parsed).is_ok()
}

fn verify_pbkdf2(password: &str, stored: &str) -> bool {
    let parts: Vec<&str> = stored.split('$').collect();
    if parts.len() != 4 || parts[0] != "pbkdf2_sha256" {
        return false;
    }
    let it: u32 = parts[1].parse().unwrap_or(0);
    if it == 0 || it > 1_000_000 {
        return false;
    }
    let salt = parts[2];
    let expected = parts[3];
    let mut dk = [0u8; 32];
    pbkdf2::pbkdf2_hmac::<Sha256>(password.as_bytes(), salt.as_bytes(), it, &mut dk);
    crate::common::ct_eq(&hex::encode(dk), expected)
}

pub fn verify_password(password: &str, stored: &str) -> bool {
    if password.len() > MAX_PASSWORD_BYTES {
        return false;
    }
    if stored.starts_with("$argon2id$") {
        return verify_argon2(password, stored);
    }
    if stored.starts_with("pbkdf2_sha256$") {
        return verify_pbkdf2(password, stored);
    }
    false
}

static DUMMY_HASH: OnceLock<String> = OnceLock::new();

fn dummy_hash() -> &'static str {
    DUMMY_HASH.get_or_init(|| hash_password("anchorcore-dummy-password-never-matches"))
}

// --- JWT HS256 ---
fn b64url_encode(data: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(data)
}
fn b64url_decode(s: &str) -> Option<Vec<u8>> {
    URL_SAFE_NO_PAD.decode(s).ok()
}

pub fn create_token(user_id: i64, email: &str) -> Result<String, String> {
    create_token_versioned(user_id, email, 1)
}

pub fn create_token_versioned(user_id: i64, email: &str, token_version: i64) -> Result<String, String> {
    let secret = auth_secret_checked()?;
    let header = b64url_encode(serde_json::to_string(&json!({"alg":"HS256","typ":"JWT"})).unwrap().as_bytes());
    let exp = token_expiry(chrono::Utc::now().timestamp(), token_hours());
    let payload = b64url_encode(
        serde_json::to_string(&json!({"sub": user_id, "email": email, "tv": token_version, "exp": exp}))
            .unwrap()
            .as_bytes(),
    );
    let signing_input = format!("{}.{}", header, payload);
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).map_err(|e| e.to_string())?;
    mac.update(signing_input.as_bytes());
    let sig = b64url_encode(&mac.finalize().into_bytes());
    Ok(format!("{}.{}.{}", header, payload, sig))
}

pub fn decode_token(token: &str) -> Result<serde_json::Value, String> {
    let secret = auth_secret_checked()?;
    let parts: Vec<&str> = token.split('.').collect();
    if parts.len() != 3 {
        return Err("invalid token format".to_string());
    }
    let (h, p, s) = (parts[0], parts[1], parts[2]);
    let signing_input = format!("{}.{}", h, p);
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).map_err(|e| e.to_string())?;
    mac.update(signing_input.as_bytes());
    let expected = b64url_encode(&mac.finalize().into_bytes());
    if !crate::common::ct_eq(&expected, s) {
        return Err("bad signature".to_string());
    }
    let payload_bytes = b64url_decode(p).ok_or("bad payload")?;
    let data: Value = serde_json::from_slice(&payload_bytes).map_err(|e| e.to_string())?;
    let exp = data.get("exp").and_then(|v| v.as_i64()).unwrap_or(0);
    let now = chrono::Utc::now().timestamp();
    if exp < now {
        return Err("expired".to_string());
    }
    Ok(data)
}

// --- Middleware (R7.2 route-based, R43.8 default-deny) ---
// NOTE (R43.8): flat decision table — keep it flat (no nested API-prefix
// detection) so CCN stays ≤ 15. Replaces the R13.6 table (CCN 22), whose
// "any non-API GET is public" fallback left /items, /sections, /nodes,
// /tags (and every future route) wide open when auth was on.
fn is_public_path(path: &str, method: &axum::http::Method) -> bool {
    // CORS preflight
    if method == axum::http::Method::OPTIONS {
        return true;
    }
    // Explicit public endpoints: health, CSRF token fetch, auth bootstrap + password reset
    if matches!(path, "/health" | "/csrf" | "/auth/status" | "/auth/signup" | "/auth/login" | "/auth/reset-password") {
        return true;
    }
    // Frontend shell + static files (GET/HEAD only) so the login page can
    // load when auth is on. The SPA is state-based (tabs via useState, no
    // path routes — App.tsx), so the only public bytes are the shell, the
    // bundle dir, and the favicon (verified against frontend/dist).
    // Default-deny: every other path requires auth when enabled.
    if (method == axum::http::Method::GET || method == axum::http::Method::HEAD)
        && (path == "/" || path == "/index.html" || path == "/favicon.svg" || path.starts_with("/assets/"))
    {
        return true;
    }
    false
}

const API_TOKEN_PREFIX: &str = "ac_tok_";
const INVITE_CODE_PREFIX: &str = "ac_inv_";
const RESET_CODE_PREFIX: &str = "ac_rst_";
const DEFAULT_INVITE_HOURS: i64 = 72;
const DEFAULT_RESET_HOURS: i64 = 24;
const MAX_RESET_HOURS: i64 = 168;
const MAX_INVITE_HOURS: i64 = 8_760;

fn sha256_hex(input: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    hex::encode(hasher.finalize())
}

fn random_hex(num_bytes: usize) -> String {
    let mut buf = vec![0u8; num_bytes];
    rand::thread_rng().fill_bytes(&mut buf);
    hex::encode(buf)
}

/// The signed-in account, set on the request by the auth middleware.
#[derive(Clone, Debug)]
pub struct AuthUser {
    pub id: i64,
    pub email: String,
    pub role: String,
    pub via_api_token: bool,
    pub token_project_id: Option<i64>,
    pub token_public_only: bool,
}

fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    let raw = headers.get("authorization").and_then(|v| v.to_str().ok())?;
    let token = raw.strip_prefix("Bearer ").or_else(|| raw.strip_prefix("bearer "))?.trim();
    (!token.is_empty()).then_some(token)
}

/// R50.4: 401s carry `{"detail"}` like every other error.
fn unauthorized(detail: &str) -> Response {
    (StatusCode::UNAUTHORIZED, Json(json!({"detail": detail}))).into_response()
}

fn forbidden(detail: &str) -> Response {
    (StatusCode::FORBIDDEN, Json(json!({"detail": detail}))).into_response()
}

fn is_mutating(method: &axum::http::Method) -> bool {
    !matches!(*method, axum::http::Method::GET | axum::http::Method::HEAD | axum::http::Method::OPTIONS)
}

/// R43.18 / R53.1: routes restricted to `role == "admin"` when auth is enabled.
fn is_admin_route(path: &str, method: &axum::http::Method) -> bool {
    if path == "/auth/invites"
        || path.starts_with("/auth/invites/")
        || path == "/auth/users"
        || path.starts_with("/auth/users/")
    {
        return true;
    }
    if !is_mutating(method) {
        return false;
    }
    path == "/sources"
        || path.starts_with("/sources/")
        || path == "/settings"
        || path.starts_with("/settings/")
        || path.starts_with("/backup/")
        || path == "/projects"
        || path.starts_with("/projects/")
        || path == "/system/sample"
        || path == "/system/license"
        || path.starts_with("/system/embed-model/")
}

/// R51.15: API tokens are strictly read-only — GET/HEAD/OPTIONS plus the
/// read-only POST query surfaces (`/mcp`, `/qa*`).
fn is_api_token_allowed(path: &str, method: &axum::http::Method) -> bool {
    if !is_mutating(method) {
        return true;
    }
    *method == axum::http::Method::POST && matches!(path, "/mcp" | "/qa" | "/qa/public" | "/qa/stream" | "/qa/search")
}

/// Confirmed account state cached for a minute; invalidated immediately on
/// deactivation, role change, or password reset (R50.4 / R53.1).
#[derive(Clone, Debug)]
struct CachedUserState {
    role: String,
    disabled: bool,
    token_version: i64,
    seen: Instant,
}

const USER_CACHE_TTL: Duration = Duration::from_secs(60);
const USER_CACHE_CAP: usize = 1024;
static KNOWN_USERS: OnceLock<Mutex<HashMap<(String, i64), CachedUserState>>> = OnceLock::new();

fn known_users() -> MutexGuard<'static, HashMap<(String, i64), CachedUserState>> {
    KNOWN_USERS.get_or_init(|| Mutex::new(HashMap::new())).lock().unwrap_or_else(|e| e.into_inner())
}

fn invalidate_user_cache(data_dir: &str, uid: i64) {
    known_users().remove(&(data_dir.to_string(), uid));
}

/// Fails closed: a database that can't be read means "no such user".
async fn user_account_state(data_dir: &str, uid: i64) -> Option<CachedUserState> {
    let key = (data_dir.to_string(), uid);
    if let Some(st) = known_users().get(&key) {
        if st.seen.elapsed() < USER_CACHE_TTL {
            return Some(st.clone());
        }
    }
    let dir = data_dir.to_string();
    let found = tokio::task::spawn_blocking(move || {
        let conn = crate::common::try_open_data_db(&dir).ok()?;
        conn.query_row("SELECT role, disabled_at IS NOT NULL, token_version FROM users WHERE id=?1", [uid], |r| {
            Ok(CachedUserState {
                role: r.get::<_, String>(0)?,
                disabled: r.get::<_, i64>(1)? != 0,
                token_version: r.get::<_, i64>(2)?,
                seen: Instant::now(),
            })
        })
        .ok()
    })
    .await
    .ok()
    .flatten();
    if let Some(ref st) = found {
        let mut cache = known_users();
        if cache.len() >= USER_CACHE_CAP {
            cache.clear();
        }
        cache.insert(key, st.clone());
    }
    found
}

/// R51.15 / R53.1: authenticate a revocable scoped read-only API token (`ac_tok_...`).
/// Fails closed on DB error, revoked token, or deactivated token creator.
async fn authenticate_api_token(data_dir: &str, token: &str) -> Result<AuthUser, &'static str> {
    let hash = sha256_hex(token);
    let dir = data_dir.to_string();
    let row = tokio::task::spawn_blocking(move || {
        let conn = crate::common::try_open_data_db(&dir).ok()?;
        let found = conn
            .query_row(
                "SELECT t.id, COALESCE(t.created_by, 0), COALESCE(u.email, ''), t.project_id, t.public_only \
                 FROM api_tokens t LEFT JOIN users u ON u.id = t.created_by \
                 WHERE t.token_hash = ?1 AND t.revoked_at IS NULL \
                   AND (t.created_by IS NULL OR u.disabled_at IS NULL)",
                [&hash],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, Option<i64>>(3)?,
                        r.get::<_, i64>(4)? != 0,
                    ))
                },
            )
            .ok()?;
        crate::common::best_effort(
            "auth::touch_api_token",
            conn.execute("UPDATE api_tokens SET last_used_at = CURRENT_TIMESTAMP WHERE id = ?1", [found.0]),
        );
        Some(found)
    })
    .await
    .ok()
    .flatten();
    let Some((_tid, uid, email, project_id, public_only)) = row else {
        return Err("Invalid or revoked API token");
    };
    Ok(AuthUser {
        id: uid,
        email,
        role: "member".to_string(),
        via_api_token: true,
        token_project_id: project_id,
        token_public_only: public_only,
    })
}

/// One token check for the middleware and `/auth/me`.
async fn authenticate(data_dir: &str, headers: &HeaderMap) -> Result<AuthUser, &'static str> {
    let token = bearer_token(headers).ok_or("Not authenticated")?;
    if token.starts_with(API_TOKEN_PREFIX) {
        return authenticate_api_token(data_dir, token).await;
    }
    let data = decode_token(token).map_err(|_| "Invalid or expired token")?;
    let id = data.get("sub").and_then(|v| v.as_i64()).filter(|id| *id > 0).ok_or("Invalid or expired token")?;
    let email = data.get("email").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let jwt_tv = data.get("tv").and_then(|v| v.as_i64()).unwrap_or(1);
    let Some(st) = user_account_state(data_dir, id).await else {
        return Err("User not found");
    };
    if st.disabled {
        return Err("Account disabled");
    }
    if jwt_tv != st.token_version {
        return Err("Session revoked — sign in again");
    }
    Ok(AuthUser { id, email, role: st.role, via_api_token: false, token_project_id: None, token_public_only: false })
}

pub async fn require_auth_middleware(State(state): State<AppState>, mut request: Request, next: Next) -> Response {
    if !auth_enabled() || is_public_path(request.uri().path(), request.method()) {
        return next.run(request).await;
    }
    let user = match authenticate(&state.data_dir, request.headers()).await {
        Ok(u) => u,
        Err(detail) => return unauthorized(detail),
    };
    let path = request.uri().path().to_string();
    let method = request.method().clone();
    if user.via_api_token {
        if !is_api_token_allowed(&path, &method) {
            return forbidden("API tokens are read-only");
        }
        request.headers_mut().remove(crate::read_gate::UI_CLIENT_HEADER);
        request.headers_mut().remove(crate::read_gate::UI_TOKEN_HEADER);
    }
    if is_admin_route(&path, &method) && user.role != "admin" {
        return forbidden("admin role required");
    }
    request.extensions_mut().insert(user);
    next.run(request).await
}

// --- Handlers ---
pub async fn status_handler() -> Json<Value> {
    Json(json!({"enabled": auth_enabled()}))
}

#[derive(Deserialize)]
pub struct AuthIn {
    pub email: String,
    pub password: String,
    #[serde(default)]
    pub invite_code: Option<String>,
}

type AuthErr = (StatusCode, Json<Value>);

fn join_err(e: tokio::task::JoinError) -> AuthErr {
    (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"detail": e.to_string()})))
}

fn invite_expired(expires_at: &str) -> bool {
    chrono::DateTime::parse_from_rfc3339(expires_at)
        .map(|dt| dt.with_timezone(&chrono::Utc) <= chrono::Utc::now())
        .unwrap_or(true)
}

fn claim_invite(tx: &rusqlite::Transaction<'_>, invite_code: Option<&str>) -> Result<(i64, String), AuthErr> {
    let Some(code) = invite_code.map(str::trim).filter(|c| !c.is_empty()) else {
        return Err((
            StatusCode::FORBIDDEN,
            Json(json!({"detail": "Signup is closed: this instance already has an account. Sign in instead."})),
        ));
    };
    let code_hash = sha256_hex(code);
    let inv =
        tx.query_row("SELECT id, role, expires_at, used_at FROM invites WHERE code_hash = ?1", [&code_hash], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, Option<String>>(3)?))
        });
    match inv {
        Ok((iid, role, expires_at, used_at)) if used_at.is_none() && !invite_expired(&expires_at) => Ok((iid, role)),
        Ok(_) | Err(rusqlite::Error::QueryReturnedNoRows) => {
            Err((StatusCode::FORBIDDEN, Json(json!({"detail": "Invalid or expired invite code"}))))
        }
        Err(e) => Err(crate::common::db_err(e)),
    }
}

/// R50.2 / R43.18: first signup creates the admin account; every later signup
/// requires a valid, unexpired, unused `invite_code` and receives the invite's
/// role, marking `invites.used_at` atomically in the same `BEGIN IMMEDIATE` tx.
fn insert_user(
    conn: &mut rusqlite::Connection,
    email: &str,
    hash: &str,
    invite_code: Option<&str>,
) -> Result<(i64, String), AuthErr> {
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(crate::common::db_err)?;
    let taken: bool =
        tx.query_row("SELECT EXISTS(SELECT 1 FROM users)", [], |r| r.get(0)).map_err(crate::common::db_err)?;
    if !taken {
        tx.execute(
            "INSERT INTO users (email, password_hash, role) VALUES (?1, ?2, 'admin')",
            rusqlite::params![email, hash],
        )
        .map_err(crate::common::db_err)?;
        let id = tx.last_insert_rowid();
        tx.commit().map_err(crate::common::db_err)?;
        return Ok((id, "admin".to_string()));
    }
    let (invite_id, role) = claim_invite(&tx, invite_code)?;
    let email_taken: bool = tx
        .query_row("SELECT EXISTS(SELECT 1 FROM users WHERE email = ?1)", [email], |r| r.get(0))
        .map_err(crate::common::db_err)?;
    if email_taken {
        return Err((StatusCode::CONFLICT, Json(json!({"detail": "Email already registered"}))));
    }
    tx.execute(
        "INSERT INTO users (email, password_hash, role) VALUES (?1, ?2, ?3)",
        rusqlite::params![email, hash, &role],
    )
    .map_err(crate::common::db_err)?;
    let id = tx.last_insert_rowid();
    let now = chrono::Utc::now().to_rfc3339();
    tx.execute("UPDATE invites SET used_at = ?1 WHERE id = ?2", rusqlite::params![now, invite_id])
        .map_err(crate::common::db_err)?;
    tx.commit().map_err(crate::common::db_err)?;
    Ok((id, role))
}

/// Shared front half of signup/login: auth on, client not locked out, email valid.
fn admit(
    peer: Option<ConnectInfo<SocketAddr>>,
    headers: &HeaderMap,
    email_raw: &str,
) -> Result<(String, String), AuthErr> {
    if !auth_enabled() {
        return Err((StatusCode::NOT_FOUND, Json(json!({"detail": "Auth disabled (set ANCHOR_AUTH_SECRET)"}))));
    }
    let client = client_id(peer.map(|c| c.0), headers);
    if limiter().limited(&client, email_raw, Instant::now()) {
        return Err(too_many());
    }
    let email = valid_email(email_raw)
        .ok_or_else(|| (StatusCode::UNPROCESSABLE_ENTITY, Json(json!({"detail": "invalid email"}))))?;
    Ok((client, email))
}

fn token_response(user_id: i64, email: &str, role: &str, token_version: i64) -> Result<Value, AuthErr> {
    let token = create_token_versioned(user_id, email, token_version)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"detail": e}))))?;
    Ok(json!({"access_token": token, "token_type": "bearer", "user": {"id": user_id, "email": email, "role": role}}))
}

pub async fn signup_handler(
    State(state): State<AppState>,
    peer: Option<ConnectInfo<SocketAddr>>,
    headers: HeaderMap,
    Json(payload): Json<AuthIn>,
) -> Result<(StatusCode, Json<Value>), AuthErr> {
    let (client, email) = admit(peer, &headers, &payload.email)?;
    if payload.password.len() < MIN_PASSWORD_BYTES {
        return Err((StatusCode::UNPROCESSABLE_ENTITY, Json(json!({"detail": "Password must be >=8 chars"}))));
    }
    if payload.password.len() > MAX_PASSWORD_BYTES {
        return Err((StatusCode::UNPROCESSABLE_ENTITY, Json(json!({"detail": "Password must be <=256 bytes"}))));
    }
    let data_dir = state.data_dir.clone();
    let email_clone = email.clone();
    let password = payload.password;
    let invite_code = payload.invite_code;
    let (user_id, role) = tokio::task::spawn_blocking(move || {
        let hash = hash_password(&password);
        let mut conn = crate::common::try_open_data_db(&data_dir).map_err(crate::common::db_err)?;
        insert_user(&mut conn, &email_clone, &hash, invite_code.as_deref())
    })
    .await
    .map_err(join_err)??;
    limiter().success(&client, &email);
    Ok((StatusCode::CREATED, Json(token_response(user_id, &email, &role, 1)?)))
}

/// The account `(id, role, token_version)` when `email` + `password` match an active account;
/// KDF runs here, off the runtime. Unknown or disabled accounts run Argon2id verify to avoid
/// timing enumeration; legacy PBKDF2 hashes upgrade transparently to Argon2id.
fn check_credentials(data_dir: &str, email: &str, password: &str) -> Result<Option<(i64, String, i64)>, AuthErr> {
    let conn = crate::common::try_open_data_db(data_dir).map_err(crate::common::db_err)?;
    let row = conn.query_row(
        "SELECT id, password_hash, role, disabled_at IS NOT NULL, token_version FROM users WHERE email=?1",
        [email],
        |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)? != 0,
                r.get::<_, i64>(4)?,
            ))
        },
    );
    match row {
        Ok((uid, hash, role, disabled, tv)) => {
            if !verify_password(password, &hash) || disabled {
                return Ok(None);
            }
            if !hash.starts_with("$argon2id$") {
                let upgraded = hash_password(password);
                crate::common::best_effort(
                    "auth::upgrade_password_hash",
                    conn.execute("UPDATE users SET password_hash=?1 WHERE id=?2", rusqlite::params![upgraded, uid]),
                );
            }
            Ok(Some((uid, role, tv)))
        }
        Err(rusqlite::Error::QueryReturnedNoRows) => {
            let _ = verify_password(password, dummy_hash());
            Ok(None)
        }
        Err(e) => Err(crate::common::db_err(e)),
    }
}

pub async fn login_handler(
    State(state): State<AppState>,
    peer: Option<ConnectInfo<SocketAddr>>,
    headers: HeaderMap,
    Json(payload): Json<AuthIn>,
) -> Result<Json<Value>, AuthErr> {
    let (client, email) = admit(peer, &headers, &payload.email)?;
    if payload.password.len() > MAX_PASSWORD_BYTES {
        limiter().fail(&client, &email, Instant::now());
        return Err((StatusCode::UNAUTHORIZED, Json(json!({"detail": "Invalid credentials"}))));
    }
    let data_dir = state.data_dir.clone();
    let email_clone = email.clone();
    let password = payload.password;
    let matched = tokio::task::spawn_blocking(move || check_credentials(&data_dir, &email_clone, &password))
        .await
        .map_err(join_err)??;
    let Some((uid, role, tv)) = matched else {
        limiter().fail(&client, &email, Instant::now());
        return Err((StatusCode::UNAUTHORIZED, Json(json!({"detail": "Invalid credentials"}))));
    };
    limiter().success(&client, &email);
    Ok(Json(token_response(uid, &email, &role, tv)?))
}

#[allow(clippy::result_large_err)]
pub async fn me_handler(
    State(state): State<AppState>,
    user: Option<Extension<AuthUser>>,
    headers: HeaderMap,
) -> Result<Json<Value>, Response> {
    if !auth_enabled() {
        return Err((StatusCode::NOT_FOUND, Json(json!({"detail": "Auth disabled"}))).into_response());
    }
    let user = match user {
        Some(Extension(u)) => u,
        None => authenticate(&state.data_dir, &headers).await.map_err(unauthorized)?,
    };
    Ok(Json(json!({"id": user.id, "email": user.email, "role": user.role})))
}

async fn current_user(
    state: &AppState,
    user: Option<Extension<AuthUser>>,
    headers: &HeaderMap,
) -> Result<AuthUser, AuthErr> {
    if !auth_enabled() {
        return Err((StatusCode::NOT_FOUND, Json(json!({"detail": "Auth disabled"}))));
    }
    match user {
        Some(Extension(u)) => Ok(u),
        None => authenticate(&state.data_dir, headers)
            .await
            .map_err(|d| (StatusCode::UNAUTHORIZED, Json(json!({"detail": d})))),
    }
}

// --- Invites (R43.18, admin-only) ---

#[derive(Deserialize, Default)]
pub struct CreateInviteIn {
    pub role: Option<String>,
    pub expires_hours: Option<i64>,
}

pub async fn create_invite_handler(
    State(state): State<AppState>,
    user: Option<Extension<AuthUser>>,
    headers: HeaderMap,
    Json(payload): Json<CreateInviteIn>,
) -> Result<(StatusCode, Json<Value>), AuthErr> {
    let user = current_user(&state, user, &headers).await?;
    if user.role != "admin" {
        return Err((StatusCode::FORBIDDEN, Json(json!({"detail": "admin role required"}))));
    }
    let role = payload.role.unwrap_or_else(|| "member".to_string());
    if role != "member" && role != "admin" {
        return Err((StatusCode::UNPROCESSABLE_ENTITY, Json(json!({"detail": "role must be 'member' or 'admin'"}))));
    }
    let hours = payload.expires_hours.unwrap_or(DEFAULT_INVITE_HOURS).clamp(1, MAX_INVITE_HOURS);
    let code = format!("{INVITE_CODE_PREFIX}{}", random_hex(24));
    let code_hash = sha256_hex(&code);
    let expires_at = (chrono::Utc::now() + chrono::Duration::hours(hours)).to_rfc3339();
    let data_dir = state.data_dir.clone();
    let role_db = role.clone();
    let exp_db = expires_at.clone();
    let uid = user.id;
    let id = tokio::task::spawn_blocking(move || {
        let conn = crate::common::try_open_data_db(&data_dir).map_err(crate::common::db_err)?;
        conn.execute(
            "INSERT INTO invites (code_hash, role, created_by, expires_at) VALUES (?1, ?2, ?3, ?4)",
            rusqlite::params![code_hash, role_db, uid, exp_db],
        )
        .map_err(crate::common::db_err)?;
        Ok::<_, AuthErr>(conn.last_insert_rowid())
    })
    .await
    .map_err(join_err)??;
    Ok((StatusCode::CREATED, Json(json!({"id": id, "code": code, "role": role, "expires_at": expires_at}))))
}

pub async fn list_invites_handler(
    State(state): State<AppState>,
    user: Option<Extension<AuthUser>>,
    headers: HeaderMap,
) -> Result<Json<Value>, AuthErr> {
    let user = current_user(&state, user, &headers).await?;
    if user.role != "admin" {
        return Err((StatusCode::FORBIDDEN, Json(json!({"detail": "admin role required"}))));
    }
    let data_dir = state.data_dir.clone();
    let invites = tokio::task::spawn_blocking(move || {
        let conn = crate::common::try_open_data_db(&data_dir).map_err(crate::common::db_err)?;
        let mut stmt = conn
            .prepare("SELECT id, role, created_by, expires_at, used_at, created_at FROM invites ORDER BY id DESC")
            .map_err(crate::common::db_err)?;
        let rows = stmt
            .query_map([], |r| {
                Ok(json!({
                    "id": r.get::<_, i64>(0)?,
                    "role": r.get::<_, String>(1)?,
                    "created_by": r.get::<_, Option<i64>>(2)?,
                    "expires_at": r.get::<_, String>(3)?,
                    "used_at": r.get::<_, Option<String>>(4)?,
                    "created_at": r.get::<_, Option<String>>(5)?,
                }))
            })
            .map_err(crate::common::db_err)?;
        Ok::<_, AuthErr>(rows.filter_map(|r| r.ok()).collect::<Vec<Value>>())
    })
    .await
    .map_err(join_err)??;
    Ok(Json(json!({"invites": invites})))
}

pub async fn delete_invite_handler(
    State(state): State<AppState>,
    user: Option<Extension<AuthUser>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Result<Json<Value>, AuthErr> {
    let user = current_user(&state, user, &headers).await?;
    if user.role != "admin" {
        return Err((StatusCode::FORBIDDEN, Json(json!({"detail": "admin role required"}))));
    }
    let data_dir = state.data_dir.clone();
    let deleted = tokio::task::spawn_blocking(move || {
        let conn = crate::common::try_open_data_db(&data_dir).map_err(crate::common::db_err)?;
        conn.execute("DELETE FROM invites WHERE id = ?1", [id]).map_err(crate::common::db_err)
    })
    .await
    .map_err(join_err)??;
    if deleted == 0 {
        return Err((StatusCode::NOT_FOUND, Json(json!({"detail": "Invite not found"}))));
    }
    Ok(Json(json!({"deleted": true, "id": id})))
}

// --- Revocable scoped read-only API tokens (R51.15) ---

#[derive(Deserialize)]
pub struct CreateTokenIn {
    pub name: String,
    #[serde(default)]
    pub project_id: Option<i64>,
    #[serde(default)]
    pub public_only: bool,
}

pub async fn create_token_handler(
    State(state): State<AppState>,
    user: Option<Extension<AuthUser>>,
    headers: HeaderMap,
    Json(payload): Json<CreateTokenIn>,
) -> Result<(StatusCode, Json<Value>), AuthErr> {
    let user = current_user(&state, user, &headers).await?;
    let name = payload.name.trim().to_string();
    if name.is_empty() || name.len() > 120 {
        return Err((StatusCode::UNPROCESSABLE_ENTITY, Json(json!({"detail": "Token name must be 1..=120 chars"}))));
    }
    let token = format!("{API_TOKEN_PREFIX}{}", random_hex(32));
    let prefix: String = token.chars().take(12).collect();
    let hash = sha256_hex(&token);
    let project_id = payload.project_id;
    let public_only = payload.public_only;
    let data_dir = state.data_dir.clone();
    let name_db = name.clone();
    let prefix_db = prefix.clone();
    let uid = user.id;
    let (id, created_at) = tokio::task::spawn_blocking(move || {
        let conn = crate::common::try_open_data_db(&data_dir).map_err(crate::common::db_err)?;
        if let Some(pid) = project_id {
            let exists: bool = conn
                .query_row("SELECT EXISTS(SELECT 1 FROM projects WHERE id = ?1)", [pid], |r| r.get(0))
                .map_err(crate::common::db_err)?;
            if !exists {
                return Err((StatusCode::NOT_FOUND, Json(json!({"detail": "Project not found"}))));
            }
        }
        let created_at = chrono::Utc::now().to_rfc3339();
        conn.execute(
            "INSERT INTO api_tokens (name, token_prefix, token_hash, created_by, project_id, public_only, created_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            rusqlite::params![name_db, prefix_db, hash, uid, project_id, i64::from(public_only), &created_at],
        )
        .map_err(crate::common::db_err)?;
        Ok::<_, AuthErr>((conn.last_insert_rowid(), created_at))
    })
    .await
    .map_err(join_err)??;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "id": id,
            "name": name,
            "token": token,
            "token_prefix": prefix,
            "project_id": project_id,
            "public_only": public_only,
            "created_at": created_at,
        })),
    ))
}

fn map_token_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    Ok(json!({
        "id": r.get::<_, i64>(0)?,
        "name": r.get::<_, String>(1)?,
        "token_prefix": r.get::<_, String>(2)?,
        "created_by": r.get::<_, Option<i64>>(3)?,
        "project_id": r.get::<_, Option<i64>>(4)?,
        "public_only": r.get::<_, i64>(5)? != 0,
        "revoked_at": r.get::<_, Option<String>>(6)?,
        "last_used_at": r.get::<_, Option<String>>(7)?,
        "created_at": r.get::<_, Option<String>>(8)?,
    }))
}

fn query_tokens(data_dir: &str, is_admin: bool, uid: i64) -> Result<Vec<Value>, AuthErr> {
    let conn = crate::common::try_open_data_db(data_dir).map_err(crate::common::db_err)?;
    if is_admin {
        let mut stmt = conn
            .prepare(
                "SELECT id, name, token_prefix, created_by, project_id, public_only, revoked_at, last_used_at, created_at \
                 FROM api_tokens ORDER BY id DESC",
            )
            .map_err(crate::common::db_err)?;
        let rows = stmt.query_map([], map_token_row).map_err(crate::common::db_err)?;
        return Ok(rows.filter_map(|r| r.ok()).collect());
    }
    let mut stmt = conn
        .prepare(
            "SELECT id, name, token_prefix, created_by, project_id, public_only, revoked_at, last_used_at, created_at \
             FROM api_tokens WHERE created_by = ?1 ORDER BY id DESC",
        )
        .map_err(crate::common::db_err)?;
    let rows = stmt.query_map([uid], map_token_row).map_err(crate::common::db_err)?;
    Ok(rows.filter_map(|r| r.ok()).collect())
}

pub async fn list_tokens_handler(
    State(state): State<AppState>,
    user: Option<Extension<AuthUser>>,
    headers: HeaderMap,
) -> Result<Json<Value>, AuthErr> {
    let user = current_user(&state, user, &headers).await?;
    let data_dir = state.data_dir.clone();
    let is_admin = user.role == "admin";
    let uid = user.id;
    let tokens =
        tokio::task::spawn_blocking(move || query_tokens(&data_dir, is_admin, uid)).await.map_err(join_err)??;
    Ok(Json(json!({"tokens": tokens})))
}

pub async fn delete_token_handler(
    State(state): State<AppState>,
    user: Option<Extension<AuthUser>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Result<Json<Value>, AuthErr> {
    let user = current_user(&state, user, &headers).await?;
    let data_dir = state.data_dir.clone();
    let is_admin = user.role == "admin";
    let uid = user.id;
    let updated = tokio::task::spawn_blocking(move || {
        let conn = crate::common::try_open_data_db(&data_dir).map_err(crate::common::db_err)?;
        if is_admin {
            conn.execute("UPDATE api_tokens SET revoked_at = CURRENT_TIMESTAMP WHERE id = ?1", [id])
        } else {
            conn.execute(
                "UPDATE api_tokens SET revoked_at = CURRENT_TIMESTAMP WHERE id = ?1 AND created_by = ?2",
                rusqlite::params![id, uid],
            )
        }
        .map_err(crate::common::db_err)
    })
    .await
    .map_err(join_err)??;
    if updated == 0 {
        return Err((StatusCode::NOT_FOUND, Json(json!({"detail": "API token not found"}))));
    }
    Ok(Json(json!({"revoked": true, "id": id})))
}

// --- Team admin user lifecycle (R53.1) ---

fn map_user_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    let disabled_at: Option<String> = r.get(3)?;
    Ok(json!({
        "id": r.get::<_, i64>(0)?,
        "email": r.get::<_, String>(1)?,
        "role": r.get::<_, String>(2)?,
        "active": disabled_at.is_none(),
        "disabled_at": disabled_at,
        "created_at": r.get::<_, Option<String>>(4)?,
        "active_tokens": r.get::<_, i64>(5)?,
    }))
}

pub async fn list_users_handler(
    State(state): State<AppState>,
    user: Option<Extension<AuthUser>>,
    headers: HeaderMap,
) -> Result<Json<Value>, AuthErr> {
    let user = current_user(&state, user, &headers).await?;
    if user.role != "admin" {
        return Err((StatusCode::FORBIDDEN, Json(json!({"detail": "admin role required"}))));
    }
    let data_dir = state.data_dir.clone();
    let users = tokio::task::spawn_blocking(move || {
        let conn = crate::common::try_open_data_db(&data_dir).map_err(crate::common::db_err)?;
        let mut stmt = conn
            .prepare(
                "SELECT u.id, u.email, u.role, u.disabled_at, u.created_at, \
                        (SELECT COUNT(*) FROM api_tokens t WHERE t.created_by = u.id AND t.revoked_at IS NULL) \
                 FROM users u ORDER BY u.id ASC",
            )
            .map_err(crate::common::db_err)?;
        let rows = stmt.query_map([], map_user_row).map_err(crate::common::db_err)?;
        Ok::<_, AuthErr>(rows.filter_map(|r| r.ok()).collect::<Vec<Value>>())
    })
    .await
    .map_err(join_err)??;
    Ok(Json(json!({"users": users})))
}

#[derive(Deserialize, Default)]
pub struct PatchUserIn {
    pub role: Option<String>,
    pub active: Option<bool>,
    pub disabled: Option<bool>,
}

fn validate_user_patch(
    tx: &rusqlite::Transaction<'_>,
    actor_id: i64,
    target_id: i64,
    cur_role: &str,
    cur_active: bool,
    new_role: &str,
    new_active: bool,
) -> Result<(), AuthErr> {
    if target_id == actor_id && !new_active {
        return Err((StatusCode::BAD_REQUEST, Json(json!({"detail": "Cannot deactivate your own account"}))));
    }
    let loses_admin = cur_role == "admin" && cur_active && (new_role != "admin" || !new_active);
    if loses_admin {
        let other_admins: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM users WHERE role = 'admin' AND disabled_at IS NULL AND id <> ?1",
                [target_id],
                |r| r.get(0),
            )
            .map_err(crate::common::db_err)?;
        if other_admins == 0 {
            return Err((
                StatusCode::CONFLICT,
                Json(json!({"detail": "Cannot deactivate or demote the last active admin"})),
            ));
        }
    }
    Ok(())
}

fn fetch_user_summary(tx: &rusqlite::Transaction<'_>, target_id: i64) -> Result<Value, AuthErr> {
    tx.query_row(
        "SELECT u.id, u.email, u.role, u.disabled_at, u.created_at, \
                (SELECT COUNT(*) FROM api_tokens t WHERE t.created_by = u.id AND t.revoked_at IS NULL) \
         FROM users u WHERE u.id = ?1",
        [target_id],
        map_user_row,
    )
    .map_err(crate::common::db_err)
}

fn load_user_role_active(tx: &rusqlite::Transaction<'_>, target_id: i64) -> Result<(String, bool), AuthErr> {
    match tx.query_row("SELECT role, disabled_at IS NULL FROM users WHERE id = ?1", [target_id], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? != 0))
    }) {
        Ok(r) => Ok(r),
        Err(rusqlite::Error::QueryReturnedNoRows) => {
            Err((StatusCode::NOT_FOUND, Json(json!({"detail": "User not found"}))))
        }
        Err(e) => Err(crate::common::db_err(e)),
    }
}

fn apply_user_patch(
    data_dir: &str,
    actor_id: i64,
    target_id: i64,
    role_opt: Option<String>,
    active_opt: Option<bool>,
) -> Result<Value, AuthErr> {
    let mut conn = crate::common::try_open_data_db(data_dir).map_err(crate::common::db_err)?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(crate::common::db_err)?;
    let (cur_role, cur_active) = load_user_role_active(&tx, target_id)?;
    let new_role = role_opt.unwrap_or_else(|| cur_role.clone());
    let new_active = active_opt.unwrap_or(cur_active);
    validate_user_patch(&tx, actor_id, target_id, &cur_role, cur_active, &new_role, new_active)?;

    let disabled_val: Option<String> = if new_active { None } else { Some(chrono::Utc::now().to_rfc3339()) };
    if new_role != cur_role || new_active != cur_active {
        tx.execute(
            "UPDATE users SET role = ?1, disabled_at = ?2, token_version = token_version + 1 WHERE id = ?3",
            rusqlite::params![new_role, disabled_val, target_id],
        )
        .map_err(crate::common::db_err)?;
        if !new_active {
            tx.execute(
                "UPDATE api_tokens SET revoked_at = CURRENT_TIMESTAMP WHERE created_by = ?1 AND revoked_at IS NULL",
                [target_id],
            )
            .map_err(crate::common::db_err)?;
        }
    }
    let updated = fetch_user_summary(&tx, target_id)?;
    tx.commit().map_err(crate::common::db_err)?;
    Ok(updated)
}

pub async fn patch_user_handler(
    State(state): State<AppState>,
    user: Option<Extension<AuthUser>>,
    headers: HeaderMap,
    Path(target_id): Path<i64>,
    Json(payload): Json<PatchUserIn>,
) -> Result<Json<Value>, AuthErr> {
    let actor = current_user(&state, user, &headers).await?;
    if actor.role != "admin" {
        return Err((StatusCode::FORBIDDEN, Json(json!({"detail": "admin role required"}))));
    }
    if let Some(ref r) = payload.role {
        if r != "admin" && r != "member" {
            return Err((
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(json!({"detail": "role must be 'member' or 'admin'"})),
            ));
        }
    }
    let active_opt = payload.active.or_else(|| payload.disabled.map(|d| !d));
    let data_dir = state.data_dir.clone();
    let dir_cache = data_dir.clone();
    let actor_id = actor.id;
    let role_opt = payload.role;
    let updated =
        tokio::task::spawn_blocking(move || apply_user_patch(&data_dir, actor_id, target_id, role_opt, active_opt))
            .await
            .map_err(join_err)??;
    invalidate_user_cache(&dir_cache, target_id);
    Ok(Json(updated))
}

#[derive(Deserialize, Default)]
pub struct CreateResetInviteIn {
    pub expires_hours: Option<i64>,
}

pub async fn create_reset_invite_handler(
    State(state): State<AppState>,
    user: Option<Extension<AuthUser>>,
    headers: HeaderMap,
    Path(target_id): Path<i64>,
    payload: Option<Json<CreateResetInviteIn>>,
) -> Result<(StatusCode, Json<Value>), AuthErr> {
    let actor = current_user(&state, user, &headers).await?;
    if actor.role != "admin" {
        return Err((StatusCode::FORBIDDEN, Json(json!({"detail": "admin role required"}))));
    }
    let hours = payload.and_then(|Json(p)| p.expires_hours).unwrap_or(DEFAULT_RESET_HOURS).clamp(1, MAX_RESET_HOURS);
    let code = format!("{RESET_CODE_PREFIX}{}", random_hex(24));
    let code_hash = sha256_hex(&code);
    let expires_at = (chrono::Utc::now() + chrono::Duration::hours(hours)).to_rfc3339();
    let data_dir = state.data_dir.clone();
    let actor_id = actor.id;
    let exp_db = expires_at.clone();
    let (id, email) = tokio::task::spawn_blocking(move || {
        let conn = crate::common::try_open_data_db(&data_dir).map_err(crate::common::db_err)?;
        let row = conn.query_row("SELECT email, disabled_at IS NOT NULL FROM users WHERE id = ?1", [target_id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? != 0))
        });
        let (email, disabled) = match row {
            Ok(r) => r,
            Err(rusqlite::Error::QueryReturnedNoRows) => {
                return Err((StatusCode::NOT_FOUND, Json(json!({"detail": "User not found"}))));
            }
            Err(e) => return Err(crate::common::db_err(e)),
        };
        if disabled {
            return Err((
                StatusCode::CONFLICT,
                Json(json!({"detail": "Reactivate user before issuing a password reset"})),
            ));
        }
        conn.execute(
            "INSERT INTO password_resets (user_id, code_hash, created_by, expires_at) VALUES (?1, ?2, ?3, ?4)",
            rusqlite::params![target_id, code_hash, actor_id, exp_db],
        )
        .map_err(crate::common::db_err)?;
        Ok::<_, AuthErr>((conn.last_insert_rowid(), email))
    })
    .await
    .map_err(join_err)??;
    Ok((
        StatusCode::CREATED,
        Json(json!({"id": id, "user_id": target_id, "email": email, "code": code, "expires_at": expires_at})),
    ))
}

#[derive(Deserialize)]
pub struct ResetPasswordIn {
    pub email: String,
    pub reset_code: String,
    pub password: String,
}

struct ResetRow {
    rid: i64,
    uid: i64,
    role: String,
    disabled: bool,
    old_tv: i64,
    expires_at: String,
    used_at: Option<String>,
}

fn find_valid_reset(tx: &rusqlite::Transaction<'_>, email: &str, reset_code: &str) -> Result<ResetRow, AuthErr> {
    let code_hash = sha256_hex(reset_code.trim());
    let row = tx.query_row(
        "SELECT r.id, u.id, u.role, u.disabled_at IS NOT NULL, u.token_version, r.expires_at, r.used_at \
         FROM password_resets r JOIN users u ON u.id = r.user_id \
         WHERE r.code_hash = ?1 AND lower(u.email) = ?2",
        rusqlite::params![code_hash, email],
        |r| {
            Ok(ResetRow {
                rid: r.get(0)?,
                uid: r.get(1)?,
                role: r.get(2)?,
                disabled: r.get::<_, i64>(3)? != 0,
                old_tv: r.get(4)?,
                expires_at: r.get(5)?,
                used_at: r.get(6)?,
            })
        },
    );
    match row {
        Ok(v) if !v.disabled && v.used_at.is_none() && !invite_expired(&v.expires_at) => Ok(v),
        Ok(_) | Err(rusqlite::Error::QueryReturnedNoRows) => {
            Err((StatusCode::FORBIDDEN, Json(json!({"detail": "Invalid or expired reset code"}))))
        }
        Err(e) => Err(crate::common::db_err(e)),
    }
}

fn consume_password_reset(
    data_dir: &str,
    email: &str,
    reset_code: &str,
    new_hash: &str,
) -> Result<(i64, String, i64), AuthErr> {
    let mut conn = crate::common::try_open_data_db(data_dir).map_err(crate::common::db_err)?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(crate::common::db_err)?;
    let row = find_valid_reset(&tx, email, reset_code)?;
    let new_tv = row.old_tv + 1;
    let now = chrono::Utc::now().to_rfc3339();
    tx.execute(
        "UPDATE users SET password_hash = ?1, token_version = ?2 WHERE id = ?3",
        rusqlite::params![new_hash, new_tv, row.uid],
    )
    .map_err(crate::common::db_err)?;
    tx.execute("UPDATE password_resets SET used_at = ?1 WHERE id = ?2", rusqlite::params![now, row.rid])
        .map_err(crate::common::db_err)?;
    tx.commit().map_err(crate::common::db_err)?;
    Ok((row.uid, row.role, new_tv))
}

pub async fn reset_password_handler(
    State(state): State<AppState>,
    peer: Option<ConnectInfo<SocketAddr>>,
    headers: HeaderMap,
    Json(payload): Json<ResetPasswordIn>,
) -> Result<Json<Value>, AuthErr> {
    let (client, email) = admit(peer, &headers, &payload.email)?;
    if payload.password.len() < MIN_PASSWORD_BYTES {
        return Err((StatusCode::UNPROCESSABLE_ENTITY, Json(json!({"detail": "Password must be >=8 chars"}))));
    }
    if payload.password.len() > MAX_PASSWORD_BYTES {
        return Err((StatusCode::UNPROCESSABLE_ENTITY, Json(json!({"detail": "Password must be <=256 bytes"}))));
    }
    let data_dir = state.data_dir.clone();
    let dir_cache = data_dir.clone();
    let email_clone = email.clone();
    let reset_code = payload.reset_code;
    let password = payload.password;
    let res = tokio::task::spawn_blocking(move || {
        let hash = hash_password(&password);
        consume_password_reset(&data_dir, &email_clone, &reset_code, &hash)
    })
    .await
    .map_err(join_err)?;
    let (uid, role, new_tv) = match res {
        Ok(v) => v,
        Err(e) => {
            limiter().fail(&client, &email, Instant::now());
            return Err(e);
        }
    };
    invalidate_user_cache(&dir_cache, uid);
    limiter().success(&client, &email);
    Ok(Json(token_response(uid, &email, &role, new_tv)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Mutex, OnceLock};
    static ENV_MUTEX: OnceLock<Mutex<()>> = OnceLock::new();
    fn env_lock() -> std::sync::MutexGuard<'static, ()> {
        ENV_MUTEX.get_or_init(|| Mutex::new(())).lock().unwrap()
    }

    const TEST_SECRET: &str = "test-auth-secret-0123456789abcdef";

    fn legacy_pbkdf2_hash(password: &str, it: u32) -> String {
        let salt = "0123456789abcdef0123456789abcdef";
        let mut dk = [0u8; 32];
        pbkdf2::pbkdf2_hmac::<Sha256>(password.as_bytes(), salt.as_bytes(), it, &mut dk);
        format!("pbkdf2_sha256${it}${salt}${}", hex::encode(dk))
    }

    #[test]
    fn password_roundtrip() {
        let h = hash_password("correct horse battery staple");
        assert!(h.starts_with("$argon2id$"), "new hashes must use Argon2id: {h}");
        assert!(verify_password("correct horse battery staple", &h));
        assert!(!verify_password("wrong", &h));
        assert!(!verify_password(&"a".repeat(MAX_PASSWORD_BYTES + 1), &h));
    }

    #[test]
    fn legacy_pbkdf2_verify_still_works() {
        let h = legacy_pbkdf2_hash("legacy-secret-pw", 10_000);
        assert!(verify_password("legacy-secret-pw", &h));
        assert!(!verify_password("wrong", &h));
        assert!(!verify_password("legacy-secret-pw", "pbkdf2_sha256$0$salt$deadbeef"));
        assert!(!verify_password("legacy-secret-pw", "unknown$1$2$3"));
    }

    #[test]
    fn dummy_hash_is_valid_argon2id() {
        assert!(dummy_hash().starts_with("$argon2id$"));
        assert!(!verify_password("not-the-dummy", dummy_hash()));
    }

    /// R43.21/R50.4: a lockout is scoped to (client, email) — user A's
    /// failures lock neither user B nor user A from another address.
    #[test]
    fn lockout_is_scoped_to_client_and_email() {
        let mut lim = Limiter::new(MAX_TRACKED);
        let now = Instant::now();
        for _ in 0..MAX_AUTH_FAILS {
            assert!(!lim.limited("10.0.0.1", "a@example.com", now));
            lim.fail("10.0.0.1", "a@example.com", now);
        }
        assert!(lim.limited("10.0.0.1", "a@example.com", now));
        assert!(lim.limited("10.0.0.1", " A@Example.com ", now), "email is normalised");
        assert!(!lim.limited("10.0.0.1", "b@example.com", now), "user B on the same address");
        assert!(!lim.limited("10.0.0.2", "a@example.com", now), "user A from another address");
        // The lockout ends, and the counter starts over.
        let later = now + AUTH_LOCKOUT + AUTH_WINDOW + Duration::from_secs(1);
        assert!(!lim.limited("10.0.0.1", "a@example.com", later));
        lim.fail("10.0.0.1", "a@example.com", later);
        assert!(!lim.limited("10.0.0.1", "a@example.com", later));
    }

    /// A good password clears the pair, not the client's spray counter.
    #[test]
    fn success_clears_pair_only() {
        let mut lim = Limiter::new(MAX_TRACKED);
        let now = Instant::now();
        for _ in 0..MAX_AUTH_FAILS - 1 {
            lim.fail("10.0.0.1", "a@example.com", now);
        }
        lim.success("10.0.0.1", "a@example.com");
        lim.fail("10.0.0.1", "a@example.com", now);
        assert!(!lim.limited("10.0.0.1", "a@example.com", now));
        assert_eq!(lim.map[&client_key("10.0.0.1")].fails, MAX_AUTH_FAILS);
    }

    /// A spray of random emails from one address stops at the client cap.
    #[test]
    fn spray_from_one_client_is_capped() {
        let mut lim = Limiter::new(MAX_TRACKED);
        let now = Instant::now();
        let mut tried = 0;
        for i in 0..10_000 {
            let email = format!("u{i}@example.com");
            if lim.limited("10.0.0.9", &email, now) {
                break;
            }
            lim.fail("10.0.0.9", &email, now);
            tried += 1;
        }
        assert_eq!(tried, MAX_CLIENT_FAILS);
        assert!(lim.map.len() <= MAX_CLIENT_FAILS as usize + 1);
        assert!(!lim.limited("10.0.0.10", "u0@example.com", now), "other clients unaffected");
    }

    /// Many clients x many emails never grow the map past its cap, and a
    /// live lockout survives the churn.
    #[test]
    fn map_is_globally_bounded() {
        let cap = 64;
        let mut lim = Limiter::new(cap);
        let now = Instant::now();
        for _ in 0..MAX_AUTH_FAILS {
            lim.fail("10.0.0.1", "victim@example.com", now);
        }
        for i in 0..5_000u32 {
            let client = format!("172.16.{}.{}", i / 256, i % 256);
            lim.fail(&client, &format!("x{i}@example.com"), now + Duration::from_millis(u64::from(i)));
            assert!(lim.map.len() <= cap, "map grew to {}", lim.map.len());
        }
        assert!(lim.limited("10.0.0.1", "victim@example.com", now + Duration::from_secs(5)));
    }

    #[test]
    fn client_id_ignores_proxy_headers_unless_trusted() {
        let _g = env_lock();
        let mut h = HeaderMap::new();
        h.insert("x-forwarded-for", "203.0.113.7, 10.0.0.1".parse().unwrap());
        let peer: SocketAddr = "192.0.2.5:4242".parse().unwrap();
        std::env::remove_var("ANCHOR_TRUSTED_PROXY");
        assert_eq!(client_id(Some(peer), &h), "192.0.2.5");
        assert_eq!(client_id(None, &h), "unknown");
        // R51.3: behind a trusted proxy, take the rightmost hop (proxy-appended),
        // never the client-spoofable leftmost hop.
        std::env::set_var("ANCHOR_TRUSTED_PROXY", "1");
        assert_eq!(client_id(Some(peer), &h), "10.0.0.1");

        // Trailing comma/whitespace and multiple XFF headers: still rightmost non-empty.
        let mut h2 = HeaderMap::new();
        h2.append("x-forwarded-for", "1.1.1.1, 2.2.2.2".parse().unwrap());
        h2.append("x-forwarded-for", "3.3.3.3, 198.51.100.9, ".parse().unwrap());
        assert_eq!(client_id(Some(peer), &h2), "198.51.100.9");

        // X-Real-IP fallback when XFF is absent.
        let mut h3 = HeaderMap::new();
        h3.insert("x-real-ip", " 198.51.100.5 ".parse().unwrap());
        assert_eq!(client_id(Some(peer), &h3), "198.51.100.5");

        std::env::remove_var("ANCHOR_TRUSTED_PROXY");
    }

    #[test]
    fn validate_auth_secret_enforces_min_length() {
        assert!(validate_auth_secret_value(None).is_ok());
        assert!(validate_auth_secret_value(Some("")).is_ok());
        assert!(validate_auth_secret_value(Some("   ")).is_ok());
        let short = "a".repeat(MIN_AUTH_SECRET_LEN - 1);
        let err = validate_auth_secret_value(Some(&short)).unwrap_err();
        assert!(err.contains("32"), "{err}");
        let padded_short = format!("  {short}  ");
        assert!(validate_auth_secret_value(Some(&padded_short)).is_err());
        let ok = "a".repeat(MIN_AUTH_SECRET_LEN);
        assert!(validate_auth_secret_value(Some(&ok)).is_ok());
    }

    #[test]
    fn token_hours_and_expiry_resist_overflow() {
        assert_eq!(parse_token_hours(None), DEFAULT_TOKEN_HOURS);
        assert_eq!(parse_token_hours(Some("not-a-number")), DEFAULT_TOKEN_HOURS);
        assert_eq!(parse_token_hours(Some("0")), 1);
        assert_eq!(parse_token_hours(Some("-42")), 1);
        assert_eq!(parse_token_hours(Some(&i64::MAX.to_string())), MAX_TOKEN_HOURS);
        assert_eq!(token_expiry(1_000, 2), 1_000 + 7_200);
        assert_eq!(token_expiry(i64::MAX, i64::MAX), i64::MAX);
        assert_eq!(token_expiry(1_000, i64::MAX), 1_000 + MAX_TOKEN_HOURS * 3600);
    }

    #[test]
    fn jwt_roundtrip() {
        let _g = env_lock();
        std::env::set_var("ANCHOR_AUTH_SECRET", "too-short");
        assert!(create_token(42, "a@b.c").is_err(), "short secret must be rejected");
        std::env::set_var("ANCHOR_AUTH_SECRET", TEST_SECRET);
        let t = create_token(42, "a@b.c").unwrap();
        let d = decode_token(&t).unwrap();
        assert_eq!(d["sub"], 42);
        std::env::remove_var("ANCHOR_AUTH_SECRET");
    }

    #[test]
    fn auth_flag() {
        let _g = env_lock();
        std::env::remove_var("ANCHOR_AUTH_SECRET");
        assert!(!auth_enabled());
        std::env::set_var("ANCHOR_AUTH_SECRET", "x");
        assert!(auth_enabled());
        std::env::remove_var("ANCHOR_AUTH_SECRET");
    }

    #[tokio::test]
    async fn middleware_blocks_unauthenticated_post() {
        use axum::body::Body;
        use axum::http::{Request, StatusCode};
        use tower::ServiceExt;
        let _g = env_lock();
        std::env::set_var("ANCHOR_AUTH_SECRET", TEST_SECRET);
        let dir = tempfile::tempdir().unwrap();
        let store = crate::secrets::SecretStore::new(dir.path().join("secrets.enc"));
        let svc = std::sync::Arc::new(crate::settings::SettingsService::new(store));
        let jobs = crate::jobs::JobManager::new();
        let embedder = std::sync::Arc::new(crate::embedder::Embedder::new(svc.clone()));
        let state = crate::health::AppState {
            data_dir: dir.path().to_string_lossy().to_string(),
            settings: svc,
            jobs,
            csrf_token: "test-csrf".to_string(),
            embedder,
            license: crate::license::shared_personal(),
        };
        let db_path = crate::db::resolve_db_path(&state.data_dir);
        let _ = crate::db::init_db(&db_path).unwrap();
        let app = axum::Router::new()
            .route("/sources", axum::routing::get(|| async { "ok" }).post(|| async { "ok" }))
            .route("/health", axum::routing::get(|| async { "ok" }))
            .layer(axum::middleware::from_fn_with_state(state.clone(), crate::auth::require_auth_middleware))
            .with_state(state);
        // POST without token → 401
        let req = Request::builder().uri("/sources").method("POST").body(Body::empty()).unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
        // R50.4: the 401 carries `{"detail"}` like every other error.
        let body = axum::body::to_bytes(resp.into_body(), 4096).await.unwrap();
        let v: Value = serde_json::from_slice(&body).expect("401 body is JSON");
        assert_eq!(v["detail"], "Not authenticated");
        let bad = Request::builder()
            .uri("/sources")
            .method("POST")
            .header("authorization", "Bearer not.a.token")
            .body(Body::empty())
            .unwrap();
        let resp = app.clone().oneshot(bad).await.unwrap();
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
        let body = axum::body::to_bytes(resp.into_body(), 4096).await.unwrap();
        let v: Value = serde_json::from_slice(&body).expect("401 body is JSON");
        assert_eq!(v["detail"], "Invalid or expired token");
        // A valid token for an account that doesn't exist is refused too.
        let ghost = create_token(999, "ghost@example.com").unwrap();
        let req = Request::builder()
            .uri("/sources")
            .method("GET")
            .header("authorization", format!("Bearer {ghost}"))
            .body(Body::empty())
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
        // R7.2: GET /sources is now protected when auth is on → 401
        let req2 = Request::builder().uri("/sources").method("GET").body(Body::empty()).unwrap();
        let resp2 = app.clone().oneshot(req2).await.unwrap();
        assert_eq!(resp2.status(), StatusCode::UNAUTHORIZED);
        // GET /health stays public
        let req3 = Request::builder().uri("/health").method("GET").body(Body::empty()).unwrap();
        let resp3 = app.clone().oneshot(req3).await.unwrap();
        assert_ne!(resp3.status(), StatusCode::UNAUTHORIZED);
        // GET / with frontend fallback should be public too
        std::env::remove_var("ANCHOR_AUTH_SECRET");
    }

    fn route_table_state() -> (tempfile::TempDir, crate::health::AppState) {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::secrets::SecretStore::new(dir.path().join("secrets.enc"));
        let svc = std::sync::Arc::new(crate::settings::SettingsService::new(store));
        let jobs = crate::jobs::JobManager::new();
        let embedder = std::sync::Arc::new(crate::embedder::Embedder::new(svc.clone()));
        let state = crate::health::AppState {
            data_dir: dir.path().to_string_lossy().to_string(),
            settings: svc,
            jobs,
            csrf_token: "test-csrf".to_string(),
            embedder,
            license: crate::license::shared_personal(),
        };
        let db_path = crate::db::resolve_db_path(&state.data_dir);
        let _ = crate::db::init_db(&db_path).unwrap();
        (dir, state)
    }

    /// R43.8: default-deny — with auth on, every `build_router` route 401s
    /// without a token except the `is_public_path` allowlist. Request-level
    /// (oneshot) against the real router; CSRF middleware is a no-op when
    /// auth is on, so 401s come from the auth layer alone.
    #[tokio::test]
    async fn route_table_default_deny() {
        use axum::body::Body;
        use axum::http::{Request, StatusCode};
        use tower::ServiceExt;
        let _g = env_lock();
        std::env::set_var("ANCHOR_AUTH_SECRET", TEST_SECRET);
        let (_dir, state) = route_table_state();
        let app = crate::routes::build_router(state);
        // Every registered route × its methods (`:id` params as `1`).
        let protected = [
            ("GET", "/sources"),
            ("POST", "/sources"),
            ("POST", "/sources/jira/projects"),
            ("POST", "/sources/rest/preview"),
            ("GET", "/sources/jobs"),
            ("GET", "/sources/jobs/running"),
            ("GET", "/sources/jobs/1"),
            ("POST", "/sources/jobs/1/cancel"),
            ("GET", "/sources/1"),
            ("PUT", "/sources/1"),
            ("DELETE", "/sources/1"),
            ("GET", "/sources/1/config"),
            ("POST", "/sources/1/sync"),
            ("POST", "/sources/1/reclassify"),
            ("GET", "/entities"),
            ("GET", "/entities/1"),
            ("PATCH", "/entities/1"),
            ("GET", "/entities/1/related"),
            ("POST", "/entities/1/dispute"),
            ("GET", "/entities/1/disputes"),
            ("GET", "/entities/1/conflicts"),
            ("POST", "/entities/1/conflicts"),
            ("DELETE", "/entities/1/conflicts/2"),
            ("GET", "/decisions"),
            ("GET", "/actions"),
            ("GET", "/items"),
            ("GET", "/items/1"),
            ("PATCH", "/items/1"),
            ("GET", "/items/1/outline"),
            ("GET", "/media/abc"),
            ("GET", "/entities/1/context"),
            ("GET", "/glossary"),
            ("POST", "/glossary"),
            ("DELETE", "/glossary/1"),
            ("GET", "/projects"),
            ("POST", "/projects"),
            ("GET", "/projects/default"),
            ("GET", "/projects/1"),
            ("PATCH", "/projects/1"),
            ("DELETE", "/projects/1"),
            ("GET", "/sections"),
            ("GET", "/sections/1/chunks"),
            ("GET", "/nodes/1"),
            ("GET", "/tags"),
            ("GET", "/tags/1/chunks"),
            ("POST", "/qa"),
            ("POST", "/qa/public"),
            ("POST", "/qa/search"),
            ("GET", "/settings"),
            ("PUT", "/settings"),
            ("POST", "/settings/test-connection"),
            ("GET", "/system/status"),
            ("GET", "/system/license"),
            ("PUT", "/system/license"),
            ("GET", "/system/onboarding"),
            ("GET", "/system/update"),
            ("GET", "/system/errors"),
            ("GET", "/system/errors/summary"),
            ("POST", "/system/errors/dismiss"),
            ("POST", "/system/errors/restore"),
            ("GET", "/system/fs"),
            ("GET", "/system/mcp"),
            ("GET", "/system/mcp/clients"),
            ("POST", "/system/mcp/connect"),
            ("POST", "/system/mcp/disconnect"),
            ("GET", "/system/logs"),
            ("GET", "/system/logs/anchorcore.log"),
            ("POST", "/system/ollama/start"),
            ("POST", "/system/ollama/pull"),
            ("GET", "/system/ollama/pulls"),
            ("GET", "/system/skills/foo"),
            ("GET", "/system/skills/install-targets"),
            ("POST", "/system/skills/foo/install"),
            ("GET", "/auth/me"),
            ("GET", "/auth/invites"),
            ("POST", "/auth/invites"),
            ("DELETE", "/auth/invites/1"),
            ("GET", "/auth/tokens"),
            ("POST", "/auth/tokens"),
            ("DELETE", "/auth/tokens/1"),
            ("POST", "/mcp"),
            ("POST", "/backup/export"),
            ("POST", "/backup/import"),
            // Unknown paths: the old hole (any non-API GET was public).
            ("GET", "/login"),
            ("GET", "/items2"),
            ("GET", "/favicon.ico"),
            ("GET", "/nope.txt"),
            ("HEAD", "/items"),
            ("POST", "/items"),
        ];
        for (method, uri) in protected {
            let req = Request::builder().uri(uri).method(method).body(Body::empty()).unwrap();
            let resp = app.clone().oneshot(req).await.unwrap();
            assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "{method} {uri} must require auth");
        }
        // The allowlist stays reachable without a token.
        let public = [
            ("GET", "/health"),
            ("HEAD", "/health"),
            ("GET", "/csrf"),
            ("GET", "/auth/status"),
            ("POST", "/auth/signup"),
            ("POST", "/auth/login"),
            ("GET", "/"),
            ("HEAD", "/"),
            ("GET", "/index.html"),
            ("GET", "/favicon.svg"),
            ("GET", "/assets/missing-xyz.js"), // public path, 404s in fallback
            ("OPTIONS", "/sources"),
            ("OPTIONS", "/qa"),
            ("OPTIONS", "/items"),
        ];
        for (method, uri) in public {
            let req = Request::builder().uri(uri).method(method).body(Body::empty()).unwrap();
            let resp = app.clone().oneshot(req).await.unwrap();
            assert_ne!(resp.status(), StatusCode::UNAUTHORIZED, "{method} {uri} must stay public");
        }
        std::env::remove_var("ANCHOR_AUTH_SECRET");
    }

    /// R43.8: direct method×path corners the router can't reach (405s).
    #[test]
    fn public_path_method_corners() {
        use axum::http::Method;
        assert!(is_public_path("/assets/app.js", &Method::HEAD));
        assert!(is_public_path("/favicon.svg", &Method::HEAD));
        assert!(!is_public_path("/", &Method::POST));
        assert!(!is_public_path("/index.html", &Method::POST));
        // Explicit endpoints are public for any method (the router 405s
        // unregistered ones); only /auth/me among /auth/* needs a token.
        assert!(is_public_path("/health", &Method::DELETE));
        assert!(!is_public_path("/auth/me", &Method::GET));
        assert!(!is_public_path("/pii", &Method::GET));
        assert!(!is_public_path("/mcp", &Method::GET));
    }
}
