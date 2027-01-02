use super::{ConnectorError, IngestionDoc};
use reqwest::Client;
use serde_json::Value;
use std::sync::Mutex;

const DEFAULT_BASE: &str = "https://www.googleapis.com/drive/v3";
const DEFAULT_TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const LIST_FIELDS: &str = "nextPageToken, files(id, name, mimeType, modifiedTime, size, parents, trashed)";
/// R43.13/R51.16: cap a single Drive download so one huge file cannot OOM sync.
const MAX_DRIVE_DOWNLOAD_BYTES: u64 = 50 * 1024 * 1024;
/// Cap aggregate raw Office/PDF package bytes retained in RAM per sync batch.
const MAX_BATCH_PACKAGE_BYTES: usize = 200 * 1024 * 1024;
/// Cap upstream error body snippets in ConnectorError messages.
const MAX_ERROR_BODY_BYTES: usize = 300;

struct OAuthClient {
    client_id: String,
    client_secret: String,
    token_url: String,
}

struct TokenState {
    access_token: String,
    refresh_token: String,
}

struct TokenPersist {
    store: crate::secrets::SecretStore,
    source_id: i64,
}

pub struct GDriveConnector {
    folder_id: String,
    tokens: Mutex<TokenState>,
    token_key: &'static str,
    oauth: Option<OAuthClient>,
    persist: Option<TokenPersist>,
    drive_id: String,
    /// Drive API root (`base_url` config; tests point it at a mock).
    base: String,
    max_download_bytes: u64,
    max_batch_package_bytes: usize,
}

struct SyncBatch {
    docs: Vec<IngestionDoc>,
    skipped: Vec<String>,
    next_cursor: String,
    package_bytes: usize,
}

/// Escape a value for inclusion inside a single-quoted Drive API `q` literal.
fn escape_drive_q(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        if c == '\\' || c == '\'' {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn build_drive_query(folder_id: &str, since_cursor: &str) -> String {
    let mut q = format!("'{}' in parents and trashed = false", escape_drive_q(folder_id));
    if !since_cursor.is_empty() {
        q.push_str(&format!(" and modifiedTime > '{}'", escape_drive_q(since_cursor)));
    }
    q
}

fn config_str(config: &Value, key: &str) -> String {
    config.get(key).and_then(|v| v.as_str()).unwrap_or("").trim().to_string()
}

fn encode_form(pairs: &[(&str, &str)]) -> String {
    let mut u = reqwest::Url::parse("http://localhost").unwrap();
    {
        let mut qp = u.query_pairs_mut();
        for (k, v) in pairs {
            qp.append_pair(k, v);
        }
    }
    u.query().unwrap_or("").to_string()
}

impl GDriveConnector {
    pub fn new(config: &serde_json::Value) -> Result<Self, ConnectorError> {
        let folder_id = {
            let f = config_str(config, "folder_id");
            if f.is_empty() {
                config_str(config, "folder")
            } else {
                f
            }
        };
        if folder_id.is_empty() {
            return Err(ConnectorError("gdrive connector requires folder_id".to_string()));
        }
        let raw_token = config_str(config, "token");
        let raw_access = config_str(config, "access_token");
        let (access_token, token_key) = if !raw_token.is_empty() {
            (raw_token, "token")
        } else if !raw_access.is_empty() {
            (raw_access, "access_token")
        } else {
            (String::new(), "access_token")
        };
        let refresh_token = config_str(config, "refresh_token");
        let client_id = config_str(config, "client_id");
        let client_secret = config_str(config, "client_secret");
        let oauth = if !refresh_token.is_empty() && !client_id.is_empty() && !client_secret.is_empty() {
            Some(OAuthClient { client_id, client_secret, token_url: DEFAULT_TOKEN_URL.to_string() })
        } else {
            None
        };
        if access_token.is_empty() && oauth.is_none() {
            return Err(ConnectorError(
                "gdrive connector requires token (or refresh_token + client_id + client_secret)".to_string(),
            ));
        }
        let drive_id = config_str(config, "drive_id");
        let base_raw = config_str(config, "base_url");
        let base = if base_raw.is_empty() { DEFAULT_BASE } else { &base_raw }.trim_end_matches('/').to_string();
        Ok(Self {
            folder_id,
            tokens: Mutex::new(TokenState { access_token, refresh_token }),
            token_key,
            oauth,
            persist: None,
            drive_id,
            base,
            max_download_bytes: MAX_DRIVE_DOWNLOAD_BYTES,
            max_batch_package_bytes: MAX_BATCH_PACKAGE_BYTES,
        })
    }

    /// Attach a `SecretStore` + `source_id` so OAuth token refreshes persist
    /// the new access token (and any rotated refresh token) across syncs.
    pub fn with_secret_store(mut self, store: crate::secrets::SecretStore, source_id: i64) -> Self {
        self.persist = Some(TokenPersist { store, source_id });
        self
    }

    /// Convenience wrapper around [`Self::with_secret_store`] for callers that
    /// have `data_dir` and `source_id`.
    pub fn with_data_dir(self, data_dir: &str, source_id: i64) -> Self {
        let store = crate::secrets::SecretStore::new(std::path::PathBuf::from(data_dir).join("secrets.enc"));
        self.with_secret_store(store, source_id)
    }

    #[cfg(test)]
    pub(crate) fn with_token_url(mut self, url: impl Into<String>) -> Self {
        if let Some(oauth) = self.oauth.as_mut() {
            oauth.token_url = url.into();
        }
        self
    }

    fn current_token(&self) -> String {
        self.tokens.lock().unwrap_or_else(|e| e.into_inner()).access_token.clone()
    }

    fn auth_header(&self) -> String {
        format!("Bearer {}", self.current_token())
    }

    fn persist_tokens(&self, access_token: &str, refresh_token: Option<&str>) {
        let Some(persist) = &self.persist else { return };
        let key = crate::secrets::source_secret_key(persist.source_id, self.token_key);
        persist.store.set(&key, access_token);
        if let Some(rt) = refresh_token {
            let rkey = crate::secrets::source_secret_key(persist.source_id, "refresh_token");
            persist.store.set(&rkey, rt);
        }
    }

    async fn ensure_token(&self, client: &Client) -> Result<(), ConnectorError> {
        if self.current_token().is_empty() {
            self.refresh_access_token(client).await?;
        }
        Ok(())
    }

    /// R43.14: exchange `refresh_token` for a fresh OAuth2 access token, update
    /// in-memory state, and persist to `SecretStore` when attached.
    async fn refresh_access_token(&self, client: &Client) -> Result<(), ConnectorError> {
        let Some(oauth) = &self.oauth else {
            return Err(ConnectorError("Drive auth failed (401) — token expired".to_string()));
        };
        let refresh_token = self.tokens.lock().unwrap_or_else(|e| e.into_inner()).refresh_token.clone();
        if refresh_token.is_empty() {
            return Err(ConnectorError("Drive auth failed (401) — missing refresh_token".to_string()));
        }
        let form = encode_form(&[
            ("grant_type", "refresh_token"),
            ("client_id", &oauth.client_id),
            ("client_secret", &oauth.client_secret),
            ("refresh_token", &refresh_token),
        ]);
        let resp = client
            .post(&oauth.token_url)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(form)
            .send()
            .await
            .map_err(|e| ConnectorError(format!("Drive token refresh failed: {e}")))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            let snippet = crate::common::truncate(&body, MAX_ERROR_BODY_BYTES);
            return Err(ConnectorError(format!("Drive token refresh failed ({status}): {snippet}")));
        }
        let data: Value =
            resp.json().await.map_err(|e| ConnectorError(format!("Drive token refresh invalid JSON: {e}")))?;
        let new_token = data
            .get("access_token")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| ConnectorError("Drive token refresh response missing access_token".to_string()))?;
        let new_refresh = data
            .get("refresh_token")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        {
            let mut guard = self.tokens.lock().unwrap_or_else(|e| e.into_inner());
            guard.access_token = new_token.to_string();
            if let Some(ref rt) = new_refresh {
                guard.refresh_token = rt.clone();
            }
        }
        self.persist_tokens(new_token, new_refresh.as_deref());
        tracing::info!("gdrive OAuth access token refreshed");
        Ok(())
    }

    async fn do_get(
        &self,
        client: &Client,
        url: &str,
        params: Option<&[(&str, String)]>,
    ) -> Result<reqwest::Response, ConnectorError> {
        let mut req = client.get(url).header("Authorization", self.auth_header());
        if let Some(p) = params {
            req = req.query(p);
        }
        req.send().await.map_err(|e| ConnectorError(e.to_string()))
    }

    async fn send_authed_get(
        &self,
        client: &Client,
        url: &str,
        params: Option<&[(&str, String)]>,
    ) -> Result<reqwest::Response, ConnectorError> {
        let resp = self.do_get(client, url, params).await?;
        if resp.status().as_u16() == 401 && self.oauth.is_some() {
            self.refresh_access_token(client).await?;
            return self.do_get(client, url, params).await;
        }
        Ok(resp)
    }

    fn retain_package(
        &self,
        name: &str,
        text: &str,
        bytes: Vec<u8>,
        package_bytes: &mut usize,
    ) -> Option<std::sync::Arc<Vec<u8>>> {
        if !text.contains(crate::assets::EMBEDDED_SCHEME) {
            return None;
        }
        if package_bytes.saturating_add(bytes.len()) <= self.max_batch_package_bytes {
            *package_bytes += bytes.len();
            return Some(std::sync::Arc::new(bytes));
        }
        tracing::warn!(
            "gdrive batch package cap ({} bytes) reached; skipping embedded images for {}",
            self.max_batch_package_bytes,
            name
        );
        None
    }

    async fn parse_file(&self, client: &Client, f: &Value, batch: &mut SyncBatch) {
        let id = f.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let name = f.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let mime = f.get("mimeType").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let modified = f.get("modifiedTime").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let updated = super::parse_dt(&modified);
        let (kind, export_mime) = match plan_for(&mime, &name) {
            // subfolders are not ingested (flat listing for now — B28 polish)
            FilePlan::Folder => return,
            FilePlan::Unsupported(m) => {
                tracing::warn!("gdrive file skipped (unsupported type {}): {}", m, name);
                batch.skipped.push(id);
                return;
            }
            FilePlan::Extract { kind, export_mime } => (kind, export_mime),
        };
        if let Some(size) = f.get("size").and_then(|v| v.as_str()).and_then(|s| s.parse::<u64>().ok()) {
            if size > self.max_download_bytes {
                tracing::warn!(
                    "gdrive file skipped (size {} exceeds {} byte limit): {}",
                    size,
                    self.max_download_bytes,
                    name
                );
                batch.skipped.push(id);
                return;
            }
        }
        // Download/extract failures and empty texts are "skipped": the file
        // exists, so purge (B57) must never mistake it for deleted.
        let bytes = match self.download_bytes(client, &id, export_mime).await {
            Ok(b) => b,
            Err(e) => {
                tracing::warn!("gdrive file skipped ({}): {}", name, e);
                batch.skipped.push(id);
                return;
            }
        };
        let text = match crate::extract::extract_bytes_labeled(&kind, &bytes, &name) {
            Ok(t) => t,
            Err(e) => {
                tracing::warn!("gdrive file skipped ({}): {}", name, e);
                batch.skipped.push(id);
                return;
            }
        };
        if text.trim().is_empty() {
            batch.skipped.push(id);
            return;
        }
        super::bump_cursor(&mut batch.next_cursor, updated);
        let source_ref = format!("gdrive:{}", id);
        // R46.15: no file on disk to re-read, so Office images resolve from
        // the bytes already downloaded (never a second download), bounded per batch.
        let package = self.retain_package(&name, &text, bytes, &mut batch.package_bytes);
        batch.docs.push(IngestionDoc {
            external_id: id,
            title: name,
            text,
            author: String::new(),
            updated_at: updated,
            source_ref,
            package,
        });
    }

    /// B57/B28: like the folder connector, report files that failed to
    /// download/decode so a sync never hard-deletes them.
    pub async fn fetch_with_skipped(
        &self,
        since_cursor: &str,
    ) -> Result<(Vec<IngestionDoc>, Vec<String>, String), ConnectorError> {
        let client = super::http_client(60)?;
        self.ensure_token(&client).await?;
        let mut batch = SyncBatch {
            docs: Vec::new(),
            skipped: Vec::new(),
            next_cursor: since_cursor.to_string(),
            package_bytes: 0,
        };
        let mut page_token: Option<String> = None;
        let q = build_drive_query(&self.folder_id, since_cursor);
        let all_drives = if self.drive_id.is_empty() { "false" } else { "true" };
        let list_url = format!("{}/files", self.base);

        loop {
            let mut params = vec![
                ("q", q.clone()),
                ("fields", LIST_FIELDS.to_string()),
                ("pageSize", "100".to_string()),
                ("orderBy", "modifiedTime asc".to_string()),
                ("includeItemsFromAllDrives", all_drives.to_string()),
                ("supportsAllDrives", all_drives.to_string()),
            ];
            if let Some(t) = &page_token {
                params.push(("pageToken", t.clone()));
            }
            let resp = self.send_authed_get(&client, &list_url, Some(&params)).await?;
            if resp.status().as_u16() == 401 {
                return Err(ConnectorError("Drive auth failed (401) — token expired".to_string()));
            }
            if !resp.status().is_success() {
                let status = resp.status();
                let body = resp.text().await.unwrap_or_default();
                let snippet = crate::common::truncate(&body, MAX_ERROR_BODY_BYTES);
                return Err(ConnectorError(format!("Drive {status}: {snippet}")));
            }
            let data: Value = resp.json().await.map_err(|e| ConnectorError(e.to_string()))?;
            for f in data.get("files").and_then(|v| v.as_array()).unwrap_or(&vec![]) {
                self.parse_file(&client, f, &mut batch).await;
            }
            page_token = data.get("nextPageToken").and_then(|v| v.as_str()).map(|s| s.to_string());
            if page_token.is_none() {
                break;
            }
        }
        Ok((batch.docs, batch.skipped, batch.next_cursor))
    }

    pub async fn fetch(&self, since_cursor: &str) -> Result<(Vec<IngestionDoc>, String), ConnectorError> {
        let (docs, _skipped, cursor) = self.fetch_with_skipped(since_cursor).await?;
        Ok((docs, cursor))
    }

    async fn download_bytes(
        &self,
        client: &Client,
        file_id: &str,
        export_mime: Option<&str>,
    ) -> Result<Vec<u8>, ConnectorError> {
        let url = match export_mime {
            Some(m) => format!("{}/files/{}/export?mimeType={}", self.base, file_id, m),
            None => format!("{}/files/{}?alt=media", self.base, file_id),
        };
        let mut resp = self.send_authed_get(client, &url, None).await?;
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            let snippet = crate::common::truncate(&body, MAX_ERROR_BODY_BYTES);
            return Err(ConnectorError(format!("download {status}: {snippet}")));
        }
        if let Some(len) = resp.content_length() {
            if len > self.max_download_bytes {
                return Err(ConnectorError(format!(
                    "download too large ({len} bytes, limit {})",
                    self.max_download_bytes
                )));
            }
        }
        let mut buf = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(|e| ConnectorError(e.to_string()))? {
            if (buf.len() as u64).saturating_add(chunk.len() as u64) > self.max_download_bytes {
                return Err(ConnectorError(format!("download exceeds {} byte limit", self.max_download_bytes)));
            }
            buf.extend_from_slice(&chunk);
        }
        Ok(buf)
    }
}

/// What to do with one Drive item: native Google types get an export format
/// that matches the shared extractors (`crate::extract`).
enum FilePlan {
    Folder,
    Unsupported(String),
    Extract { kind: String, export_mime: Option<&'static str> },
}

fn plan_for(mime: &str, name: &str) -> FilePlan {
    match mime {
        "application/vnd.google-apps.folder" => FilePlan::Folder,
        "application/vnd.google-apps.document" => {
            FilePlan::Extract { kind: "txt".to_string(), export_mime: Some("text/plain") }
        }
        "application/vnd.google-apps.spreadsheet" => {
            FilePlan::Extract { kind: "csv".to_string(), export_mime: Some("text/csv") }
        }
        "application/vnd.google-apps.presentation" => {
            FilePlan::Extract { kind: "txt".to_string(), export_mime: Some("text/plain") }
        }
        // drawings/forms/scripts and other native types export as PDF;
        // pdf-extract pulls the text out (was lossy mojibake)
        m if m.starts_with("application/vnd.google-apps.") => {
            FilePlan::Extract { kind: "pdf".to_string(), export_mime: Some("application/pdf") }
        }
        m => match crate::extract::kind_for(m, name) {
            Some(kind) => FilePlan::Extract { kind, export_mime: None },
            None => FilePlan::Unsupported(m.to_string()),
        },
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// Drive API mock: one folder listing (no paging) + `alt=media`
    /// downloads of `(id, name, mimeType, bytes)` files. Every request
    /// target lands in `hits`.
    pub(crate) struct MockDrive {
        pub base: String,
        pub hits: Arc<Mutex<Vec<String>>>,
        _task: tokio::task::JoinHandle<()>,
    }

    impl MockDrive {
        pub fn hits_for(&self, needle: &str) -> usize {
            self.hits.lock().unwrap().iter().filter(|h| h.contains(needle)).count()
        }
    }

    pub(crate) async fn spawn_mock(files: Vec<(&'static str, &'static str, &'static str, Vec<u8>)>) -> MockDrive {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(Mutex::new(Vec::new()));
        let h = hits.clone();
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = listener.accept().await else { break };
                let mut buf = vec![0u8; 8192];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]).into_owned();
                let target = head.split_whitespace().nth(1).unwrap_or("").to_string();
                h.lock().unwrap().push(target.clone());
                let listing = serde_json::json!({"files": files.iter().map(|(id, name, mime, _)| serde_json::json!({
                    "id": id, "name": name, "mimeType": mime, "modifiedTime": "2026-10-20T10:00:00Z"
                })).collect::<Vec<_>>()});
                let (status, body) = match target.strip_prefix("/files/").and_then(|r| r.split_once("?alt=media")) {
                    Some((id, _)) => match files.iter().find(|f| f.0 == id) {
                        Some(f) => (200, f.3.clone()),
                        None => (404, b"{}".to_vec()),
                    },
                    None if target.starts_with("/files?") => (200, listing.to_string().into_bytes()),
                    None => (404, b"{}".to_vec()),
                };
                let reason = if status == 200 { "OK" } else { "Not Found" };
                let resp = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = s.write_all(resp.as_bytes()).await;
                let _ = s.write_all(&body).await;
            }
        });
        MockDrive { base: format!("http://{addr}"), hits, _task: task }
    }

    #[tokio::test]
    async fn office_package_rides_along_only_with_image_markers() {
        // R46.15: the downloaded docx stays on the doc when its text has
        // `embedded:` markers; a plain doc carries nothing.
        use std::io::Write;
        let docx = |body: &str, media: bool| {
            let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
            let opts = zip::write::SimpleFileOptions::default();
            zip.start_file("word/document.xml", opts).unwrap();
            zip.write_all(body.as_bytes()).unwrap();
            if media {
                zip.start_file("word/_rels/document.xml.rels", opts).unwrap();
                zip.write_all(br#"<Relationships><Relationship Id="r1" Target="media/a.png"/></Relationships>"#)
                    .unwrap();
            }
            zip.finish().unwrap().into_inner()
        };
        let pic = r#"<w:document xmlns:w="w" xmlns:wp="wp" xmlns:a="a" xmlns:r="r"><w:body><w:p><w:r><w:t>Flow.</w:t></w:r></w:p><w:p><w:r><w:drawing><wp:docPr id="1" descr="Map"/><a:blip r:embed="r1"/></w:drawing></w:r></w:p></w:body></w:document>"#;
        let plain =
            r#"<w:document xmlns:w="w"><w:body><w:p><w:r><w:t>Just text.</w:t></w:r></w:p></w:body></w:document>"#;
        let mime = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
        let mock =
            spawn_mock(vec![("d1", "pic.docx", mime, docx(pic, true)), ("d2", "plain.docx", mime, docx(plain, false))])
                .await;
        let gc =
            GDriveConnector::new(&serde_json::json!({"folder_id": "f", "token": "t", "base_url": mock.base})).unwrap();
        let (docs, skipped, _) = gc.fetch_with_skipped("").await.unwrap();
        assert!(skipped.is_empty(), "{skipped:?}");
        let by_id = |id: &str| docs.iter().find(|d| d.external_id == id).unwrap();
        assert!(by_id("d1").text.contains("](embedded:word/media/a.png)"), "{}", by_id("d1").text);
        assert!(by_id("d1").package.as_ref().is_some_and(|p| p.starts_with(b"PK")));
        assert!(by_id("d2").package.is_none());
        assert_eq!(mock.hits_for("alt=media"), 2, "one download per file");
    }

    #[test]
    fn plan_native_google_types() {
        assert!(matches!(plan_for("application/vnd.google-apps.folder", "x"), FilePlan::Folder));
        match plan_for("application/vnd.google-apps.document", "x") {
            FilePlan::Extract { kind, export_mime } => {
                assert_eq!(kind, "txt");
                assert_eq!(export_mime, Some("text/plain"));
            }
            _ => panic!("document should export as text"),
        }
        match plan_for("application/vnd.google-apps.spreadsheet", "x") {
            FilePlan::Extract { kind, export_mime } => {
                assert_eq!(kind, "csv");
                assert_eq!(export_mime, Some("text/csv"));
            }
            _ => panic!("spreadsheet should export as csv"),
        }
        match plan_for("application/vnd.google-apps.drawing", "x") {
            FilePlan::Extract { kind, export_mime } => {
                assert_eq!(kind, "pdf");
                assert_eq!(export_mime, Some("application/pdf"));
            }
            _ => panic!("drawing should export as pdf"),
        }
    }

    #[test]
    fn plan_uploaded_business_formats_extract_without_export() {
        for (mime, kind) in [
            ("application/vnd.openxmlformats-officedocument.wordprocessingml.document", "docx"),
            ("application/vnd.openxmlformats-officedocument.presentationml.presentation", "pptx"),
            ("application/vnd.openxmlformats-officedocument.spreadsheetml.sheet", "xlsx"),
            ("application/vnd.ms-excel", "xls"),
            ("application/pdf", "pdf"),
        ] {
            match plan_for(mime, "file") {
                FilePlan::Extract { kind: k, export_mime } => {
                    assert_eq!(k, kind, "{mime}");
                    assert_eq!(export_mime, None, "{mime}");
                }
                _ => panic!("{mime} should extract"),
            }
        }
    }

    #[test]
    fn plan_octet_stream_falls_back_to_filename() {
        match plan_for("application/octet-stream", "notes.docx") {
            FilePlan::Extract { kind, .. } => assert_eq!(kind, "docx"),
            _ => panic!("octet-stream + .docx should extract"),
        }
        assert!(matches!(plan_for("image/png", "logo.png"), FilePlan::Unsupported(_)));
    }

    #[test]
    fn drive_q_escapes_quotes_and_backslashes() {
        assert_eq!(escape_drive_q(r"abc'def\ghi"), r"abc\'def\\ghi");
        let q = build_drive_query("f' or '1'='1", "2026-01-01'\\");
        assert_eq!(q, r"'f\' or \'1\'=\'1' in parents and trashed = false and modifiedTime > '2026-01-01\'\\'");
    }

    #[tokio::test]
    async fn download_cap_skips_oversized_files() {
        let mock = spawn_mock(vec![
            ("small", "ok.txt", "text/plain", b"hello".to_vec()),
            ("big", "huge.txt", "text/plain", vec![b'x'; 256]),
        ])
        .await;
        let mut gc =
            GDriveConnector::new(&serde_json::json!({"folder_id": "f", "token": "t", "base_url": mock.base})).unwrap();
        gc.max_download_bytes = 64;
        let (docs, skipped, _) = gc.fetch_with_skipped("").await.unwrap();
        assert_eq!(docs.len(), 1);
        assert_eq!(docs[0].external_id, "small");
        assert_eq!(skipped, vec!["big".to_string()]);
    }

    #[tokio::test]
    async fn batch_package_cap_bounds_retained_packages() {
        use std::io::Write;
        let make_docx = || {
            let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
            let opts = zip::write::SimpleFileOptions::default();
            zip.start_file("word/document.xml", opts).unwrap();
            let pic = r#"<w:document xmlns:w="w" xmlns:wp="wp" xmlns:a="a" xmlns:r="r"><w:body><w:p><w:r><w:t>Flow.</w:t></w:r></w:p><w:p><w:r><w:drawing><wp:docPr id="1" descr="Map"/><a:blip r:embed="r1"/></w:drawing></w:r></w:p></w:body></w:document>"#;
            zip.write_all(pic.as_bytes()).unwrap();
            zip.start_file("word/_rels/document.xml.rels", opts).unwrap();
            zip.write_all(br#"<Relationships><Relationship Id="r1" Target="media/a.png"/></Relationships>"#).unwrap();
            zip.finish().unwrap().into_inner()
        };
        let bytes = make_docx();
        let one_len = bytes.len();
        let mime = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
        let mock = spawn_mock(vec![("d1", "p1.docx", mime, bytes.clone()), ("d2", "p2.docx", mime, bytes)]).await;
        let mut gc =
            GDriveConnector::new(&serde_json::json!({"folder_id": "f", "token": "t", "base_url": mock.base})).unwrap();
        gc.max_batch_package_bytes = one_len;
        let (docs, skipped, _) = gc.fetch_with_skipped("").await.unwrap();
        assert!(skipped.is_empty(), "{skipped:?}");
        assert_eq!(docs.len(), 2);
        assert!(docs[0].package.is_some(), "first package fits within cap");
        assert!(docs[1].package.is_none(), "second package exceeds batch cap");
    }

    async fn read_http_request(s: &mut tokio::net::TcpStream) -> (String, String, String) {
        use tokio::io::AsyncReadExt;
        let mut raw = Vec::new();
        let mut chunk = [0u8; 4096];
        let mut header_end = None;
        let mut content_len = 0usize;
        loop {
            let n = s.read(&mut chunk).await.unwrap_or(0);
            if n == 0 {
                break;
            }
            raw.extend_from_slice(&chunk[..n]);
            if header_end.is_none() {
                if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                    header_end = Some(pos + 4);
                    let head = String::from_utf8_lossy(&raw[..pos]);
                    for line in head.lines() {
                        if let Some((k, v)) = line.split_once(':') {
                            if k.eq_ignore_ascii_case("content-length") {
                                content_len = v.trim().parse().unwrap_or(0);
                            }
                        }
                    }
                }
            }
            if let Some(end) = header_end {
                if raw.len() >= end + content_len {
                    break;
                }
            }
        }
        let end = header_end.unwrap_or(raw.len());
        let head = String::from_utf8_lossy(&raw[..end]).into_owned();
        let body = String::from_utf8_lossy(&raw[end..]).into_owned();
        let target = head.split_whitespace().nth(1).unwrap_or("").to_string();
        let auth = head
            .lines()
            .find_map(|l| {
                let (k, v) = l.split_once(':')?;
                k.eq_ignore_ascii_case("authorization").then(|| v.trim().to_string())
            })
            .unwrap_or_default();
        (target, auth, body)
    }

    async fn spawn_oauth_mock(
        expected_token: &'static str,
        new_refresh: Option<&'static str>,
    ) -> (String, Arc<Mutex<Vec<String>>>, tokio::task::JoinHandle<()>) {
        use tokio::io::AsyncWriteExt;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(Mutex::new(Vec::new()));
        let h = hits.clone();
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = listener.accept().await else { break };
                let (target, auth, req_body) = read_http_request(&mut s).await;
                h.lock().unwrap().push(target.clone());
                let (status, reason, body) = if target == "/token" {
                    let ok = req_body.contains("grant_type=refresh_token")
                        && req_body.contains("client_id=cid")
                        && req_body.contains("client_secret=csec")
                        && req_body.contains("refresh_token=old-rt");
                    if ok {
                        let mut payload = serde_json::json!({"access_token": expected_token});
                        if let Some(rt) = new_refresh {
                            payload["refresh_token"] = serde_json::Value::String(rt.to_string());
                        }
                        (200, "OK", payload.to_string().into_bytes())
                    } else {
                        (400, "Bad Request", b"{\"error\":\"invalid_grant\"}".to_vec())
                    }
                } else if auth != format!("Bearer {expected_token}") {
                    (401, "Unauthorized", b"{\"error\":\"expired\"}".to_vec())
                } else if target.starts_with("/files?") {
                    let listing = serde_json::json!({"files": [{
                        "id": "f1", "name": "notes.txt", "mimeType": "text/plain", "modifiedTime": "2026-10-20T10:00:00Z"
                    }]});
                    (200, "OK", listing.to_string().into_bytes())
                } else if target == "/files/f1?alt=media" {
                    (200, "OK", b"refreshed content".to_vec())
                } else {
                    (404, "Not Found", b"{}".to_vec())
                };
                let resp = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = s.write_all(resp.as_bytes()).await;
                let _ = s.write_all(&body).await;
            }
        });
        (format!("http://{addr}"), hits, task)
    }

    #[tokio::test]
    async fn oauth_refresh_on_401_retries_and_persists_tokens() {
        let (base, hits, _task) = spawn_oauth_mock("fresh-tok", Some("rotated-rt")).await;
        let dir = tempfile::tempdir().unwrap();
        let store = crate::secrets::SecretStore::new_no_keyring(dir.path().join("secrets.enc"));
        let gc = GDriveConnector::new(&serde_json::json!({
            "folder_id": "f",
            "token": "expired-tok",
            "refresh_token": "old-rt",
            "client_id": "cid",
            "client_secret": "csec",
            "base_url": base,
        }))
        .unwrap()
        .with_token_url(format!("{base}/token"))
        .with_secret_store(store, 7);

        let (docs, skipped, _) = gc.fetch_with_skipped("").await.unwrap();
        assert!(skipped.is_empty(), "{skipped:?}");
        assert_eq!(docs.len(), 1);
        assert_eq!(docs[0].text, "refreshed content");
        let recorded = hits.lock().unwrap().clone();
        assert_eq!(recorded.iter().filter(|h| h.as_str() == "/token").count(), 1, "{recorded:?}");
        assert_eq!(
            recorded.iter().filter(|h| h.starts_with("/files?")).count(),
            2,
            "initial 401 + retry: {recorded:?}"
        );

        let check = crate::secrets::SecretStore::new_no_keyring(dir.path().join("secrets.enc"));
        assert_eq!(check.get(&crate::secrets::source_secret_key(7, "token")).as_deref(), Some("fresh-tok"));
        assert_eq!(check.get(&crate::secrets::source_secret_key(7, "refresh_token")).as_deref(), Some("rotated-rt"));
    }

    #[tokio::test]
    async fn oauth_refresh_upfront_when_access_token_empty() {
        let (base, hits, _task) = spawn_oauth_mock("fresh-tok", None).await;
        let dir = tempfile::tempdir().unwrap();
        let store = crate::secrets::SecretStore::new_no_keyring(dir.path().join("secrets.enc"));
        let gc = GDriveConnector::new(&serde_json::json!({
            "folder_id": "f",
            "refresh_token": "old-rt",
            "client_id": "cid",
            "client_secret": "csec",
            "base_url": base,
        }))
        .unwrap()
        .with_token_url(format!("{base}/token"))
        .with_secret_store(store, 9);

        let (docs, skipped, _) = gc.fetch_with_skipped("").await.unwrap();
        assert!(skipped.is_empty(), "{skipped:?}");
        assert_eq!(docs.len(), 1);
        assert_eq!(docs[0].text, "refreshed content");
        let recorded = hits.lock().unwrap().clone();
        assert_eq!(recorded.iter().filter(|h| h.as_str() == "/token").count(), 1, "{recorded:?}");
        assert_eq!(
            recorded.iter().filter(|h| h.starts_with("/files?")).count(),
            1,
            "refreshed before first list call: {recorded:?}"
        );

        let check = crate::secrets::SecretStore::new_no_keyring(dir.path().join("secrets.enc"));
        assert_eq!(check.get(&crate::secrets::source_secret_key(9, "access_token")).as_deref(), Some("fresh-tok"));
    }

    #[tokio::test]
    async fn multibyte_utf8_error_body_is_truncated_safely() {
        use tokio::io::AsyncWriteExt;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let _task = tokio::spawn(async move {
            let Ok((mut s, _)) = listener.accept().await else { return };
            let _ = read_http_request(&mut s).await;
            // Multi-byte chars ('é'=2, '中'=3, '🚀'=4 = 9 bytes * 60 = 540 bytes)
            // straddling the 300-byte truncation boundary.
            let body = "é中🚀".repeat(60);
            let resp = format!(
                "HTTP/1.1 500 Internal Server Error\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = s.write_all(resp.as_bytes()).await;
            let _ = s.write_all(body.as_bytes()).await;
        });
        let gc = GDriveConnector::new(&serde_json::json!({
            "folder_id": "f",
            "token": "t",
            "base_url": format!("http://{addr}"),
        }))
        .unwrap();
        let err = gc.fetch_with_skipped("").await.unwrap_err().0;
        assert!(err.starts_with("Drive 500"), "{err}");
        assert!(err.len() <= 340, "error body must be bounded, got {} bytes", err.len());
    }
}
