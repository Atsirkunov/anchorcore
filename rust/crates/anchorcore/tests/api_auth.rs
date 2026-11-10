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
