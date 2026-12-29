//! R7.1: Host/Origin validation + CORS allowlist + CSRF token
//! When auth is disabled (local mode), the server is 127.0.0.1:<port> with no auth.
//! Without checks, any website can `fetch('http://127.0.0.1:8123/entities')` and exfiltrate.
//! This module implements:
//!  - allowed Host/Origin check (allowlist: localhost, 127.0.0.1, ::1 + ANCHOR_CORS_ORIGINS)
//!  - narrow CORS (not permissive)
//!  - per-session CSRF token for mutating requests when auth disabled

use axum::{
    extract::{Request, State},
    http::{HeaderValue, StatusCode},
    middleware::Next,
    response::Response,
    Json,
};
use serde_json::json;
use std::collections::HashSet;
use std::sync::OnceLock;

use crate::health::AppState;

// ----- CSRF -----
pub fn generate_csrf_token() -> String {
    use rand::RngCore;
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    hex::encode(bytes)
}

// ----- Allowlist (R11.8, R50.4: built once per process) -----

/// The host part of an authority (`host`, `host:port`, `[v6]:port`,
/// `user@host:port`), lowercased, IPv6 without brackets. The one host/port
/// parser for the Host header, `ANCHOR_CORS_ORIGINS` and
/// `common::provider_is_local`.
pub fn authority_host(authority: &str) -> String {
    let hostport = authority.trim().rsplit('@').next().unwrap_or("");
    let host = if let Some(rest) = hostport.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else if hostport.matches(':').count() > 1 {
        hostport // bare IPv6 (`::1`) — no port to strip
    } else {
        hostport.split(':').next().unwrap_or("")
    };
    host.to_lowercase()
}

/// The authority of a URL (`scheme://authority/path`), or the input when it has no scheme.
fn url_authority(url: &str) -> &str {
    let after_scheme = url.split_once("://").map_or(url, |(_, rest)| rest);
    after_scheme.split('/').next().unwrap_or(after_scheme)
}

/// Loopback (bound to the listening port when known) plus `ANCHOR_CORS_ORIGINS`.
struct AllowList {
    hosts: HashSet<String>,
    origins: Vec<String>,
}

impl AllowList {
    fn from_env_value(env_val: Option<&str>, port: Option<u16>) -> Self {
        let mut hosts: HashSet<String> = ["localhost", "127.0.0.1", "::1"].iter().map(|h| h.to_string()).collect();
        let mut origins: Vec<String> = match port {
            Some(80) => vec![
                "http://localhost".into(),
                "http://127.0.0.1".into(),
                "http://[::1]".into(),
                "http://localhost:80".into(),
                "http://127.0.0.1:80".into(),
                "http://[::1]:80".into(),
            ],
            Some(p) => vec![
                format!("http://localhost:{p}"),
                format!("http://127.0.0.1:{p}"),
                format!("http://[::1]:{p}"),
            ],
            None => vec![
                "http://localhost".into(),
                "http://127.0.0.1".into(),
                "http://[::1]".into(),
            ],
        };
        for part in env_val.unwrap_or("").split(',').map(str::trim).filter(|p| !p.is_empty()) {
            hosts.insert(authority_host(url_authority(part)));
            origins.push(part.trim_end_matches('/').to_string());
        }
        Self { hosts, origins }
    }

    fn host_allowed(&self, host: &str) -> bool {
        host.is_empty() || self.hosts.contains(&authority_host(host))
    }

    /// R51.2: exact origin match (no port wildcarding), after trimming trailing `/`.
    fn origin_allowed(&self, origin: &str) -> bool {
        let origin = origin.trim().trim_end_matches('/');
        origin.is_empty() || self.origins.iter().any(|allowed| origin.eq_ignore_ascii_case(allowed))
    }
}

static LISTEN_PORT: OnceLock<u16> = OnceLock::new();
static ALLOW_LIST: OnceLock<AllowList> = OnceLock::new();

/// R51.2: bind loopback origins to the server's actual listening port.
/// Call right after the TCP listener binds, before serving requests.
pub fn set_listen_port(port: u16) {
    let _ = LISTEN_PORT.set(port);
}

fn allow_list() -> &'static AllowList {
    ALLOW_LIST.get_or_init(|| {
        AllowList::from_env_value(
            std::env::var("ANCHOR_CORS_ORIGINS").ok().as_deref(),
            LISTEN_PORT.get().copied(),
        )
    })
}

/// A missing Host is allowed (non-browser clients: curl, tests).
pub fn is_host_allowed(host: &str) -> bool {
    allow_list().host_allowed(host)
}

pub fn is_origin_allowed(origin: &str) -> bool {
    allow_list().origin_allowed(origin)
}

// ----- Middleware: Host/Origin validation -----
pub async fn host_origin_middleware(
    State(_state): State<AppState>,
    request: Request,
    next: Next,
) -> Result<Response, (StatusCode, Json<serde_json::Value>)> {
    // Check Host header
    if let Some(host_val) = request.headers().get("host").and_then(|v| v.to_str().ok()) {
        if !is_host_allowed(host_val) {
            return Err((
                StatusCode::FORBIDDEN,
                Json(json!({"detail": "Forbidden: invalid Host"})),
            ));
        }
    }
    // Check Origin header if present
    if let Some(origin_val) = request.headers().get("origin").and_then(|v| v.to_str().ok()) {
        if !is_origin_allowed(origin_val) {
            return Err((
                StatusCode::FORBIDDEN,
                Json(json!({"detail": "Forbidden: invalid Origin"})),
            ));
        }
    }
    // Also check Referer as fallback for older browsers? optional
    Ok(next.run(request).await)
}

// ----- Middleware: CSRF -----
pub async fn csrf_middleware(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Result<Response, (StatusCode, Json<serde_json::Value>)> {
    // Only when auth is disabled (local mode)
    if crate::auth::auth_enabled() {
        return Ok(next.run(request).await);
    }
    let method = request.method().clone();
    let is_mutating = method == axum::http::Method::POST
        || method == axum::http::Method::PUT
        || method == axum::http::Method::PATCH
        || method == axum::http::Method::DELETE;

    if !is_mutating {
        return Ok(next.run(request).await);
    }

    let path = request.uri().path().to_string();
    // Exempt health, csrf endpoint, and auth status/login/signup (though those are not mutating except signup/login which should still require CSRF? but they are public auth endpoints, allow without CSRF to enable signup)
    if path == "/health" || path == "/csrf" || path == "/auth/signup" || path == "/auth/login" || path == "/auth/status" {
        return Ok(next.run(request).await);
    }

    let token = &state.csrf_token;
    let header_val = request
        .headers()
        .get("x-csrf-token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");

    // R48.16: constant time, like the password check.
    if crate::common::ct_eq(header_val, token) {
        return Ok(next.run(request).await);
    }
    Err((
        StatusCode::FORBIDDEN,
        Json(json!({"detail": "Forbidden: missing or invalid CSRF token (X-CSRF-Token)"})),
    ))
}

// ----- CORS builder -----
pub fn cors_layer() -> tower_http::cors::CorsLayer {
    use tower_http::cors::{AllowHeaders, AllowMethods, AllowOrigin};

    let allow_origin = AllowOrigin::predicate(|origin: &HeaderValue, _| {
        if let Ok(s) = origin.to_str() {
            is_origin_allowed(s)
        } else {
            false
        }
    });

    tower_http::cors::CorsLayer::new()
        .allow_origin(allow_origin)
        .allow_methods(AllowMethods::mirror_request())
        .allow_headers(AllowHeaders::mirror_request())
        .allow_credentials(true)
}

// ----- Handler for CSRF token -----
pub async fn csrf_handler(State(state): State<AppState>) -> Json<serde_json::Value> {
    Json(json!({"csrf_token": state.csrf_token}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_allowed() {
        assert!(is_host_allowed("localhost:8123"));
        assert!(is_host_allowed("127.0.0.1:8123"));
        assert!(is_host_allowed("localhost"));
        assert!(is_host_allowed("127.0.0.1"));
        assert!(is_host_allowed("[::1]:8123"));
        assert!(!is_host_allowed("evil.com"));
        assert!(!is_host_allowed("localhost.evil.com"));
        assert!(!is_host_allowed("127.0.0.1.evil.com"));
    }

    #[test]
    fn origin_allowed_port_bound() {
        let list = AllowList::from_env_value(None, Some(8000));
        assert!(list.origin_allowed("http://localhost:8000"));
        assert!(list.origin_allowed("http://127.0.0.1:8000"));
        assert!(list.origin_allowed("http://[::1]:8000"));
        assert!(list.origin_allowed("http://localhost:8000/"));
        assert!(list.origin_allowed("")); // missing
        // R51.2: cross-port loopback origins are refused.
        assert!(!list.origin_allowed("http://localhost:9999"));
        assert!(!list.origin_allowed("http://127.0.0.1:9999"));
        assert!(!list.origin_allowed("http://[::1]:9999"));
        assert!(!list.origin_allowed("http://localhost"));
        assert!(!list.origin_allowed("https://evil.com"));
        assert!(!list.origin_allowed("http://evil.com"));
        assert!(!list.origin_allowed("http://localhost.evil.com"));
    }

    #[test]
    fn origin_allowlist_env() {
        let list = AllowList::from_env_value(
            Some("https://app.example/, http://localhost:3000, [fd00::5]:9000"),
            Some(8000),
        );
        assert!(list.origin_allowed("https://app.example"));
        assert!(list.origin_allowed("http://localhost:3000"));
        assert!(list.origin_allowed("http://localhost:8000"));
        // R51.2: no port wildcarding on ANCHOR_CORS_ORIGINS entries either.
        assert!(!list.origin_allowed("https://app.example:8443"));
        assert!(!list.origin_allowed("https://app.example.evil.net"));
        assert!(!list.origin_allowed("http://localhost:9999"));
        assert!(list.host_allowed("app.example"));
        assert!(list.host_allowed("APP.example:8443"));
        assert!(list.host_allowed("[fd00::5]:8000"));
        assert!(!list.host_allowed("example.com"));
        assert!(list.host_allowed("localhost:3000"));
    }

    /// R50.4: one host/port parser for every authority shape.
    #[test]
    fn authority_host_shapes() {
        assert_eq!(authority_host("LocalHost:8123"), "localhost");
        assert_eq!(authority_host("127.0.0.1"), "127.0.0.1");
        assert_eq!(authority_host("[::1]:8123"), "::1");
        assert_eq!(authority_host("[::1]"), "::1");
        assert_eq!(authority_host("::1"), "::1");
        assert_eq!(authority_host("user:pw@evil.com:80"), "evil.com");
        assert_eq!(authority_host("127.0.0.1@evil.com"), "evil.com");
        assert_eq!(authority_host(""), "");
    }
}
