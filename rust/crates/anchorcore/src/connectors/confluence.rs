//! Confluence connector (R52.2b) — Cloud (`/wiki/rest/api`) & Server/Data Center (`/rest/api`).
//!
//! Config (flat string map, matching the UI + SecretStore):
//! - `base_url`: required Confluence base URL (e.g. `https://acme.atlassian.net/wiki`
//!   or `https://confluence.acme.internal`)
//! - `email`: optional Atlassian Cloud email (when set, uses Basic `email:token`;
//!   when empty, uses `Authorization: Bearer <token>` for Server/DC PATs)
//! - `token`: required API token or Personal Access Token (stripped into SecretStore)
//! - `spaces`: optional comma-separated space keys (e.g. `ENG,OPS,ARCH`)
//! - `cql`: optional custom CQL query (overrides `spaces` filter)
//! - `include_comments`: optional `"true"` / `"false"` (default `true`)
//! - `max_pages`: optional cap per sync (default 250, clamped 1..=2000)
//!
//! Incremental state stored in `sources.last_sync_cursor` as JSON:
//! `{"confluence": {"since": "<max RFC3339>"}}`.
//!
//! Converts Confluence XHTML Storage Format (headings, lists, `<ac:task>` checkboxes,
//! `<ac:structured-macro ac:name="code|info|note|warning">`, pipe tables, links)
//! into clean section-structured Markdown with clickable page URLs.

use base64::{engine::general_purpose::STANDARD, Engine as _};
use regex::Regex;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::{
    allow_loopback_egress, bump_cursor, cfg_str, is_older_or_equal, parse_dt, retry_wait, safe_http_client, split_csv,
    ConnectorError, IngestionDoc,
};

const MAX_RETRIES: u32 = 4;
const PAGE_LIMIT: usize = 50;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ConfluenceCursor {
    #[serde(default)]
    pub since: String,
}

impl ConfluenceCursor {
    pub fn from_source_cursor(raw: &str) -> Self {
        serde_json::from_str::<Value>(raw)
            .ok()
            .and_then(|v| v.get("confluence").cloned())
            .and_then(|c| serde_json::from_value::<Self>(c).ok())
            .unwrap_or_default()
    }

    pub fn to_source_cursor(&self) -> String {
        json!({ "confluence": self }).to_string()
    }
}

pub struct ConfluenceConnector {
    base_url: String,
    email: String,
    token: String,
    spaces: Vec<String>,
    cql: String,
    include_comments: bool,
    max_pages: usize,
    client: Client,
}

fn decode_html_entities(input: &str) -> String {
    input
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&mdash;", "—")
        .replace("&ndash;", "–")
}

fn strip_tags(html: &str) -> String {
    let re_tag = Regex::new(r"(?s)<[^>]+>").unwrap();
    decode_html_entities(&re_tag.replace_all(html, "")).trim().to_string()
}

fn convert_code_macros(html: &str) -> String {
    let re = Regex::new(r#"(?is)<ac:structured-macro[^>]*ac:name="code"[^>]*>(.*?)</ac:structured-macro>"#).unwrap();
    let re_lang = Regex::new(r#"(?is)<ac:parameter[^>]*ac:name="language"[^>]*>(.*?)</ac:parameter>"#).unwrap();
    let re_cdata = Regex::new(r#"(?s)<!\[CDATA\[(.*?)\]\]>"#).unwrap();
    let re_body = Regex::new(r#"(?is)<ac:plain-text-body>(.*?)</ac:plain-text-body>"#).unwrap();

    re.replace_all(html, |caps: &regex::Captures| {
        let inner = &caps[1];
        let lang = re_lang.captures(inner).map(|c| strip_tags(&c[1])).unwrap_or_default();
        let code = re_cdata
            .captures(inner)
            .map(|c| c[1].to_string())
            .or_else(|| re_body.captures(inner).map(|c| decode_html_entities(&c[1])))
            .unwrap_or_default();
        format!("\n\n```{lang}\n{}\n```\n\n", code.trim())
    })
    .into_owned()
}

fn convert_tasks(html: &str) -> String {
    let re_task = Regex::new(r#"(?is)<ac:task>(.*?)</ac:task>"#).unwrap();
    let re_status = Regex::new(r#"(?is)<ac:task-status>(.*?)</ac:task-status>"#).unwrap();
    let re_body = Regex::new(r#"(?is)<ac:task-body>(.*?)</ac:task-body>"#).unwrap();
    re_task
        .replace_all(html, |caps: &regex::Captures| {
            let inner = &caps[1];
            let done = re_status.captures(inner).map(|c| c[1].trim().eq_ignore_ascii_case("complete")).unwrap_or(false);
            let text = re_body.captures(inner).map(|c| strip_tags(&c[1])).unwrap_or_default();
            if text.is_empty() {
                String::new()
            } else {
                format!("\n- [{}] {text}", if done { "x" } else { " " })
            }
        })
        .into_owned()
}

fn convert_tables(html: &str) -> String {
    let re_table = Regex::new(r#"(?is)<table[^>]*>(.*?)</table>"#).unwrap();
    let re_row = Regex::new(r#"(?is)<tr[^>]*>(.*?)</tr>"#).unwrap();
    let re_cell = Regex::new(r#"(?is)<t[hd][^>]*>(.*?)</t[hd]>"#).unwrap();
    re_table
        .replace_all(html, |tcaps: &regex::Captures| {
            let mut rows = Vec::new();
            for rcap in re_row.captures_iter(&tcaps[1]) {
                let cols: Vec<String> = re_cell
                    .captures_iter(&rcap[1])
                    .map(|cc| strip_tags(&cc[1]).replace('\n', " ").replace('|', "\\|"))
                    .collect();
                if !cols.is_empty() {
                    rows.push(cols);
                }
            }
            if rows.is_empty() {
                return String::new();
            }
            let mut md = Vec::new();
            let width = rows[0].len().max(1);
            md.push(format!("| {} |", rows[0].join(" | ")));
            md.push(format!("| {} |", vec!["---"; width].join(" | ")));
            for row in rows.iter().skip(1) {
                md.push(format!("| {} |", row.join(" | ")));
            }
            format!("\n\n{}\n\n", md.join("\n"))
        })
        .into_owned()
}

fn convert_headings_and_inline(html: &str) -> String {
    let mut s = html.to_string();
    for lvl in 1..=6usize {
        let re = Regex::new(&format!(r#"(?is)<h{lvl}[^>]*>(.*?)</h{lvl}>"#)).unwrap();
        let prefix = "#".repeat(lvl);
        s = re.replace_all(&s, |c: &regex::Captures| format!("\n\n{prefix} {}\n\n", strip_tags(&c[1]))).into_owned();
    }
    let re_a = Regex::new(r#"(?is)<a[^>]*href="([^"]+)"[^>]*>(.*?)</a>"#).unwrap();
    s = re_a
        .replace_all(&s, |c: &regex::Captures| {
            let label = strip_tags(&c[2]);
            if label.is_empty() {
                c[1].to_string()
            } else {
                format!("[{label}]({})", &c[1])
            }
        })
        .into_owned();
    let re_code = Regex::new(r#"(?is)<code[^>]*>(.*?)</code>"#).unwrap();
    s = re_code.replace_all(&s, |c: &regex::Captures| format!("`{}`", strip_tags(&c[1]))).into_owned();
    let re_li = Regex::new(r#"(?is)<li[^>]*>(.*?)</li>"#).unwrap();
    s = re_li.replace_all(&s, |c: &regex::Captures| format!("\n- {}", strip_tags(&c[1]))).into_owned();
    let re_bq = Regex::new(r#"(?is)<blockquote[^>]*>(.*?)</blockquote>"#).unwrap();
    s = re_bq.replace_all(&s, |c: &regex::Captures| format!("\n> {}\n", strip_tags(&c[1]))).into_owned();
    s
}

/// Convert Confluence Storage Format (XHTML + `ac:*` macros) into clean Markdown.
pub(crate) fn xhtml_to_markdown(xhtml: &str) -> String {
    let step1 = convert_code_macros(xhtml);
    let step2 = convert_tasks(&step1);
    let step3 = convert_tables(&step2);
    let step4 = convert_headings_and_inline(&step3);
    let re_breaks = Regex::new(r#"(?is)<br\s*/?>|</p>|</div>|</ac:rich-text-body>"#).unwrap();
    let with_nl = re_breaks.replace_all(&step4, "\n");
    let re_tags = Regex::new(r#"(?s)<[^>]+>"#).unwrap();
    let clean = decode_html_entities(&re_tags.replace_all(&with_nl, ""));
    let lines: Vec<&str> = clean.lines().map(str::trim_end).collect();
    let joined = lines.join("\n");
    let re_blank = Regex::new(r"\n{3,}").unwrap();
    re_blank.replace_all(&joined, "\n\n").trim().to_string()
}

pub(crate) fn build_cql(spaces: &[String], custom_cql: &str, since: &str) -> String {
    let mut base = if !custom_cql.trim().is_empty() {
        format!("({})", custom_cql.trim())
    } else if spaces.is_empty() {
        "type = page".to_string()
    } else {
        let quoted: Vec<String> = spaces.iter().map(|s| format!("\"{}\"", s.replace('"', ""))).collect();
        format!("type = page AND space in ({})", quoted.join(", "))
    };
    if let Some(dt) = parse_dt(since) {
        let formatted = dt.format("%Y-%m-%d %H:%M");
        base.push_str(&format!(" AND lastmodified >= \"{formatted}\""));
    }
    base
}

fn page_url(base_url: &str, page: &Value) -> String {
    let webui = page.pointer("/_links/webui").and_then(|v| v.as_str()).unwrap_or("");
    if webui.starts_with("http://") || webui.starts_with("https://") {
        return webui.to_string();
    }
    if !webui.is_empty() {
        return format!("{}{}", base_url.trim_end_matches('/'), webui);
    }
    let id = page.get("id").and_then(|v| v.as_str()).unwrap_or("");
    format!("{}/pages/viewpage.action?pageId={id}", base_url.trim_end_matches('/'))
}

pub(crate) fn format_page_doc(base_url: &str, page: &Value, comments: &[Value]) -> Option<IngestionDoc> {
    let id = page.get("id").and_then(|v| v.as_str())?.trim();
    if id.is_empty() {
        return None;
    }
    let title = page.get("title").and_then(|v| v.as_str()).unwrap_or(id).trim();
    let space_key = page.pointer("/space/key").and_then(|v| v.as_str()).unwrap_or("");
    let space_name = page.pointer("/space/name").and_then(|v| v.as_str()).unwrap_or(space_key);
    let ancestors: Vec<&str> = page
        .get("ancestors")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|x| x.get("title").and_then(|t| t.as_str())).collect())
        .unwrap_or_default();
    let author = page
        .pointer("/version/by/displayName")
        .or_else(|| page.pointer("/history/createdBy/displayName"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let updated_raw = page.pointer("/version/when").and_then(|v| v.as_str()).unwrap_or("");
    let storage = page.pointer("/body/storage/value").and_then(|v| v.as_str()).unwrap_or("");
    let body_md = xhtml_to_markdown(storage);

    let mut sections = vec![format!("# {title}")];
    let mut meta = Vec::new();
    if !space_name.is_empty() {
        meta.push(format!("Space: {space_name} ({space_key})"));
    }
    if !ancestors.is_empty() {
        meta.push(format!("Path: {}", ancestors.join(" > ")));
    }
    if !author.is_empty() {
        meta.push(format!("Author: {author}"));
    }
    if !meta.is_empty() {
        sections.push(meta.join("\n"));
    }
    if !body_md.is_empty() {
        sections.push(body_md);
    }

    let comment_blocks: Vec<String> = comments
        .iter()
        .filter_map(|c| {
            let html = c.pointer("/body/storage/value").and_then(|v| v.as_str())?;
            let md = xhtml_to_markdown(html);
            if md.is_empty() {
                return None;
            }
            let who = c.pointer("/version/by/displayName").and_then(|v| v.as_str()).unwrap_or("Comment");
            Some(format!("### {who}\n\n{md}"))
        })
        .collect();
    if !comment_blocks.is_empty() {
        sections.push(format!("## Comments\n\n{}", comment_blocks.join("\n\n")));
    }

    Some(IngestionDoc {
        external_id: format!("confluence:{id}"),
        title: title.to_string(),
        text: sections.join("\n\n"),
        author,
        updated_at: parse_dt(updated_raw),
        source_ref: page_url(base_url, page),
        package: None,
    })
}

impl ConfluenceConnector {
    pub fn new(config: &Value) -> Result<Self, ConnectorError> {
        let base_url = cfg_str(config, "base_url", "").trim_end_matches('/').to_string();
        if base_url.is_empty() {
            return Err(ConnectorError("confluence connector requires base_url".to_string()));
        }
        let parsed =
            reqwest::Url::parse(&base_url).map_err(|e| ConnectorError(format!("invalid confluence base_url: {e}")))?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(ConnectorError("confluence base_url must use http or https".to_string()));
        }
        let token = cfg_str(config, "token", "");
        if token.is_empty() {
            return Err(ConnectorError("confluence connector requires an API token or PAT".to_string()));
        }
        let email = cfg_str(config, "email", "");
        let spaces = split_csv(&cfg_str(config, "spaces", ""));
        let cql = cfg_str(config, "cql", "");
        let include_comments = !cfg_str(config, "include_comments", "true").eq_ignore_ascii_case("false");
        let max_pages = config
            .get("max_pages")
            .and_then(|v| v.as_str().and_then(|s| s.parse::<usize>().ok()).or_else(|| v.as_u64().map(|n| n as usize)))
            .unwrap_or(250)
            .clamp(1, 2000);
        let client = safe_http_client(&base_url, 60)?;

        Ok(Self { base_url, email, token, spaces, cql, include_comments, max_pages, client })
    }

    fn apply_auth(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        let r = req.header("User-Agent", "AnchorCore").header("Accept", "application/json");
        if self.email.is_empty() {
            r.header("Authorization", format!("Bearer {}", self.token))
        } else {
            let encoded = STANDARD.encode(format!("{}:{}", self.email, self.token));
            r.header("Authorization", format!("Basic {encoded}"))
        }
    }

    async fn get_json(&self, url: &str, query: &[(&str, String)]) -> Result<Value, ConnectorError> {
        for attempt in 0..=MAX_RETRIES {
            let resp = self
                .apply_auth(self.client.get(url).query(query))
                .send()
                .await
                .map_err(|e| ConnectorError(e.to_string()))?;
            let status = resp.status();
            if (status == reqwest::StatusCode::TOO_MANY_REQUESTS || status == reqwest::StatusCode::SERVICE_UNAVAILABLE)
                && attempt < MAX_RETRIES
            {
                let wait = retry_wait(resp.headers(), attempt);
                tokio::time::sleep(std::time::Duration::from_secs(wait)).await;
                continue;
            }
            if !status.is_success() {
                let err_body = resp.text().await.unwrap_or_default();
                let preview: String = err_body.chars().take(240).collect();
                return Err(ConnectorError(format!("Confluence API {status} on {url}: {preview}")));
            }
            return resp.json::<Value>().await.map_err(|e| ConnectorError(e.to_string()));
        }
        Err(ConnectorError(format!("Confluence API rate limit exceeded on {url}")))
    }

    async fn fetch_comments(&self, page_id: &str) -> Vec<Value> {
        let url = format!("{}/rest/api/content/{page_id}/child/comment", self.base_url);
        let query = vec![("expand", "body.storage,version".to_string()), ("limit", "50".to_string())];
        self.get_json(&url, &query)
            .await
            .ok()
            .and_then(|v| v.get("results").and_then(|r| r.as_array()).cloned())
            .unwrap_or_default()
    }

    pub async fn fetch(
        &self,
        prev: &ConfluenceCursor,
    ) -> Result<(Vec<IngestionDoc>, ConfluenceCursor), ConnectorError> {
        crate::common::check_egress_url_with_loopback(&self.base_url, allow_loopback_egress())
            .map_err(|e| ConnectorError(format!("confluence base_url rejected: {e}")))?;

        let cql = build_cql(&self.spaces, &self.cql, &prev.since);
        let url = format!("{}/rest/api/content/search", self.base_url);
        let mut docs = Vec::new();
        let mut next = prev.clone();
        let mut start = 0usize;

        while docs.len() < self.max_pages {
            let query = vec![
                ("cql", cql.clone()),
                ("expand", "body.storage,version,space,ancestors,history.createdBy".to_string()),
                ("limit", PAGE_LIMIT.to_string()),
                ("start", start.to_string()),
            ];
            let data = self.get_json(&url, &query).await?;
            let results = data.get("results").and_then(|v| v.as_array()).cloned().unwrap_or_default();
            let fetched_len = results.len();
            if fetched_len == 0 {
                break;
            }
            for page in results {
                let updated_raw = page.pointer("/version/when").and_then(|v| v.as_str()).unwrap_or("");
                if is_older_or_equal(updated_raw, &prev.since) {
                    continue;
                }
                let page_id = page.get("id").and_then(|v| v.as_str()).unwrap_or("");
                let comments = if self.include_comments && !page_id.is_empty() {
                    self.fetch_comments(page_id).await
                } else {
                    Vec::new()
                };
                if let Some(doc) = format_page_doc(&self.base_url, &page, &comments) {
                    bump_cursor(&mut next.since, doc.updated_at);
                    docs.push(doc);
                }
                if docs.len() >= self.max_pages {
                    break;
                }
            }
            let has_next = data.pointer("/_links/next").and_then(|v| v.as_str()).is_some();
            if !has_next || fetched_len < PAGE_LIMIT {
                break;
            }
            start += fetched_len;
        }
        Ok((docs, next))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{routing::get, Json, Router};
    use serde_json::json;

    #[test]
    fn config_and_cql_builder() {
        assert!(ConfluenceConnector::new(&json!({})).is_err());
        assert!(ConfluenceConnector::new(&json!({"base_url": "https://acme.atlassian.net/wiki"})).is_err());
        let c = ConfluenceConnector::new(&json!({
            "base_url": "https://acme.atlassian.net/wiki/",
            "email": "dev@acme.com",
            "token": "tok_123",
            "spaces": "ENG, OPS"
        }))
        .unwrap();
        assert_eq!(c.base_url, "https://acme.atlassian.net/wiki");
        assert_eq!(c.spaces, vec!["ENG", "OPS"]);
        let cql = build_cql(&c.spaces, "", "2026-12-20T14:30:00Z");
        assert!(cql.contains("space in (\"ENG\", \"OPS\")"));
        assert!(cql.contains("lastmodified >= \"2026-12-20 14:30\""));
    }

    #[test]
    fn converts_confluence_storage_xhtml_to_markdown() {
        let xhtml = r#"
            <h2>Rollback Procedure</h2>
            <p>Disable <code>tenant_billing_router</code> &amp; drain workers.</p>
            <ac:structured-macro ac:name="code">
              <ac:parameter ac:name="language">bash</ac:parameter>
              <ac:plain-text-body><![CDATA[billing-worker --drain 30s]]></ac:plain-text-body>
            </ac:structured-macro>
            <ac:task-list>
              <ac:task><ac:task-status>incomplete</ac:task-status><ac:task-body>Verify zero duplicate invoices</ac:task-body></ac:task>
              <ac:task><ac:task-status>complete</ac:task-status><ac:task-body>Notify SRE</ac:task-body></ac:task>
            </ac:task-list>
            <table><tr><th>Step</th><th>SLA</th></tr><tr><td>Flip</td><td>4m</td></tr></table>
        "#;
        let md = xhtml_to_markdown(xhtml);
        assert!(md.contains("## Rollback Procedure"));
        assert!(md.contains("Disable `tenant_billing_router` & drain workers."));
        assert!(md.contains("```bash\nbilling-worker --drain 30s\n```"));
        assert!(md.contains("- [ ] Verify zero duplicate invoices"));
        assert!(md.contains("- [x] Notify SRE"));
        assert!(md.contains("| Step | SLA |\n| --- | --- |\n| Flip | 4m |"));
    }

    #[tokio::test]
    async fn mocked_confluence_sync_with_comments_and_incremental_skip() {
        let app = Router::new()
            .route("/wiki/rest/api/content/search", get(|| async {
                Json(json!({
                    "results": [{
                        "id": "44102",
                        "title": "Runbook: SEPA Manual Replay",
                        "space": { "key": "OPS", "name": "Operations" },
                        "ancestors": [{ "title": "Engineering" }, { "title": "Runbooks" }],
                        "version": {
                            "when": "2026-12-21T09:15:00.000Z",
                            "by": { "displayName": "Priya Nair" }
                        },
                        "body": { "storage": { "value": "<h2>Pre-Replay</h2><p>Confirm reason code <code>AB05</code>.</p>" } },
                        "_links": { "webui": "/spaces/OPS/pages/44102" }
                    }],
                    "_links": {}
                }))
            }))
            .route("/wiki/rest/api/content/44102/child/comment", get(|| async {
                Json(json!({
                    "results": [{
                        "version": { "by": { "displayName": "Kenji Sato" } },
                        "body": { "storage": { "value": "<p>Decision: require UETR check first.</p>" } }
                    }]
                }))
            }));

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            axum::serve(listener, app).await.ok();
        });

        let conn = ConfluenceConnector::new(&json!({
            "base_url": format!("http://{addr}/wiki"),
            "email": "ops@acme.example",
            "token": "api_tok",
            "spaces": "OPS"
        }))
        .unwrap();

        let (docs, cursor) = conn.fetch(&ConfluenceCursor::default()).await.unwrap();
        assert_eq!(docs.len(), 1);
        assert_eq!(docs[0].external_id, "confluence:44102");
        assert_eq!(docs[0].source_ref, format!("http://{addr}/wiki/spaces/OPS/pages/44102"));
        assert!(docs[0].text.contains("Path: Engineering > Runbooks"));
        assert!(docs[0].text.contains("Confirm reason code `AB05`."));
        assert!(docs[0].text.contains("Decision: require UETR check first."));

        let (docs2, _) = conn.fetch(&cursor).await.unwrap();
        assert!(docs2.is_empty());
        assert_eq!(ConfluenceCursor::from_source_cursor(&cursor.to_source_cursor()), cursor);
        handle.abort();
    }
}
