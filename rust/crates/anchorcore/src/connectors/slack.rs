//! Slack connector (R52.2c / B45) — supports both:
//! 1. **Local export import (`export_path`)**: offline `.zip` or unzipped Slack export folder
//!    (`users.json`, `channels.json`, `<channel>/YYYY-MM-DD.json`) — zero credentials, zero network.
//! 2. **Live workspace sync (`token`)**: Slack Web API via Bot token (`xoxb-…`) for Team /
//!    shared instances (`auth.test`, `users.list`, `conversations.list`, `conversations.history`,
//!    `conversations.replies`), with per-channel `oldest` incremental cursors and 429 backoff.
//!
//! Config (flat string map, matching UI + SecretStore):
//! - `export_path`: optional local `.zip` or directory path for offline Slack export import
//! - `token`: optional Slack Bot token (`xoxb-…`, stripped into SecretStore) for live sync
//!   (at least one of `export_path` or `token` is required)
//! - `channels`: optional comma-separated channel names or IDs (e.g. `deploys,architecture,C01ABC`)
//! - `workspace_url`: optional `https://acme.slack.com` for clickable permalink citations
//! - `include_private`: optional `"true"` / `"false"` (default `"false"` — opt-in for private channels)
//! - `base_url`: optional Slack Web API base URL override (default `https://slack.com/api`)
//! - `max_messages_per_channel`: optional cap per channel per sync (default 500, clamped 1..=5000)
//!
//! Incremental state stored in `sources.last_sync_cursor` as JSON:
//! `{"slack": {"channels": {"C0123": "1734700000.000100"}}}`.

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use regex::Regex;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::{allow_loopback_egress, cfg_str, retry_wait, safe_http_client, split_csv, ConnectorError, IngestionDoc};

const DEFAULT_BASE: &str = "https://slack.com/api";
const BURST_WINDOW_SECS: f64 = 300.0;
const MAX_RETRIES: u32 = 4;
const MAX_ZIP_ENTRIES: usize = 20_000;
const MAX_ZIP_FILE_BYTES: u64 = 32 * 1024 * 1024;

const NOISE_SUBTYPES: &[&str] = &[
    "channel_join",
    "channel_leave",
    "channel_topic",
    "channel_purpose",
    "channel_name",
    "channel_archive",
    "channel_unarchive",
    "group_join",
    "group_leave",
    "bot_add",
    "bot_remove",
    "tombstone",
];

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct SlackCursor {
    #[serde(default)]
    pub channels: HashMap<String, String>,
}

impl SlackCursor {
    pub fn from_source_cursor(raw: &str) -> Self {
        serde_json::from_str::<Value>(raw)
            .ok()
            .and_then(|v| v.get("slack").cloned())
            .and_then(|s| serde_json::from_value::<Self>(s).ok())
            .unwrap_or_default()
    }

    pub fn to_source_cursor(&self) -> String {
        json!({ "slack": self }).to_string()
    }
}

#[derive(Debug, Clone)]
pub(crate) struct SlackMessage {
    pub ts: String,
    pub thread_ts: Option<String>,
    pub user: String,
    pub text: String,
    pub is_bot: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct ChannelMeta {
    id: String,
    name: String,
    topic: String,
    is_private: bool,
}

pub struct SlackConnector {
    export_path: Option<PathBuf>,
    token: String,
    base_url: String,
    workspace_url: String,
    channels: HashSet<String>,
    include_private: bool,
    max_messages_per_channel: usize,
    client: Option<Client>,
}

fn parse_slack_ts(ts: &str) -> Option<f64> {
    ts.trim().parse::<f64>().ok()
}

fn ts_to_dt(ts: &str) -> Option<DateTime<Utc>> {
    let secs = parse_slack_ts(ts)?;
    DateTime::from_timestamp(secs as i64, 0)
}

fn format_ts_utc(ts: &str) -> String {
    ts_to_dt(ts).map(|d| d.format("%Y-%m-%d %H:%M UTC").to_string()).unwrap_or_else(|| ts.to_string())
}

fn is_emoji_only(text: &str) -> bool {
    let stripped = Regex::new(r":[a-zA-Z0-9_+-]+:").unwrap().replace_all(text, "");
    stripped.trim().is_empty()
}

/// Clean Slack markup (`<@U123>`, `<https://url|label>`, `<#C123|chan>`) into readable Markdown.
pub(crate) fn clean_slack_text(raw: &str, users: &HashMap<String, String>) -> String {
    let re_user = Regex::new(r"<@([A-Z0-9]+)(?:\|[^>]+)?>").unwrap();
    let s1 = re_user.replace_all(raw, |c: &regex::Captures| {
        let uid = &c[1];
        match users.get(uid) {
            Some(name) => format!("@{name}"),
            None => format!("@{uid}"),
        }
    });
    let re_chan = Regex::new(r"<#[A-Z0-9]+\|([^>]+)>").unwrap();
    let s2 = re_chan.replace_all(&s1, |c: &regex::Captures| format!("#{}", &c[1]));
    let re_link = Regex::new(r"<(https?://[^|>]+)\|([^>]+)>").unwrap();
    let s3 = re_link.replace_all(&s2, |c: &regex::Captures| format!("[{}]({})", &c[2], &c[1]));
    let re_bare = Regex::new(r"<(https?://[^>]+)>").unwrap();
    re_bare
        .replace_all(&s3, |c: &regex::Captures| c[1].to_string())
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .trim()
        .to_string()
}

fn extract_message(raw: &Value, users: &HashMap<String, String>) -> Option<SlackMessage> {
    let subtype = raw.get("subtype").and_then(|v| v.as_str()).unwrap_or("");
    if NOISE_SUBTYPES.contains(&subtype) {
        return None;
    }
    let ts = raw.get("ts").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    if ts.is_empty() {
        return None;
    }
    let raw_text = raw.get("text").and_then(|v| v.as_str()).unwrap_or("");
    let text = clean_slack_text(raw_text, users);
    if text.is_empty() || is_emoji_only(&text) {
        return None;
    }
    let is_bot = subtype == "bot_message" || raw.get("bot_id").is_some();
    let uid = raw.get("user").and_then(|v| v.as_str()).unwrap_or("");
    let user = users
        .get(uid)
        .cloned()
        .or_else(|| raw.get("username").and_then(|v| v.as_str()).map(String::from))
        .or_else(|| raw.pointer("/user_profile/real_name").and_then(|v| v.as_str()).map(String::from))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| if uid.is_empty() { "unknown".to_string() } else { uid.to_string() });
    let thread_ts =
        raw.get("thread_ts").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()).map(String::from);
    Some(SlackMessage { ts, thread_ts, user, text, is_bot })
}

fn slack_permalink(workspace_url: &str, chan: &ChannelMeta, ts: &str, is_export: bool) -> String {
    if !workspace_url.is_empty() && !chan.id.is_empty() {
        let p_ts = ts.replace('.', "");
        return format!("{}/archives/{}/p{p_ts}", workspace_url.trim_end_matches('/'), chan.id);
    }
    if is_export {
        format!("slack-export:{}/{ts}", chan.name)
    } else {
        format!("slack:#{}/{ts}", chan.name)
    }
}

fn first_line_preview(text: &str) -> String {
    let line = text.lines().next().unwrap_or("").trim();
    let short: String = line.chars().take(72).collect();
    if line.chars().count() > 72 {
        format!("{short}…")
    } else {
        short
    }
}

/// Collapse sequential standalone messages by the same author within 5 minutes into bursts.
pub(crate) fn collapse_author_bursts(msgs: &[SlackMessage]) -> Vec<SlackMessage> {
    let mut out: Vec<SlackMessage> = Vec::new();
    for m in msgs {
        let can_merge = out.last().is_some_and(|prev| {
            prev.user == m.user
                && match (parse_slack_ts(&prev.ts), parse_slack_ts(&m.ts)) {
                    (Some(a), Some(b)) => (b - a).abs() <= BURST_WINDOW_SECS,
                    _ => false,
                }
        });
        if can_merge {
            if let Some(last) = out.last_mut() {
                last.text.push('\n');
                last.text.push_str(&m.text);
                last.ts = m.ts.clone();
            }
        } else {
            out.push(m.clone());
        }
    }
    out
}

fn channel_header_line(chan: &ChannelMeta) -> String {
    format!(
        "Channel: #{}{}{}",
        chan.name,
        if chan.topic.is_empty() { String::new() } else { format!(" — {}", chan.topic) },
        if chan.is_private { " (private/DM)" } else { "" }
    )
}

fn format_thread_doc(
    chan: &ChannelMeta,
    tts: &str,
    tmsgs: &[SlackMessage],
    workspace_url: &str,
    is_export: bool,
) -> IngestionDoc {
    let parent = &tmsgs[0];
    let latest = tmsgs.last().unwrap_or(parent);
    let title = format!("#{} thread: {}", chan.name, first_line_preview(&parent.text));
    let replies: Vec<String> =
        tmsgs.iter().skip(1).map(|r| format!("### {} ({})\n\n{}", r.user, format_ts_utc(&r.ts), r.text)).collect();
    let lines = [
        format!("# {title}"),
        channel_header_line(chan),
        format!("### {} ({})\n\n{}", parent.user, format_ts_utc(&parent.ts), parent.text),
        format!("## Replies\n\n{}", replies.join("\n\n")),
    ];
    let primary_author = tmsgs.iter().find(|m| !m.is_bot).unwrap_or(parent).user.clone();
    IngestionDoc {
        external_id: format!("slack:{}:{tts}", chan.id),
        title,
        text: lines.join("\n\n"),
        author: primary_author,
        updated_at: ts_to_dt(&latest.ts),
        source_ref: slack_permalink(workspace_url, chan, tts, is_export),
        package: None,
    }
}

fn format_daily_burst_docs(
    chan: &ChannelMeta,
    mut standalone: Vec<SlackMessage>,
    workspace_url: &str,
    is_export: bool,
) -> Vec<IngestionDoc> {
    standalone.sort_by(|a, b| a.ts.cmp(&b.ts));
    let mut by_day: HashMap<String, Vec<SlackMessage>> = HashMap::new();
    for m in standalone {
        let day = ts_to_dt(&m.ts).map(|d| d.format("%Y-%m-%d").to_string()).unwrap_or_else(|| "undated".to_string());
        by_day.entry(day).or_default().push(m);
    }
    let mut days: Vec<(String, Vec<SlackMessage>)> = by_day.into_iter().collect();
    days.sort_by(|a, b| a.0.cmp(&b.0));

    let mut docs = Vec::new();
    for (day, day_msgs) in days {
        let bursts = collapse_author_bursts(&day_msgs);
        let (Some(first), Some(last)) = (bursts.first(), bursts.last()) else { continue };
        let title = format!("#{} ({day})", chan.name);
        let mut lines = vec![format!("# {title}")];
        if !chan.topic.is_empty() || chan.is_private {
            lines.push(channel_header_line(chan));
        }
        for b in &bursts {
            lines.push(format!("### {} ({})\n\n{}", b.user, format_ts_utc(&b.ts), b.text));
        }
        let author = bursts.iter().find(|m| !m.is_bot).unwrap_or(first).user.clone();
        docs.push(IngestionDoc {
            external_id: format!("slack:{}:day:{day}", chan.id),
            title,
            text: lines.join("\n\n"),
            author,
            updated_at: ts_to_dt(&last.ts),
            source_ref: slack_permalink(workspace_url, chan, &first.ts, is_export),
            package: None,
        });
    }
    docs
}

/// Group a channel's messages into thread docs + daily burst-collapsed channel docs.
pub(crate) fn build_channel_docs(
    chan: &ChannelMeta,
    mut messages: Vec<SlackMessage>,
    workspace_url: &str,
    is_export: bool,
) -> Vec<IngestionDoc> {
    messages.sort_by(|a, b| a.ts.cmp(&b.ts));
    let mut by_thread: HashMap<String, Vec<SlackMessage>> = HashMap::new();
    let mut standalone: Vec<SlackMessage> = Vec::new();
    for m in messages {
        if let Some(ref tts) = m.thread_ts {
            by_thread.entry(tts.clone()).or_default().push(m);
        } else {
            standalone.push(m);
        }
    }

    let mut threads: Vec<(String, Vec<SlackMessage>)> = Vec::new();
    for (tts, mut tmsgs) in by_thread {
        tmsgs.sort_by(|a, b| a.ts.cmp(&b.ts));
        if tmsgs.len() > 1 {
            threads.push((tts, tmsgs));
        } else if let Some(single) = tmsgs.into_iter().next() {
            standalone.push(single);
        }
    }
    threads.sort_by(|a, b| a.0.cmp(&b.0));

    let mut docs: Vec<IngestionDoc> =
        threads.iter().map(|(tts, tmsgs)| format_thread_doc(chan, tts, tmsgs, workspace_url, is_export)).collect();
    docs.extend(format_daily_burst_docs(chan, standalone, workspace_url, is_export));
    docs
}

fn parse_users_json(raw: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(raw) else { return map };
    for u in arr {
        let id = u.get("id").and_then(|v| v.as_str()).unwrap_or("");
        let name = u
            .pointer("/profile/display_name")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .or_else(|| u.pointer("/profile/real_name").and_then(|v| v.as_str()).filter(|s| !s.is_empty()))
            .or_else(|| u.get("real_name").and_then(|v| v.as_str()).filter(|s| !s.is_empty()))
            .or_else(|| u.get("name").and_then(|v| v.as_str()).filter(|s| !s.is_empty()));
        if !id.is_empty() {
            if let Some(n) = name {
                map.insert(id.to_string(), n.to_string());
            }
        }
    }
    map
}

fn parse_channels_json(raw: &str, is_private: bool) -> HashMap<String, ChannelMeta> {
    let mut map = HashMap::new();
    let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(raw) else { return map };
    for c in arr {
        let id = c.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let name = c.get("name").and_then(|v| v.as_str()).unwrap_or(&id).to_string();
        let topic = c
            .pointer("/topic/value")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .or_else(|| c.pointer("/purpose/value").and_then(|v| v.as_str()))
            .unwrap_or("")
            .trim()
            .to_string();
        if !name.is_empty() {
            map.insert(
                name.clone(),
                ChannelMeta { id: if id.is_empty() { name.clone() } else { id }, name, topic, is_private },
            );
        }
    }
    map
}

fn read_export_zip(path: &Path) -> Result<HashMap<String, String>, ConnectorError> {
    let file = std::fs::File::open(path).map_err(|e| ConnectorError(format!("cannot open slack zip: {e}")))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| ConnectorError(format!("invalid slack zip: {e}")))?;
    let mut entries = HashMap::new();
    let count = archive.len().min(MAX_ZIP_ENTRIES);
    for i in 0..count {
        let Ok(entry) = archive.by_index(i) else { continue };
        let Ok(raw_name) = entry.name() else { continue };
        if entry.is_dir() || !raw_name.ends_with(".json") {
            continue;
        }
        let name = raw_name.trim_start_matches("./").to_string();
        let mut buf = String::new();
        if entry.take(MAX_ZIP_FILE_BYTES).read_to_string(&mut buf).is_ok() {
            entries.insert(name, buf);
        }
    }
    Ok(entries)
}

fn read_export_dir(root: &Path) -> Result<HashMap<String, String>, ConnectorError> {
    let mut entries = HashMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().and_then(|e| e.to_str()) == Some("json") {
                if let Ok(rel) = p.strip_prefix(root) {
                    if let Ok(txt) = std::fs::read_to_string(&p) {
                        entries.insert(rel.to_string_lossy().replace('\\', "/"), txt);
                    }
                }
            }
        }
    }
    Ok(entries)
}

fn strip_common_zip_prefix(entries: HashMap<String, String>) -> HashMap<String, String> {
    if entries.contains_key("channels.json") || entries.contains_key("users.json") {
        return entries;
    }
    let prefix = entries
        .keys()
        .find_map(|k| k.strip_suffix("/channels.json").or_else(|| k.strip_suffix("/users.json")))
        .map(|p| format!("{p}/"));
    let Some(pfx) = prefix else { return entries };
    entries.into_iter().map(|(k, v)| (k.strip_prefix(&pfx).unwrap_or(&k).to_string(), v)).collect()
}

fn collect_export_messages(
    entries: &HashMap<String, String>,
    users: &HashMap<String, String>,
) -> HashMap<String, Vec<SlackMessage>> {
    let mut by_channel: HashMap<String, Vec<SlackMessage>> = HashMap::new();
    for (rel, content) in entries {
        let Some((chan_dir, _)) = rel.split_once('/') else { continue };
        if chan_dir.starts_with("__MACOSX") {
            continue;
        }
        let Ok(Value::Array(msgs)) = serde_json::from_str::<Value>(content) else { continue };
        let bucket = by_channel.entry(chan_dir.to_string()).or_default();
        for m in &msgs {
            if let Some(parsed) = extract_message(m, users) {
                bucket.push(parsed);
            }
        }
    }
    by_channel
}

fn load_export_channel_meta(entries: &HashMap<String, String>, include_private: bool) -> HashMap<String, ChannelMeta> {
    let mut meta_map = entries.get("channels.json").map(|s| parse_channels_json(s, false)).unwrap_or_default();
    if include_private {
        for file in ["groups.json", "dms.json", "mpims.json"] {
            if let Some(raw) = entries.get(file) {
                meta_map.extend(parse_channels_json(raw, true));
            }
        }
    }
    meta_map
}
fn channel_allowed(filter: &HashSet<String>, meta: &ChannelMeta) -> bool {
    if filter.is_empty() {
        return true;
    }
    let name_l = meta.name.trim_start_matches('#').to_lowercase();
    let id_l = meta.id.to_lowercase();
    filter.contains(&name_l) || filter.contains(&id_l)
}

impl SlackConnector {
    pub fn new(config: &Value) -> Result<Self, ConnectorError> {
        let export_raw = cfg_str(config, "export_path", "");
        let export_path = (!export_raw.is_empty()).then(|| PathBuf::from(export_raw));
        let token = cfg_str(config, "token", "");
        if export_path.is_none() && token.is_empty() {
            return Err(ConnectorError(
                "slack connector requires either export_path (local export zip/folder) or token (Bot token xoxb-)"
                    .to_string(),
            ));
        }
        let raw_base = cfg_str(config, "base_url", DEFAULT_BASE).trim_end_matches('/').to_string();
        let base_url = if raw_base.is_empty() { DEFAULT_BASE.to_string() } else { raw_base };
        if !token.is_empty() {
            let parsed =
                reqwest::Url::parse(&base_url).map_err(|e| ConnectorError(format!("invalid slack base_url: {e}")))?;
            if !matches!(parsed.scheme(), "http" | "https") {
                return Err(ConnectorError("slack base_url must use http or https".to_string()));
            }
        }
        let workspace_url = cfg_str(config, "workspace_url", "").trim_end_matches('/').to_string();
        let channels: HashSet<String> = split_csv(&cfg_str(config, "channels", ""))
            .into_iter()
            .map(|c| c.trim_start_matches('#').to_lowercase())
            .collect();
        let include_private = cfg_str(config, "include_private", "false").eq_ignore_ascii_case("true");
        let max_messages_per_channel = config
            .get("max_messages_per_channel")
            .and_then(|v| v.as_str().and_then(|s| s.parse::<usize>().ok()).or_else(|| v.as_u64().map(|n| n as usize)))
            .unwrap_or(500)
            .clamp(1, 5000);
        let client = if !token.is_empty() { Some(safe_http_client(&base_url, 60)?) } else { None };
        Ok(Self {
            export_path,
            token,
            base_url,
            workspace_url,
            channels,
            include_private,
            max_messages_per_channel,
            client,
        })
    }

    /// Offline Slack export ZIP or folder import (`B45.1`).
    pub fn fetch_export(&self) -> Result<Vec<IngestionDoc>, ConnectorError> {
        let path = self
            .export_path
            .as_deref()
            .ok_or_else(|| ConnectorError("slack export_path not configured".to_string()))?;
        if !path.exists() {
            return Err(ConnectorError(format!("slack export path does not exist: {}", path.display())));
        }
        let raw_entries = if path.is_dir() { read_export_dir(path)? } else { read_export_zip(path)? };
        let entries = strip_common_zip_prefix(raw_entries);
        let users = entries.get("users.json").map(|s| parse_users_json(s)).unwrap_or_default();
        let meta_map = load_export_channel_meta(&entries, self.include_private);
        let mut by_channel = collect_export_messages(&entries, &users);

        let mut chan_names: Vec<String> = by_channel.keys().cloned().collect();
        chan_names.sort();
        let mut docs = Vec::new();
        for cname in chan_names {
            let meta = meta_map.get(&cname).cloned().unwrap_or(ChannelMeta {
                id: cname.clone(),
                name: cname.clone(),
                topic: String::new(),
                is_private: false,
            });
            if channel_allowed(&self.channels, &meta) {
                let msgs = by_channel.remove(&cname).unwrap_or_default();
                docs.extend(build_channel_docs(&meta, msgs, &self.workspace_url, true));
            }
        }
        Ok(docs)
    }

    async fn slack_get(&self, method: &str, query: &[(&str, String)]) -> Result<Value, ConnectorError> {
        let client =
            self.client.as_ref().ok_or_else(|| ConnectorError("slack live client not initialized".to_string()))?;
        let url = format!("{}/{method}", self.base_url);
        for attempt in 0..=MAX_RETRIES {
            let resp = client
                .get(&url)
                .header("User-Agent", "AnchorCore")
                .header("Authorization", format!("Bearer {}", self.token))
                .query(query)
                .send()
                .await
                .map_err(|e| ConnectorError(e.to_string()))?;
            let status = resp.status();
            if status == reqwest::StatusCode::TOO_MANY_REQUESTS && attempt < MAX_RETRIES {
                let wait = retry_wait(resp.headers(), attempt);
                tokio::time::sleep(std::time::Duration::from_secs(wait)).await;
                continue;
            }
            if !status.is_success() {
                return Err(ConnectorError(format!("Slack API HTTP {status} on {method}")));
            }
            let data: Value = resp.json().await.map_err(|e| ConnectorError(e.to_string()))?;
            if data.get("ok").and_then(|v| v.as_bool()) == Some(false) {
                let err = data.get("error").and_then(|v| v.as_str()).unwrap_or("unknown_error");
                return Err(ConnectorError(format!("Slack API {method} error: {err}")));
            }
            return Ok(data);
        }
        Err(ConnectorError(format!("Slack API rate limit exceeded on {method}")))
    }

    async fn fetch_users_live(&self) -> HashMap<String, String> {
        let mut map = HashMap::new();
        let mut cursor = String::new();
        for _ in 0..10 {
            let mut q = vec![("limit", "200".to_string())];
            if !cursor.is_empty() {
                q.push(("cursor", cursor.clone()));
            }
            let Ok(data) = self.slack_get("users.list", &q).await else { break };
            if let Some(members) = data.get("members").and_then(|v| v.as_array()) {
                for u in members {
                    let id = u.get("id").and_then(|v| v.as_str()).unwrap_or("");
                    let name = u
                        .pointer("/profile/display_name")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                        .or_else(|| u.get("real_name").and_then(|v| v.as_str()).filter(|s| !s.is_empty()))
                        .or_else(|| u.get("name").and_then(|v| v.as_str()));
                    if !id.is_empty() {
                        if let Some(n) = name {
                            map.insert(id.to_string(), n.to_string());
                        }
                    }
                }
            }
            cursor = data.pointer("/response_metadata/next_cursor").and_then(|v| v.as_str()).unwrap_or("").to_string();
            if cursor.is_empty() {
                break;
            }
        }
        map
    }

    async fn fetch_channels_live(&self) -> Result<Vec<ChannelMeta>, ConnectorError> {
        let types = if self.include_private { "public_channel,private_channel" } else { "public_channel" };
        let mut out = Vec::new();
        let mut cursor = String::new();
        for _ in 0..10 {
            let mut q = vec![
                ("types", types.to_string()),
                ("exclude_archived", "true".to_string()),
                ("limit", "200".to_string()),
            ];
            if !cursor.is_empty() {
                q.push(("cursor", cursor.clone()));
            }
            let data = self.slack_get("conversations.list", &q).await?;
            if let Some(chans) = data.get("channels").and_then(|v| v.as_array()) {
                for c in chans {
                    let id = c.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    let name = c.get("name").and_then(|v| v.as_str()).unwrap_or(&id).to_string();
                    let topic = c.pointer("/topic/value").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
                    let is_private = c.get("is_private").and_then(|v| v.as_bool()).unwrap_or(false);
                    let meta = ChannelMeta { id, name, topic, is_private };
                    if !meta.id.is_empty() && channel_allowed(&self.channels, &meta) {
                        out.push(meta);
                    }
                }
            }
            cursor = data.pointer("/response_metadata/next_cursor").and_then(|v| v.as_str()).unwrap_or("").to_string();
            if cursor.is_empty() {
                break;
            }
        }
        Ok(out)
    }

    async fn fetch_thread_replies(
        &self,
        chan_id: &str,
        thread_roots: &[String],
        users: &HashMap<String, String>,
        msgs: &mut Vec<SlackMessage>,
        max_ts: &mut String,
    ) {
        for root_ts in thread_roots {
            let q = vec![("channel", chan_id.to_string()), ("ts", root_ts.clone()), ("limit", "200".to_string())];
            let Ok(data) = self.slack_get("conversations.replies", &q).await else { continue };
            for raw in data.get("messages").and_then(|v| v.as_array()).cloned().unwrap_or_default() {
                let Some(mut parsed) = extract_message(&raw, users) else { continue };
                if parsed.thread_ts.is_none() {
                    parsed.thread_ts = Some(root_ts.clone());
                }
                if max_ts.is_empty() || parsed.ts > *max_ts {
                    *max_ts = parsed.ts.clone();
                }
                msgs.push(parsed);
            }
        }
    }

    async fn fetch_channel_messages_live(
        &self,
        chan: &ChannelMeta,
        oldest: &str,
        users: &HashMap<String, String>,
    ) -> Result<(Vec<SlackMessage>, String), ConnectorError> {
        let mut msgs = Vec::new();
        let mut max_ts = oldest.to_string();
        let mut thread_roots = Vec::new();
        let mut cursor = String::new();

        while msgs.len() < self.max_messages_per_channel {
            let mut q = vec![("channel", chan.id.clone()), ("limit", "200".to_string())];
            if !oldest.is_empty() {
                q.push(("oldest", oldest.to_string()));
            }
            if !cursor.is_empty() {
                q.push(("cursor", cursor.clone()));
            }
            let data = self.slack_get("conversations.history", &q).await?;
            for raw in data.get("messages").and_then(|v| v.as_array()).cloned().unwrap_or_default() {
                let ts = raw.get("ts").and_then(|v| v.as_str()).unwrap_or("").to_string();
                if ts.is_empty() || ts == oldest {
                    continue;
                }
                if max_ts.is_empty() || ts > max_ts {
                    max_ts = ts.clone();
                }
                if raw.get("reply_count").and_then(|v| v.as_u64()).unwrap_or(0) > 0 {
                    thread_roots.push(ts);
                } else if let Some(parsed) = extract_message(&raw, users) {
                    msgs.push(parsed);
                }
            }
            cursor = data.pointer("/response_metadata/next_cursor").and_then(|v| v.as_str()).unwrap_or("").to_string();
            if cursor.is_empty() {
                break;
            }
        }
        self.fetch_thread_replies(&chan.id, &thread_roots, users, &mut msgs, &mut max_ts).await;
        Ok((msgs, max_ts))
    }

    pub async fn fetch(&self, prev: &SlackCursor) -> Result<(Vec<IngestionDoc>, SlackCursor), ConnectorError> {
        if self.token.is_empty() {
            let docs = self.fetch_export()?;
            return Ok((docs, prev.clone()));
        }
        crate::common::check_egress_url_with_loopback(&self.base_url, allow_loopback_egress())
            .map_err(|e| ConnectorError(format!("slack base_url rejected: {e}")))?;

        let workspace_url = if !self.workspace_url.is_empty() {
            self.workspace_url.clone()
        } else {
            self.slack_get("auth.test", &[])
                .await
                .ok()
                .and_then(|v| v.get("url").and_then(|u| u.as_str()).map(|s| s.trim_end_matches('/').to_string()))
                .unwrap_or_default()
        };

        let users = self.fetch_users_live().await;
        let channels = self.fetch_channels_live().await?;
        let mut next = prev.clone();
        let mut docs = Vec::new();
        for chan in channels {
            let oldest = prev.channels.get(&chan.id).map(String::as_str).unwrap_or("");
            let (msgs, max_ts) = self.fetch_channel_messages_live(&chan, oldest, &users).await?;
            if !max_ts.is_empty() {
                next.channels.insert(chan.id.clone(), max_ts);
            }
            if !msgs.is_empty() {
                docs.extend(build_channel_docs(&chan, msgs, &workspace_url, false));
            }
        }
        Ok((docs, next))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{extract::Query, routing::get, Json, Router};
    use serde_json::json;
    use std::io::Write;
    use tempfile::tempdir;

    #[test]
    fn config_validation_and_burst_collapse() {
        assert!(SlackConnector::new(&json!({})).is_err());
        let msgs = vec![
            SlackMessage {
                ts: "1734700000.000100".into(),
                thread_ts: None,
                user: "Alice".into(),
                text: "Deploying v1.9".into(),
                is_bot: false,
            },
            SlackMessage {
                ts: "1734700060.000200".into(),
                thread_ts: None,
                user: "Alice".into(),
                text: "Migration ran in 2s".into(),
                is_bot: false,
            },
            SlackMessage {
                ts: "1734700120.000300".into(),
                thread_ts: None,
                user: "Alice".into(),
                text: "All pods green".into(),
                is_bot: false,
            },
        ];
        let bursts = collapse_author_bursts(&msgs);
        assert_eq!(bursts.len(), 1);
        assert!(bursts[0].text.contains("Deploying v1.9\nMigration ran in 2s\nAll pods green"));
    }

    #[test]
    fn offline_slack_zip_export_extracts_threads_bursts_and_drops_noise() {
        let dir = tempdir().unwrap();
        let zip_path = dir.path().join("slack-export.zip");
        let file = std::fs::File::create(&zip_path).unwrap();
        let mut zw = zip::ZipWriter::new(file);
        let opts = zip::write::SimpleFileOptions::default();

        zw.start_file("users.json", opts).unwrap();
        zw.write_all(
            br#"[{"id":"U1","profile":{"display_name":"Sarah"}},{"id":"U2","profile":{"display_name":"Alex"}}]"#,
        )
        .unwrap();

        zw.start_file("channels.json", opts).unwrap();
        zw.write_all(br#"[{"id":"C01","name":"deploys","topic":{"value":"Production releases"}}]"#).unwrap();

        zw.start_file("deploys/2026-12-20.json", opts).unwrap();
        zw.write_all(br#"[
            {"ts":"1734700000.000001","subtype":"channel_join","user":"U1","text":"joined"},
            {"ts":"1734700010.000001","user":"U1","text":":rocket:"},
            {"ts":"1734700100.000001","thread_ts":"1734700100.000001","user":"U1","text":"Should we cap SEPA retries at 3?"},
            {"ts":"1734700150.000002","thread_ts":"1734700100.000001","user":"U2","text":"Decision: yes, <@U1> approved 3 retries per <https://acme.dev/adr|ADR-12>."},
            {"ts":"1734701000.000001","user":"U2","text":"Canary live."},
            {"ts":"1734701030.000002","user":"U2","text":"Zero 5xx after 10m."}
        ]"#).unwrap();
        zw.finish().unwrap();

        let sc = SlackConnector::new(&json!({
            "export_path": zip_path.to_string_lossy(),
            "workspace_url": "https://acme.slack.com"
        }))
        .unwrap();
        let docs = sc.fetch_export().unwrap();
        assert_eq!(docs.len(), 2); // 1 thread doc + 1 daily burst doc
        let thread_doc = docs.iter().find(|d| d.external_id.contains("1734700100")).unwrap();
        assert_eq!(thread_doc.source_ref, "https://acme.slack.com/archives/C01/p1734700100000001");
        assert!(thread_doc
            .text
            .contains("Decision: yes, @Sarah approved 3 retries per [ADR-12](https://acme.dev/adr)."));
        let day_doc = docs.iter().find(|d| d.external_id.contains(":day:")).unwrap();
        assert!(day_doc.text.contains("Canary live.\nZero 5xx after 10m."));
        assert!(!day_doc.text.contains("joined"));
    }

    #[tokio::test]
    async fn mocked_live_slack_sync_with_threads_and_cursor() {
        let app = Router::new()
            .route("/auth.test", get(|| async { Json(json!({"ok": true, "url": "https://acme.slack.com/"})) }))
            .route("/users.list", get(|| async {
                Json(json!({"ok": true, "members": [{"id": "U1", "profile": {"display_name": "Priya"}}]}))
            }))
            .route("/conversations.list", get(|| async {
                Json(json!({"ok": true, "channels": [{"id": "C99", "name": "architecture", "topic": {"value": "ADRs"}, "is_private": false}]}))
            }))
            .route("/conversations.history", get(|Query(q): Query<HashMap<String, String>>| async move {
                if q.get("oldest").is_some() {
                    return Json(json!({"ok": true, "messages": []}));
                }
                Json(json!({
                    "ok": true,
                    "messages": [{
                        "ts": "1734710000.000100",
                        "user": "U1",
                        "text": "Switching billing router?",
                        "reply_count": 1
                    }]
                }))
            }))
            .route("/conversations.replies", get(|| async {
                Json(json!({
                    "ok": true,
                    "messages": [
                        {"ts": "1734710000.000100", "thread_ts": "1734710000.000100", "user": "U1", "text": "Switching billing router?"},
                        {"ts": "1734710060.000200", "thread_ts": "1734710000.000100", "user": "U1", "text": "Decision: keep legacy fallback 14 days."}
                    ]
                }))
            }));

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            axum::serve(listener, app).await.ok();
        });

        let sc = SlackConnector::new(&json!({
            "token": "xoxb-test",
            "base_url": format!("http://{addr}"),
            "channels": "architecture"
        }))
        .unwrap();

        let (docs, cursor) = sc.fetch(&SlackCursor::default()).await.unwrap();
        assert_eq!(docs.len(), 1);
        assert_eq!(docs[0].source_ref, "https://acme.slack.com/archives/C99/p1734710000000100");
        assert!(docs[0].text.contains("Decision: keep legacy fallback 14 days."));
        assert_eq!(cursor.channels.get("C99").map(String::as_str), Some("1734710060.000200"));

        let (docs2, _) = sc.fetch(&cursor).await.unwrap();
        assert!(docs2.is_empty());
        assert_eq!(SlackCursor::from_source_cursor(&cursor.to_source_cursor()), cursor);
        handle.abort();
    }
}
