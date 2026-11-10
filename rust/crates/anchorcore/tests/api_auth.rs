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
