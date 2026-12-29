//! R15.3: shared request-handler helpers — single DB-open, row-existence gate,
//! and `IN`-placeholder builder. Retrieval/answer/pipeline adopt where trivial;
//! each area's own task owns the rest.

use axum::{http::StatusCode, Json};
use serde_json::Value;

/// R48.1: open the data-dir DB (migrated at boot) with its PRAGMAs. Never
/// falls back to a bare `Connection::open`: that connection has no
/// `foreign_keys=ON` (source deletes skip their cascade) and no busy
/// timeout (writes fail on the first lock).
pub fn try_open_data_db(data_dir: &str) -> Result<rusqlite::Connection, String> {
    try_open_db_path(&crate::db::resolve_db_path(data_dir))
}

pub fn try_open_db_path(path: &std::path::Path) -> Result<rusqlite::Connection, String> {
    crate::db::init_db(path).map_err(|e| {
        tracing::error!(target: "anchorcore::db", "cannot open the database {}: {e}", path.display());
        format!("cannot open the database: {e}")
    })
}

/// [`try_open_data_db`] for callers without an error path: a failure panics
/// (handlers → 500 via the catch-panic layer, job bodies → `failed` via
/// `guard_job`) instead of continuing on a degraded connection.
pub fn open_data_db(data_dir: &str) -> rusqlite::Connection {
    open_db_path(&crate::db::resolve_db_path(data_dir))
}

pub fn open_db_path(path: &std::path::Path) -> rusqlite::Connection {
    try_open_db_path(path).unwrap_or_else(|e| panic!("{e}"))
}

pub type ApiError = (StatusCode, Json<Value>);

/// A database failure as a 500 `{"detail"}` (logged).
pub fn db_err(e: impl std::fmt::Display) -> ApiError {
    tracing::error!(target: "anchorcore::db", "{e}");
    (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({"detail": format!("database error: {e}")})))
}

/// R43.11: the message of a caught panic payload (`panic!("…")` carries a
/// `&str` or a `String`; anything else is reported generically).
pub fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        return (*s).to_string();
    }
    payload.downcast_ref::<String>().cloned().unwrap_or_else(|| "non-string panic payload".to_string())
}

/// R48.11: a Sensitive-gate input that fails to read counts as Sensitive —
/// the gate fails closed. NULL keeps its meaning (no item/source: internal).
pub fn gate_label(r: &rusqlite::Row, idx: usize) -> String {
    match r.get::<_, Option<String>>(idx) {
        Ok(label) => label.unwrap_or_else(|| "internal".to_string()),
        Err(e) => {
            tracing::warn!(target: "anchorcore::gate", "label column unreadable, treated as sensitive: {e}");
            "sensitive".to_string()
        }
    }
}

/// R48.11: the per-document override column, failing closed like [`gate_label`].
pub fn gate_marked(r: &rusqlite::Row, idx: usize) -> bool {
    match r.get::<_, Option<i64>>(idx) {
        Ok(v) => v == Some(1),
        Err(e) => {
            tracing::warn!(target: "anchorcore::gate", "sensitive_override column unreadable, treated as set: {e}");
            true
        }
    }
}

/// Constant-time string equality for secrets (tokens, password hashes): the
/// time taken never depends on where the first difference is. Length is not
/// secret here (fixed-size tokens and hex digests).
pub fn ct_eq(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |diff, (x, y)| diff | (x ^ y)) == 0
}

/// R48.12: a write whose failure must not stop the caller — audit/event rows,
/// progress counters, tidy-ups, boot-time indexes — logged instead of ignored.
/// Anything the operation's result depends on uses `?` instead.
pub fn best_effort(what: &str, result: rusqlite::Result<usize>) {
    if let Err(e) = result {
        tracing::warn!(target: "anchorcore::db", "{what} failed: {e}");
    }
}

/// R48.11: rows that fail to decode are skipped but logged — never dropped
/// silently. For read paths where one bad row must not fail the whole list.
pub fn logged_rows<T>(rows: impl Iterator<Item = rusqlite::Result<T>>) -> impl Iterator<Item = T> {
    rows.filter_map(row_ok)
}

/// One row of [`logged_rows`]: `.filter_map(row_ok)`.
pub fn row_ok<T>(r: rusqlite::Result<T>) -> Option<T> {
    r.map_err(|e| tracing::warn!(target: "anchorcore::db", "row skipped: {e}")).ok()
}

/// R48.11: a read query that could not run, logged; the caller answers empty.
pub fn query_failed<T>(e: rusqlite::Error) -> Vec<T> {
    tracing::warn!(target: "anchorcore::db", "query failed: {e}");
    Vec::new()
}

/// `IN (?, ?, ...)` placeholders for `count` ids.
pub fn placeholders(count: usize) -> String {
    std::iter::repeat_n("?", count).collect::<Vec<_>>().join(",")
}

/// Whether a model/embed provider may receive Sensitive content.
/// Local endpoints are always trusted. Otherwise the provider must be listed in
/// `ANCHOR_TRUSTED_PROVIDERS` (comma-separated base-URL prefixes, e.g.
/// `https://llm-eu.corp.example.com,https://api.vendor.example.com`) or the
/// global `ANCHOR_CLOUD_TRUST=1` escape hatch must be set. Unset allowlist =
/// today’s local-only behavior. Prefix matching is boundary-safe: an entry
/// matches the base itself or a `/`-separated path under it, never a
/// lookalike host (`example.com.evil` does NOT match `example.com`).
/// Boundary-safe loopback check (F-06): a `starts_with("http://localhost")`
/// test trusts lookalikes (`http://localhost@evil`,
/// `http://localhost.evil.example`) while `reqwest` connects to the real
/// host — so parse the authority and compare the host exactly. Scope
/// matches the old check (`http` only); `::1` joins the loopback set.
pub fn provider_is_local(base_url: &str) -> bool {
    let base = base_url.trim().trim_end_matches('/');
    let Some(after_scheme) = base.strip_prefix("http://") else {
        return false;
    };
    let authority = after_scheme.split('/').next().unwrap_or("");
    // userinfo (`user@host`) is stripped: the host follows the last `@`.
    let host = crate::security::authority_host(authority);
    matches!(host.as_str(), "localhost" | "127.0.0.1" | "::1")
}

/// R35.6: the admin overrides ("set by environment" in the Settings card):
/// the provider is listed in `ANCHOR_TRUSTED_PROVIDERS`, or the global
/// `ANCHOR_CLOUD_TRUST=1` is set. The person's per-destination switches
/// live in `sharing.rs`, whose `allowed` is the one rule every gate reads.
pub fn provider_env_trusted(base_url: &str) -> bool {
    let base = base_url.trim().trim_end_matches('/');
    if let Ok(list) = std::env::var("ANCHOR_TRUSTED_PROVIDERS") {
        for entry in list.split(',').map(|s| s.trim().trim_end_matches('/')).filter(|s| !s.is_empty()) {
            if base == entry || base.starts_with(&format!("{}/", entry)) {
                return true;
            }
        }
    }
    env_cloud_trust()
}

/// `ANCHOR_CLOUD_TRUST=1`: opens every destination, agents included (R35.6).
pub fn env_cloud_trust() -> bool {
    std::env::var("ANCHOR_CLOUD_TRUST").as_deref() == Ok("1")
}

/// R43.23: opt-in for private/RFC1918/loopback egress (e.g. self-hosted LAN
/// APIs or local test mocks). Link-local and cloud metadata are NEVER allowed.
pub fn allow_private_egress() -> bool {
    std::env::var("ANCHOR_ALLOW_PRIVATE_EGRESS").as_deref() == Ok("1")
}

fn is_metadata_host(host: &str) -> bool {
    let h = host.trim_end_matches('.').to_ascii_lowercase();
    matches!(
        h.as_str(),
        "metadata.google.internal" | "metadata.goog" | "instance-data" | "metadata.azure.internal"
    )
}

fn is_always_blocked_v4(ip: std::net::Ipv4Addr) -> bool {
    ip.is_link_local() || ip.is_unspecified() || ip.is_broadcast() || ip.is_multicast()
}

fn is_private_v4(ip: std::net::Ipv4Addr) -> bool {
    let o = ip.octets();
    let is_cgnat = o[0] == 100 && (o[1] & 0xc0) == 64;
    ip.is_private() || is_cgnat
}

fn is_always_blocked_v6(ip: std::net::Ipv6Addr) -> bool {
    let segs = ip.segments();
    let is_link_local = (segs[0] & 0xffc0) == 0xfe80;
    let is_ec2_meta = segs == [0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254];
    is_link_local || is_ec2_meta || ip.is_unspecified() || ip.is_multicast()
}

fn is_private_v6(ip: std::net::Ipv6Addr) -> bool {
    (ip.segments()[0] & 0xfe00) == 0xfc00
}

/// R43.23: validate a single resolved IP against the egress policy.
pub fn check_egress_ip(ip: std::net::IpAddr, allow_private: bool, allow_loopback: bool) -> Result<(), String> {
    match ip {
        std::net::IpAddr::V4(v4) => {
            if is_always_blocked_v4(v4) {
                return Err(format!("egress to link-local/metadata address {v4} is blocked"));
            }
            if v4.is_loopback() && !allow_private && !allow_loopback {
                return Err(format!("egress to loopback address {v4} is blocked"));
            }
            if is_private_v4(v4) && !allow_private {
                return Err(format!("egress to private address {v4} is blocked"));
            }
            Ok(())
        }
        std::net::IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return check_egress_ip(std::net::IpAddr::V4(v4), allow_private, allow_loopback);
            }
            if is_always_blocked_v6(v6) {
                return Err(format!("egress to link-local/metadata address {v6} is blocked"));
            }
            if v6.is_loopback() && !allow_private && !allow_loopback {
                return Err(format!("egress to loopback address {v6} is blocked"));
            }
            if is_private_v6(v6) && !allow_private {
                return Err(format!("egress to private address {v6} is blocked"));
            }
            Ok(())
        }
    }
}

/// R43.23: resolve-then-check SSRF / egress guard for outbound HTTP URLs.
/// Blocks non-http(s) schemes, cloud metadata hosts, link-local ranges
/// (`169.254.0.0/16`, `fe80::/10`) unconditionally, and private/loopback
/// ranges unless `ANCHOR_ALLOW_PRIVATE_EGRESS=1` (or `allow_loopback` for
/// loopback).
pub fn check_egress_url_with_loopback(raw_url: &str, allow_loopback: bool) -> Result<(), String> {
    let parsed = reqwest::Url::parse(raw_url.trim()).map_err(|e| format!("invalid URL: {e}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(format!("unsupported URL scheme '{}'", parsed.scheme()));
    }
    let host = parsed.host_str().ok_or_else(|| "URL missing host".to_string())?;
    if is_metadata_host(host) {
        return Err(format!("egress to metadata host '{host}' is blocked"));
    }
    let clean_host = host.trim_start_matches('[').trim_end_matches(']');
    let allow_private = allow_private_egress();
    if let Ok(ip) = clean_host.parse::<std::net::IpAddr>() {
        return check_egress_ip(ip, allow_private, allow_loopback);
    }
    let port = parsed.port_or_known_default().unwrap_or(80);
    let addrs = std::net::ToSocketAddrs::to_socket_addrs(&(clean_host, port))
        .map_err(|e| format!("cannot resolve host '{clean_host}': {e}"))?;
    let mut saw_any = false;
    for addr in addrs {
        saw_any = true;
        check_egress_ip(addr.ip(), allow_private, allow_loopback)?;
    }
    if !saw_any {
        return Err(format!("host '{clean_host}' resolved to no addresses"));
    }
    Ok(())
}

/// R43.23: default egress check (blocks private and loopback unless
/// `ANCHOR_ALLOW_PRIVATE_EGRESS=1`; link-local/metadata always blocked).
pub fn check_egress_url(raw_url: &str) -> Result<(), String> {
    check_egress_url_with_loopback(raw_url, false)
}

/// R35.4: the `blocked` entry for content withheld because a person marked
/// its item Sensitive (`ingested_items.sensitive_override`), next to the
/// source labels.
pub const ITEM_SENSITIVE_MARK: &str = "item_sensitive";

/// R35.4: effective Sensitive — the per-document override or the source
/// label, derived at read time and never stored on the item (relabels, new
/// syncs and imports cannot drift).
pub fn effective_sensitive(source_label: &str, sensitive_override: bool) -> bool {
    sensitive_override || source_label == "sensitive"
}

/// SQL twin of `effective_sensitive` for gate predicates: `item` is the
/// `ingested_items` alias exposing `sensitive_override`, `label` a source
/// label expression. Parenthesised for AND/OR chains.
pub fn effective_sensitive_sql(item: &str, label: &str) -> String {
    format!("(COALESCE({item}.sensitive_override, 0) = 1 OR COALESCE({label}, '') = 'sensitive')")
}

/// R35.4: why content may not reach an untrusted cloud provider — its
/// effective Sensitive state (override or `sensitive` label). `None` = it
/// may flow. One rule for ask, search, `/decisions`, `/actions` and
/// `/media`; the label wins so the audit keeps naming the coarser cause.
pub fn cloud_gate_reason(label: &str, sensitive_override: bool) -> Option<String> {
    if !effective_sensitive(label, sensitive_override) {
        return None;
    }
    if label == "sensitive" {
        return Some(label.to_string());
    }
    Some(ITEM_SENSITIVE_MARK.to_string())
}

/// Require a row in `table` (`entities`/`sources`/`chunks`) or return 404.
/// `table` is always an internal constant, never user input.
pub fn require_row(
    conn: &rusqlite::Connection,
    table: &str,
    id: i64,
    not_found_detail: &str,
) -> Result<(), (StatusCode, Json<Value>)> {
    let sql = format!("SELECT 1 FROM {} WHERE id = ?1", table);
    let exists: bool = conn.query_row(&sql, [id], |_| Ok(())).is_ok();
    if exists {
        Ok(())
    } else {
        Err((
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({"detail": not_found_detail})),
        ))
    }
}

/// Return the longest UTF-8 prefix of `s` whose byte length is at most
/// `max_bytes`. Never panics when a multi-byte character straddles the cut.
pub fn truncate(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Serializes `ANCHOR_TRUSTED_PROVIDERS`/`ANCHOR_CLOUD_TRUST` mutation
/// between test modules (scheduler's backfill-gate tests share it).
#[cfg(test)]
pub(crate) static TRUST_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;

    fn pragma(conn: &rusqlite::Connection, name: &str) -> i64 {
        conn.query_row(&format!("PRAGMA {name}"), [], |r| r.get(0)).unwrap()
    }

    #[test]
    fn truncate_respects_utf8_char_boundaries() {
        assert_eq!(truncate("hello", 10), "hello");
        assert_eq!(truncate("hello", 5), "hello");
        assert_eq!(truncate("hello", 3), "hel");
        assert_eq!(truncate("hello", 0), "");
        // 2-byte ('é' = 2 bytes), 3-byte ('中' = 3 bytes), 4-byte ('🚀' = 4 bytes)
        let s = "aé中🚀z"; // byte offsets: a=0..1, é=1..3, 中=3..6, 🚀=6..10, z=10..11
        assert_eq!(truncate(s, 1), "a");
        assert_eq!(truncate(s, 2), "a");
        assert_eq!(truncate(s, 3), "aé");
        assert_eq!(truncate(s, 4), "aé");
        assert_eq!(truncate(s, 5), "aé");
        assert_eq!(truncate(s, 6), "aé中");
        assert_eq!(truncate(s, 7), "aé中");
        assert_eq!(truncate(s, 9), "aé中");
        assert_eq!(truncate(s, 10), "aé中🚀");
        assert_eq!(truncate(s, 11), s);
    }

    #[test]
    fn ct_eq_matches_plain_equality() {
        assert!(ct_eq("abc123", "abc123"));
        assert!(!ct_eq("abc123", "abc124"));
        assert!(!ct_eq("abc", "abc1"));
        assert!(ct_eq("", ""));
    }

    /// R48.11: gate columns fail closed on a read error; NULL keeps "internal" / unmarked.
    #[test]
    fn gate_columns_fail_closed() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        let read = |sql: &str| conn.query_row(sql, [], |r| Ok((gate_label(r, 0), gate_marked(r, 1)))).unwrap();
        assert_eq!(read("SELECT 'public', 0"), ("public".to_string(), false));
        assert_eq!(read("SELECT NULL, NULL"), ("internal".to_string(), false));
        assert_eq!(read("SELECT 'internal', 1"), ("internal".to_string(), true));
        assert_eq!(read("SELECT 42, 'yes'"), ("sensitive".to_string(), true), "unreadable columns read as Sensitive");
    }

    /// R48.1: both the migrating open and the per-process fast path keep FK
    /// cascades and the busy wait; an unopenable path is an error, never a
    /// bare connection without them.
    #[test]
    fn data_db_opens_keep_foreign_keys_and_busy_timeout() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().to_string_lossy().to_string();
        for _ in 0..2 {
            let conn = try_open_data_db(&data_dir).unwrap();
            assert_eq!(pragma(&conn, "foreign_keys"), 1);
            assert_eq!(pragma(&conn, "busy_timeout"), 5000);
        }
        let blocker = dir.path().join("not-a-dir");
        std::fs::write(&blocker, b"x").unwrap();
        assert!(try_open_db_path(&blocker.join("anchorcore.db")).is_err());
    }

    struct EnvGuard {
        key: &'static str,
        prev: Option<String>,
    }

    impl EnvGuard {
        fn set(key: &'static str, val: &str) -> Self {
            let prev = std::env::var(key).ok();
            std::env::set_var(key, val);
            Self { key, prev }
        }

        fn remove(key: &'static str) -> Self {
            let prev = std::env::var(key).ok();
            std::env::remove_var(key);
            Self { key, prev }
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            if let Some(v) = &self.prev {
                std::env::set_var(self.key, v);
            } else {
                std::env::remove_var(self.key);
            }
        }
    }

    /// Local or env-trusted — the two non-switch arms of `sharing::allowed`.
    fn provider_trusted(base_url: &str) -> bool {
        provider_is_local(base_url) || provider_env_trusted(base_url)
    }

    // One test (not three) so parallel runners can't interleave env mutations.
    #[test]
    fn trusted_providers() {
        let _lock = TRUST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _allow = EnvGuard::remove("ANCHOR_TRUSTED_PROVIDERS");
        let _trust = EnvGuard::remove("ANCHOR_CLOUD_TRUST");
        // local always trusted, allowlist or not
        assert!(provider_trusted("http://localhost:11434"));
        assert!(provider_trusted("http://127.0.0.1:11434/v1"));
        // F-06: localhost lookalikes are NOT local (host-boundary check)
        assert!(!provider_is_local("http://localhost@evil.example/v1"));
        assert!(!provider_is_local("http://localhost.evil.example/v1"));
        assert!(!provider_is_local("http://127.0.0.1@evil.example/v1"));
        assert!(!provider_is_local("http://127.0.0.1.evil.example/v1"));
        assert!(!provider_is_local("http://localhost:11434@evil.example/v1"));
        assert!(!provider_trusted("http://localhost@evil.example/v1"));
        assert!(!provider_trusted("http://localhost.evil.example/v1"));
        // userinfo on a real loopback host stays trusted; ::1 joins the set
        assert!(provider_is_local("http://user@localhost:11434/v1"));
        assert!(provider_is_local("http://[::1]:11434/v1"));
        assert!(provider_is_local("http://localhost"));
        // default deny for unlisted remotes
        assert!(!provider_trusted("https://api.openai.com/v1"));

        let _allow = EnvGuard::set("ANCHOR_TRUSTED_PROVIDERS", "https://llm-eu.corp.example.com, https://api.vendor.example.com/");
        assert!(provider_trusted("https://llm-eu.corp.example.com"));
        assert!(provider_trusted("https://llm-eu.corp.example.com/v1/chat"));
        assert!(provider_trusted("https://api.vendor.example.com"));
        assert!(!provider_trusted("https://llm-eu.corp.example.com.evil.com"));
        assert!(!provider_trusted("https://other.example.com"));

        // global hatch still works on top of the allowlist
        let _trust = EnvGuard::set("ANCHOR_CLOUD_TRUST", "1");
        assert!(provider_trusted("https://other.example.com"));
    }

    #[test]
    fn cloud_gate_reason_label_then_item_mark() {
        assert_eq!(cloud_gate_reason("sensitive", false).as_deref(), Some("sensitive"));
        assert_eq!(cloud_gate_reason("sensitive", true).as_deref(), Some("sensitive"), "label names the cause first");
        assert_eq!(cloud_gate_reason("internal", true).as_deref(), Some(ITEM_SENSITIVE_MARK));
        assert_eq!(cloud_gate_reason("public", true).as_deref(), Some(ITEM_SENSITIVE_MARK));
        assert_eq!(cloud_gate_reason("internal", false), None);
        assert_eq!(cloud_gate_reason("public", false), None);
        assert!(effective_sensitive("internal", true), "override escalates whatever the label");
        assert!(!effective_sensitive("public", false), "unmarked public flows");
    }

    #[test]
    fn egress_guard_blocks_metadata_and_private_ranges() {
        let _lock = TRUST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _priv = EnvGuard::remove("ANCHOR_ALLOW_PRIVATE_EGRESS");

        // Link-local / cloud metadata are always refused.
        assert!(check_egress_url("http://169.254.169.254/latest/meta-data/").is_err());
        assert!(check_egress_url("http://[::ffff:169.254.169.254]/latest/meta-data/").is_err());
        assert!(check_egress_url("http://[fe80::1]/").is_err());
        assert!(check_egress_url("http://[fd00:ec2::254]/latest/meta-data/").is_err());
        assert!(check_egress_url("http://metadata.google.internal/computeMetadata/v1/").is_err());
        assert!(check_egress_url("http://0.0.0.0/").is_err());
        assert!(check_egress_url("file:///etc/passwd").is_err());

        // Private & loopback refused by default.
        assert!(check_egress_url("http://10.0.0.1/api").is_err());
        assert!(check_egress_url("http://172.16.0.1/api").is_err());
        assert!(check_egress_url("http://192.168.1.1/api").is_err());
        assert!(check_egress_url("http://100.64.0.1/api").is_err());
        assert!(check_egress_url("http://127.0.0.1:8000/api").is_err());
        assert!(check_egress_url("http://[::1]:8000/api").is_err());

        // Loopback opt-in allows loopback only, still blocks metadata/private.
        assert!(check_egress_url_with_loopback("http://127.0.0.1:11434/api/tags", true).is_ok());
        assert!(check_egress_url_with_loopback("http://[::1]:11434/api/tags", true).is_ok());
        assert!(check_egress_url_with_loopback("http://169.254.169.254/", true).is_err());
        assert!(check_egress_url_with_loopback("http://10.0.0.1/", true).is_err());

        // Public IPs pass.
        assert!(check_egress_url("https://192.0.2.1/v1").is_ok());
        assert!(check_egress_url("https://93.184.216.34/v1").is_ok());

        // ANCHOR_ALLOW_PRIVATE_EGRESS=1 opens private & loopback, NEVER metadata/link-local.
        let _allow = EnvGuard::set("ANCHOR_ALLOW_PRIVATE_EGRESS", "1");
        assert!(check_egress_url("http://10.0.0.1/api").is_ok());
        assert!(check_egress_url("http://127.0.0.1:8000/api").is_ok());
        assert!(check_egress_url("http://169.254.169.254/latest/meta-data/").is_err());
        assert!(check_egress_url("http://[fe80::1]/").is_err());
        assert!(check_egress_url("http://metadata.google.internal/").is_err());
    }
}
