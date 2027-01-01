//! R19.1 (B59) + v1.8.1: Team edition license check — offline, no phone-home.
//!
//! Format-compatible with the issuer `scripts/make_license.py` and the
//! `anchorcore-licensing` Worker.
//!
//! The Personal local app never touches license gating (`ANCHOR_EDITION` unset
//! or not `"team"`): it stays 100% key-free.
//!
//! The Docker/Team image sets `ANCHOR_EDITION=team`. Unlicensed or trial-expired
//! Team containers still boot cleanly (no crash-loop) and gate API/MCP routes
//! with `402 Payment Required` (`code: "license_required"`) until an Admin
//! activates a key via `PUT /system/license` (saved to `{data_dir}/license.json`
//! with `0o600` permissions, hot-reloaded) or mounts `ANCHOR_LICENSE_FILE` /
//! `ANCHOR_LICENSE`. Paid licenses carry perpetual fallback (`Lapsed` keeps
//! running); trial keys (`"trial": "true"`) hard-expire (`TrialExpired`).
//!
//! License file format (JSON):
//!
//! ```json
//! {"payload": {"org": "...", "edition": "team", "issued": "YYYY-MM-DD",
//!              "maintenance_until": "YYYY-MM-DD", "key_id": "...",
//!              "trial": "true"},
//!  "signature": "<base64 ed25519 over canonical JSON of payload>"}
//! ```
//!
//! Canonical form is Python `json.dumps(payload, sort_keys=True,
//! separators=(",", ":"))` — sorted keys, no spaces, non-ASCII escaped as
//! `\uXXXX` (surrogate pairs above U+FFFF), and every payload value is a JSON
//! string. [`py_canonical`] reproduces that byte-for-byte.

use axum::{
    extract::{Request, State},
    http::{HeaderMap, Method, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    Extension, Json,
};
use base64::Engine as _;
use chrono::NaiveDate;
use ed25519_dalek::{Signature, VerifyingKey};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use crate::auth::AuthUser;
use crate::health::AppState;

pub const TEAM_EDITION: &str = "team";
pub const PERSONAL_EDITION: &str = "personal";
pub const LICENSE_FILENAME: &str = "license.json";
const MAX_LICENSE_BYTES: usize = 64 * 1024;

/// Ed25519 public key(s), raw 32-byte hex. The private half lives with the
/// seller only — it must never be committed. Rotate by appending and matching
/// `key_id` prefixes in `make_license.py`.
pub const PUBLIC_KEYS_HEX: &[&str] =
    &["95c98436453fbab0184dc8f947120041d362027f155b09dc2e6df144e53aae76"];

pub fn is_team_edition() -> bool {
    std::env::var("ANCHOR_EDITION")
        .map(|v| v.trim().eq_ignore_ascii_case(TEAM_EDITION))
        .unwrap_or(false)
}

pub fn edition_name(is_team: bool) -> &'static str {
    if is_team { TEAM_EDITION } else { PERSONAL_EDITION }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LicenseStatus {
    Ok,
    Lapsed,
    Missing,
    Invalid,
    TrialExpired,
}

impl LicenseStatus {
    pub fn allows_running(self) -> bool {
        matches!(self, Self::Ok | Self::Lapsed)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Lapsed => "lapsed",
            Self::Missing => "missing",
            Self::Invalid => "invalid",
            Self::TrialExpired => "trial_expired",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LicenseResult {
    pub status: LicenseStatus,
    pub org: Option<String>,
    pub maintenance_until: Option<String>,
    pub is_trial: bool,
    pub message: String,
}

impl LicenseResult {
    pub fn missing(msg: impl Into<String>) -> Self {
        Self {
            status: LicenseStatus::Missing,
            org: None,
            maintenance_until: None,
            is_trial: false,
            message: msg.into(),
        }
    }

    /// Re-evaluate an `Ok` result against `today` so a running container
    /// rolls over at midnight without re-verifying Ed25519 on every request.
    pub fn with_date(&self, today: NaiveDate) -> Self {
        if self.status != LicenseStatus::Ok {
            return self.clone();
        }
        let Some(until) = self.maintenance_until.as_deref().and_then(parse_iso_date) else {
            return self.clone();
        };
        if until >= today {
            return self.clone();
        }
        let mut rolled = self.clone();
        if self.is_trial {
            rolled.status = LicenseStatus::TrialExpired;
            rolled.message = format!("trial license expired {until} — activate a paid Team license to continue");
        } else {
            rolled.status = LicenseStatus::Lapsed;
            rolled.message = format!("maintenance expired {until} — app runs, support/updates lapsed");
        }
        rolled
    }

    pub fn to_json(&self) -> Value {
        json!({
            "status": self.status.as_str(),
            "org": self.org,
            "maintenance_until": self.maintenance_until,
            "trial": self.is_trial,
            "message": self.message,
            "license_required": !self.status.allows_running(),
        })
    }
}

#[derive(Debug, Clone)]
pub struct LicenseState {
    pub team: bool,
    pub result: LicenseResult,
}

impl LicenseState {
    pub fn personal() -> Self {
        Self {
            team: false,
            result: LicenseResult::missing("personal edition"),
        }
    }

    pub fn team_with(result: LicenseResult) -> Self {
        Self { team: true, result }
    }

    pub fn load_for_dir(data_dir: &Path) -> Self {
        if !is_team_edition() {
            return Self::personal();
        }
        let result = load_license(data_dir);
        log_license_status(&result);
        Self::team_with(result)
    }

    pub fn effective_result(&self) -> LicenseResult {
        self.result.with_date(chrono::Utc::now().date_naive())
    }
}

pub type SharedLicense = Arc<RwLock<LicenseState>>;

pub fn shared_personal() -> SharedLicense {
    Arc::new(RwLock::new(LicenseState::personal()))
}

pub fn shared_for_dir(data_dir: &Path) -> SharedLicense {
    Arc::new(RwLock::new(LicenseState::load_for_dir(data_dir)))
}

fn log_license_status(result: &LicenseResult) {
    match result.status {
        LicenseStatus::Ok => tracing::info!("Team license: {}", result.message),
        LicenseStatus::Lapsed => tracing::warn!("Team license lapsed: {}", result.message),
        LicenseStatus::TrialExpired => tracing::warn!(
            "Team trial license expired ({}) — API/MCP gated until an admin activates a paid Team license in the web UI or mounts ANCHOR_LICENSE_FILE",
            result.message
        ),
        LicenseStatus::Missing | LicenseStatus::Invalid => tracing::warn!(
            "Team edition running unlicensed ({}) — API/MCP gated until an admin activates a license in the web UI or mounts ANCHOR_LICENSE_FILE",
            result.message
        ),
    }
}

fn invalid(msg: impl Into<String>) -> LicenseResult {
    LicenseResult {
        status: LicenseStatus::Invalid,
        org: None,
        maintenance_until: None,
        is_trial: false,
        message: msg.into(),
    }
}

fn parse_iso_date(s: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()
}

/// Python `json.dumps(s, ensure_ascii=True)` string escaping: `"` and `\`
/// special-cased, `\b \t \n \f \r` shortcuts, `\uXXXX` for control chars and
/// everything above a tilde, surrogate pairs above U+FFFF.
fn py_json_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{08}' => out.push_str("\\b"),
            '\u{09}' => out.push_str("\\t"),
            '\u{0a}' => out.push_str("\\n"),
            '\u{0c}' => out.push_str("\\f"),
            '\u{0d}' => out.push_str("\\r"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c if (c as u32) > 0x7e => {
                let cp = c as u32;
                if cp > 0xffff {
                    let v = cp - 0x10000;
                    out.push_str(&format!(
                        "\\u{:04x}\\u{:04x}",
                        0xd800 + (v >> 10),
                        0xdc00 + (v & 0x3ff)
                    ));
                } else {
                    out.push_str(&format!("\\u{:04x}", cp));
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Canonical bytes of a flat string map exactly like the signed Python form.
fn py_canonical(payload: &Map<String, Value>) -> Result<Vec<u8>, String> {
    let mut keys: Vec<&String> = payload.keys().collect();
    keys.sort();
    let mut out = String::from("{");
    for (i, k) in keys.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let v = payload[*k]
            .as_str()
            .ok_or_else(|| format!("non-string payload field {k}"))?;
        out.push_str(&py_json_string(k));
        out.push(':');
        out.push_str(&py_json_string(v));
    }
    out.push('}');
    Ok(out.into_bytes())
}

fn decode_key(hex_str: &str) -> Option<VerifyingKey> {
    let bytes: [u8; 32] = hex::decode(hex_str).ok()?.try_into().ok()?;
    VerifyingKey::from_bytes(&bytes).ok()
}

fn any_key_verifies(canonical: &[u8], sig: &Signature, keys: &[&str]) -> bool {
    keys.iter()
        .filter_map(|h| decode_key(h))
        .any(|vk| vk.verify_strict(canonical, sig).is_ok())
}

/// Debug-only test hook (`ANCHOR_TEST_LICENSE_PUBKEY`), compiled out in release
/// builds so production binaries trust only `PUBLIC_KEYS_HEX`.
fn default_public_keys() -> Vec<String> {
    #[cfg(debug_assertions)]
    if let Ok(k) = std::env::var("ANCHOR_TEST_LICENSE_PUBKEY") {
        let trimmed = k.trim();
        if !trimmed.is_empty() {
            return vec![trimmed.to_string()];
        }
    }
    PUBLIC_KEYS_HEX.iter().map(|s| (*s).to_string()).collect()
}

/// Parse the license document; refuses non-team editions and bad signatures.
fn parse_doc(raw: &str) -> Result<(Map<String, Value>, Signature), String> {
    let doc: Value = serde_json::from_str(raw).map_err(|e| format!("malformed license: {e}"))?;
    let payload = doc
        .get("payload")
        .and_then(|v| v.as_object())
        .ok_or("malformed license: missing payload")?
        .clone();
    if payload.get("edition").and_then(|v| v.as_str()) != Some(TEAM_EDITION) {
        return Err("malformed license: not a team license".into());
    }
    let sig_b64 = doc
        .get("signature")
        .and_then(|v| v.as_str())
        .ok_or("malformed license: missing signature")?;
    let sig_bytes = base64::engine::general_purpose::STANDARD
        .decode(sig_b64)
        .map_err(|e| format!("malformed license: bad signature encoding: {e}"))?;
    let sig = Signature::from_slice(&sig_bytes)
        .map_err(|e| format!("malformed license: bad signature: {e}"))?;
    Ok((payload, sig))
}

/// Verify a license document. Pure function — no env, no I/O (except debug test pubkey when `public_keys_hex` is `None`).
pub fn verify_license(
    raw: Option<&str>,
    public_keys_hex: Option<&[&str]>,
    today: Option<NaiveDate>,
) -> LicenseResult {
    let day = today.unwrap_or_else(|| chrono::Utc::now().date_naive());
    let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return LicenseResult::missing("no license provided");
    };
    let (payload, sig) = match parse_doc(raw) {
        Ok(v) => v,
        Err(e) => return invalid(e),
    };
    let Some(until) = payload
        .get("maintenance_until")
        .and_then(|v| v.as_str())
        .and_then(parse_iso_date)
    else {
        return invalid("malformed license: bad maintenance_until");
    };
    let org = payload
        .get("org")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown")
        .to_string();
    let is_trial = payload.get("trial").and_then(|v| v.as_str()) == Some("true");
    let canonical = match py_canonical(&payload) {
        Ok(c) => c,
        Err(e) => return invalid(e),
    };
    let owned_keys;
    let keys: Vec<&str> = match public_keys_hex {
        Some(k) => k.to_vec(),
        None => {
            owned_keys = default_public_keys();
            owned_keys.iter().map(String::as_str).collect()
        }
    };
    if keys.is_empty() {
        return invalid("no valid public key configured");
    }
    if !any_key_verifies(&canonical, &sig, &keys) {
        return LicenseResult {
            status: LicenseStatus::Invalid,
            org: Some(org),
            maintenance_until: Some(until.to_string()),
            is_trial,
            message: "signature mismatch".into(),
        };
    }
    build_verified_result(org, until, is_trial, day)
}

fn build_verified_result(org: String, until: NaiveDate, is_trial: bool, day: NaiveDate) -> LicenseResult {
    if until < day {
        let (status, message) = if is_trial {
            (
                LicenseStatus::TrialExpired,
                format!("trial license expired {until} — activate a paid Team license to continue"),
            )
        } else {
            (
                LicenseStatus::Lapsed,
                format!("maintenance expired {until} — app runs, support/updates lapsed"),
            )
        };
        return LicenseResult {
            status,
            org: Some(org),
            maintenance_until: Some(until.to_string()),
            is_trial,
            message,
        };
    }
    let message = if is_trial {
        format!("trial license for {org} until {until}")
    } else {
        format!("licensed to {org} until {until}")
    };
    LicenseResult {
        status: LicenseStatus::Ok,
        org: Some(org),
        maintenance_until: Some(until.to_string()),
        is_trial,
        message,
    }
}

fn failure_priority(status: LicenseStatus) -> u8 {
    match status {
        LicenseStatus::TrialExpired => 3,
        LicenseStatus::Invalid => 2,
        LicenseStatus::Missing => 1,
        LicenseStatus::Ok | LicenseStatus::Lapsed => 0,
    }
}

/// Pick the best candidate across `{data_dir}/license.json`, `ANCHOR_LICENSE_FILE`,
/// and `ANCHOR_LICENSE`.
///
/// Runnable licenses (`Ok` / `Lapsed`) always beat non-runnable ones; among
/// runnable keys, the latest `maintenance_until` wins, preferring paid over
/// trial on ties. That lets an in-app paste/drop upgrade an older mounted trial
/// key without editing `docker-compose.yml`.
pub fn select_best_license(candidates: Vec<LicenseResult>) -> LicenseResult {
    let best_runnable = candidates
        .iter()
        .filter(|c| c.status.allows_running())
        .max_by_key(|c| (c.maintenance_until.as_deref().and_then(parse_iso_date), !c.is_trial))
        .cloned();
    if let Some(winner) = best_runnable {
        return winner;
    }
    candidates
        .into_iter()
        .max_by_key(|c| (failure_priority(c.status), c.maintenance_until.as_deref().and_then(parse_iso_date)))
        .unwrap_or_else(|| LicenseResult::missing("no license provided"))
}

fn read_file_candidate(path: &Path, keys: Option<&[&str]>, today: Option<NaiveDate>) -> LicenseResult {
    match std::fs::read_to_string(path) {
        Ok(raw) => verify_license(Some(&raw), keys, today),
        Err(e) => LicenseResult::missing(format!("cannot read {}: {e}", path.display())),
    }
}

/// Resolve Team license across `{data_dir}/license.json`, `ANCHOR_LICENSE_FILE`,
/// and `ANCHOR_LICENSE`.
pub fn load_license(data_dir: &Path) -> LicenseResult {
    load_license_with(data_dir, None, None)
}

fn load_license_with(data_dir: &Path, keys: Option<&[&str]>, today: Option<NaiveDate>) -> LicenseResult {
    let mut candidates = Vec::new();
    let stored = data_dir.join(LICENSE_FILENAME);
    if stored.exists() {
        candidates.push(read_file_candidate(&stored, keys, today));
    }
    if let Ok(path) = std::env::var("ANCHOR_LICENSE_FILE") {
        let trimmed = path.trim();
        if !trimmed.is_empty() {
            candidates.push(read_file_candidate(Path::new(trimmed), keys, today));
        }
    }
    if let Ok(inline) = std::env::var("ANCHOR_LICENSE") {
        if !inline.trim().is_empty() {
            candidates.push(verify_license(Some(&inline), keys, today));
        }
    }
    select_best_license(candidates)
}

/// Read from `ANCHOR_LICENSE_FILE` (path) or `ANCHOR_LICENSE` (inline JSON).
pub fn load_license_from_env() -> LicenseResult {
    let mut candidates = Vec::new();
    if let Ok(path) = std::env::var("ANCHOR_LICENSE_FILE") {
        let trimmed = path.trim();
        if !trimmed.is_empty() {
            candidates.push(read_file_candidate(Path::new(trimmed), None, None));
        }
    }
    if let Ok(inline) = std::env::var("ANCHOR_LICENSE") {
        if !inline.trim().is_empty() {
            candidates.push(verify_license(Some(&inline), None, None));
        }
    }
    select_best_license(candidates)
}

// --- Team license gate middleware + HTTP API ---

fn is_license_exempt(path: &str, method: &Method) -> bool {
    if *method == Method::OPTIONS {
        return true;
    }
    if path == "/health" || path == "/csrf" || path == "/auth" || path.starts_with("/auth/") {
        return true;
    }
    if path == "/system/license" && matches!(*method, Method::GET | Method::HEAD | Method::PUT) {
        return true;
    }
    if path == "/system/status" && matches!(*method, Method::GET | Method::HEAD) {
        return true;
    }
    if matches!(*method, Method::GET | Method::HEAD) {
        return path == "/" || path == "/index.html" || path == "/favicon.svg" || path.starts_with("/assets/");
    }
    false
}

/// Middleware gate for Team edition: Personal edition is a zero-cost pass-through.
/// When `ANCHOR_EDITION=team` and no runnable license is active (`Missing`,
/// `Invalid`, or `TrialExpired`), non-exempt API & `/mcp` routes answer
/// `402 Payment Required` (`code: "license_required"`).
pub async fn team_license_middleware(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let blocked = {
        let guard = state.license.read().unwrap_or_else(|e| e.into_inner());
        if !guard.team {
            None
        } else {
            let eff = guard.effective_result();
            (!eff.status.allows_running()).then_some(eff)
        }
    };
    let Some(eff) = blocked else {
        return next.run(request).await;
    };
    if is_license_exempt(request.uri().path(), request.method()) {
        return next.run(request).await;
    }
    (
        StatusCode::PAYMENT_REQUIRED,
        Json(json!({
            "detail": eff.message,
            "code": "license_required",
            "status": eff.status.as_str(),
        })),
    )
        .into_response()
}

/// Fast in-memory snapshot for `TeamLicenseGate` (zero DB/Ollama I/O).
pub async fn get_handler(State(state): State<AppState>) -> Json<Value> {
    let (team, eff) = {
        let guard = state.license.read().unwrap_or_else(|e| e.into_inner());
        (guard.team, guard.effective_result())
    };
    Json(status_payload(team, &eff))
}

pub(crate) fn status_payload(team: bool, eff: &LicenseResult) -> Value {
    if !team {
        return json!({
            "edition": PERSONAL_EDITION,
            "license": Value::Null,
            "license_required": false,
        });
    }
    json!({
        "edition": TEAM_EDITION,
        "license": eff.to_json(),
        "license_required": !eff.status.allows_running(),
    })
}

type ApiErr = (StatusCode, Json<Value>);

fn err_resp(status: StatusCode, detail: impl Into<String>) -> ApiErr {
    (status, Json(json!({"detail": detail.into()})))
}

fn extract_raw_license(body: &Value) -> Result<String, ApiErr> {
    let raw = if let Some(inner) = body.get("license") {
        if let Some(s) = inner.as_str() {
            s.to_string()
        } else if inner.is_object() {
            serde_json::to_string(inner).map_err(|e| err_resp(StatusCode::UNPROCESSABLE_ENTITY, e.to_string()))?
        } else {
            return Err(err_resp(StatusCode::UNPROCESSABLE_ENTITY, "license must be a JSON string or object"));
        }
    } else if body.is_object() {
        serde_json::to_string(body).map_err(|e| err_resp(StatusCode::UNPROCESSABLE_ENTITY, e.to_string()))?
    } else {
        return Err(err_resp(StatusCode::UNPROCESSABLE_ENTITY, "expected a license JSON object"));
    };
    if raw.len() > MAX_LICENSE_BYTES {
        return Err(err_resp(StatusCode::UNPROCESSABLE_ENTITY, "license file is too large"));
    }
    Ok(raw)
}

fn check_put_access(state: &AppState, headers: &HeaderMap, user: Option<&AuthUser>) -> Result<(), ApiErr> {
    let is_team = state.license.read().unwrap_or_else(|e| e.into_inner()).team;
    if !is_team {
        return Err(err_resp(StatusCode::NOT_FOUND, "License activation is only available in Team edition"));
    }
    if !crate::read_gate::caller_is_ui(headers) {
        return Err(err_resp(
            StatusCode::FORBIDDEN,
            "Only an administrator in the AnchorCore web UI can activate or replace a Team license",
        ));
    }
    if crate::auth::auth_enabled() && user.map(|u| u.role.as_str()) != Some("admin") {
        return Err(err_resp(StatusCode::FORBIDDEN, "admin role required"));
    }
    Ok(())
}

fn license_write_err(err: String) -> ApiErr {
    let lower = err.to_ascii_lowercase();
    if lower.contains("busy") || lower.contains("read-only") || lower.contains("permission denied") {
        return err_resp(
            StatusCode::CONFLICT,
            format!(
                "Cannot write {LICENSE_FILENAME} inside data_dir ({err}). \
                 If you bind-mounted a license file into /data/license.json, mount it at \
                 /etc/anchorcore/license.json with ANCHOR_LICENSE_FILE instead."
            ),
        );
    }
    err_resp(StatusCode::INTERNAL_SERVER_ERROR, err)
}

/// `PUT /system/license` — Team admin + UI capability token only.
/// Verifies the Ed25519 signature, rejects invalid/expired keys with 422,
/// writes `{data_dir}/license.json` atomically with `0o600`, hot-reloads
/// `AppState`, and records a `system_events` audit entry.
pub async fn put_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    user: Option<Extension<AuthUser>>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiErr> {
    check_put_access(&state, &headers, user.as_ref().map(|e| &e.0))?;
    let raw = extract_raw_license(&body)?;
    let verified = verify_license(Some(&raw), None, None);
    if !verified.status.allows_running() {
        return Err((
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({
                "detail": verified.message,
                "status": verified.status.as_str(),
            })),
        ));
    }
    let data_dir = PathBuf::from(&state.data_dir);
    let write_dir = data_dir.clone();
    let raw_bytes = raw.into_bytes();
    tokio::task::spawn_blocking(move || {
        crate::secrets::write_private_atomic(&write_dir.join(LICENSE_FILENAME), &raw_bytes)
    })
    .await
    .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
    .map_err(license_write_err)?;

    let active = load_license(&data_dir);
    {
        let mut guard = state.license.write().unwrap_or_else(|e| e.into_inner());
        guard.result = active.clone();
    }
    log_license_status(&active);
    let actor = user
        .as_ref()
        .map(|u| u.0.email.clone())
        .unwrap_or_else(|| "ui".to_string());
    let msg = format!("Team license activated: {}", active.message);
    let detail = format!(
        "status={} trial={} org={} until={} by={}",
        active.status.as_str(),
        active.is_trial,
        active.org.as_deref().unwrap_or(""),
        active.maintenance_until.as_deref().unwrap_or(""),
        actor
    );
    let _ = crate::pipeline::run_db(&state.data_dir, move |conn| {
        conn.execute(
            "INSERT INTO system_events (component, level, message, detail) VALUES ('license', 'info', ?1, ?2)",
            rusqlite::params![msg, detail],
        )
        .map(|_| ())
        .map_err(|e| e.to_string())
    })
    .await;
    Ok(Json(status_payload(true, &active)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    // Throwaway keypair used only to produce these fixtures with the real
    // issuer (`python scripts/make_license.py`); not the production key.
    const TEST_PUB: &str = "ac7dbe211334819eb697b35f8aec9c9ea32015eb96dca7cb36adaa1c85b50a72";

    // Issued with `--org "B59 T\u00ebst \ud83d\ude80 SAS"` (non-ASCII + surrogate pair).
    const VALID: &str = r#"{"payload": {"org": "B59 T\u00ebst \ud83d\ude80 SAS", "edition": "team", "issued": "2026-10-10", "maintenance_until": "2027-10-10", "key_id": "ac7dbe21"}, "signature": "fHlWcVaIFWsPzW97ye+snoTgotBdeL03zUb9ifG3IwmEKKv93u1DkxOiD3go5qrBYbyu7NXm6Ttf72MjRac8DQ=="}"#;
    const LAPSED: &str = r#"{"payload": {"org": "B59 T\u00ebst \ud83d\ude80 SAS", "edition": "team", "issued": "2026-10-10", "maintenance_until": "2025-10-10", "key_id": "ac7dbe21"}, "signature": "N6JWHaazyGDWWdGPUgdO0vdryg3y3BzXsmJIONxm5wME7eVcdysWHuWiPq3wRP7cZNfM/XX4QLM8+cOM9Q/CCw=="}"#;

    fn day(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    fn sign_fixture(seed: [u8; 32], org: &str, until: &str, trial: bool) -> (String, String) {
        let sk = SigningKey::from_bytes(&seed);
        let pub_hex = hex::encode(sk.verifying_key().to_bytes());
        let mut payload = Map::new();
        payload.insert("org".into(), Value::String(org.into()));
        payload.insert("edition".into(), Value::String("team".into()));
        payload.insert("issued".into(), Value::String("2026-10-10".into()));
        payload.insert("maintenance_until".into(), Value::String(until.into()));
        payload.insert("key_id".into(), Value::String(pub_hex[..8].into()));
        if trial {
            payload.insert("trial".into(), Value::String("true".into()));
        }
        let canonical = py_canonical(&payload).unwrap();
        let sig = sk.sign(&canonical);
        let sig_b64 = base64::engine::general_purpose::STANDARD.encode(sig.to_bytes());
        let doc = json!({"payload": payload, "signature": sig_b64}).to_string();
        (pub_hex, doc)
    }

    #[test]
    fn python_canonical_matches_issuer_bytes() {
        let (payload, _sig) = parse_doc(VALID).unwrap();
        let canonical = String::from_utf8(py_canonical(&payload).unwrap()).unwrap();
        assert_eq!(
            canonical,
            r#"{"edition":"team","issued":"2026-10-10","key_id":"ac7dbe21","maintenance_until":"2027-10-10","org":"B59 T\u00ebst \ud83d\ude80 SAS"}"#
        );
    }

    #[test]
    fn python_string_escaping() {
        assert_eq!(
            py_json_string("B59 T\u{eb}st \u{1f680} SAS"),
            r#""B59 T\u00ebst \ud83d\ude80 SAS""#
        );
        assert_eq!(
            py_json_string("\"\n\t\\\u{7f}\u{e9}"),
            r#""\"\n\t\\\u007f\u00e9""#
        );
        assert_eq!(py_json_string("\u{08}\u{0c}\u{0d}"), r#""\b\f\r""#);
    }

    #[test]
    fn valid_license_ok() {
        let r = verify_license(Some(VALID), Some(&[TEST_PUB]), Some(day(2026, 10, 10)));
        assert_eq!(r.status, LicenseStatus::Ok);
        assert!(!r.is_trial);
        assert_eq!(r.org.as_deref(), Some("B59 T\u{eb}st \u{1f680} SAS"));
        assert_eq!(r.maintenance_until.as_deref(), Some("2027-10-10"));
    }

    #[test]
    fn lapsed_after_maintenance_date() {
        let r = verify_license(Some(VALID), Some(&[TEST_PUB]), Some(day(2028, 1, 1)));
        assert_eq!(r.status, LicenseStatus::Lapsed);
        assert!(!r.is_trial);
        assert!(r.status.allows_running());
    }

    #[test]
    fn lapsed_fixture_within_original_window() {
        let r = verify_license(Some(LAPSED), Some(&[TEST_PUB]), Some(day(2026, 10, 10)));
        assert_eq!(r.status, LicenseStatus::Lapsed);
        assert!(r.status.allows_running());
    }

    #[test]
    fn trial_key_active_then_hard_expires() {
        let (pub_hex, doc) = sign_fixture([7u8; 32], "Trial Org", "2026-10-24", true);
        let active = verify_license(Some(&doc), Some(&[pub_hex.as_str()]), Some(day(2026, 10, 24)));
        assert_eq!(active.status, LicenseStatus::Ok);
        assert!(active.is_trial);
        assert!(active.status.allows_running());

        let expired = verify_license(Some(&doc), Some(&[pub_hex.as_str()]), Some(day(2026, 10, 25)));
        assert_eq!(expired.status, LicenseStatus::TrialExpired);
        assert!(expired.is_trial);
        assert!(!expired.status.allows_running());

        // Live rollover via with_date also hard-expires trials and lapses paid keys.
        let rolled = active.with_date(day(2026, 10, 25));
        assert_eq!(rolled.status, LicenseStatus::TrialExpired);
        let paid = verify_license(Some(VALID), Some(&[TEST_PUB]), Some(day(2026, 10, 10)));
        assert_eq!(paid.with_date(day(2028, 1, 1)).status, LicenseStatus::Lapsed);
    }

    #[test]
    fn select_best_prefers_latest_runnable_and_paid_over_trial() {
        let (pub_hex, trial_old) = sign_fixture([9u8; 32], "Acme", "2026-10-24", true);
        let (_, paid_same) = sign_fixture([9u8; 32], "Acme", "2026-10-24", false);
        let (_, paid_new) = sign_fixture([9u8; 32], "Acme", "2027-10-24", false);
        let (_, trial_expired) = sign_fixture([9u8; 32], "Acme", "2026-10-01", true);

        let d = day(2026, 10, 15);
        let r_trial = verify_license(Some(&trial_old), Some(&[pub_hex.as_str()]), Some(d));
        let r_paid_same = verify_license(Some(&paid_same), Some(&[pub_hex.as_str()]), Some(d));
        let r_paid_new = verify_license(Some(&paid_new), Some(&[pub_hex.as_str()]), Some(d));
        let r_expired = verify_license(Some(&trial_expired), Some(&[pub_hex.as_str()]), Some(d));

        // Paid wins over trial on identical maintenance_until.
        let winner = select_best_license(vec![r_trial.clone(), r_paid_same.clone()]);
        assert!(!winner.is_trial && winner.status == LicenseStatus::Ok);

        // Newer paid wins over older trial and expired trial.
        let winner = select_best_license(vec![r_expired.clone(), r_trial, r_paid_new]);
        assert_eq!(winner.maintenance_until.as_deref(), Some("2027-10-24"));
        assert!(!winner.is_trial);

        // When nothing is runnable, TrialExpired surfaces over Invalid and Missing.
        let winner = select_best_license(vec![LicenseResult::missing("none"), invalid("bad"), r_expired]);
        assert_eq!(winner.status, LicenseStatus::TrialExpired);
    }

    #[test]
    fn tampered_signature_invalid() {
        let tampered = format!("{}x", &VALID[..VALID.len() - 2]);
        let r = verify_license(Some(&tampered), Some(&[TEST_PUB]), Some(day(2026, 10, 10)));
        assert_eq!(r.status, LicenseStatus::Invalid);
    }

    #[test]
    fn wrong_key_invalid() {
        let other = "ac7dbe211334819eb697b35f8aec9c9ea32015eb96dca7cb36adaa1c85b50a70";
        let r = verify_license(Some(VALID), Some(&[other]), Some(day(2026, 10, 10)));
        assert_eq!(r.status, LicenseStatus::Invalid);
    }

    #[test]
    fn missing_or_blank_is_missing() {
        for raw in [None, Some(""), Some("   ")] {
            let r = verify_license(raw, Some(&[TEST_PUB]), Some(day(2026, 10, 10)));
            assert_eq!(r.status, LicenseStatus::Missing);
        }
    }

    #[test]
    fn personal_edition_document_rejected() {
        let doc = VALID.replace("\"team\"", "\"personal\"");
        let r = verify_license(Some(&doc), Some(&[TEST_PUB]), Some(day(2026, 10, 10)));
        assert_eq!(r.status, LicenseStatus::Invalid);
    }

    #[test]
    fn license_exempt_paths_cover_auth_status_license_and_shell() {
        assert!(is_license_exempt("/health", &Method::GET));
        assert!(is_license_exempt("/csrf", &Method::GET));
        assert!(is_license_exempt("/auth/status", &Method::GET));
        assert!(is_license_exempt("/auth/login", &Method::POST));
        assert!(is_license_exempt("/auth/me", &Method::GET));
        assert!(is_license_exempt("/system/status", &Method::GET));
        assert!(is_license_exempt("/system/license", &Method::GET));
        assert!(is_license_exempt("/system/license", &Method::PUT));
        assert!(is_license_exempt("/", &Method::GET));
        assert!(is_license_exempt("/assets/app.js", &Method::GET));
        assert!(is_license_exempt("/sources", &Method::OPTIONS));

        assert!(!is_license_exempt("/sources", &Method::GET));
        assert!(!is_license_exempt("/qa", &Method::POST));
        assert!(!is_license_exempt("/mcp", &Method::POST));
        assert!(!is_license_exempt("/items", &Method::GET));
        assert!(!is_license_exempt("/system/logs", &Method::GET));
        assert!(!is_license_exempt("/system/status", &Method::POST));
    }
}
