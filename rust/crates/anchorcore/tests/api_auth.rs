//! API contract: Team auth (`ANCHOR_AUTH_SECRET` set). R50.2 — signup
//! creates the first account only; every later signup is 403 and login is
//! unchanged.

mod common;

use common::TestServer;
use reqwest::StatusCode;
use serde_json::{Value, json};

const SECRET: &str = "test-auth-secret-0123456789abcdef";

#[tokio::test]
async fn signup_closes_after_first_account() {
    let srv = TestServer::start_with_env(&[("ANCHOR_AUTH_SECRET", SECRET)]).await;

    let first = srv
        .post("/auth/signup", &json!({"email": "owner@example.com", "password": "first-pass-123"}))
        .await;
    assert_eq!(first.status(), StatusCode::CREATED);
    let body: Value = first.json().await.expect("signup json");
    assert!(body["access_token"].as_str().is_some_and(|t| !t.is_empty()));

    let second = srv
        .post("/auth/signup", &json!({"email": "peer@example.com", "password": "second-pass-123"}))
        .await;
    assert_eq!(second.status(), StatusCode::FORBIDDEN);
    let body: Value = second.json().await.expect("403 json");
    assert!(body["detail"].as_str().is_some_and(|d| d.contains("Signup is closed")), "{body}");

    // Re-using the first email is refused the same way (no 409 / enumeration).
    let again = srv
        .post("/auth/signup", &json!({"email": "owner@example.com", "password": "another-pass-123"}))
        .await;
    assert_eq!(again.status(), StatusCode::FORBIDDEN);

    let users: i64 = srv.db().query_row("SELECT COUNT(*) FROM users", [], |r| r.get(0)).expect("count users");
    assert_eq!(users, 1);

    // Login is unchanged for the first account.
    let login = srv
        .post("/auth/login", &json!({"email": "owner@example.com", "password": "first-pass-123"}))
        .await;
    assert_eq!(login.status(), StatusCode::OK);
}

/// R50.4: an unauthenticated request gets 401 with a `{"detail"}` body, and
/// `/auth/me` answers through the same token check.
#[tokio::test]
async fn unauthorized_has_detail_body() {
    let srv = TestServer::start_with_env(&[("ANCHOR_AUTH_SECRET", SECRET)]).await;

    let resp = srv.get("/sources").await;
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    let body: Value = resp.json().await.expect("401 body is JSON");
    assert_eq!(body["detail"], "Not authenticated");

    let resp = srv.client.get(srv.url("/sources")).bearer_auth("garbage.token.here").send().await.expect("send");
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    let body: Value = resp.json().await.expect("401 body is JSON");
    assert_eq!(body["detail"], "Invalid or expired token");

    let signup: Value = srv
        .post("/auth/signup", &json!({"email": "owner@example.com", "password": "first-pass-123"}))
        .await
        .json()
        .await
        .expect("signup json");
    let token = signup["access_token"].as_str().expect("token").to_string();
    let me: Value = srv.client.get(srv.url("/auth/me")).bearer_auth(&token).send().await.expect("send").json().await.expect("me");
    assert_eq!(me["email"], "owner@example.com");
}

async fn login_from(srv: &TestServer, ip: &str, email: &str, password: &str) -> StatusCode {
    srv.client
        .post(srv.url("/auth/login"))
        .header("x-forwarded-for", ip)
        .json(&json!({"email": email, "password": password}))
        .send()
        .await
        .expect("send")
        .status()
}

/// R43.21: lockout is scoped to (client, email). Five bad passwords for one
/// user lock that user on that address only — not another user, and not the
/// same user from another address.
#[tokio::test]
async fn lockout_scoped_to_client_and_email() {
    let srv = TestServer::start_with_env(&[("ANCHOR_AUTH_SECRET", SECRET), ("ANCHOR_TRUSTED_PROXY", "1")]).await;
    let first = srv
        .post("/auth/signup", &json!({"email": "owner@example.com", "password": "first-pass-123"}))
        .await;
    assert_eq!(first.status(), StatusCode::CREATED);

    for _ in 0..5 {
        assert_eq!(login_from(&srv, "203.0.113.1", "owner@example.com", "wrong-pass").await, StatusCode::UNAUTHORIZED);
    }
    // Locked for that pair, even with the right password.
    assert_eq!(login_from(&srv, "203.0.113.1", "owner@example.com", "first-pass-123").await, StatusCode::TOO_MANY_REQUESTS);
    // Same account from another address: unaffected.
    assert_eq!(login_from(&srv, "203.0.113.2", "owner@example.com", "first-pass-123").await, StatusCode::OK);
    // Another email from the locked address: not locked (401 = checked, no such user).
    assert_eq!(login_from(&srv, "203.0.113.1", "peer@example.com", "whatever-123").await, StatusCode::UNAUTHORIZED);
}

/// Without a trusted proxy the socket peer is the client: a spoofed
/// X-Forwarded-For does not dodge the lockout.
#[tokio::test]
async fn spoofed_forwarded_for_is_ignored() {
    let srv = TestServer::start_with_env(&[("ANCHOR_AUTH_SECRET", SECRET)]).await;
    for i in 0..5 {
        let ip = format!("198.51.100.{i}");
        assert_eq!(login_from(&srv, &ip, "owner@example.com", "wrong-pass").await, StatusCode::UNAUTHORIZED);
    }
    assert_eq!(login_from(&srv, "198.51.100.99", "owner@example.com", "wrong-pass").await, StatusCode::TOO_MANY_REQUESTS);
}

/// R51.3: behind `ANCHOR_TRUSTED_PROXY=1`, the rightmost XFF hop is used so
/// rotating a client-spoofed leftmost hop cannot bypass lockout.
#[tokio::test]
async fn rightmost_xff_hop_prevents_spoofing_behind_trusted_proxy() {
    let srv = TestServer::start_with_env(&[("ANCHOR_AUTH_SECRET", SECRET), ("ANCHOR_TRUSTED_PROXY", "1")]).await;
    let first = srv
        .post("/auth/signup", &json!({"email": "owner@example.com", "password": "first-pass-123"}))
        .await;
    assert_eq!(first.status(), StatusCode::CREATED);

    for i in 0..5 {
        let xff = format!("198.51.100.{i}, 203.0.113.50");
        assert_eq!(login_from(&srv, &xff, "owner@example.com", "wrong-pass").await, StatusCode::UNAUTHORIZED);
    }
    // Spoofing a new leftmost hop still hits the lockout for 203.0.113.50.
    assert_eq!(
        login_from(&srv, "198.51.100.99, 203.0.113.50", "owner@example.com", "first-pass-123").await,
        StatusCode::TOO_MANY_REQUESTS
    );
}

/// R51.3: `ANCHOR_AUTH_SECRET` shorter than 32 chars refuses to boot.
#[test]
fn short_auth_secret_refuses_boot() {
    let dir = tempfile::tempdir().expect("tempdir");
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_anchorcore"))
        .args(["--no-tray", "--port", "0", "--data-dir"])
        .arg(dir.path())
        .env("ANCHOR_AUTH_SECRET", "too-short-secret")
        .env("ANCHOR_OPEN_BROWSER", "0")
        .env("ANCHOR_SECRETS_NO_KEYRING", "1")
        .output()
        .expect("run anchorcore");
    assert_eq!(out.status.code(), Some(2), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("ANCHOR_AUTH_SECRET") && stderr.contains("32"), "{stderr}");
}

/// R51.3: signup rejects >256-byte passwords with 422 and login rejects them
/// cleanly with 401 without hashing.
#[tokio::test]
async fn password_length_is_capped() {
    let srv = TestServer::start_with_env(&[("ANCHOR_AUTH_SECRET", SECRET)]).await;
    let too_long = "p".repeat(257);
    let signup_long = srv
        .post("/auth/signup", &json!({"email": "owner@example.com", "password": too_long}))
        .await;
    assert_eq!(signup_long.status(), StatusCode::UNPROCESSABLE_ENTITY);

    let max_ok = "p".repeat(256);
    let signup_ok = srv
        .post("/auth/signup", &json!({"email": "owner@example.com", "password": max_ok}))
        .await;
    assert_eq!(signup_ok.status(), StatusCode::CREATED);

    let login_long = srv
        .post("/auth/login", &json!({"email": "owner@example.com", "password": too_long}))
        .await;
    assert_eq!(login_long.status(), StatusCode::UNAUTHORIZED);
}

/// R51.3: new signups store Argon2id hashes; legacy PBKDF2 hashes still log in
/// and transparently upgrade to Argon2id.
#[tokio::test]
async fn argon2id_signup_and_legacy_pbkdf2_upgrade() {
    let srv = TestServer::start_with_env(&[("ANCHOR_AUTH_SECRET", SECRET)]).await;
    let first = srv
        .post("/auth/signup", &json!({"email": "owner@example.com", "password": "first-pass-123"}))
        .await;
    assert_eq!(first.status(), StatusCode::CREATED);

    let stored: String = srv
        .db()
        .query_row("SELECT password_hash FROM users WHERE email='owner@example.com'", [], |r| r.get(0))
        .expect("read hash");
    assert!(stored.starts_with("$argon2id$"), "expected argon2id hash, got {stored}");

    // Seed a legacy PBKDF2 hash for "legacy-pass-123" and confirm login succeeds and upgrades it.
    let salt = "0123456789abcdef0123456789abcdef";
    let mut dk = [0u8; 32];
    pbkdf2::pbkdf2_hmac::<sha2::Sha256>(b"legacy-pass-123", salt.as_bytes(), 10_000, &mut dk);
    let legacy = format!("pbkdf2_sha256$10000${salt}${}", hex::encode(dk));
    srv.db()
        .execute("UPDATE users SET password_hash=?1 WHERE email='owner@example.com'", [&legacy])
        .expect("seed legacy hash");

    let login = srv
        .post("/auth/login", &json!({"email": "owner@example.com", "password": "legacy-pass-123"}))
        .await;
    assert_eq!(login.status(), StatusCode::OK);

    let upgraded: String = srv
        .db()
        .query_row("SELECT password_hash FROM users WHERE email='owner@example.com'", [], |r| r.get(0))
        .expect("read upgraded hash");
    assert!(upgraded.starts_with("$argon2id$"), "expected upgraded argon2id hash, got {upgraded}");
}
