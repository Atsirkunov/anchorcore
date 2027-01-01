//! GitHub connector (R52.2a) — REST v3 + GraphQL Discussions for engineering teams.
//!
//! Config (flat string map, matching the UI + SecretStore):
//! - `token`: optional PAT / fine-grained PAT (stripped into SecretStore; sent as
//!   `Authorization: Bearer <token>`, required for private repos & Discussions)
//! - `repos`: comma-separated `owner/repo` list (e.g. `acme/api,acme/docs`)
//! - `orgs`: optional comma-separated GitHub orgs (discovers non-archived repos;
//!   at least one of `repos` or `orgs` is required)
//! - `include`: comma-separated scopes from `issues,prs,discussions,docs`
//!   (default `issues,prs,docs`)
//! - `docs_paths`: comma-separated path prefixes/filenames for repo docs/ADRs
//!   (default `README.md,CONTRIBUTING.md,ARCHITECTURE.md,CHANGELOG.md,docs/,adr/,adrs/,rfcs/`;
//!   `*` matches all supported doc files)
//! - `branch`: optional branch override for repo docs (default: repo's `default_branch`)
//! - `base_url`: optional GitHub Enterprise API base URL (default `https://api.github.com`)
//! - `max_items`: optional cap per repo per category (default 200, clamped 1..=2000)
//!
//! Incremental state stored in `sources.last_sync_cursor` as JSON:
//! `{"github": {"since": "<max RFC3339>", "blobs": {"owner/repo/path": "<git sha>"}}}`.
//! Unchanged doc blobs are skipped without re-downloading; issues/PRs/discussions
//! filter by `updated_at > since`.
//!
//! Every emitted `IngestionDoc` carries a clickable `https://github.com/…`
//! `source_ref` URL and structured Markdown so `records.rs` extracts
//! `Decision:`, `Status:`, `Owner:`, and `- [ ]` action items cleanly.

use std::collections::{HashMap, HashSet};

use base64::{engine::general_purpose::STANDARD, Engine as _};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{bump_cursor, parse_dt, ConnectorError, IngestionDoc};

const DEFAULT_BASE: &str = "https://api.github.com";
const DEFAULT_INCLUDE: &str = "issues,prs,docs";
const DEFAULT_DOCS_PATHS: &[&str] = &[
    "README.md",
    "CONTRIBUTING.md",
    "ARCHITECTURE.md",
    "CHANGELOG.md",
    "docs/",
    "adr/",
    "adrs/",
    "rfcs/",
];
const DOC_EXTENSIONS: &[&str] = &[".md", ".mdx", ".txt", ".rst", ".adoc", ".markdown"];
const MAX_DOC_BYTES: u64 = 512 * 1024;
const PER_PAGE: usize = 100;
const MAX_RETRIES: u32 = 4;
const MAX_WAIT_SECS: u64 = 60;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct GitHubCursor {
    #[serde(default)]
    pub since: String,
    #[serde(default)]
    pub blobs: HashMap<String, String>,
}

impl GitHubCursor {
    pub fn from_source_cursor(raw: &str) -> Self {
        serde_json::from_str::<Value>(raw)
            .ok()
            .and_then(|v| v.get("github").cloned())
            .and_then(|g| serde_json::from_value::<Self>(g).ok())
            .unwrap_or_default()
    }

    pub fn to_source_cursor(&self) -> String {
        serde_json::json!({ "github": self }).to_string()
    }
}

pub struct GitHubConnector {
    token: String,
    base_url: String,
    repos: Vec<String>,
    orgs: Vec<String>,
    include_issues: bool,
    include_prs: bool,
    include_discussions: bool,
    include_docs: bool,
    docs_paths: Vec<String>,
    branch: String,
    max_items: usize,
    client: Client,
}

fn cfg_str(config: &Value, key: &str, default: &str) -> String {
    config.get(key).and_then(|v| v.as_str()).unwrap_or(default).trim().to_string()
}

fn split_csv(raw: &str) -> Vec<String> {
    raw.split([',', '\n'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect()
}

fn parse_include(raw: &str) -> (bool, bool, bool, bool) {
    let source = if raw.trim().is_empty() { DEFAULT_INCLUDE } else { raw };
    let set: HashSet<String> = split_csv(source).into_iter().map(|s| s.to_lowercase()).collect();
    (
        set.contains("issues") || set.contains("issue"),
        set.contains("prs") || set.contains("pr") || set.contains("pulls") || set.contains("pull_requests"),
        set.contains("discussions") || set.contains("discussion"),
        set.contains("docs") || set.contains("doc") || set.contains("adrs"),
    )
}

fn valid_repo_slug(slug: &str) -> bool {
    let mut parts = slug.split('/');
    let (Some(owner), Some(repo), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    let ok = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
    ok(owner) && ok(repo)
}

fn allow_loopback_egress() -> bool {
    cfg!(test) || std::env::var("ANCHOR_ALLOW_TEST_URLS").as_deref() == Ok("1")
}

/// Match a repository relative path against `docs_paths` prefixes/filenames
/// and doc extensions. Pure helper for unit tests.
pub(crate) fn matches_doc_path(path: &str, docs_paths: &[String]) -> bool {
    let lower = path.to_lowercase();
    if !DOC_EXTENSIONS.iter().any(|ext| lower.ends_with(ext)) {
        return false;
    }
    for rule in docs_paths {
        let r = rule.trim().trim_start_matches('/').to_lowercase();
        if r.is_empty() {
            continue;
        }
        if r == "*" {
            return true;
        }
        if r.ends_with('/') {
            if lower.starts_with(&r) {
                return true;
            }
        } else if lower == r || lower.ends_with(&format!("/{r}")) || lower.starts_with(&format!("{r}/")) {
            return true;
        }
    }
    false
}

fn retry_wait(headers: &reqwest::header::HeaderMap, attempt: u32) -> u64 {
    let header_u64 = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.trim().parse::<u64>().ok())
    };
    let wait = header_u64("retry-after").or_else(|| {
        let reset = header_u64("x-ratelimit-reset")?;
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
        Some(reset.saturating_sub(now).max(1))
    });
    wait.unwrap_or(1u64 << attempt.min(5)).min(MAX_WAIT_SECS)
}

fn is_rate_limited(status: reqwest::StatusCode, headers: &reqwest::header::HeaderMap) -> bool {
    if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
        return true;
    }
    if status == reqwest::StatusCode::FORBIDDEN {
        let zero_rem = headers
            .get("x-ratelimit-remaining")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.trim() == "0");
        return zero_rem || headers.contains_key("retry-after");
    }
    false
}

fn str_at<'a>(v: &'a Value, ptr: &str) -> &'a str {
    v.pointer(ptr).and_then(|x| x.as_str()).unwrap_or("")
}

/// Compare two RFC3339 timestamps as instants so `…Z` and `…+00:00` compare equal.
fn is_older_or_equal(updated_raw: &str, since: &str) -> bool {
    if since.is_empty() || updated_raw.is_empty() {
        return false;
    }
    match (parse_dt(updated_raw), parse_dt(since)) {
        (Some(u), Some(s)) => u <= s,
        _ => updated_raw <= since,
    }
}

fn label_names(v: &Value) -> String {
    v.get("labels")
        .and_then(|l| l.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|l| l.get("name").and_then(|n| n.as_str()))
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default()
}

fn assignee_names(v: &Value) -> String {
    v.get("assignees")
        .and_then(|a| a.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|u| u.get("login").and_then(|n| n.as_str()).map(|s| format!("@{s}")))
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default()
}

fn format_comments_section(heading: &str, comments: &[Value]) -> Option<String> {
    let mut lines = Vec::new();
    for c in comments {
        let body = c.get("body").and_then(|v| v.as_str()).unwrap_or("").trim();
        if body.is_empty() {
            continue;
        }
        let user = str_at(c, "/user/login");
        let date = c.get("created_at").and_then(|v| v.as_str()).unwrap_or("");
        let loc = c
            .get("path")
            .and_then(|v| v.as_str())
            .map(|p| {
                let line = c.get("line").or_else(|| c.get("original_line")).and_then(|v| v.as_i64());
                match line {
                    Some(l) => format!(" on `{p}:{l}`"),
                    None => format!(" on `{p}`"),
                }
            })
            .unwrap_or_default();
        let state = c
            .get("state")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| format!(" [{s}]"))
            .unwrap_or_default();
        lines.push(format!("### @{user}{state}{loc} ({date})\n\n{body}"));
    }
    if lines.is_empty() {
        None
    } else {
        Some(format!("## {heading}\n\n{}", lines.join("\n\n")))
    }
}

pub(crate) fn format_issue_doc(repo: &str, issue: &Value, comments: &[Value]) -> Option<IngestionDoc> {
    let number = issue.get("number").and_then(|v| v.as_i64())?;
    let title = issue.get("title").and_then(|v| v.as_str()).unwrap_or("").trim();
    let state = issue.get("state").and_then(|v| v.as_str()).unwrap_or("open");
    let author = str_at(issue, "/user/login").to_string();
    let html_url = issue
        .get("html_url")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(String::from)
        .unwrap_or_else(|| format!("https://github.com/{repo}/issues/{number}"));
    let updated_raw = issue.get("updated_at").and_then(|v| v.as_str()).unwrap_or("");
    let body = issue.get("body").and_then(|v| v.as_str()).unwrap_or("").trim();

    let mut meta = vec![
        format!("# {title}"),
        format!("Repository: {repo} | Type: Issue #{number} | State: {state}"),
        format!("Author: @{author} | URL: {html_url}"),
    ];
    let assignees = assignee_names(issue);
    if !assignees.is_empty() {
        meta.push(format!("Assignees: {assignees}"));
    }
    let labels = label_names(issue);
    if !labels.is_empty() {
        meta.push(format!("Labels: {labels}"));
    }
    let mut parts = vec![meta.join("\n")];
    if !body.is_empty() {
        parts.push(body.to_string());
    }
    if let Some(sec) = format_comments_section("Comments", comments) {
        parts.push(sec);
    }
    Some(IngestionDoc {
        external_id: format!("github:{repo}#issue-{number}"),
        title: format!("[{repo} #{number}] {title}"),
        text: parts.join("\n\n"),
        author,
        updated_at: parse_dt(updated_raw),
        source_ref: html_url,
        package: None,
    })
}

pub(crate) fn format_pr_doc(
    repo: &str,
    pr: &Value,
    issue_comments: &[Value],
    review_comments: &[Value],
    reviews: &[Value],
) -> Option<IngestionDoc> {
    let number = pr.get("number").and_then(|v| v.as_i64())?;
    let title = pr.get("title").and_then(|v| v.as_str()).unwrap_or("").trim();
    let merged = pr.get("merged_at").and_then(|v| v.as_str()).is_some_and(|s| !s.is_empty());
    let state = if merged { "merged" } else { pr.get("state").and_then(|v| v.as_str()).unwrap_or("open") };
    let author = str_at(pr, "/user/login").to_string();
    let html_url = pr
        .get("html_url")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(String::from)
        .unwrap_or_else(|| format!("https://github.com/{repo}/pull/{number}"));
    let updated_raw = pr.get("updated_at").and_then(|v| v.as_str()).unwrap_or("");
    let body = pr.get("body").and_then(|v| v.as_str()).unwrap_or("").trim();
    let base_ref = str_at(pr, "/base/ref");
    let head_ref = str_at(pr, "/head/ref");

    let mut meta = vec![
        format!("# {title}"),
        format!("Repository: {repo} | Type: Pull Request #{number} | State: {state}"),
        format!("Author: @{author} | Branch: {base_ref} <- {head_ref} | URL: {html_url}"),
    ];
    let labels = label_names(pr);
    if !labels.is_empty() {
        meta.push(format!("Labels: {labels}"));
    }
    let mut parts = vec![meta.join("\n")];
    if !body.is_empty() {
        parts.push(body.to_string());
    }
    if let Some(sec) = format_comments_section("Reviews", reviews) {
        parts.push(sec);
    }
    if let Some(sec) = format_comments_section("Review Comments", review_comments) {
        parts.push(sec);
    }
    if let Some(sec) = format_comments_section("Discussion", issue_comments) {
        parts.push(sec);
    }
    Some(IngestionDoc {
        external_id: format!("github:{repo}#pr-{number}"),
        title: format!("[{repo} PR #{number}] {title}"),
        text: parts.join("\n\n"),
        author,
        updated_at: parse_dt(updated_raw),
        source_ref: html_url,
        package: None,
    })
}

pub(crate) fn format_discussion_doc(repo: &str, node: &Value) -> Option<IngestionDoc> {
    let number = node.get("number").and_then(|v| v.as_i64())?;
    let title = node.get("title").and_then(|v| v.as_str()).unwrap_or("").trim();
    let url = node
        .get("url")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(String::from)
        .unwrap_or_else(|| format!("https://github.com/{repo}/discussions/{number}"));
    let author = str_at(node, "/author/login").to_string();
    let category = str_at(node, "/category/name");
    let updated_raw = node.get("updatedAt").and_then(|v| v.as_str()).unwrap_or("");
    let body = node.get("body").and_then(|v| v.as_str()).unwrap_or("").trim();

    let mut parts = vec![format!(
        "# {title}\nRepository: {repo} | Type: Discussion #{number} | Category: {category}\nAuthor: @{author} | URL: {url}"
    )];
    if !body.is_empty() {
        parts.push(body.to_string());
    }
    if let Some(ans) = node.get("answer").filter(|v| !v.is_null()) {
        let abody = ans.get("body").and_then(|v| v.as_str()).unwrap_or("").trim();
        if !abody.is_empty() {
            let auser = str_at(ans, "/author/login");
            parts.push(format!("## Accepted Answer (@{auser})\n\n{abody}"));
        }
    }
    if let Some(comments) = node.pointer("/comments/nodes").and_then(|v| v.as_array()) {
        let mut clines = Vec::new();
        for c in comments {
            let cbody = c.get("body").and_then(|v| v.as_str()).unwrap_or("").trim();
            if cbody.is_empty() {
                continue;
            }
            let cuser = str_at(c, "/author/login");
            let cdate = c.get("createdAt").and_then(|v| v.as_str()).unwrap_or("");
            clines.push(format!("### @{cuser} ({cdate})\n\n{cbody}"));
        }
        if !clines.is_empty() {
            parts.push(format!("## Comments\n\n{}", clines.join("\n\n")));
        }
    }
    Some(IngestionDoc {
        external_id: format!("github:{repo}#discussion-{number}"),
        title: format!("[{repo} Discussion #{number}] {title}"),
        text: parts.join("\n\n"),
        author,
        updated_at: parse_dt(updated_raw),
        source_ref: url,
        package: None,
    })
}

fn build_discussions_graphql(owner: &str, name: &str, after: Option<&str>) -> String {
    let esc = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
    let after_clause = match after {
        Some(c) if !c.is_empty() => format!(", after: \"{}\"", esc(c)),
        _ => String::new(),
    };
    format!(
        r#"query {{
          repository(owner: "{}", name: "{}") {{
            discussions(first: 50, orderBy: {{ field: UPDATED_AT, direction: DESC }}{}) {{
              nodes {{
                number
                title
                url
                body
                updatedAt
                author {{ login }}
                category {{ name }}
                answer {{ body createdAt author {{ login }} }}
                comments(first: 50) {{ nodes {{ body createdAt author {{ login }} }} }}
              }}
              pageInfo {{ hasNextPage endCursor }}
            }}
          }}
        }}"#,
        esc(owner),
        esc(name),
        after_clause
    )
}

fn decode_github_blob(data: &Value) -> Option<String> {
    let encoding = data.get("encoding").and_then(|v| v.as_str()).unwrap_or("");
    let content = data.get("content").and_then(|v| v.as_str()).unwrap_or("");
    if encoding == "base64" {
        let compact: String = content.chars().filter(|c| !c.is_whitespace()).collect();
        let bytes = STANDARD.decode(compact.as_bytes()).ok()?;
        String::from_utf8(bytes).ok()
    } else if !content.is_empty() {
        Some(content.to_string())
    } else {
        None
    }
}

fn build_github_client(base_url: &str) -> Result<Client, ConnectorError> {
    // R51.4 pattern: never follow cross-origin redirects carrying an auth token.
    let origin_host = reqwest::Url::parse(base_url).ok().and_then(|u| u.host_str().map(String::from));
    let policy = reqwest::redirect::Policy::custom(move |attempt| {
        if attempt.previous().len() >= 5 {
            return attempt.stop();
        }
        let same = origin_host.as_deref().is_some_and(|h| attempt.url().host_str() == Some(h));
        if same { attempt.follow() } else { attempt.stop() }
    });
    Client::builder()
        .timeout(std::time::Duration::from_secs(60))
        .redirect(policy)
        .build()
        .map_err(|e| ConnectorError(e.to_string()))
}

fn parse_repos_and_orgs(config: &Value) -> Result<(Vec<String>, Vec<String>), ConnectorError> {
    let repos = split_csv(&cfg_str(config, "repos", ""));
    for r in &repos {
        if !valid_repo_slug(r) {
            return Err(ConnectorError(format!(
                "invalid GitHub repository '{r}' — expected 'owner/repo'"
            )));
        }
    }
    let orgs = split_csv(&cfg_str(config, "orgs", ""));
    if repos.is_empty() && orgs.is_empty() {
        return Err(ConnectorError(
            "github connector requires at least one repository (owner/repo) or organization".to_string(),
        ));
    }
    Ok((repos, orgs))
}

impl GitHubConnector {
    pub fn new(config: &Value) -> Result<Self, ConnectorError> {
        let token = cfg_str(config, "token", "");
        let raw_base = cfg_str(config, "base_url", DEFAULT_BASE).trim_end_matches('/').to_string();
        let base_url = if raw_base.is_empty() { DEFAULT_BASE.to_string() } else { raw_base };
        let parsed_url = reqwest::Url::parse(&base_url)
            .map_err(|e| ConnectorError(format!("invalid github base_url: {e}")))?;
        if !matches!(parsed_url.scheme(), "http" | "https") {
            return Err(ConnectorError("github base_url must use http or https".to_string()));
        }
        let (repos, orgs) = parse_repos_and_orgs(config)?;

        let (include_issues, include_prs, include_discussions, include_docs) =
            parse_include(&cfg_str(config, "include", DEFAULT_INCLUDE));
        if !(include_issues || include_prs || include_discussions || include_docs) {
            return Err(ConnectorError(
                "github include must enable at least one of issues, prs, discussions, docs".to_string(),
            ));
        }

        let docs_raw = cfg_str(config, "docs_paths", "");
        let docs_paths = if docs_raw.is_empty() {
            DEFAULT_DOCS_PATHS.iter().map(|s| (*s).to_string()).collect()
        } else {
            split_csv(&docs_raw)
        };
        let branch = cfg_str(config, "branch", "");
        let max_items = config
            .get("max_items")
            .and_then(|v| v.as_str().and_then(|s| s.parse::<usize>().ok()).or_else(|| v.as_u64().map(|n| n as usize)))
            .unwrap_or(200)
            .clamp(1, 2000);
        let client = build_github_client(&base_url)?;

        Ok(Self {
            token,
            base_url,
            repos,
            orgs,
            include_issues,
            include_prs,
            include_discussions,
            include_docs,
            docs_paths,
            branch,
            max_items,
            client,
        })
    }

    fn apply_headers(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        let mut r = req
            .header("User-Agent", "AnchorCore")
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28");
        if !self.token.is_empty() {
            r = r.header("Authorization", format!("Bearer {}", self.token));
        }
        r
    }

    async fn get_json(&self, url: &str, query: &[(&str, String)]) -> Result<Value, ConnectorError> {
        for attempt in 0..=MAX_RETRIES {
            let resp = self
                .apply_headers(self.client.get(url).query(query))
                .send()
                .await
                .map_err(|e| ConnectorError(e.to_string()))?;
            let status = resp.status();
            if is_rate_limited(status, resp.headers()) && attempt < MAX_RETRIES {
                let wait = retry_wait(resp.headers(), attempt);
                tracing::warn!("GitHub rate-limited ({}); retrying in {}s", status, wait);
                tokio::time::sleep(std::time::Duration::from_secs(wait)).await;
                continue;
            }
            if !status.is_success() {
                let body = resp.text().await.unwrap_or_default();
                return Err(ConnectorError(format!("GitHub {}: {}", status, crate::common::truncate(&body, 300))));
            }
            return resp.json::<Value>().await.map_err(|e| ConnectorError(e.to_string()));
        }
        Err(ConnectorError("GitHub rate limit retries exhausted".to_string()))
    }

    async fn post_graphql(&self, query_text: &str) -> Result<Value, ConnectorError> {
        let url = format!("{}/graphql", self.base_url);
        for attempt in 0..=MAX_RETRIES {
            let resp = self
                .apply_headers(self.client.post(&url).json(&serde_json::json!({ "query": query_text })))
                .send()
                .await
                .map_err(|e| ConnectorError(e.to_string()))?;
            let status = resp.status();
            if is_rate_limited(status, resp.headers()) && attempt < MAX_RETRIES {
                let wait = retry_wait(resp.headers(), attempt);
                tracing::warn!("GitHub GraphQL rate-limited ({}); retrying in {}s", status, wait);
                tokio::time::sleep(std::time::Duration::from_secs(wait)).await;
                continue;
            }
            if !status.is_success() {
                let body = resp.text().await.unwrap_or_default();
                return Err(ConnectorError(format!("GitHub GraphQL {}: {}", status, crate::common::truncate(&body, 300))));
            }
            let data = resp.json::<Value>().await.map_err(|e| ConnectorError(e.to_string()))?;
            super::check_graphql_errors(&data, "GitHub")?;
            return Ok(data);
        }
        Err(ConnectorError("GitHub GraphQL rate limit retries exhausted".to_string()))
    }

    async fn resolve_repos(&self) -> Result<Vec<String>, ConnectorError> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for r in &self.repos {
            if seen.insert(r.to_lowercase()) {
                out.push(r.clone());
            }
        }
        for org in &self.orgs {
            let url = format!("{}/orgs/{org}/repos", self.base_url);
            for page in 1..=20 {
                let q = vec![
                    ("type", "all".to_string()),
                    ("per_page", PER_PAGE.to_string()),
                    ("page", page.to_string()),
                ];
                let data = self.get_json(&url, &q).await?;
                let arr = data.as_array().cloned().unwrap_or_default();
                let count = arr.len();
                for repo in arr {
                    if repo.get("archived").and_then(|v| v.as_bool()).unwrap_or(false) {
                        continue;
                    }
                    if let Some(full) = repo.get("full_name").and_then(|v| v.as_str()) {
                        if seen.insert(full.to_lowercase()) {
                            out.push(full.to_string());
                        }
                    }
                }
                if count < PER_PAGE {
                    break;
                }
            }
        }
        Ok(out)
    }

    pub async fn fetch(&self, cursor: &GitHubCursor) -> Result<(Vec<IngestionDoc>, GitHubCursor), ConnectorError> {
        crate::common::check_egress_url_with_loopback(&self.base_url, allow_loopback_egress())
            .map_err(|e| ConnectorError(format!("github base_url rejected: {e}")))?;
        let repos = self.resolve_repos().await?;
        let mut docs = Vec::new();
        let mut next = GitHubCursor {
            since: cursor.since.clone(),
            blobs: cursor.blobs.clone(),
        };
        for repo in repos {
            if self.include_issues {
                let items = self.fetch_issues(&repo, &cursor.since, &mut next.since).await?;
                docs.extend(items);
            }
            if self.include_prs {
                let items = self.fetch_prs(&repo, &cursor.since, &mut next.since).await?;
                docs.extend(items);
            }
            if self.include_discussions {
                let items = self.fetch_discussions(&repo, &cursor.since, &mut next.since).await?;
                docs.extend(items);
            }
            if self.include_docs {
                let items = self.fetch_docs(&repo, &cursor.blobs, &mut next.blobs).await?;
                docs.extend(items);
            }
        }
        Ok((docs, next))
    }

    async fn fetch_comments_list(&self, url: &str) -> Result<Vec<Value>, ConnectorError> {
        let data = self.get_json(url, &[("per_page", PER_PAGE.to_string())]).await?;
        Ok(data.as_array().cloned().unwrap_or_default())
    }

    async fn fetch_issues(
        &self,
        repo: &str,
        since: &str,
        next_since: &mut String,
    ) -> Result<Vec<IngestionDoc>, ConnectorError> {
        let url = format!("{}/repos/{repo}/issues", self.base_url);
        let mut docs = Vec::new();
        for page in 1..=25 {
            let mut q = vec![
                ("state", "all".to_string()),
                ("sort", "updated".to_string()),
                ("direction", "desc".to_string()),
                ("per_page", PER_PAGE.to_string()),
                ("page", page.to_string()),
            ];
            if !since.is_empty() {
                q.push(("since", since.to_string()));
            }
            let data = self.get_json(&url, &q).await?;
            let arr = data.as_array().cloned().unwrap_or_default();
            let count = arr.len();
            for item in arr {
                if item.get("pull_request").is_some() {
                    continue;
                }
                let updated_raw = item.get("updated_at").and_then(|v| v.as_str()).unwrap_or("");
                if is_older_or_equal(updated_raw, since) {
                    continue;
                }
                let num = item.get("number").and_then(|v| v.as_i64()).unwrap_or(0);
                let comments = if item.get("comments").and_then(|v| v.as_i64()).unwrap_or(0) > 0 {
                    let curl = format!("{}/repos/{repo}/issues/{num}/comments", self.base_url);
                    self.fetch_comments_list(&curl).await?
                } else {
                    Vec::new()
                };
                if let Some(doc) = format_issue_doc(repo, &item, &comments) {
                    bump_cursor(next_since, doc.updated_at);
                    docs.push(doc);
                }
                if docs.len() >= self.max_items {
                    return Ok(docs);
                }
            }
            if count < PER_PAGE {
                break;
            }
        }
        Ok(docs)
    }

    async fn fetch_prs(
        &self,
        repo: &str,
        since: &str,
        next_since: &mut String,
    ) -> Result<Vec<IngestionDoc>, ConnectorError> {
        let url = format!("{}/repos/{repo}/pulls", self.base_url);
        let mut docs = Vec::new();
        for page in 1..=25 {
            let q = vec![
                ("state", "all".to_string()),
                ("sort", "updated".to_string()),
                ("direction", "desc".to_string()),
                ("per_page", PER_PAGE.to_string()),
                ("page", page.to_string()),
            ];
            let data = self.get_json(&url, &q).await?;
            let arr = data.as_array().cloned().unwrap_or_default();
            let count = arr.len();
            let mut hit_cutoff = false;
            for pr in arr {
                let updated_raw = pr.get("updated_at").and_then(|v| v.as_str()).unwrap_or("");
                if is_older_or_equal(updated_raw, since) {
                    hit_cutoff = true;
                    break;
                }
                let num = pr.get("number").and_then(|v| v.as_i64()).unwrap_or(0);
                let issue_comments = self
                    .fetch_comments_list(&format!("{}/repos/{repo}/issues/{num}/comments", self.base_url))
                    .await?;
                let review_comments = self
                    .fetch_comments_list(&format!("{}/repos/{repo}/pulls/{num}/comments", self.base_url))
                    .await?;
                let reviews = self
                    .fetch_comments_list(&format!("{}/repos/{repo}/pulls/{num}/reviews", self.base_url))
                    .await?;
                if let Some(doc) = format_pr_doc(repo, &pr, &issue_comments, &review_comments, &reviews) {
                    bump_cursor(next_since, doc.updated_at);
                    docs.push(doc);
                }
                if docs.len() >= self.max_items {
                    return Ok(docs);
                }
            }
            if hit_cutoff || count < PER_PAGE {
                break;
            }
        }
        Ok(docs)
    }

    async fn fetch_discussions(
        &self,
        repo: &str,
        since: &str,
        next_since: &mut String,
    ) -> Result<Vec<IngestionDoc>, ConnectorError> {
        if self.token.is_empty() {
            tracing::warn!("github {}: skipping discussions (GitHub GraphQL requires a token)", repo);
            return Ok(Vec::new());
        }
        let Some((owner, name)) = repo.split_once('/') else { return Ok(Vec::new()) };
        let mut docs = Vec::new();
        let mut after: Option<String> = None;
        for _ in 0..20 {
            let gql = build_discussions_graphql(owner, name, after.as_deref());
            let data = self.post_graphql(&gql).await?;
            let nodes = data
                .pointer("/data/repository/discussions/nodes")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            let mut hit_cutoff = false;
            for node in nodes {
                let updated_raw = node.get("updatedAt").and_then(|v| v.as_str()).unwrap_or("");
                if is_older_or_equal(updated_raw, since) {
                    hit_cutoff = true;
                    break;
                }
                if let Some(doc) = format_discussion_doc(repo, &node) {
                    bump_cursor(next_since, doc.updated_at);
                    docs.push(doc);
                }
                if docs.len() >= self.max_items {
                    return Ok(docs);
                }
            }
            let has_next = data
                .pointer("/data/repository/discussions/pageInfo/hasNextPage")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            after = data
                .pointer("/data/repository/discussions/pageInfo/endCursor")
                .and_then(|v| v.as_str())
                .map(String::from);
            if hit_cutoff || !has_next || after.is_none() {
                break;
            }
        }
        Ok(docs)
    }

    async fn fetch_docs(
        &self,
        repo: &str,
        prev_blobs: &HashMap<String, String>,
        next_blobs: &mut HashMap<String, String>,
    ) -> Result<Vec<IngestionDoc>, ConnectorError> {
        let meta = self.get_json(&format!("{}/repos/{repo}", self.base_url), &[]).await?;
        let branch = if !self.branch.is_empty() {
            self.branch.clone()
        } else {
            meta.get("default_branch").and_then(|v| v.as_str()).unwrap_or("main").to_string()
        };
        let html_base = meta
            .get("html_url")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.trim_end_matches('/').to_string())
            .unwrap_or_else(|| format!("https://github.com/{repo}"));

        let tree_url = format!("{}/repos/{repo}/git/trees/{branch}", self.base_url);
        let tree = self.get_json(&tree_url, &[("recursive", "1".to_string())]).await?;
        let entries = tree.get("tree").and_then(|v| v.as_array()).cloned().unwrap_or_default();

        let mut docs = Vec::new();
        for entry in entries {
            if entry.get("type").and_then(|v| v.as_str()) != Some("blob") {
                continue;
            }
            let path = entry.get("path").and_then(|v| v.as_str()).unwrap_or("");
            let sha = entry.get("sha").and_then(|v| v.as_str()).unwrap_or("");
            let size = entry.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
            if path.is_empty() || sha.is_empty() || size > MAX_DOC_BYTES || !matches_doc_path(path, &self.docs_paths) {
                continue;
            }
            let key = format!("{repo}/{path}");
            next_blobs.insert(key.clone(), sha.to_string());
            if prev_blobs.get(&key).map(String::as_str) == Some(sha) {
                continue;
            }
            let blob = self.get_json(&format!("{}/repos/{repo}/git/blobs/{sha}", self.base_url), &[]).await?;
            let Some(text) = decode_github_blob(&blob) else { continue };
            docs.push(IngestionDoc {
                external_id: format!("github:{repo}/blob/{path}"),
                title: format!("{repo}: {path}"),
                text,
                author: String::new(),
                updated_at: None,
                source_ref: format!("{html_base}/blob/{branch}/{path}"),
                package: None,
            });
            if docs.len() >= self.max_items {
                break;
            }
        }
        Ok(docs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn new_validates_repos_orgs_and_config() {
        assert!(GitHubConnector::new(&json!({})).is_err());
        assert!(GitHubConnector::new(&json!({"repos": "not-a-slug"})).is_err());
        assert!(GitHubConnector::new(&json!({"repos": "acme/api", "include": "unknown"})).is_err());
        let gh = GitHubConnector::new(&json!({"repos": "acme/api, acme/docs", "token": "ghp_test"})).unwrap();
        assert_eq!(gh.repos, vec!["acme/api", "acme/docs"]);
        assert!(gh.include_issues && gh.include_prs && gh.include_docs && !gh.include_discussions);
    }

    #[test]
    fn matches_doc_path_filters_adrs_readmes_and_wildcards() {
        let defaults: Vec<String> = DEFAULT_DOCS_PATHS.iter().map(|s| (*s).to_string()).collect();
        assert!(matches_doc_path("README.md", &defaults));
        assert!(matches_doc_path("docs/architecture.md", &defaults));
        assert!(matches_doc_path("adr/0004-billing.md", &defaults));
        assert!(matches_doc_path("services/api/README.md", &defaults));
        assert!(!matches_doc_path("src/main.rs", &defaults));
        assert!(!matches_doc_path("docs/diagram.png", &defaults));
        assert!(matches_doc_path("notes/random.md", &["*".to_string()]));
    }

    #[test]
    fn format_issue_and_pr_preserve_decision_and_action_extraction() {
        let issue = json!({
            "number": 42,
            "title": "Switch billing provider to Stripe",
            "state": "closed",
            "html_url": "https://github.com/acme/api/issues/42",
            "updated_at": "2027-01-01T12:00:00Z",
            "user": { "login": "alice" },
            "labels": [{ "name": "architecture" }],
            "assignees": [{ "login": "bob" }],
            "body": "Decision: Migrate billing provider to Stripe Managed Payments.\nStatus: approved\nOwner: @alice\n\nAction items:\n- [ ] @bob Configure Stripe webhook secret"
        });
        let comments = vec![json!({
            "user": { "login": "bob" },
            "created_at": "2027-01-01T12:30:00Z",
            "body": "Confirmed webhook endpoint is live."
        })];
        let doc = format_issue_doc("acme/api", &issue, &comments).unwrap();
        assert_eq!(doc.external_id, "github:acme/api#issue-42");
        assert_eq!(doc.source_ref, "https://github.com/acme/api/issues/42");
        assert!(doc.text.contains("Confirmed webhook endpoint is live."));

        let parsed = crate::records::parse_record(&doc.text);
        assert_eq!(parsed.decisions.len(), 1, "record parser must extract Decision from GitHub issue");
        assert!(
            parsed.decisions[0].summary.as_deref().unwrap_or("").contains("Stripe"),
            "decision summary: {:?}",
            parsed.decisions[0].summary
        );
        assert!(!parsed.actions.is_empty(), "record parser must extract checkbox action item");
    }

    #[test]
    fn cursor_round_trips_since_and_blob_shas() {
        let mut c = GitHubCursor {
            since: "2027-01-01T10:00:00+00:00".to_string(),
            blobs: HashMap::new(),
        };
        c.blobs.insert("acme/api/docs/adr-01.md".to_string(), "abc123".to_string());
        let raw = c.to_source_cursor();
        let parsed = GitHubCursor::from_source_cursor(&raw);
        assert_eq!(parsed, c);
        assert_eq!(GitHubCursor::from_source_cursor(""), GitHubCursor::default());
    }

    #[tokio::test]
    async fn mock_github_sync_fetches_issues_prs_discussions_docs_and_retries_429() {
        use axum::{
            extract::{Path, Query},
            http::{HeaderMap, StatusCode},
            response::IntoResponse,
            routing::{get, post},
            Json, Router,
        };
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };

        let issue_hits = Arc::new(AtomicUsize::new(0));
        let blob_hits = Arc::new(AtomicUsize::new(0));
        let ih = issue_hits.clone();
        let bh = blob_hits.clone();

        let app = Router::new()
            .route(
                "/repos/:owner/:repo",
                get(|Path((o, r)): Path<(String, String)>| async move {
                    Json(json!({ "default_branch": "main", "html_url": format!("https://github.com/{o}/{r}") }))
                }),
            )
            .route(
                "/repos/:owner/:repo/issues",
                get(move |Query(q): Query<HashMap<String, String>>| {
                    let ih = ih.clone();
                    async move {
                        let n = ih.fetch_add(1, Ordering::SeqCst);
                        if n == 0 {
                            let mut h = HeaderMap::new();
                            h.insert("retry-after", "0".parse().unwrap());
                            return (StatusCode::TOO_MANY_REQUESTS, h, Json(json!({"message": "rate limit"})))
                                .into_response();
                        }
                        if q.contains_key("since") {
                            return Json(json!([])).into_response();
                        }
                        Json(json!([
                            {
                                "number": 7,
                                "title": "API rate limits",
                                "state": "open",
                                "html_url": "https://github.com/acme/api/issues/7",
                                "updated_at": "2027-01-01T10:00:00Z",
                                "user": { "login": "alice" },
                                "comments": 1,
                                "body": "Decision: Cap webhook bursts at 100/min."
                            },
                            {
                                "number": 9,
                                "title": "PR row in issues endpoint",
                                "pull_request": { "url": "..." }
                            }
                        ]))
                        .into_response()
                    }
                }),
            )
            .route(
                "/repos/:owner/:repo/issues/:num/comments",
                get(|| async {
                    Json(json!([{ "user": { "login": "bob" }, "created_at": "2027-01-01T10:05:00Z", "body": "Looks good." }]))
                }),
            )
            .route(
                "/repos/:owner/:repo/pulls",
                get(|| async {
                    Json(json!([{
                        "number": 9,
                        "title": "Add identifier splitting",
                        "state": "closed",
                        "merged_at": "2027-01-01T11:00:00Z",
                        "html_url": "https://github.com/acme/api/pull/9",
                        "updated_at": "2027-01-01T11:00:00Z",
                        "user": { "login": "carol" },
                        "base": { "ref": "main" },
                        "head": { "ref": "feat/ident" },
                        "body": "Splits camelCase and snake_case tokens."
                    }]))
                }),
            )
            .route(
                "/repos/:owner/:repo/pulls/:num/comments",
                get(|| async {
                    Json(json!([{
                        "user": { "login": "dave" },
                        "created_at": "2027-01-01T10:50:00Z",
                        "path": "src/retrieval.rs",
                        "line": 42,
                        "body": "Check acronym boundaries."
                    }]))
                }),
            )
            .route(
                "/repos/:owner/:repo/pulls/:num/reviews",
                get(|| async {
                    Json(json!([{
                        "user": { "login": "dave" },
                        "state": "APPROVED",
                        "created_at": "2027-01-01T10:55:00Z",
                        "body": "Ship it."
                    }]))
                }),
            )
            .route(
                "/graphql",
                post(|| async {
                    Json(json!({
                        "data": {
                            "repository": {
                                "discussions": {
                                    "nodes": [{
                                        "number": 3,
                                        "title": "RFC: Multi-region backup",
                                        "url": "https://github.com/acme/api/discussions/3",
                                        "body": "Should we mirror WAL snapshots?",
                                        "updatedAt": "2027-01-01T09:00:00Z",
                                        "author": { "login": "erin" },
                                        "category": { "name": "RFCs" },
                                        "answer": { "body": "Yes, nightly to S3.", "createdAt": "2027-01-01T09:15:00Z", "author": { "login": "alice" } },
                                        "comments": { "nodes": [] }
                                    }],
                                    "pageInfo": { "hasNextPage": false, "endCursor": null }
                                }
                            }
                        }
                    }))
                }),
            )
            .route(
                "/repos/:owner/:repo/git/trees/:branch",
                get(|| async {
                    Json(json!({
                        "tree": [
                            { "path": "docs/adr-01.md", "type": "blob", "sha": "sha111", "size": 64 },
                            { "path": "src/lib.rs", "type": "blob", "sha": "sha222", "size": 64 }
                        ]
                    }))
                }),
            )
            .route(
                "/repos/:owner/:repo/git/blobs/:sha",
                get(move || {
                    let bh = bh.clone();
                    async move {
                        bh.fetch_add(1, Ordering::SeqCst);
                        Json(json!({
                            "encoding": "base64",
                            "content": STANDARD.encode("# ADR 01\n\nDecision: Use SQLite WAL.")
                        }))
                    }
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let gh = GitHubConnector::new(&json!({
            "base_url": format!("http://{addr}"),
            "token": "ghp_mock",
            "repos": "acme/api",
            "include": "issues,prs,discussions,docs"
        }))
        .unwrap();

        let (docs, cursor) = gh.fetch(&GitHubCursor::default()).await.unwrap();
        assert_eq!(docs.len(), 4, "expected 1 issue + 1 PR + 1 discussion + 1 ADR doc");
        assert!(docs.iter().any(|d| d.source_ref == "https://github.com/acme/api/issues/7" && d.text.contains("Looks good.")));
        assert!(docs.iter().any(|d| d.source_ref == "https://github.com/acme/api/pull/9" && d.text.contains("src/retrieval.rs:42") && d.text.contains("[APPROVED]")));
        assert!(docs.iter().any(|d| d.source_ref == "https://github.com/acme/api/discussions/3" && d.text.contains("Accepted Answer")));
        assert!(docs.iter().any(|d| d.source_ref == "https://github.com/acme/api/blob/main/docs/adr-01.md" && d.text.contains("SQLite WAL")));
        assert_eq!(blob_hits.load(Ordering::SeqCst), 1);
        assert_eq!(cursor.since, "2027-01-01T11:00:00+00:00");

        // Second incremental sync with the returned cursor skips unchanged issues/PRs/discussions/blobs.
        let (docs2, _) = gh.fetch(&cursor).await.unwrap();
        assert!(docs2.is_empty(), "incremental sync with unchanged data must return 0 docs: {docs2:?}");
        assert_eq!(blob_hits.load(Ordering::SeqCst), 1, "unchanged git blob must not be re-downloaded");

        server.abort();
    }
}
