//! Notion connector (R52.2b) — REST API (`2022-06-28`) for team wikis, specs, and ADRs.
//!
//! Config (flat string map, matching the UI + SecretStore):
//! - `token`: required Notion Integration token (`ntn_…` / `secret_…`, stripped into SecretStore)
//! - `root_ids`: optional comma-separated Notion page or database IDs (when empty, syncs all
//!   pages shared with the integration via `POST /v1/search`)
//! - `base_url`: optional API base URL override (default `https://api.notion.com`)
//! - `max_pages`: optional cap per sync (default 250, clamped 1..=2000)
//!
//! Incremental state stored in `sources.last_sync_cursor` as JSON:
//! `{"notion": {"since": "<max RFC3339>"}}`. Pages with `last_edited_time <= since`
//! are skipped without re-fetching their block trees.
//!
//! Every emitted `IngestionDoc` preserves headings, checkboxes (`- [ ]` / `- [x]`),
//! code fences, tables, page properties (`Status:`, `Owner:`), and clickable
//! `https://www.notion.so/…` `source_ref` URLs.

use std::collections::HashSet;

use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::{
    allow_loopback_egress, bump_cursor, cfg_str, is_older_or_equal, parse_dt, retry_wait, safe_http_client, split_csv,
    ConnectorError, IngestionDoc,
};

const DEFAULT_BASE: &str = "https://api.notion.com";
const NOTION_VERSION: &str = "2022-06-28";
const MAX_BLOCK_DEPTH: usize = 6;
const MAX_BLOCKS_PER_PAGE: usize = 800;
const MAX_RETRIES: u32 = 4;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct NotionCursor {
    #[serde(default)]
    pub since: String,
}

impl NotionCursor {
    pub fn from_source_cursor(raw: &str) -> Self {
        serde_json::from_str::<Value>(raw)
            .ok()
            .and_then(|v| v.get("notion").cloned())
            .and_then(|n| serde_json::from_value::<Self>(n).ok())
            .unwrap_or_default()
    }

    pub fn to_source_cursor(&self) -> String {
        json!({ "notion": self }).to_string()
    }
}

pub struct NotionConnector {
    token: String,
    base_url: String,
    root_ids: Vec<String>,
    max_pages: usize,
    client: Client,
}

/// Normalize a Notion UUID or URL fragment into a clean ID string.
pub(crate) fn normalize_notion_id(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    let tail = trimmed.rsplit('/').next().unwrap_or(trimmed);
    let no_query = tail.split('?').next().unwrap_or(tail);
    let hex_only: String = no_query.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    if hex_only.len() >= 32 {
        let id = &hex_only[hex_only.len() - 32..];
        format!("{}-{}-{}-{}-{}", &id[0..8], &id[8..12], &id[12..16], &id[16..20], &id[20..32])
    } else {
        no_query.to_string()
    }
}

/// Render a Notion `rich_text` array into Markdown text.
pub(crate) fn render_rich_text(arr: Option<&Value>) -> String {
    let Some(items) = arr.and_then(|v| v.as_array()) else {
        return String::new();
    };
    let mut out = String::new();
    for item in items {
        let plain = item.get("plain_text").and_then(|v| v.as_str()).unwrap_or("");
        if plain.is_empty() {
            continue;
        }
        let ann = item.get("annotations");
        let is_code = ann.and_then(|a| a.get("code")).and_then(|v| v.as_bool()).unwrap_or(false);
        let is_bold = ann.and_then(|a| a.get("bold")).and_then(|v| v.as_bool()).unwrap_or(false);
        let href = item.get("href").and_then(|v| v.as_str()).filter(|s| !s.is_empty());
        let styled = if is_code {
            format!("`{plain}`")
        } else if is_bold {
            format!("**{plain}**")
        } else {
            plain.to_string()
        };
        match href {
            Some(url) if !url.starts_with('/') => out.push_str(&format!("[{styled}]({url})")),
            _ => out.push_str(&styled),
        }
    }
    out
}

/// Extract a Notion page's title from its `properties` object.
pub(crate) fn extract_page_title(page: &Value) -> String {
    if let Some(props) = page.get("properties").and_then(|v| v.as_object()) {
        for prop in props.values() {
            if prop.get("type").and_then(|v| v.as_str()) == Some("title") {
                let t = render_rich_text(prop.get("title")).trim().to_string();
                if !t.is_empty() {
                    return t;
                }
            }
        }
    }
    let fallback = render_rich_text(page.get("title")).trim().to_string();
    if !fallback.is_empty() {
        return fallback;
    }
    page.get("id").and_then(|v| v.as_str()).unwrap_or("Untitled").to_string()
}

fn format_property_value(prop: &Value) -> Option<String> {
    let ptype = prop.get("type").and_then(|v| v.as_str())?;
    let val = match ptype {
        "select" => prop.pointer("/select/name").and_then(|v| v.as_str()).map(String::from),
        "status" => prop.pointer("/status/name").and_then(|v| v.as_str()).map(String::from),
        "multi_select" => {
            let names: Vec<&str> = prop
                .get("multi_select")
                .and_then(|v| v.as_array())
                .map(|a| a.iter().filter_map(|x| x.get("name").and_then(|n| n.as_str())).collect())
                .unwrap_or_default();
            (!names.is_empty()).then(|| names.join(", "))
        }
        "people" => {
            let names: Vec<&str> = prop
                .get("people")
                .and_then(|v| v.as_array())
                .map(|a| a.iter().filter_map(|x| x.get("name").and_then(|n| n.as_str())).collect())
                .unwrap_or_default();
            (!names.is_empty()).then(|| names.join(", "))
        }
        "rich_text" => {
            let t = render_rich_text(prop.get("rich_text")).trim().to_string();
            (!t.is_empty()).then_some(t)
        }
        "date" => prop.pointer("/date/start").and_then(|v| v.as_str()).map(String::from),
        "checkbox" => prop.get("checkbox").and_then(|v| v.as_bool()).map(|b| b.to_string()),
        "number" => prop.get("number").and_then(|v| v.as_f64()).map(|n| n.to_string()),
        "url" | "email" => prop.get(ptype).and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(String::from),
        _ => None,
    };
    val.filter(|s| !s.trim().is_empty())
}

/// Format structured Notion database/page properties as `Key: Value` lines so
/// `records.rs` parses `Status:`, `Owner:`, and `Decision:` cleanly.
pub(crate) fn format_page_properties(page: &Value) -> String {
    let Some(props) = page.get("properties").and_then(|v| v.as_object()) else {
        return String::new();
    };
    let mut keys: Vec<&String> = props.keys().collect();
    keys.sort();
    let mut lines = Vec::new();
    for k in keys {
        let Some(prop) = props.get(k) else { continue };
        if prop.get("type").and_then(|v| v.as_str()) == Some("title") {
            continue;
        }
        if let Some(v) = format_property_value(prop) {
            lines.push(format!("{k}: {v}"));
        }
    }
    lines.join("\n")
}

fn render_table_row(row: &Value) -> Option<String> {
    let cells = row.pointer("/table_row/cells").and_then(|v| v.as_array())?;
    let cols: Vec<String> = cells
        .iter()
        .map(|c| render_rich_text(Some(c)).replace('\n', " ").replace('|', "\\|").trim().to_string())
        .collect();
    Some(format!("| {} |", cols.join(" | ")))
}

fn render_text_block(btype: &str, body: &Value, indent: &str, txt: &str) -> Option<String> {
    if txt.is_empty() {
        return None;
    }
    let line = match btype {
        "heading_1" => format!("# {txt}"),
        "heading_2" => format!("## {txt}"),
        "heading_3" => format!("### {txt}"),
        "paragraph" => format!("{indent}{txt}"),
        "bulleted_list_item" => format!("{indent}- {txt}"),
        "numbered_list_item" => format!("{indent}1. {txt}"),
        "to_do" => {
            let mark = if body.get("checked").and_then(|v| v.as_bool()).unwrap_or(false) { "x" } else { " " };
            format!("{indent}- [{mark}] {txt}")
        }
        "quote" | "callout" => format!("{indent}> {txt}"),
        "toggle" => format!("{indent}### {txt}"),
        _ => return None,
    };
    Some(line)
}

fn render_block_line(block: &Value, indent: &str) -> Option<String> {
    let btype = block.get("type").and_then(|v| v.as_str())?;
    if btype == "table_row" {
        return render_table_row(block);
    }
    let body = block.get(btype)?;
    let txt = render_rich_text(body.get("rich_text")).trim().to_string();
    if let Some(line) = render_text_block(btype, body, indent, &txt) {
        return Some(line);
    }
    match btype {
        "code" => {
            let lang = body.get("language").and_then(|v| v.as_str()).unwrap_or("");
            let lang = if lang == "plain text" { "" } else { lang };
            Some(format!("```{lang}\n{txt}\n```"))
        }
        "divider" => Some("---".to_string()),
        "bookmark" | "embed" | "link_preview" => {
            let url = body.get("url").and_then(|v| v.as_str()).unwrap_or("");
            (!url.is_empty()).then(|| format!("{indent}[{url}]({url})"))
        }
        "child_page" => {
            let title = body.get("title").and_then(|v| v.as_str()).unwrap_or("").trim();
            (!title.is_empty()).then(|| format!("{indent}Subpage: {title}"))
        }
        _ => None,
    }
}

/// Convert a flat list of `(depth, block)` pairs into clean Markdown.
pub(crate) fn render_blocks_markdown(blocks: &[(usize, Value)]) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut in_table = false;
    for (depth, block) in blocks {
        let btype = block.get("type").and_then(|v| v.as_str()).unwrap_or("");
        if btype != "table_row" {
            in_table = false;
        }
        let indent = "  ".repeat((*depth).min(4));
        let Some(line) = render_block_line(block, &indent) else {
            continue;
        };
        out.push(line);
        if btype == "table_row" && !in_table {
            in_table = true;
            let cols = block.pointer("/table_row/cells").and_then(|v| v.as_array()).map(|a| a.len()).unwrap_or(1);
            let sep = vec!["---"; cols.max(1)].join(" | ");
            out.push(format!("| {sep} |"));
        }
    }
    out.join("\n\n")
}

pub(crate) fn format_page_doc(page: &Value, blocks: &[(usize, Value)]) -> Option<IngestionDoc> {
    let id = page.get("id").and_then(|v| v.as_str())?.trim();
    if id.is_empty() {
        return None;
    }
    let title = extract_page_title(page);
    let url = page
        .get("url")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(String::from)
        .unwrap_or_else(|| format!("https://www.notion.so/{}", id.replace('-', "")));
    let updated_raw = page.get("last_edited_time").and_then(|v| v.as_str()).unwrap_or("");
    let author = page
        .pointer("/last_edited_by/name")
        .or_else(|| page.pointer("/created_by/name"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    let props_block = format_page_properties(page);
    let body_md = render_blocks_markdown(blocks);
    let mut sections = vec![format!("# {title}")];
    if !props_block.is_empty() {
        sections.push(props_block);
    }
    if !body_md.is_empty() {
        sections.push(body_md);
    }

    Some(IngestionDoc {
        external_id: format!("notion:{id}"),
        title,
        text: sections.join("\n\n"),
        author,
        updated_at: parse_dt(updated_raw),
        source_ref: url,
        package: None,
    })
}

impl NotionConnector {
    pub fn new(config: &Value) -> Result<Self, ConnectorError> {
        let token = cfg_str(config, "token", "");
        if token.is_empty() {
            return Err(ConnectorError("notion connector requires an integration token".to_string()));
        }
        let raw_base = cfg_str(config, "base_url", DEFAULT_BASE).trim_end_matches('/').to_string();
        let base_url = if raw_base.is_empty() { DEFAULT_BASE.to_string() } else { raw_base };
        let parsed =
            reqwest::Url::parse(&base_url).map_err(|e| ConnectorError(format!("invalid notion base_url: {e}")))?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(ConnectorError("notion base_url must use http or https".to_string()));
        }
        let root_ids =
            split_csv(&cfg_str(config, "root_ids", "")).into_iter().map(|r| normalize_notion_id(&r)).collect();
        let max_pages = config
            .get("max_pages")
            .and_then(|v| v.as_str().and_then(|s| s.parse::<usize>().ok()).or_else(|| v.as_u64().map(|n| n as usize)))
            .unwrap_or(250)
            .clamp(1, 2000);
        let client = safe_http_client(&base_url, 60)?;
        Ok(Self { token, base_url, root_ids, max_pages, client })
    }

    fn apply_headers(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        req.header("User-Agent", "AnchorCore")
            .header("Authorization", format!("Bearer {}", self.token))
            .header("Notion-Version", NOTION_VERSION)
            .header("Accept", "application/json")
    }

    async fn send_json(
        &self,
        method: reqwest::Method,
        url: &str,
        body: Option<&Value>,
    ) -> Result<Value, ConnectorError> {
        for attempt in 0..=MAX_RETRIES {
            let mut req = self.apply_headers(self.client.request(method.clone(), url));
            if let Some(b) = body {
                req = req.json(b);
            }
            let resp = req.send().await.map_err(|e| ConnectorError(e.to_string()))?;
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
                return Err(ConnectorError(format!("Notion API {status} on {url}: {preview}")));
            }
            return resp.json::<Value>().await.map_err(|e| ConnectorError(e.to_string()));
        }
        Err(ConnectorError(format!("Notion API rate limit exceeded on {url}")))
    }

    async fn search_pages(&self, prev_since: &str) -> Result<Vec<Value>, ConnectorError> {
        let url = format!("{}/v1/search", self.base_url);
        let mut pages = Vec::new();
        let mut cursor: Option<String> = None;
        while pages.len() < self.max_pages {
            let mut body = json!({
                "filter": { "value": "page", "property": "object" },
                "sort": { "direction": "descending", "timestamp": "last_edited_time" },
                "page_size": 100
            });
            if let Some(ref c) = cursor {
                body["start_cursor"] = Value::String(c.clone());
            }
            let data = self.send_json(reqwest::Method::POST, &url, Some(&body)).await?;
            let results = data.get("results").and_then(|v| v.as_array()).cloned().unwrap_or_default();
            let mut hit_older = false;
            for page in results {
                if page.get("archived").and_then(|v| v.as_bool()).unwrap_or(false)
                    || page.get("in_trash").and_then(|v| v.as_bool()).unwrap_or(false)
                {
                    continue;
                }
                let edited = page.get("last_edited_time").and_then(|v| v.as_str()).unwrap_or("");
                if is_older_or_equal(edited, prev_since) {
                    hit_older = true;
                    break;
                }
                pages.push(page);
                if pages.len() >= self.max_pages {
                    break;
                }
            }
            let has_more = data.get("has_more").and_then(|v| v.as_bool()).unwrap_or(false);
            cursor = data.get("next_cursor").and_then(|v| v.as_str()).map(String::from);
            if hit_older || !has_more || cursor.is_none() {
                break;
            }
        }
        Ok(pages)
    }

    async fn fetch_root_pages(&self, prev_since: &str) -> Result<Vec<Value>, ConnectorError> {
        let mut pages = Vec::new();
        let mut seen = HashSet::new();
        for root_id in &self.root_ids {
            if pages.len() >= self.max_pages {
                break;
            }
            let page_url = format!("{}/v1/pages/{}", self.base_url, root_id);
            if let Ok(page) = self.send_json(reqwest::Method::GET, &page_url, None).await {
                self.push_if_fresh(page, prev_since, &mut seen, &mut pages);
                continue;
            }
            // Fallback: treat root_id as a Notion database and query its rows.
            let db_url = format!("{}/v1/databases/{}/query", self.base_url, root_id);
            let mut cursor: Option<String> = None;
            while pages.len() < self.max_pages {
                let mut body = json!({ "page_size": 100 });
                if let Some(ref c) = cursor {
                    body["start_cursor"] = Value::String(c.clone());
                }
                let data = self.send_json(reqwest::Method::POST, &db_url, Some(&body)).await?;
                for row in data.get("results").and_then(|v| v.as_array()).cloned().unwrap_or_default() {
                    self.push_if_fresh(row, prev_since, &mut seen, &mut pages);
                    if pages.len() >= self.max_pages {
                        break;
                    }
                }
                let has_more = data.get("has_more").and_then(|v| v.as_bool()).unwrap_or(false);
                cursor = data.get("next_cursor").and_then(|v| v.as_str()).map(String::from);
                if !has_more || cursor.is_none() {
                    break;
                }
            }
        }
        Ok(pages)
    }

    fn push_if_fresh(&self, page: Value, prev_since: &str, seen: &mut HashSet<String>, out: &mut Vec<Value>) {
        if page.get("archived").and_then(|v| v.as_bool()).unwrap_or(false)
            || page.get("in_trash").and_then(|v| v.as_bool()).unwrap_or(false)
        {
            return;
        }
        let id = page.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
        if id.is_empty() || !seen.insert(id) {
            return;
        }
        let edited = page.get("last_edited_time").and_then(|v| v.as_str()).unwrap_or("");
        if !is_older_or_equal(edited, prev_since) {
            out.push(page);
        }
    }

    async fn fetch_block_children(&self, block_id: &str) -> Result<Vec<Value>, ConnectorError> {
        let mut all = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let mut url = format!("{}/v1/blocks/{}/children?page_size=100", self.base_url, block_id);
            if let Some(ref c) = cursor {
                url.push_str(&format!("&start_cursor={c}"));
            }
            let data = self.send_json(reqwest::Method::GET, &url, None).await?;
            let results = data.get("results").and_then(|v| v.as_array()).cloned().unwrap_or_default();
            all.extend(results);
            let has_more = data.get("has_more").and_then(|v| v.as_bool()).unwrap_or(false);
            cursor = data.get("next_cursor").and_then(|v| v.as_str()).map(String::from);
            if !has_more || cursor.is_none() || all.len() >= MAX_BLOCKS_PER_PAGE {
                break;
            }
        }
        Ok(all)
    }

    async fn fetch_page_blocks(&self, page_id: &str) -> Result<Vec<(usize, Value)>, ConnectorError> {
        let mut out = Vec::new();
        let mut stack: Vec<(usize, Value)> =
            self.fetch_block_children(page_id).await?.into_iter().rev().map(|b| (0usize, b)).collect();
        while let Some((depth, block)) = stack.pop() {
            if out.len() >= MAX_BLOCKS_PER_PAGE {
                break;
            }
            let btype = block.get("type").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let has_children = block.get("has_children").and_then(|v| v.as_bool()).unwrap_or(false);
            let child_id = block.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
            out.push((depth, block));
            if has_children
                && depth < MAX_BLOCK_DEPTH
                && !child_id.is_empty()
                && btype != "child_page"
                && btype != "child_database"
            {
                if let Ok(children) = self.fetch_block_children(&child_id).await {
                    for child in children.into_iter().rev() {
                        stack.push((depth + 1, child));
                    }
                }
            }
        }
        Ok(out)
    }

    pub async fn fetch(&self, prev: &NotionCursor) -> Result<(Vec<IngestionDoc>, NotionCursor), ConnectorError> {
        crate::common::check_egress_url_with_loopback(&self.base_url, allow_loopback_egress())
            .map_err(|e| ConnectorError(format!("notion base_url rejected: {e}")))?;

        let pages = if self.root_ids.is_empty() {
            self.search_pages(&prev.since).await?
        } else {
            self.fetch_root_pages(&prev.since).await?
        };

        let mut docs = Vec::new();
        let mut next = prev.clone();
        for page in pages {
            let Some(page_id) = page.get("id").and_then(|v| v.as_str()) else { continue };
            let blocks = self.fetch_page_blocks(page_id).await?;
            if let Some(doc) = format_page_doc(&page, &blocks) {
                bump_cursor(&mut next.since, doc.updated_at);
                docs.push(doc);
            }
        }
        Ok((docs, next))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        routing::{get, post},
        Json, Router,
    };
    use serde_json::json;

    #[test]
    fn config_validation_and_id_normalization() {
        assert!(NotionConnector::new(&json!({})).is_err());
        assert!(NotionConnector::new(&json!({"token": "ntn_123", "base_url": "ftp://bad"})).is_err());
        let n = NotionConnector::new(&json!({
            "token": "ntn_test",
            "root_ids": "https://www.notion.so/acme/ADR-001-a1b2c3d4e5f678901234567890abcdef?pvs=4"
        }))
        .unwrap();
        assert_eq!(n.root_ids, vec!["a1b2c3d4-e5f6-7890-1234-567890abcdef"]);
    }

    #[test]
    fn renders_notion_blocks_and_properties_to_markdown() {
        let page = json!({
            "id": "page-1",
            "url": "https://www.notion.so/ADR-7",
            "last_edited_time": "2026-12-20T12:00:00.000Z",
            "properties": {
                "Name": { "type": "title", "title": [{ "plain_text": "ADR-007: Billing Cutover" }] },
                "Status": { "type": "status", "status": { "name": "Accepted" } },
                "Owner": { "type": "people", "people": [{ "name": "Sarah Jenkins" }] }
            }
        });
        let blocks = vec![
            (0, json!({"type": "heading_2", "heading_2": {"rich_text": [{"plain_text": "Decision"}]}})),
            (
                0,
                json!({"type": "paragraph", "paragraph": {"rich_text": [{"plain_text": "Use "}, {"plain_text": "adyen_v2", "annotations": {"code": true}}]}}),
            ),
            (
                0,
                json!({"type": "to_do", "to_do": {"checked": false, "rich_text": [{"plain_text": "Drain legacy webhooks"}]}}),
            ),
            (
                0,
                json!({"type": "table_row", "table_row": {"cells": [[{"plain_text": "Env"}], [{"plain_text": "SLA"}]]}}),
            ),
            (
                0,
                json!({"type": "table_row", "table_row": {"cells": [[{"plain_text": "Prod"}], [{"plain_text": "4m"}]]}}),
            ),
        ];
        let doc = format_page_doc(&page, &blocks).unwrap();
        assert_eq!(doc.external_id, "notion:page-1");
        assert_eq!(doc.source_ref, "https://www.notion.so/ADR-7");
        assert!(doc.text.contains("# ADR-007: Billing Cutover"));
        assert!(doc.text.contains("Status: Accepted"));
        assert!(doc.text.contains("Owner: Sarah Jenkins"));
        assert!(doc.text.contains("## Decision"));
        assert!(doc.text.contains("Use `adyen_v2`"));
        assert!(doc.text.contains("- [ ] Drain legacy webhooks"));
        assert!(doc.text.contains("| Env | SLA |\n\n| --- | --- |\n\n| Prod | 4m |"));
    }

    #[tokio::test]
    async fn mocked_notion_sync_and_incremental_skip() {
        let app = Router::new()
            .route(
                "/v1/search",
                post(|| async {
                    Json(json!({
                        "results": [{
                            "id": "p-101",
                            "url": "https://www.notion.so/p101",
                            "last_edited_time": "2026-12-22T10:00:00.000Z",
                            "properties": {
                                "title": { "type": "title", "title": [{ "plain_text": "SEPA Retry Spec" }] },
                                "Status": { "type": "select", "select": { "name": "Live" } }
                            }
                        }],
                        "has_more": false,
                        "next_cursor": null
                    }))
                }),
            )
            .route(
                "/v1/blocks/p-101/children",
                get(|| async {
                    Json(json!({
                        "results": [
                            {
                                "id": "b-1", "type": "heading_2", "has_children": false,
                                "heading_2": { "rich_text": [{ "plain_text": "Retry Cap" }] }
                            },
                            {
                                "id": "b-2", "type": "toggle", "has_children": true,
                                "toggle": { "rich_text": [{ "plain_text": "Backoff Details" }] }
                            }
                        ],
                        "has_more": false
                    }))
                }),
            )
            .route(
                "/v1/blocks/b-2/children",
                get(|| async {
                    Json(json!({
                        "results": [{
                            "id": "b-3", "type": "bulleted_list_item", "has_children": false,
                            "bulleted_list_item": { "rich_text": [{ "plain_text": "Max 3 retries (2s/8s/32s)" }] }
                        }],
                        "has_more": false
                    }))
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            axum::serve(listener, app).await.ok();
        });

        let conn = NotionConnector::new(&json!({
            "token": "ntn_secret",
            "base_url": format!("http://{addr}")
        }))
        .unwrap();

        let (docs, cursor) = conn.fetch(&NotionCursor::default()).await.unwrap();
        assert_eq!(docs.len(), 1);
        assert!(docs[0].text.contains("Max 3 retries (2s/8s/32s)"));
        assert!(!cursor.since.is_empty());

        // Second sync with saved cursor skips the unchanged page.
        let (docs2, _) = conn.fetch(&cursor).await.unwrap();
        assert!(docs2.is_empty());

        // Cursor JSON round-trip.
        let round = NotionCursor::from_source_cursor(&cursor.to_source_cursor());
        assert_eq!(round, cursor);
        handle.abort();
    }
}
