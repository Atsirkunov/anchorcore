//! Frontend embedding (R5.1) — `include_dir!` embeds `frontend/dist`, serves last.
//! Mirrors `backend/app/main.py` static mount + `packaging.spec` COLLECT.

use axum::{
    body::Body,
    http::{header, StatusCode, Uri},
    response::{IntoResponse, Response},
};
use include_dir::{include_dir, Dir};

static DIST: Dir<'_> = include_dir!("$CARGO_MANIFEST_DIR/../../../frontend/dist");

/// R51.2: inject the per-boot UI capability token into `<head>` of `index.html`.
fn inject_ui_token(html: &str, token: &str) -> String {
    let meta = format!(r#"<meta name="anchor-ui-token" content="{token}" />"#);
    if let Some(pos) = html.find("<head>") {
        let idx = pos + "<head>".len();
        let mut out = String::with_capacity(html.len() + meta.len());
        out.push_str(&html[..idx]);
        out.push_str(&meta);
        out.push_str(&html[idx..]);
        out
    } else {
        format!("{meta}{html}")
    }
}

fn serve_index(raw: &[u8]) -> Response {
    let html = String::from_utf8_lossy(raw);
    let body = inject_ui_token(&html, crate::read_gate::ui_capability_token());
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from(body))
        .unwrap()
}

pub async fn handler(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    // Normalize empty -> index.html
    let candidate = if path.is_empty() { "index.html" } else { path };
    if candidate == "index.html" {
        if let Some(file) = DIST.get_file("index.html") {
            return serve_index(file.contents());
        }
    }
    // Try exact file
    if let Some(file) = DIST.get_file(candidate) {
        let mime = mime_guess::from_path(candidate).first_or_octet_stream();
        let body = Body::from(file.contents().to_vec());
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, mime.as_ref())
            .body(body)
            .unwrap();
    }
    // For SPA routes (no file extension), fallback to index.html (client-side routing)
    if !candidate.contains('.') {
        if let Some(index) = DIST.get_file("index.html") {
            return serve_index(index.contents());
        }
    }
    // Try with index.html for directory-like paths
    let with_index = format!("{}/index.html", candidate.trim_end_matches('/'));
    if let Some(file) = DIST.get_file(&with_index) {
        return serve_index(file.contents());
    }
    // Not found
    (StatusCode::NOT_FOUND, "Not Found").into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::Uri;

    #[tokio::test]
    async fn serves_index_with_ui_token_and_no_store() {
        for raw_uri in ["/", "/index.html", "/settings"] {
            let uri: Uri = raw_uri.parse().unwrap();
            let resp = handler(uri).await;
            assert_eq!(resp.status(), StatusCode::OK, "{raw_uri}");
            let ct = resp.headers().get(header::CONTENT_TYPE).unwrap().to_str().unwrap();
            assert_eq!(ct, "text/html; charset=utf-8");
            let cc = resp.headers().get(header::CACHE_CONTROL).unwrap().to_str().unwrap();
            assert_eq!(cc, "no-store");
            let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
            let html = String::from_utf8(bytes.to_vec()).unwrap();
            let expected =
                format!(r#"<meta name="anchor-ui-token" content="{}" />"#, crate::read_gate::ui_capability_token());
            assert!(html.contains(&expected), "{raw_uri} missing injected token");
        }
    }

    #[tokio::test]
    async fn not_found_for_missing_asset_with_ext() {
        let uri: Uri = "/assets/missing-xyz.js".parse().unwrap();
        let resp = handler(uri).await;
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    }
}
