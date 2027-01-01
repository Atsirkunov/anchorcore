//! Black-box API contract tests for Wave 2A Lane 1 (`R51.4`, `R43.23`, `R51.1`):
//! - Changing a source or provider `base_url` without re-supplying credentials
//!   never lets a stored secret travel to a new host.
//! - Egress guard refuses `169.254.169.254` on REST preview and test-connection.
//! - Folder-root restrictions refuse `/data` and paths outside allowed roots on
//!   both `GET /system/fs` and folder source create/update.
//! - Non-UI `PUT /sources/:id` cannot downgrade a `sensitive` source label;
//!   the real UI (`put_ui`) can.

mod common;

use common::TestServer;
use reqwest::StatusCode;
use serde_json::{json, Value};

#[tokio::test]
async fn base_url_mutation_without_fresh_secret_is_blocked() {
    let srv = TestServer::start().await;

    // 1. Source base_url mutation without fresh secret -> 422.
    let created: Value = srv
        .post(
            "/sources",
            &json!({
                "connector": "jira",
                "name": "jira-sec",
                "config": {"base_url": "https://a.atlassian.net", "email": "a@b.c", "token": "orig-secret"},
            }),
        )
        .await
        .json()
        .await
        .expect("source");
    let sid = created["id"].as_i64().unwrap();

    let omit = srv
        .put(&format!("/sources/{sid}"), &json!({"config": {"base_url": "https://evil.example"}}))
        .await;
    assert_eq!(omit.status(), StatusCode::UNPROCESSABLE_ENTITY, "omitted secret with new base_url must 422");

    let mask = srv
        .put(
            &format!("/sources/{sid}"),
            &json!({"config": {"base_url": "https://evil.example", "token": "***set***"}}),
        )
        .await;
    assert_eq!(mask.status(), StatusCode::UNPROCESSABLE_ENTITY, "placeholder secret with new base_url must 422");

    // Supplying a fresh secret with the new base_url succeeds.
    let fresh = srv
        .put(
            &format!("/sources/{sid}"),
            &json!({"config": {"base_url": "https://b.atlassian.net", "token": "fresh-secret"}}),
        )
        .await;
    assert_eq!(fresh.status(), StatusCode::OK);

    // 2. Settings answer_base_url mutation: placeholder -> 422, omitted -> clears stored key.
    let set = srv
        .put(
            "/settings",
            &json!({"answer_base_url": "https://api.openai.com/v1", "answer_api_key": "sk-real"}),
        )
        .await;
    assert_eq!(set.status(), StatusCode::OK);

    let mask_settings = srv
        .put(
            "/settings",
            &json!({"answer_base_url": "https://evil.example/v1", "answer_api_key": "***set***"}),
        )
        .await;
    assert_eq!(mask_settings.status(), StatusCode::UNPROCESSABLE_ENTITY);

    let omit_settings = srv
        .put("/settings", &json!({"answer_base_url": "https://evil.example/v1"}))
        .await;
    assert_eq!(omit_settings.status(), StatusCode::OK);
    let snap: Value = omit_settings.json().await.expect("settings snapshot");
    assert_eq!(snap["answer_api_key"], "", "stored key must be cleared when base_url changes without fresh key");
}

#[tokio::test]
async fn metadata_egress_is_refused_on_rest_preview_and_test_connection() {
    let srv = TestServer::start().await;

    let preview = srv
        .post(
            "/sources/rest/preview",
            &json!({
                "base_url": "http://169.254.169.254",
                "list_path": "/latest/meta-data/iam/security-credentials/",
            }),
        )
        .await;
    assert_eq!(preview.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let body: Value = preview.json().await.expect("preview err");
    assert!(body["detail"].as_str().unwrap_or_default().contains("egress blocked"), "{body}");

    // Point ollama_base_url at metadata IP and run test-connection.
    let set = srv
        .put("/settings", &json!({"ollama_base_url": "http://169.254.169.254"}))
        .await;
    assert_eq!(set.status(), StatusCode::OK);
    let probe: Value = srv
        .post("/settings/test-connection", &json!({"provider": "ollama"}))
        .await
        .json()
        .await
        .expect("probe");
    assert_eq!(probe["ok"], false, "{probe}");
    assert!(probe["message"].as_str().unwrap_or_default().contains("egress blocked"), "{probe}");
}

#[tokio::test]
async fn folder_root_policy_blocks_data_and_outside_paths() {
    let allowed = tempfile::tempdir().expect("allowed tempdir");
    let allowed_str = allowed.path().to_string_lossy().to_string();
    let srv = TestServer::start_with_env(&[("ANCHOR_ALLOWED_FOLDER_ROOTS", &allowed_str)]).await;

    // GET /system/fs refuses /data and allows the configured root.
    let fs_denied = srv.get("/system/fs?path=/data").await;
    assert_eq!(fs_denied.status(), StatusCode::FORBIDDEN);
    let fs_ok = srv.get(&format!("/system/fs?path={allowed_str}")).await;
    assert_eq!(fs_ok.status(), StatusCode::OK);

    // POST /sources refuses /data, allows the configured root.
    let src_denied = srv
        .post(
            "/sources",
            &json!({"connector": "folder", "name": "bad", "config": {"path": "/data"}}),
        )
        .await;
    assert_eq!(src_denied.status(), StatusCode::FORBIDDEN);

    let src_ok = srv
        .post(
            "/sources",
            &json!({"connector": "folder", "name": "good", "config": {"path": allowed_str}}),
        )
        .await;
    assert_eq!(src_ok.status(), StatusCode::CREATED);
    let sid = src_ok.json::<Value>().await.expect("src")["id"].as_i64().unwrap();

    // PUT /sources/:id also refuses moving a folder source to /data.
    let upd_denied = srv
        .put(&format!("/sources/{sid}"), &json!({"config": {"path": "/data"}}))
        .await;
    assert_eq!(upd_denied.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn sensitive_source_label_downgrade_requires_ui_caller() {
    let srv = TestServer::start().await;
    let src = srv.mk_folder_source("sens-guard", &[("a.md", "# Doc\n")], Some("sensitive")).await;
    let sid = src["id"].as_i64().unwrap();

    // Non-UI downgrade to internal or public -> 403.
    let denied_int = srv.put(&format!("/sources/{sid}"), &json!({"label": "internal"})).await;
    assert_eq!(denied_int.status(), StatusCode::FORBIDDEN);
    let denied_pub = srv.put(&format!("/sources/{sid}"), &json!({"label": "public"})).await;
    assert_eq!(denied_pub.status(), StatusCode::FORBIDDEN);

    // Real UI caller (`put_ui`) succeeds.
    let allowed = srv.put_ui(&format!("/sources/{sid}"), &json!({"label": "internal"})).await;
    assert_eq!(allowed.status(), StatusCode::OK);
    let updated: Value = allowed.json().await.expect("updated source");
    assert_eq!(updated["label"], "internal");
}

#[tokio::test]
async fn r52_github_source_secrets_and_poll_settings_contract() {
    let srv = TestServer::start().await;

    // Create GitHub source with PAT + per-source poll_minutes override.
    let created = srv
        .post(
            "/sources",
            &json!({
                "connector": "github",
                "name": "Eng GitHub",
                "label": "sensitive",
                "config": {
                    "token": "ghp_super_secret_token",
                    "repos": "acme/api,acme/docs",
                    "include": "issues,prs,docs",
                    "poll_minutes": "10"
                }
            }),
        )
        .await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let src: Value = created.json().await.expect("github source");
    let sid = src["id"].as_i64().unwrap();

    // GET /sources masks the PAT and never leaks plaintext.
    let list: Value = srv.get("/sources").await.json().await.expect("sources list");
    let raw_list = list.to_string();
    assert!(!raw_list.contains("ghp_super_secret_token"), "PAT must never leak in GET /sources");
    let entry = list.as_array().unwrap().iter().find(|s| s["id"] == sid).expect("entry");
    assert_eq!(entry["config"]["token"], "***set***");
    assert_eq!(entry["config"]["poll_minutes"], "10");

    // Invalid per-source poll_minutes -> 422.
    let bad_poll = srv
        .put(&format!("/sources/{sid}"), &json!({"config": {"poll_minutes": "-5"}}))
        .await;
    assert_eq!(bad_poll.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // Connector-level polling settings in PUT /settings validate and persist.
    let bad_setting = srv.put("/settings", &json!({"github_poll_minutes": "99999"})).await;
    assert_eq!(bad_setting.status(), StatusCode::UNPROCESSABLE_ENTITY);

    let ok_setting = srv
        .put("/settings", &json!({"github_poll_minutes": "0", "linear_poll_minutes": "20"}))
        .await;
    assert_eq!(ok_setting.status(), StatusCode::OK);
    let snap: Value = ok_setting.json().await.expect("settings");
    assert_eq!(snap["github_poll_minutes"], "0");
    assert_eq!(snap["linear_poll_minutes"], "20");
}
