//! Embedded single-binary WebUI assets and SPA asset server helpers.

use axum::body::Body;
use axum::response::Response;
use http::{HeaderMap, HeaderValue, StatusCode, header};

pub use velvet_common::{APP_NAME, APP_VERSION};

/// A compile-time embedded static web asset with pre-compressed variants.
#[derive(Debug)]
pub struct EmbeddedAsset {
    pub path: &'static str,
    pub content_type: &'static str,
    pub etag: &'static str,
    pub raw: &'static [u8],
    pub br: &'static [u8],
    pub gz: &'static [u8],
    pub is_immutable: bool,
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
/// `If-None-Match` (`304 Not Modified`) and `Accept-Encoding` (`br` / `gzip` / identity).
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

    let (body, encoding): (&'static [u8], Option<&'static str>) =
        if accepts_encoding(accept_encoding, "br") && asset.br.len() < asset.raw.len() {
            (asset.br, Some("br"))
        } else if accepts_encoding(accept_encoding, "gzip") && asset.gz.len() < asset.raw.len() {
            (asset.gz, Some("gzip"))
        } else {
            (asset.raw, None)
        };

    let mut builder = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, asset.content_type)
        .header(header::ETAG, asset.etag)
        .header(header::CACHE_CONTROL, cache_control)
        .header(header::VARY, "Accept-Encoding")
        .header(header::CONTENT_LENGTH, body.len());

    if let Some(enc) = encoding {
        builder = builder.header(header::CONTENT_ENCODING, HeaderValue::from_static(enc));
    }

    builder.body(Body::from(body)).unwrap()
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
            "/app.css",
            "/css/tokens.css",
            "/css/layout.css",
            "/css/cinema.css",
            "/app.js",
            "/js/api.js",
            "/js/audio.js",
            "/js/danmaku.js",
            "/js/i18n.js",
            "/js/i18n_zh.js",
            "/js/i18n_en.js",
            "/js/icons.js",
            "/js/player.js",
            "/js/ui.js",
            "/js/lobby.js",
            "/js/providers_modal.js",
            "/js/providers_auth.js",
            "/js/qr_svg.js",
            "/js/media_picker.js",
            "/js/room.js",
            "/js/room_view.js",
            "/js/users_modal.js",
            "/vendor/hls-1.7.4.min.js",
            "/vendor/mpegts-1.8.2.js",
            "/vendor/dash-5.3.0.min.js",
        ];

        for path in required {
            let asset = get_asset(path).unwrap_or_else(|| panic!("missing asset {path}"));
            assert!(!asset.raw.is_empty(), "{path} raw empty");
            assert!(!asset.br.is_empty(), "{path} br empty");
            assert!(!asset.gz.is_empty(), "{path} gz empty");
            assert!(
                asset.etag.starts_with('"') && asset.etag.ends_with('"') && asset.etag.len() > 10,
                "{path} invalid etag: {}",
                asset.etag
            );
            assert!(!asset.content_type.is_empty(), "{path} content_type empty");
        }

        let index_html = std::str::from_utf8(get_asset("/index.html").unwrap().raw)
            .expect("index.html must be valid utf-8");
        for needle in [
            r#"lang="zh-CN""#,
            "css/tokens.css",
            "css/layout.css",
            "css/cinema.css",
            "js/i18n.js",
        ] {
            assert!(
                index_html.contains(needle),
                "index.html missing expected reference: {needle}"
            );
        }
    }

    #[test]
    fn serve_asset_negotiates_brotli_gzip_and_304() {
        let asset = get_asset("/app.js").expect("app.js must exist");

        // Brotli
        let mut h_br = HeaderMap::new();
        h_br.insert(
            header::ACCEPT_ENCODING,
            HeaderValue::from_static("gzip, deflate, br"),
        );
        let resp_br = serve_asset("/app.js", &h_br);
        assert_eq!(resp_br.status(), StatusCode::OK);
        assert_eq!(
            resp_br.headers().get(header::CONTENT_ENCODING).and_then(|v| v.to_str().ok()),
            Some("br")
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
        let resp_gz = serve_asset("/app.js", &h_gz);
        assert_eq!(resp_gz.status(), StatusCode::OK);
        assert_eq!(
            resp_gz.headers().get(header::CONTENT_ENCODING).and_then(|v| v.to_str().ok()),
            Some("gzip")
        );

        // Identity
        let h_none = HeaderMap::new();
        let resp_raw = serve_asset("/app.js", &h_none);
        assert_eq!(resp_raw.status(), StatusCode::OK);
        assert!(resp_raw.headers().get(header::CONTENT_ENCODING).is_none());

        // 304 Not Modified
        let mut h_inm = HeaderMap::new();
        h_inm.insert(
            header::IF_NONE_MATCH,
            HeaderValue::from_str(asset.etag).unwrap(),
        );
        let resp_304 = serve_asset("/app.js", &h_inm);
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
