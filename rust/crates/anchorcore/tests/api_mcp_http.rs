//! API contract: Streamable HTTP MCP (`POST /mcp`, B14.2 / R51.15) in both
//! Personal mode (auth off) and Team mode (auth on with scoped read-only API tokens).

mod common;

use common::TestServer;
use reqwest::StatusCode;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const SECRET: &str = "test-auth-secret-0123456789abcdef";

async fn create_and_sync_folder(
    srv: &TestServer,
    jwt: &str,
    name: &str,
    label: &str,
    file_name: &str,
    content: &str,
) -> i64 {
    let dir = srv.work.path().join(name);
    std::fs::create_dir_all(&dir).expect("mkdir source");
    std::fs::write(dir.join(file_name), content).expect("write fixture");

    let created: Value = srv
        .client
        .post(srv.url("/sources"))
        .bearer_auth(jwt)
        .json(&json!({
            "name": name,
            "connector": "folder",
            "label": label,
            "config": {"path": dir.to_string_lossy()}
        }))
        .send()
        .await
        .expect("create source")
        .json()
        .await
        .expect("source json");
    let sid = created["id"].as_i64().expect("source id");

    let sync_resp = srv
        .client
        .post(srv.url(&format!("/sources/{sid}/sync")))
        .bearer_auth(jwt)
        .send()
        .await
        .expect("sync source");
    assert!(sync_resp.status().is_success(), "sync failed: {}", sync_resp.status());
    let job: Value = sync_resp.json().await.expect("job json");
    let jid = job["id"].as_i64().expect("job id");

    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        let st: Value = srv
            .client
            .get(srv.url(&format!("/sources/jobs/{jid}")))
            .bearer_auth(jwt)
            .send()
            .await
            .expect("poll job")
            .json()
            .await
            .expect("job status json");
        match st["status"].as_str() {
            Some("running") | Some("pending") => tokio::time::sleep(Duration::from_millis(100)).await,
            Some("failed") | Some("cancelled") => panic!("sync job {jid} failed: {st}"),
            _ => return sid,
        }
    }
    panic!("sync job {jid} timed out");
}

#[tokio::test]
async fn mcp_http_personal_mode_initialize_list_and_notification() {
    let srv = TestServer::start().await;

    // Personal mode (auth off): POST /mcp works without X-CSRF-Token.
    let init = srv
        .client
        .post(srv.url("/mcp"))
        .json(&json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}))
        .send()
        .await
        .expect("initialize");
    assert_eq!(init.status(), StatusCode::OK);
    let body: Value = init.json().await.expect("init json");
    assert_eq!(body["result"]["serverInfo"]["name"], "anchorcore");
    assert!(body["result"]["instructions"].as_str().is_some_and(|s| !s.is_empty()));

    // Notification (no id) → 202 Accepted.
    let notif = srv
        .client
        .post(srv.url("/mcp"))
        .json(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
        .send()
        .await
        .expect("notification");
    assert_eq!(notif.status(), StatusCode::ACCEPTED);

    // tools/list advertises all 12 read-only tools.
    let list: Value = srv
        .client
        .post(srv.url("/mcp"))
        .json(&json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}))
        .send()
        .await
        .expect("tools/list")
        .json()
        .await
        .expect("tools/list json");
    let tools = list["result"]["tools"].as_array().expect("tools array");
    assert_eq!(tools.len(), 12);

    // Invalid JSON → 400 with JSON-RPC -32700 parse error.
    let bad = srv
        .client
        .post(srv.url("/mcp"))
        .header("content-type", "application/json")
        .body("{not json")
        .send()
        .await
        .expect("bad json");
    assert_eq!(bad.status(), StatusCode::BAD_REQUEST);
    let err: Value = bad.json().await.expect("err json");
    assert_eq!(err["error"]["code"], -32700);
}

#[tokio::test]
async fn mcp_http_team_mode_api_tokens_and_public_scope() {
    let srv = TestServer::start_with_env(&[("ANCHOR_AUTH_SECRET", SECRET)]).await;

    // Unauthenticated POST /mcp is 401 when auth is on.
    let unauth = srv
        .client
        .post(srv.url("/mcp"))
        .json(&json!({"jsonrpc": "2.0", "id": 1, "method": "initialize"}))
        .send()
        .await
        .expect("unauth mcp");
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    let admin: Value = srv
        .post("/auth/signup", &json!({"email": "admin@example.com", "password": "admin-pass-123"}))
        .await
        .json()
        .await
        .expect("admin signup");
    let jwt = admin["access_token"].as_str().expect("jwt").to_string();

    create_and_sync_folder(
        &srv,
        &jwt,
        "public_docs",
        "public",
        "pub.md",
        "# Public Guide\n\nPublic launch handbook mentions emerald_beacon_token.\n",
    )
    .await;
    create_and_sync_folder(
        &srv,
        &jwt,
        "internal_docs",
        "internal",
        "priv.md",
        "# Internal Roadmap\n\nInternal roadmap mentions obsidian_secret_token.\n",
    )
    .await;
    create_and_sync_folder(
        &srv,
        &jwt,
        "sensitive_docs",
        "sensitive",
        "sens.md",
        "# Payroll\n\nSensitive payroll mentions crimson_payroll_token.\n",
    )
    .await;

    // Create full read-only token and public-only scoped token.
    let full_tok_json: Value = srv
        .client
        .post(srv.url("/auth/tokens"))
        .bearer_auth(&jwt)
        .json(&json!({"name": "full-reader", "public_only": false}))
        .send()
        .await
        .expect("create full token")
        .json()
        .await
        .expect("full token json");
    let full_tok = full_tok_json["token"].as_str().unwrap().to_string();
    let full_tok_id = full_tok_json["id"].as_i64().unwrap();

    let pub_tok_json: Value = srv
        .client
        .post(srv.url("/auth/tokens"))
        .bearer_auth(&jwt)
        .json(&json!({"name": "public-reader", "public_only": true}))
        .send()
        .await
        .expect("create public token")
        .json()
        .await
        .expect("public token json");
    let pub_tok = pub_tok_json["token"].as_str().unwrap().to_string();

    // 1. initialize + tools/list with API token.
    let list_res: Value = srv
        .client
        .post(srv.url("/mcp"))
        .bearer_auth(&full_tok)
        .json(&json!({"jsonrpc": "2.0", "id": 10, "method": "tools/list"}))
        .send()
        .await
        .expect("tools/list")
        .json()
        .await
        .expect("tools/list json");
    assert_eq!(list_res["result"]["tools"].as_array().unwrap().len(), 12);

    // 2. tools/call list_sources returns all 3 sources.
    let src_res: Value = srv
        .client
        .post(srv.url("/mcp"))
        .bearer_auth(&full_tok)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 11,
            "method": "tools/call",
            "params": {"name": "list_sources", "arguments": {}}
        }))
        .send()
        .await
        .expect("list_sources")
        .json()
        .await
        .expect("list_sources json");
    assert_eq!(src_res["result"]["isError"], false, "{src_res}");
    let src_payload: Value = serde_json::from_str(src_res["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(src_payload["sources"].as_array().unwrap().len(), 3);

    // 3. tools/call search with full token sees public + internal, but NOT sensitive
    //    (even if the caller tries to spoof UI headers!).
    let search_internal: Value = srv
        .client
        .post(srv.url("/mcp"))
        .bearer_auth(&full_tok)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 12,
            "method": "tools/call",
            "params": {"name": "search", "arguments": {"query": "obsidian_secret_token"}}
        }))
        .send()
        .await
        .expect("search internal")
        .json()
        .await
        .expect("search internal json");
    let internal_payload: Value =
        serde_json::from_str(search_internal["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert!(!internal_payload["hits"].as_array().unwrap().is_empty(), "{internal_payload}");

    let search_sensitive: Value = srv
        .client
        .post(srv.url("/mcp"))
        .bearer_auth(&full_tok)
        .header("X-Anchor-Client", "ui")
        .header("X-Anchor-UI-Token", srv.ui_token())
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 13,
            "method": "tools/call",
            "params": {"name": "search", "arguments": {"query": "crimson_payroll_token"}}
        }))
        .send()
        .await
        .expect("search sensitive")
        .json()
        .await
        .expect("search sensitive json");
    let sens_payload: Value =
        serde_json::from_str(search_sensitive["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert!(sens_payload["hits"].as_array().unwrap().is_empty(), "sensitive must be withheld: {sens_payload}");
    assert_eq!(sens_payload["refusal"], "gated_provider", "{sens_payload}");

    // 4. public_only API token sees public_docs, hides internal and sensitive
    //    even when caller explicitly passes public_only: false.
    let pub_hits_res: Value = srv
        .client
        .post(srv.url("/mcp"))
        .bearer_auth(&pub_tok)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 14,
            "method": "tools/call",
            "params": {"name": "search", "arguments": {"query": "emerald_beacon_token", "public_only": false}}
        }))
        .send()
        .await
        .expect("pub search")
        .json()
        .await
        .expect("pub search json");
    let pub_payload: Value =
        serde_json::from_str(pub_hits_res["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert!(!pub_payload["hits"].as_array().unwrap().is_empty(), "{pub_payload}");

    let pub_blocked_res: Value = srv
        .client
        .post(srv.url("/mcp"))
        .bearer_auth(&pub_tok)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 15,
            "method": "tools/call",
            "params": {"name": "search", "arguments": {"query": "obsidian_secret_token", "public_only": false}}
        }))
        .send()
        .await
        .expect("pub blocked search")
        .json()
        .await
        .expect("pub blocked search json");
    let pub_blocked_payload: Value =
        serde_json::from_str(pub_blocked_res["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert!(
        pub_blocked_payload["hits"].as_array().unwrap().is_empty(),
        "public_only token must hide internal docs: {pub_blocked_payload}"
    );

    // 5. Revoked token returns 401 on POST /mcp.
    let rev = srv
        .client
        .delete(srv.url(&format!("/auth/tokens/{full_tok_id}")))
        .bearer_auth(&jwt)
        .send()
        .await
        .expect("revoke token");
    assert_eq!(rev.status(), StatusCode::OK);

    let revoked_call = srv
        .client
        .post(srv.url("/mcp"))
        .bearer_auth(&full_tok)
        .json(&json!({"jsonrpc": "2.0", "id": 16, "method": "tools/list"}))
        .send()
        .await
        .expect("revoked mcp");
    assert_eq!(revoked_call.status(), StatusCode::UNAUTHORIZED);
}
