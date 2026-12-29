//! R35.5: the one gate for every path that hands Sensitive bytes to
//! something other than the person at the UI.
//!
//! Caller rule (default closed): the SPA sends `X-Anchor-Client: ui` and is
//! never gated; every other caller (MCP proxy, skill, curl) is gated unless
//! the person turned on the "AI agents" switch (R35.6, `sharing.rs`) or the
//! admin set `ANCHOR_CLOUD_TRUST=1`. Agent trust is never inferred from the
//! answer provider. The header only exempts the response to the UI, never
//! bytes leaving the machine toward a cloud model.
//!
//! Sensitivity is R35.4's effective rule (per-document override or the
//! `sensitive` source label), derived at the gate entry point. Single-item
//! byte reads refuse with 403 `refusal: "gated_provider"`; multi-item lists
//! drop the gated rows — both record one `answer::record_gate_event` audit
//! event per request. `public_only` scopes drop effective-Sensitive whatever
//! the caller or provider (a direct read 404s, so the share-safe surface
//! never confirms a sensitive item exists).
//!
//! Guardrail scope: this stops a well-behaved agent from leaking Sensitive
//! content by accident. It is not a boundary against a local process, which
//! can read the SQLite file directly.

use axum::{
    http::{HeaderMap, StatusCode},
    Json,
};
use serde_json::{json, Value};
use std::sync::OnceLock;

pub type ApiError = (StatusCode, Json<Value>);

/// The SPA identifies itself on every `api.ts send()` (R35.5) and proves it
/// loaded the served shell with the per-boot capability token (R51.2). Agents
/// (MCP, skill, curl) send no such headers and stay gated.
pub const UI_CLIENT_HEADER: &str = "x-anchor-client";
pub const UI_CLIENT_VALUE: &str = "ui";
pub const UI_TOKEN_HEADER: &str = "x-anchor-ui-token";

static UI_CAPABILITY_TOKEN: OnceLock<String> = OnceLock::new();

/// R51.2: per-boot 32-byte random hex token injected into served `index.html`.
pub fn ui_capability_token() -> &'static str {
    UI_CAPABILITY_TOKEN.get_or_init(|| {
        use rand::RngCore;
        let mut bytes = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut bytes);
        hex::encode(bytes)
    })
}

/// Headers identifying the real UI caller (for unit tests).
pub fn ui_headers() -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert(UI_CLIENT_HEADER, UI_CLIENT_VALUE.parse().unwrap());
    h.insert(UI_TOKEN_HEADER, ui_capability_token().parse().unwrap());
    h
}

pub fn caller_is_ui(headers: &HeaderMap) -> bool {
    let client_ok = headers
        .get(UI_CLIENT_HEADER)
        .is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(UI_CLIENT_VALUE.as_bytes()));
    let token_ok = headers
        .get(UI_TOKEN_HEADER)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| crate::common::ct_eq(v, ui_capability_token()));
    client_ok && token_ok
}

/// Why a read was refused. `Gated` carries the label for the audit event,
/// which is async and must be recorded outside the blocking DB closure.
pub enum ReadRefusal {
    NotFound(&'static str),
    BadRequest(String),
    Gated(String),
}

/// One request's gate state: who is asking and whether AI agents may
/// receive Sensitive content.
pub struct Gate {
    pub ui_caller: bool,
    pub agents_allowed: bool,
}

impl Gate {
    pub fn from_request(headers: &HeaderMap, settings: &crate::settings::SettingsService) -> Self {
        Self {
            ui_caller: caller_is_ui(headers),
            agents_allowed: crate::answer::agents_allowed(settings),
        }
    }

    /// The response path is open: the person at the UI always sees
    /// everything; other callers only with the "AI agents" switch (R35.6).
    pub fn open(&self) -> bool {
        self.ui_caller || self.agents_allowed
    }

    /// Byte gate for one item's effective Sensitive state.
    pub fn check_bytes(&self, label: &str, sensitive_override: bool) -> Result<(), ReadRefusal> {
        if self.open() {
            return Ok(());
        }
        match crate::common::cloud_gate_reason(label, sensitive_override) {
            Some(reason) => Err(ReadRefusal::Gated(reason)),
            None => Ok(()),
        }
    }
}

/// `public_only` scope: anything outside a public source — or an
/// effective-Sensitive item on one — reads as not found, whatever the caller
/// or provider (the UI's own public preview shows this same view).
pub fn check_public(label: &str, sensitive_override: bool, public_only: bool, not_found: &'static str) -> Result<(), ReadRefusal> {
    if public_only && (label != "public" || crate::common::effective_sensitive(label, sensitive_override)) {
        return Err(ReadRefusal::NotFound(not_found));
    }
    Ok(())
}

/// An item's source label (`internal` when the source row is missing) plus
/// its per-document override — the effective rule's two inputs.
pub fn item_sensitivity(conn: &rusqlite::Connection, item_id: i64) -> Option<(String, bool)> {
    let read = conn.query_row(
        "SELECT COALESCE(s.label, 'internal'), COALESCE(i.sensitive_override, 0) \
         FROM ingested_items i LEFT JOIN sources s ON s.id = i.source_id WHERE i.id = ?1",
        [item_id],
        |r| Ok((r.get(0)?, r.get::<_, i64>(1)? == 1)),
    );
    match read {
        Ok(v) => Some(v),
        Err(rusqlite::Error::QueryReturnedNoRows) => None,
        // R48.11: a failed read must not open the gate.
        Err(e) => {
            tracing::warn!(target: "anchorcore::gate", "item {item_id} sensitivity unreadable, treated as sensitive: {e}");
            Some(("sensitive".to_string(), true))
        }
    }
}

/// Refusal → HTTP error (`{"detail": …}`), recording the gate event first.
pub async fn into_api_error(data_dir: &str, refusal: ReadRefusal) -> ApiError {
    match refusal {
        ReadRefusal::NotFound(detail) => (StatusCode::NOT_FOUND, Json(json!({"detail": detail}))),
        ReadRefusal::BadRequest(detail) => (StatusCode::BAD_REQUEST, Json(json!({"detail": detail}))),
        ReadRefusal::Gated(label) => {
            crate::answer::record_gate_event(data_dir, std::slice::from_ref(&label)).await;
            let body = json!({"detail": "Sensitive content withheld from AI agents — the person can allow agents under Settings → Sensitive sources", "refusal": "gated_provider"});
            (StatusCode::FORBIDDEN, Json(body))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gate(ui_caller: bool, agents_allowed: bool) -> Gate {
        Gate { ui_caller, agents_allowed }
    }

    #[test]
    fn ui_header_requires_client_and_capability_token() {
        assert!(caller_is_ui(&ui_headers()));
        let mut shout = HeaderMap::new();
        shout.insert(UI_CLIENT_HEADER, "UI".parse().unwrap());
        shout.insert(UI_TOKEN_HEADER, ui_capability_token().parse().unwrap());
        assert!(caller_is_ui(&shout), "client value case folds");
        // R51.2: spoofed X-Anchor-Client: ui without or with wrong token is rejected.
        let mut no_tok = HeaderMap::new();
        no_tok.insert(UI_CLIENT_HEADER, "ui".parse().unwrap());
        assert!(!caller_is_ui(&no_tok), "missing token must not pass");
        let mut wrong_tok = HeaderMap::new();
        wrong_tok.insert(UI_CLIENT_HEADER, "ui".parse().unwrap());
        wrong_tok.insert(UI_TOKEN_HEADER, "deadbeef".parse().unwrap());
        assert!(!caller_is_ui(&wrong_tok), "wrong token must not pass");
        let mut agent = HeaderMap::new();
        agent.insert(UI_CLIENT_HEADER, "agent".parse().unwrap());
        agent.insert(UI_TOKEN_HEADER, ui_capability_token().parse().unwrap());
        assert!(!caller_is_ui(&agent));
        assert!(!caller_is_ui(&HeaderMap::new()), "absent headers are an agent");
    }

    #[test]
    fn byte_gate_caller_rule() {
        // Agent + untrusted: effective-Sensitive refuses, the rest flows.
        let closed = gate(false, false);
        assert!(matches!(closed.check_bytes("sensitive", false), Err(ReadRefusal::Gated(_))));
        assert!(matches!(closed.check_bytes("internal", true), Err(ReadRefusal::Gated(l)) if l == crate::common::ITEM_SENSITIVE_MARK));
        assert!(closed.check_bytes("internal", false).is_ok());
        assert!(closed.check_bytes("public", false).is_ok());
        // The UI is never gated; the "AI agents" switch opens the agent path (R35.6).
        assert!(gate(true, false).check_bytes("sensitive", true).is_ok());
        assert!(gate(false, true).check_bytes("sensitive", true).is_ok());
    }

    #[test]
    fn public_scope_drops_sensitive_whatever_the_caller() {
        assert!(check_public("public", false, true, "x").is_ok());
        assert!(matches!(check_public("internal", false, true, "x"), Err(ReadRefusal::NotFound("x"))));
        assert!(matches!(check_public("public", true, true, "x"), Err(ReadRefusal::NotFound("x"))));
        assert!(check_public("sensitive", false, false, "x").is_ok(), "scope off changes nothing");
    }
}
