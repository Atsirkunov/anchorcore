//! API contract: Team edition offline licensing (`v1.8.1`) + Personal edition
//! non-regression guarantee.
//!
//! Spawns the real `anchorcore` binary over HTTP. Uses the debug-only
//! `ANCHOR_TEST_LICENSE_PUBKEY` test hook with a throwaway Ed25519 keypair so
//! no production private key ever touches the repo.

mod common;

use base64::Engine as _;
use common::TestServer;
use ed25519_dalek::{Signer, SigningKey};
use reqwest::StatusCode;
use serde_json::{Value, json};

const AUTH_SECRET: &str = "test-team-license-auth-secret-0123456789";

fn sign_test_license(seed: [u8; 32], org: &str, until: &str, trial: bool) -> (String, String) {
    let sk = SigningKey::from_bytes(&seed);
    let pub_hex = hex::encode(sk.verifying_key().to_bytes());
    let key_id = &pub_hex[..8];
    // Keys are strictly sorted ASCII strings, matching `py_canonical`.
    let canonical = if trial {
        format!(
            r#"{{"edition":"team","issued":"2026-01-01","key_id":"{key_id}","maintenance_until":"{until}","org":"{org}","trial":"true"}}"#
        )
    } else {
        format!(
            r#"{{"edition":"team","issued":"2026-01-01","key_id":"{key_id}","maintenance_until":"{until}","org":"{org}"}}"#
        )
    };
    let sig = sk.sign(canonical.as_bytes());
    let sig_b64 = base64::engine::general_purpose::STANDARD.encode(sig.to_bytes());
    let payload: Value = serde_json::from_str(&canonical).expect("canonical json");
    let doc = json!({ "payload": payload, "signature": sig_b64 }).to_string();
    (pub_hex, doc)
}

/// Personal edition (default — `ANCHOR_EDITION` unset) must remain 100% free,
/// key-free, and never gated, even if stray license env vars exist.
#[tokio::test]
async fn personal_edition_stays_key_free_and_never_gated() {
    let srv = TestServer::start_with_env(&[("ANCHOR_LICENSE", "not-even-json")]).await;

    let status: Value = srv.get_json("/system/status").await;
    assert_eq!(status["edition"], "personal");
    assert!(status["license"].is_null(), "personal status must have null license: {status}");

    let lic: Value = srv.get_json("/system/license").await;
    assert_eq!(lic["edition"], "personal");
    assert!(lic["license"].is_null());
    assert_eq!(lic["license_required"], false);

    // Core API surfaces stay completely open in Personal mode.
    assert_eq!(srv.get("/sources").await.status(), StatusCode::OK);
    assert_eq!(srv.get("/items").await.status(), StatusCode::OK);

    // Personal mode rejects license activation with 404 (key-free).
    let put = srv
        .client
        .put(srv.url("/system/license"))
        .header("X-CSRF-Token", srv.csrf())
        .header("X-Anchor-Client", "ui")
        .header("X-Anchor-UI-Token", srv.ui_token())
        .json(&json!({"license": "{}"}))
        .send()
        .await
        .expect("put license");
    assert_eq!(put.status(), StatusCode::NOT_FOUND);
}

/// Team edition without a license boots cleanly (no exit/crash-loop), gates
/// API & MCP behind 402 `license_required`, enforces Admin + UI token on
/// `PUT /system/license`, persists `0o600` `{data_dir}/license.json`, audits to
/// `system_events`, and immediately unlocks all routes on hot-reload.
#[tokio::test]
async fn team_unlicensed_boots_gates_and_activates_via_ui() {
    let (pub_hex, valid_paid) = sign_test_license([11u8; 32], "Acme Team", "2099-12-31", false);
    let (_, expired_trial) = sign_test_license([11u8; 32], "Acme Trial", "2020-01-01", true);

    let srv = TestServer::start_with_env(&[
        ("ANCHOR_EDITION", "team"),
        ("ANCHOR_AUTH_SECRET", AUTH_SECRET),
        ("ANCHOR_TEST_LICENSE_PUBKEY", &pub_hex),
    ])
    .await;

    // 1. Auth & SPA bootstrap stay reachable while unlicensed.
    assert_eq!(srv.get("/health").await.status(), StatusCode::OK);
    assert_eq!(srv.get("/auth/status").await.status(), StatusCode::OK);
    assert_eq!(srv.get("/").await.status(), StatusCode::OK);

    // Unauthenticated API requests still return 401 (auth runs before license gate).
    assert_eq!(srv.get("/sources").await.status(), StatusCode::UNAUTHORIZED);

    // Create admin account + invite a regular member.
    let signup: Value = srv
        .post("/auth/signup", &json!({"email": "admin@acme.test", "password": "admin-password-123"}))
        .await
        .json()
        .await
        .expect("admin signup");
    let admin_tok = signup["access_token"].as_str().expect("admin token").to_string();

    let invite: Value = srv
        .client
        .post(srv.url("/auth/invites"))
        .bearer_auth(&admin_tok)
        .json(&json!({"role": "member"}))
        .send()
        .await
        .expect("create invite")
        .json()
        .await
        .expect("invite json");
    let invite_code = invite["code"].as_str().expect("invite code");
    let member_signup: Value = srv
        .post(
            "/auth/signup",
            &json!({"email": "member@acme.test", "password": "member-password-123", "invite_code": invite_code}),
        )
        .await
        .json()
        .await
        .expect("member signup");
    let member_tok = member_signup["access_token"].as_str().expect("member token").to_string();

    // 2. Signed-in status & license endpoints report missing license; API/MCP return 402.
    let lic: Value = srv
        .client
        .get(srv.url("/system/license"))
        .bearer_auth(&admin_tok)
        .send()
        .await
        .expect("get license")
        .json()
        .await
        .expect("license json");
    assert_eq!(lic["edition"], "team");
    assert_eq!(lic["license_required"], true);
    assert_eq!(lic["license"]["status"], "missing");

    let status: Value = srv
        .client
        .get(srv.url("/system/status"))
        .bearer_auth(&admin_tok)
        .send()
        .await
        .expect("get status")
        .json()
        .await
        .expect("status json");
    assert_eq!(status["edition"], "team");
    assert_eq!(status["license"]["status"], "missing");
    assert_eq!(status["license"]["license_required"], true);

    for (method, path) in [("GET", "/sources"), ("GET", "/items"), ("POST", "/mcp")] {
        let req = match method {
            "POST" => srv.client.post(srv.url(path)).json(&json!({"jsonrpc": "2.0", "id": 1, "method": "initialize"})),
            _ => srv.client.get(srv.url(path)),
        };
        let resp = req.bearer_auth(&admin_tok).send().await.expect("gated route");
        assert_eq!(resp.status(), StatusCode::PAYMENT_REQUIRED, "{method} {path} must return 402");
        let body: Value = resp.json().await.expect("402 json");
        assert_eq!(body["code"], "license_required");
        assert_eq!(body["status"], "missing");
    }

    // 3. PUT /system/license rejects non-UI caller (403) and non-admin member (403).
    let no_ui = srv
        .client
        .put(srv.url("/system/license"))
        .bearer_auth(&admin_tok)
        .json(&json!({"license": valid_paid}))
        .send()
        .await
        .expect("put without ui");
    assert_eq!(no_ui.status(), StatusCode::FORBIDDEN);

    let member_put = srv
        .client
        .put(srv.url("/system/license"))
        .bearer_auth(&member_tok)
        .header("X-Anchor-Client", "ui")
        .header("X-Anchor-UI-Token", srv.ui_token())
        .json(&json!({"license": valid_paid}))
        .send()
        .await
        .expect("member put");
    assert_eq!(member_put.status(), StatusCode::FORBIDDEN);

    // 4. Invalid key and expired trial key are rejected with 422.
    let bad = srv
        .client
        .put(srv.url("/system/license"))
        .bearer_auth(&admin_tok)
        .header("X-Anchor-Client", "ui")
        .header("X-Anchor-UI-Token", srv.ui_token())
        .json(&json!({"license": "{\"payload\":{\"edition\":\"team\"},\"signature\":\"bad\"}"}))
        .send()
        .await
        .expect("put bad");
    assert_eq!(bad.status(), StatusCode::UNPROCESSABLE_ENTITY);

    let exp = srv
        .client
        .put(srv.url("/system/license"))
        .bearer_auth(&admin_tok)
        .header("X-Anchor-Client", "ui")
        .header("X-Anchor-UI-Token", srv.ui_token())
        .json(&json!({"license": expired_trial}))
        .send()
        .await
        .expect("put expired trial");
    assert_eq!(exp.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let exp_body: Value = exp.json().await.expect("expired body");
    assert_eq!(exp_body["status"], "trial_expired");

    // 5. Admin activates valid paid key → 200, hot-reloads, persists 0o600, audits event.
    let ok = srv
        .client
        .put(srv.url("/system/license"))
        .bearer_auth(&admin_tok)
        .header("X-Anchor-Client", "ui")
        .header("X-Anchor-UI-Token", srv.ui_token())
        .json(&json!({"license": valid_paid}))
        .send()
        .await
        .expect("put valid");
    assert_eq!(ok.status(), StatusCode::OK);
    let ok_body: Value = ok.json().await.expect("ok json");
    assert_eq!(ok_body["license_required"], false);
    assert_eq!(ok_body["license"]["status"], "ok");
    assert_eq!(ok_body["license"]["org"], "Acme Team");
    assert_eq!(ok_body["license"]["trial"], false);

    // Persisted file exists with 0o600 permissions on Unix.
    let lic_path = srv.dir.path().join("license.json");
    assert!(lic_path.exists(), "license.json must be written to data_dir");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&lic_path).expect("meta").permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "license.json must be 0o600, got {:o}", mode);
    }

    // Audit event recorded.
    let audit_count: i64 = srv
        .db()
        .query_row("SELECT COUNT(*) FROM system_events WHERE component = 'license'", [], |r| r.get(0))
        .expect("audit count");
    assert_eq!(audit_count, 1);

    // API immediately unlocked without restarting!
    let sources = srv
        .client
        .get(srv.url("/sources"))
        .bearer_auth(&admin_tok)
        .send()
        .await
        .expect("get sources");
    assert_eq!(sources.status(), StatusCode::OK);

    // Persisted `{data_dir}/license.json` survives server restart!
    let mut srv = srv;
    srv.restart(&[
        ("ANCHOR_EDITION", "team"),
        ("ANCHOR_AUTH_SECRET", AUTH_SECRET),
        ("ANCHOR_TEST_LICENSE_PUBKEY", &pub_hex),
    ])
    .await;
    let lic_after: Value = srv
        .client
        .get(srv.url("/system/license"))
        .bearer_auth(&admin_tok)
        .send()
        .await
        .expect("license after restart")
        .json()
        .await
        .expect("license after restart json");
    assert_eq!(lic_after["license_required"], false);
    assert_eq!(lic_after["license"]["status"], "ok");
    assert_eq!(lic_after["license"]["org"], "Acme Team");
    let sources_after = srv
        .client
        .get(srv.url("/sources"))
        .bearer_auth(&admin_tok)
        .send()
        .await
        .expect("sources after restart");
    assert_eq!(sources_after.status(), StatusCode::OK);
}

/// An expired trial mounted via `ANCHOR_LICENSE` boots cleanly in `trial_expired`
/// (402) and is immediately upgraded by pasting a paid license via the UI.
#[tokio::test]
async fn team_expired_trial_env_upgraded_by_ui_paid_key() {
    let (pub_hex, expired_trial) = sign_test_license([22u8; 32], "Eval Corp", "2020-01-01", true);
    let (_, paid_key) = sign_test_license([22u8; 32], "Eval Corp", "2099-12-31", false);

    let srv = TestServer::start_with_env(&[
        ("ANCHOR_EDITION", "team"),
        ("ANCHOR_LICENSE", &expired_trial),
        ("ANCHOR_TEST_LICENSE_PUBKEY", &pub_hex),
    ])
    .await;

    let lic: Value = srv.get_json("/system/license").await;
    assert_eq!(lic["license_required"], true);
    assert_eq!(lic["license"]["status"], "trial_expired");
    assert_eq!(lic["license"]["trial"], true);
    assert_eq!(srv.get("/sources").await.status(), StatusCode::PAYMENT_REQUIRED);

    // Paste paid key via UI (loopback auth-off still requires CSRF + UI capability token).
    let put = srv
        .client
        .put(srv.url("/system/license"))
        .header("X-CSRF-Token", srv.csrf())
        .header("X-Anchor-Client", "ui")
        .header("X-Anchor-UI-Token", srv.ui_token())
        .json(&json!({"license": paid_key}))
        .send()
        .await
        .expect("put paid");
    assert_eq!(put.status(), StatusCode::OK);
    let body: Value = put.json().await.expect("paid json");
    assert_eq!(body["license"]["status"], "ok");
    assert_eq!(body["license"]["trial"], false);
    assert_eq!(body["license_required"], false);

    assert_eq!(srv.get("/sources").await.status(), StatusCode::OK);
}

/// Perpetual fallback: a paid Team key whose `maintenance_until` is in the past
/// runs in `lapsed` status without gating API routes.
#[tokio::test]
async fn team_lapsed_paid_license_keeps_running_perpetually() {
    let (pub_hex, lapsed_paid) = sign_test_license([33u8; 32], "Perpetual Org", "2020-06-01", false);

    let srv = TestServer::start_with_env(&[
        ("ANCHOR_EDITION", "team"),
        ("ANCHOR_LICENSE", &lapsed_paid),
        ("ANCHOR_TEST_LICENSE_PUBKEY", &pub_hex),
    ])
    .await;

    let lic: Value = srv.get_json("/system/license").await;
    assert_eq!(lic["edition"], "team");
    assert_eq!(lic["license_required"], false);
    assert_eq!(lic["license"]["status"], "lapsed");
    assert_eq!(lic["license"]["trial"], false);
    assert_eq!(lic["license"]["org"], "Perpetual Org");

    assert_eq!(srv.get("/sources").await.status(), StatusCode::OK);
}
