//! API contract: Team auth (`ANCHOR_AUTH_SECRET` set). R50.2 — signup
//! creates the first account only; every later signup is 403 and login is
//! unchanged.

mod common;

use common::TestServer;
use reqwest::StatusCode;
use serde_json::{json, Value};

const SECRET: &str = "test-auth-secret-0123456789abcdef";

#[tokio::test]
async fn signup_closes_after_first_account() {
    let srv = TestServer::start_with_env(&[("ANCHOR_AUTH_SECRET", SECRET)]).await;

    let first = srv.post("/auth/signup", &json!({"email": "owner@example.com", "password": "first-pass-123"})).await;
    assert_eq!(first.status(), StatusCode::CREATED);
    let body: Value = first.json().await.expect("signup json");
    assert!(body["access_token"].as_str().is_some_and(|t| !t.is_empty()));

    let second = srv.post("/auth/signup", &json!({"email": "peer@example.com", "password": "second-pass-123"})).await;
    assert_eq!(second.status(), StatusCode::FORBIDDEN);
    let body: Value = second.json().await.expect("403 json");
    assert!(body["detail"].as_str().is_some_and(|d| d.contains("Signup is closed")), "{body}");

    // Re-using the first email is refused the same way (no 409 / enumeration).
    let again = srv.post("/auth/signup", &json!({"email": "owner@example.com", "password": "another-pass-123"})).await;
    assert_eq!(again.status(), StatusCode::FORBIDDEN);

    let users: i64 = srv.db().query_row("SELECT COUNT(*) FROM users", [], |r| r.get(0)).expect("count users");
    assert_eq!(users, 1);

    // Login is unchanged for the first account.
    let login = srv.post("/auth/login", &json!({"email": "owner@example.com", "password": "first-pass-123"})).await;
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
    let me: Value =
        srv.client.get(srv.url("/auth/me")).bearer_auth(&token).send().await.expect("send").json().await.expect("me");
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
    let first = srv.post("/auth/signup", &json!({"email": "owner@example.com", "password": "first-pass-123"})).await;
    assert_eq!(first.status(), StatusCode::CREATED);

    for _ in 0..5 {
        assert_eq!(login_from(&srv, "203.0.113.1", "owner@example.com", "wrong-pass").await, StatusCode::UNAUTHORIZED);
    }
    // Locked for that pair, even with the right password.
    assert_eq!(
        login_from(&srv, "203.0.113.1", "owner@example.com", "first-pass-123").await,
        StatusCode::TOO_MANY_REQUESTS
    );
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
    assert_eq!(
        login_from(&srv, "198.51.100.99", "owner@example.com", "wrong-pass").await,
        StatusCode::TOO_MANY_REQUESTS
    );
}

/// R51.3: behind `ANCHOR_TRUSTED_PROXY=1`, the rightmost XFF hop is used so
/// rotating a client-spoofed leftmost hop cannot bypass lockout.
#[tokio::test]
async fn rightmost_xff_hop_prevents_spoofing_behind_trusted_proxy() {
    let srv = TestServer::start_with_env(&[("ANCHOR_AUTH_SECRET", SECRET), ("ANCHOR_TRUSTED_PROXY", "1")]).await;
    let first = srv.post("/auth/signup", &json!({"email": "owner@example.com", "password": "first-pass-123"})).await;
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
    let signup_long = srv.post("/auth/signup", &json!({"email": "owner@example.com", "password": too_long})).await;
    assert_eq!(signup_long.status(), StatusCode::UNPROCESSABLE_ENTITY);

    let max_ok = "p".repeat(256);
    let signup_ok = srv.post("/auth/signup", &json!({"email": "owner@example.com", "password": max_ok})).await;
    assert_eq!(signup_ok.status(), StatusCode::CREATED);

    let login_long = srv.post("/auth/login", &json!({"email": "owner@example.com", "password": too_long})).await;
    assert_eq!(login_long.status(), StatusCode::UNAUTHORIZED);
}

/// R51.3: new signups store Argon2id hashes; legacy PBKDF2 hashes still log in
/// and transparently upgrade to Argon2id.
#[tokio::test]
async fn argon2id_signup_and_legacy_pbkdf2_upgrade() {
    let srv = TestServer::start_with_env(&[("ANCHOR_AUTH_SECRET", SECRET)]).await;
    let first = srv.post("/auth/signup", &json!({"email": "owner@example.com", "password": "first-pass-123"})).await;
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

    let login = srv.post("/auth/login", &json!({"email": "owner@example.com", "password": "legacy-pass-123"})).await;
    assert_eq!(login.status(), StatusCode::OK);

    let upgraded: String = srv
        .db()
        .query_row("SELECT password_hash FROM users WHERE email='owner@example.com'", [], |r| r.get(0))
        .expect("read upgraded hash");
    assert!(upgraded.starts_with("$argon2id$"), "expected upgraded argon2id hash, got {upgraded}");
}

/// R43.18: admin creates an invite, member signs up with it (receiving role=member),
/// member is 403 on admin routes (/settings, /sources, /backup/export, /auth/invites)
/// and 200 on read routes (/qa/search, /sources GET, /auth/me).
#[tokio::test]
async fn admin_invite_member_signup_and_rbac() {
    let srv = TestServer::start_with_env(&[("ANCHOR_AUTH_SECRET", SECRET)]).await;

    let admin_signup: Value = srv
        .post("/auth/signup", &json!({"email": "admin@example.com", "password": "admin-pass-123"}))
        .await
        .json()
        .await
        .expect("admin signup json");
    assert_eq!(admin_signup["user"]["role"], "admin");
    let admin_tok = admin_signup["access_token"].as_str().expect("admin token").to_string();

    let admin_me: Value = srv
        .client
        .get(srv.url("/auth/me"))
        .bearer_auth(&admin_tok)
        .send()
        .await
        .expect("me")
        .json()
        .await
        .expect("me json");
    assert_eq!(admin_me["role"], "admin");

    // Admin creates a member invite.
    let inv_resp = srv
        .client
        .post(srv.url("/auth/invites"))
        .bearer_auth(&admin_tok)
        .json(&json!({"role": "member", "expires_hours": 24}))
        .send()
        .await
        .expect("create invite");
    assert_eq!(inv_resp.status(), StatusCode::CREATED);
    let inv: Value = inv_resp.json().await.expect("invite json");
    let code = inv["code"].as_str().expect("invite code").to_string();
    assert_eq!(inv["role"], "member");

    // List invites returns metadata without code_hash.
    let list_inv: Value = srv
        .client
        .get(srv.url("/auth/invites"))
        .bearer_auth(&admin_tok)
        .send()
        .await
        .expect("list invites")
        .json()
        .await
        .expect("list invites json");
    assert_eq!(list_inv["invites"].as_array().unwrap().len(), 1);
    assert!(list_inv["invites"][0].get("code_hash").is_none());

    // Member signs up using the invite code.
    let member_resp = srv
        .post(
            "/auth/signup",
            &json!({"email": "member@example.com", "password": "member-pass-123", "invite_code": code}),
        )
        .await;
    assert_eq!(member_resp.status(), StatusCode::CREATED);
    let member_body: Value = member_resp.json().await.expect("member signup json");
    assert_eq!(member_body["user"]["role"], "member");
    let member_tok = member_body["access_token"].as_str().expect("member token").to_string();

    // Reusing the same invite code is rejected with 403.
    let reuse = srv
        .post("/auth/signup", &json!({"email": "other@example.com", "password": "other-pass-123", "invite_code": code}))
        .await;
    assert_eq!(reuse.status(), StatusCode::FORBIDDEN);

    // Member is blocked (403) on admin routes.
    let put_settings = srv
        .client
        .put(srv.url("/settings"))
        .bearer_auth(&member_tok)
        .json(&json!({"llm_mode": "agent"}))
        .send()
        .await
        .expect("put settings");
    assert_eq!(put_settings.status(), StatusCode::FORBIDDEN);

    let post_source = srv
        .client
        .post(srv.url("/sources"))
        .bearer_auth(&member_tok)
        .json(&json!({"name": "x", "connector": "folder", "config": {"path": "/tmp"}}))
        .send()
        .await
        .expect("post source");
    assert_eq!(post_source.status(), StatusCode::FORBIDDEN);

    let post_backup = srv
        .client
        .post(srv.url("/backup/export"))
        .bearer_auth(&member_tok)
        .json(&json!({}))
        .send()
        .await
        .expect("post backup");
    assert_eq!(post_backup.status(), StatusCode::FORBIDDEN);

    let get_invites =
        srv.client.get(srv.url("/auth/invites")).bearer_auth(&member_tok).send().await.expect("member get invites");
    assert_eq!(get_invites.status(), StatusCode::FORBIDDEN);

    // Member can access read routes (/qa/search, /sources GET, /auth/me).
    let search = srv
        .client
        .post(srv.url("/qa/search"))
        .bearer_auth(&member_tok)
        .json(&json!({"query": "anything"}))
        .send()
        .await
        .expect("member search");
    assert_eq!(search.status(), StatusCode::OK);

    let sources = srv.client.get(srv.url("/sources")).bearer_auth(&member_tok).send().await.expect("member sources");
    assert_eq!(sources.status(), StatusCode::OK);

    let member_me: Value = srv
        .client
        .get(srv.url("/auth/me"))
        .bearer_auth(&member_tok)
        .send()
        .await
        .expect("member me")
        .json()
        .await
        .expect("member me json");
    assert_eq!(member_me["role"], "member");

    // Admin can revoke an unused invite.
    let inv2: Value = srv
        .client
        .post(srv.url("/auth/invites"))
        .bearer_auth(&admin_tok)
        .json(&json!({"role": "member"}))
        .send()
        .await
        .expect("create invite 2")
        .json()
        .await
        .expect("invite 2 json");
    let inv2_id = inv2["id"].as_i64().unwrap();
    let del = srv
        .client
        .delete(srv.url(&format!("/auth/invites/{inv2_id}")))
        .bearer_auth(&admin_tok)
        .send()
        .await
        .expect("delete invite");
    assert_eq!(del.status(), StatusCode::OK);
    let use_deleted = srv
        .post(
            "/auth/signup",
            &json!({"email": "late@example.com", "password": "late-pass-123", "invite_code": inv2["code"]}),
        )
        .await;
    assert_eq!(use_deleted.status(), StatusCode::FORBIDDEN);
}

/// R51.15: revocable scoped read-only API tokens — create, list, use on read
/// routes, 403 on mutations, 401 after revoke.
#[tokio::test]
async fn api_tokens_lifecycle_and_read_only_enforcement() {
    let srv = TestServer::start_with_env(&[("ANCHOR_AUTH_SECRET", SECRET)]).await;

    let admin: Value = srv
        .post("/auth/signup", &json!({"email": "admin@example.com", "password": "admin-pass-123"}))
        .await
        .json()
        .await
        .expect("admin signup");
    let admin_tok = admin["access_token"].as_str().expect("jwt").to_string();

    let create_resp = srv
        .client
        .post(srv.url("/auth/tokens"))
        .bearer_auth(&admin_tok)
        .json(&json!({"name": "ci-agent"}))
        .send()
        .await
        .expect("create token");
    assert_eq!(create_resp.status(), StatusCode::CREATED);
    let created: Value = create_resp.json().await.expect("token json");
    let api_tok = created["token"].as_str().expect("plaintext token").to_string();
    let tok_id = created["id"].as_i64().expect("token id");
    assert!(api_tok.starts_with("ac_tok_"), "{api_tok}");
    assert_eq!(created["token_prefix"].as_str().unwrap().len(), 12);

    // List tokens never returns the plaintext token or hash.
    let list: Value = srv
        .client
        .get(srv.url("/auth/tokens"))
        .bearer_auth(&admin_tok)
        .send()
        .await
        .expect("list tokens")
        .json()
        .await
        .expect("list json");
    assert_eq!(list["tokens"].as_array().unwrap().len(), 1);
    assert!(list["tokens"][0].get("token").is_none());
    assert!(list["tokens"][0].get("token_hash").is_none());

    // API token works on read endpoints (GET /sources, POST /qa/search).
    let get_src = srv.client.get(srv.url("/sources")).bearer_auth(&api_tok).send().await.expect("token get sources");
    assert_eq!(get_src.status(), StatusCode::OK);

    let search = srv
        .client
        .post(srv.url("/qa/search"))
        .bearer_auth(&api_tok)
        .json(&json!({"query": "hello"}))
        .send()
        .await
        .expect("token search");
    assert_eq!(search.status(), StatusCode::OK);

    // API token is strictly read-only: mutations return 403.
    let mutate = srv
        .client
        .post(srv.url("/sources"))
        .bearer_auth(&api_tok)
        .json(&json!({"name": "bad", "connector": "folder", "config": {"path": "/tmp"}}))
        .send()
        .await
        .expect("token mutate");
    assert_eq!(mutate.status(), StatusCode::FORBIDDEN);
    let body: Value = mutate.json().await.expect("403 json");
    assert_eq!(body["detail"], "API tokens are read-only");

    let self_revoke = srv
        .client
        .delete(srv.url(&format!("/auth/tokens/{tok_id}")))
        .bearer_auth(&api_tok)
        .send()
        .await
        .expect("token self revoke");
    assert_eq!(self_revoke.status(), StatusCode::FORBIDDEN);

    // Admin revokes the token → subsequent calls return 401.
    let revoke = srv
        .client
        .delete(srv.url(&format!("/auth/tokens/{tok_id}")))
        .bearer_auth(&admin_tok)
        .send()
        .await
        .expect("revoke");
    assert_eq!(revoke.status(), StatusCode::OK);

    let after_revoke = srv.client.get(srv.url("/sources")).bearer_auth(&api_tok).send().await.expect("after revoke");
    assert_eq!(after_revoke.status(), StatusCode::UNAUTHORIZED);
}

/// R53.1: Team admin user lifecycle — list teammates, deactivate (immediately
/// revoking both live JWTs and API tokens), prevent self/last-admin lockout,
/// reactivate, and issue one-time password-reset codes.
#[tokio::test]
async fn r53_1_admin_user_lifecycle_deactivation_and_password_reset() {
    let srv = TestServer::start_with_env(&[("ANCHOR_AUTH_SECRET", SECRET)]).await;

    let admin: Value = srv
        .post("/auth/signup", &json!({"email": "admin@example.com", "password": "admin-pass-123"}))
        .await
        .json()
        .await
        .expect("admin signup");
    let admin_tok = admin["access_token"].as_str().expect("admin tok").to_string();
    let admin_id = admin["user"]["id"].as_i64().expect("admin id");

    // Invite a member and sign them up.
    let inv: Value = srv
        .client
        .post(srv.url("/auth/invites"))
        .bearer_auth(&admin_tok)
        .json(&json!({"role": "member"}))
        .send()
        .await
        .expect("invite")
        .json()
        .await
        .expect("invite json");
    let invite_code = inv["code"].as_str().expect("invite code");

    let member: Value = srv
        .post(
            "/auth/signup",
            &json!({"email": "teammate@example.com", "password": "member-pass-123", "invite_code": invite_code}),
        )
        .await
        .json()
        .await
        .expect("member signup");
    let member_tok = member["access_token"].as_str().expect("member tok").to_string();
    let member_id = member["user"]["id"].as_i64().expect("member id");

    // Member creates an API token.
    let tok_resp: Value = srv
        .client
        .post(srv.url("/auth/tokens"))
        .bearer_auth(&member_tok)
        .json(&json!({"name": "Laptop MCP"}))
        .send()
        .await
        .expect("create token")
        .json()
        .await
        .expect("token json");
    let member_api_tok = tok_resp["token"].as_str().expect("api tok").to_string();

    // Non-admin cannot list or modify users.
    let forbid =
        srv.client.get(srv.url("/auth/users")).bearer_auth(&member_tok).send().await.expect("member list users");
    assert_eq!(forbid.status(), StatusCode::FORBIDDEN);

    // Admin lists both teammates with active token count.
    let list: Value = srv
        .client
        .get(srv.url("/auth/users"))
        .bearer_auth(&admin_tok)
        .send()
        .await
        .expect("admin list users")
        .json()
        .await
        .expect("list json");
    let users = list["users"].as_array().expect("users array");
    assert_eq!(users.len(), 2);
    let m_row = users.iter().find(|u| u["id"] == member_id).expect("member row");
    assert_eq!(m_row["active"], true);
    assert_eq!(m_row["active_tokens"], 1);

    // Last-admin and self-deactivation guards.
    let self_disable = srv
        .client
        .patch(srv.url(&format!("/auth/users/{admin_id}")))
        .bearer_auth(&admin_tok)
        .json(&json!({"active": false}))
        .send()
        .await
        .expect("self disable");
    assert_eq!(self_disable.status(), StatusCode::BAD_REQUEST);

    let demote_last = srv
        .client
        .patch(srv.url(&format!("/auth/users/{admin_id}")))
        .bearer_auth(&admin_tok)
        .json(&json!({"role": "member"}))
        .send()
        .await
        .expect("demote last admin");
    assert_eq!(demote_last.status(), StatusCode::CONFLICT);

    // Deactivate teammate → JWT, API token, and login all fail immediately.
    let deact = srv
        .client
        .patch(srv.url(&format!("/auth/users/{member_id}")))
        .bearer_auth(&admin_tok)
        .json(&json!({"active": false}))
        .send()
        .await
        .expect("deactivate");
    assert_eq!(deact.status(), StatusCode::OK);
    let deact_body: Value = deact.json().await.expect("deact json");
    assert_eq!(deact_body["active"], false);
    assert_eq!(deact_body["active_tokens"], 0);

    let jwt_after = srv.client.get(srv.url("/auth/me")).bearer_auth(&member_tok).send().await.expect("jwt after");
    assert_eq!(jwt_after.status(), StatusCode::UNAUTHORIZED);

    let api_after = srv.client.get(srv.url("/sources")).bearer_auth(&member_api_tok).send().await.expect("api after");
    assert_eq!(api_after.status(), StatusCode::UNAUTHORIZED);

    let login_disabled =
        srv.post("/auth/login", &json!({"email": "teammate@example.com", "password": "member-pass-123"})).await;
    assert_eq!(login_disabled.status(), StatusCode::UNAUTHORIZED);

    // Cannot issue password reset while disabled.
    let reset_disabled = srv
        .client
        .post(srv.url(&format!("/auth/users/{member_id}/reset-invite")))
        .bearer_auth(&admin_tok)
        .json(&json!({}))
        .send()
        .await
        .expect("reset while disabled");
    assert_eq!(reset_disabled.status(), StatusCode::CONFLICT);

    // Reactivate teammate, issue password-reset code, and complete reset.
    let react = srv
        .client
        .patch(srv.url(&format!("/auth/users/{member_id}")))
        .bearer_auth(&admin_tok)
        .json(&json!({"active": true, "role": "admin"}))
        .send()
        .await
        .expect("reactivate");
    assert_eq!(react.status(), StatusCode::OK);

    let reset_inv = srv
        .client
        .post(srv.url(&format!("/auth/users/{member_id}/reset-invite")))
        .bearer_auth(&admin_tok)
        .json(&json!({"expires_hours": 12}))
        .send()
        .await
        .expect("create reset invite");
    assert_eq!(reset_inv.status(), StatusCode::CREATED);
    let reset_body: Value = reset_inv.json().await.expect("reset body");
    let reset_code = reset_body["code"].as_str().expect("reset code").to_string();
    assert!(reset_code.starts_with("ac_rst_"));

    let done = srv
        .post(
            "/auth/reset-password",
            &json!({
                "email": "teammate@example.com",
                "reset_code": reset_code,
                "password": "brand-new-password-456"
            }),
        )
        .await;
    assert_eq!(done.status(), StatusCode::OK);
    let done_json: Value = done.json().await.expect("reset done json");
    let new_tok = done_json["access_token"].as_str().expect("new tok").to_string();
    assert_eq!(done_json["user"]["role"], "admin");

    // New token works; old password & reused reset code both fail.
    let me = srv.client.get(srv.url("/auth/me")).bearer_auth(&new_tok).send().await.expect("me");
    assert_eq!(me.status(), StatusCode::OK);

    let old_login =
        srv.post("/auth/login", &json!({"email": "teammate@example.com", "password": "member-pass-123"})).await;
    assert_eq!(old_login.status(), StatusCode::UNAUTHORIZED);

    let reuse = srv
        .post(
            "/auth/reset-password",
            &json!({
                "email": "teammate@example.com",
                "reset_code": reset_code,
                "password": "another-password-789"
            }),
        )
        .await;
    assert_eq!(reuse.status(), StatusCode::FORBIDDEN);
}
