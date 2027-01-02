//! Embedded single-binary WebUI assets and SPA asset server helpers.

use std::io::Read;

use axum::body::Body;
use axum::response::Response;
use flate2::read::GzDecoder;
use http::{HeaderMap, HeaderValue, StatusCode, header};

pub use velvet_common::{APP_NAME, APP_VERSION};

/// A compile-time embedded static web asset stored in gzip-compressed form.
#[derive(Debug)]
pub struct EmbeddedAsset {
    pub path: &'static str,
    pub content_type: &'static str,
    pub etag: &'static str,
    pub gz: &'static [u8],
    pub is_immutable: bool,
}

fn gunzip(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    GzDecoder::new(data)
        .read_to_end(&mut out)
        .expect("decompress embedded gzip asset");
    out
}

include!(concat!(env!("OUT_DIR"), "/generated_assets.rs"));

/// Returns all compile-time embedded assets.
#[inline]
pub fn all_assets() -> &'static [EmbeddedAsset] {
    ASSETS
}

/// Looks up an embedded asset by request path (with or without leading `/`).
pub fn get_asset(path: &str) -> Option<&'static EmbeddedAsset> {
    let clean = path.split('?').next().unwrap_or(path);
    let normalized = if clean.is_empty() || clean == "/" {
        "/index.html".to_string()
    } else if clean.starts_with('/') {
        clean.to_string()
    } else {
        format!("/{clean}")
    };

    ASSETS.iter().find(|asset| asset.path == normalized)
}

/// Serves an embedded asset (with SPA fallback to `/index.html`), honoring
/// `If-None-Match` (`304 Not Modified`) and `Accept-Encoding` (`gzip` / identity).
pub fn serve_asset(path: &str, headers: &HeaderMap) -> Response {
    let clean = path.split('?').next().unwrap_or(path);
    let asset = get_asset(clean).or_else(|| {
        if should_spa_fallback(clean) {
            get_asset("/index.html")
        } else {
            None
        }
    });

    let Some(asset) = asset else {
        return Response::builder()
            .status(StatusCode::NOT_FOUND)
            .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
            .body(Body::from("Not Found"))
            .unwrap();
    };

    let cache_control = if asset.is_immutable {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };

    if matches_if_none_match(headers, asset.etag) {
        return Response::builder()
            .status(StatusCode::NOT_MODIFIED)
            .header(header::ETAG, asset.etag)
            .header(header::CACHE_CONTROL, cache_control)
            .header(header::VARY, "Accept-Encoding")
            .body(Body::empty())
            .unwrap();
    }

    let accept_encoding = headers
        .get(header::ACCEPT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");

    let mut builder = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, asset.content_type)
        .header(header::ETAG, asset.etag)
        .header(header::CACHE_CONTROL, cache_control)
        .header(header::VARY, "Accept-Encoding");

    if accepts_encoding(accept_encoding, "gzip") {
        builder = builder
            .header(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"))
            .header(header::CONTENT_LENGTH, asset.gz.len());
        builder.body(Body::from(asset.gz)).unwrap()
    } else {
        let raw = gunzip(asset.gz);
        builder = builder.header(header::CONTENT_LENGTH, raw.len());
        builder.body(Body::from(raw)).unwrap()
    }
}

fn should_spa_fallback(path: &str) -> bool {
    let trimmed = path.trim_start_matches('/');
    if trimmed.is_empty() {
        return true;
    }
    if trimmed.starts_with("api/") || trimmed.starts_with("vendor/") {
        return false;
    }
    let last_segment = trimmed.rsplit('/').next().unwrap_or(trimmed);
    !last_segment.contains('.')
}

fn matches_if_none_match(headers: &HeaderMap, etag: &str) -> bool {
    let Some(val) = headers.get(header::IF_NONE_MATCH).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let normalized_etag = etag.trim().strip_prefix("W/").unwrap_or(etag.trim());
    val.split(',').any(|candidate| {
        let c = candidate.trim();
        c == "*" || c.strip_prefix("W/").unwrap_or(c) == normalized_etag
    })
}

fn accepts_encoding(header_val: &str, target: &str) -> bool {
    header_val.split(',').any(|part| {
        let mut segments = part.trim().split(';');
        let enc = segments.next().unwrap_or("").trim();
        if !enc.eq_ignore_ascii_case(target) {
            return false;
        }
        for param in segments {
            let p = param.trim();
            if let Some(q_val) = p.strip_prefix("q=")
                && let Ok(q) = q_val.trim().parse::<f32>()
            {
                return q > 0.0;
            }
        }
        true
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::{HeaderMap, HeaderValue, header};

    #[test]
    fn required_assets_are_embedded_with_compression_and_etag() {
        let required = [
            "/index.html",
            "/css/tokens.css",
            "/css/layout.css",
            "/css/cinema.css",
            "/manifest.json",
            "/vendor/hls-1.7.4.min.js",
            "/vendor/mpegts-1.8.2.js",
        ];

        for path in required {
            let asset = get_asset(path).unwrap_or_else(|| panic!("missing asset {path}"));
            assert!(!asset.gz.is_empty(), "{path} gz empty");
            assert!(
                asset.etag.starts_with('"') && asset.etag.ends_with('"') && asset.etag.len() > 10,
                "{path} invalid etag: {}",
                asset.etag
            );
            assert!(!asset.content_type.is_empty(), "{path} content_type empty");
        }

        let index_bytes = gunzip(get_asset("/index.html").unwrap().gz);
        let index_html = std::str::from_utf8(&index_bytes)
            .expect("index.html must be valid utf-8");
        for needle in [
            r#"lang="zh-CN""#,
            "css/tokens.css",
            "css/layout.css",
            "css/cinema.css",
        ] {
            assert!(
                index_html.contains(needle),
                "index.html missing expected reference: {needle}"
            );
        }
    }

    #[test]
    fn serve_asset_negotiates_gzip_identity_and_304() {
        let asset = get_asset("/css/tokens.css").expect("tokens.css must exist");

        // Accept-Encoding including br/gzip selects gzip
        let mut h_br = HeaderMap::new();
        h_br.insert(
            header::ACCEPT_ENCODING,
            HeaderValue::from_static("gzip, deflate, br"),
        );
        let resp_br = serve_asset("/css/tokens.css", &h_br);
        assert_eq!(resp_br.status(), StatusCode::OK);
        assert_eq!(
            resp_br.headers().get(header::CONTENT_ENCODING).and_then(|v| v.to_str().ok()),
            Some("gzip")
        );
        assert_eq!(
            resp_br.headers().get(header::ETAG).and_then(|v| v.to_str().ok()),
            Some(asset.etag)
        );
        assert_eq!(
            resp_br.headers().get(header::VARY).and_then(|v| v.to_str().ok()),
            Some("Accept-Encoding")
        );

        // Gzip
        let mut h_gz = HeaderMap::new();
        h_gz.insert(header::ACCEPT_ENCODING, HeaderValue::from_static("gzip"));
        let resp_gz = serve_asset("/css/tokens.css", &h_gz);
        assert_eq!(resp_gz.status(), StatusCode::OK);
        assert_eq!(
            resp_gz.headers().get(header::CONTENT_ENCODING).and_then(|v| v.to_str().ok()),
            Some("gzip")
        );

        // Identity
        let h_none = HeaderMap::new();
        let resp_raw = serve_asset("/css/tokens.css", &h_none);
        assert_eq!(resp_raw.status(), StatusCode::OK);
        assert!(resp_raw.headers().get(header::CONTENT_ENCODING).is_none());

        // 304 Not Modified
        let mut h_inm = HeaderMap::new();
        h_inm.insert(
            header::IF_NONE_MATCH,
            HeaderValue::from_str(asset.etag).unwrap(),
        );
        let resp_304 = serve_asset("/css/tokens.css", &h_inm);
        assert_eq!(resp_304.status(), StatusCode::NOT_MODIFIED);

        // SPA fallback
        let resp_spa = serve_asset("/rooms/demo-room", &HeaderMap::new());
        assert_eq!(resp_spa.status(), StatusCode::OK);
        assert_eq!(
            resp_spa.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()),
            Some("text/html; charset=utf-8")
        );

        // Missing vendor file must 404 instead of SPA fallback
        let resp_404 = serve_asset("/vendor/nonexistent.js", &HeaderMap::new());
        assert_eq!(resp_404.status(), StatusCode::NOT_FOUND);
    }
}
