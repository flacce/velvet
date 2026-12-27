//! Media browsing, resolution, HTTP 206 range streaming/proxy, FFmpeg remux, and subtitle handlers.

use std::collections::BTreeMap;
use std::path::PathBuf;

use axum::Json;
use axum::body::Body;
use axum::extract::{Query, State};
use axum::response::Response;
use http::header::{CACHE_CONTROL, CONTENT_TYPE};
use http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use serde::Deserialize;
use velvet_common::{
    AppError, BrowseMediaQuery, BrowseMediaResponse, DanmakuListResponse, PlaybackEngineHint,
    ProviderConfig, ProviderKind, ResolveMediaRequest, ResolveMediaResponse,
};
use velvet_providers::{LocalProvider, RemuxOptions, convert_srt_to_vtt, extract_subtitle_vtt, spawn_remux};
use velvet_realtime::{proxy_http_stream, serve_local_file_range_with_type};
use uuid::Uuid;

use crate::auth_mw::AuthUser;
use crate::state::{ApiError, ApiResult, AppState};

#[derive(Debug, Deserialize)]
pub struct MediaTargetQuery {
    pub provider_id: Option<Uuid>,
    pub provider_kind: Option<ProviderKind>,
    pub target: String,
    pub seek: Option<f64>,
    pub stream: Option<usize>,
}

pub async fn browse_media(
    State(state): State<AppState>,
    _auth: AuthUser,
    Query(q): Query<BrowseMediaQuery>,
) -> ApiResult<Json<BrowseMediaResponse>> {
    let cfg = state
        .resolve_provider_config(Some(q.provider_id), None, &q.path)
        .await?;
    let entries = state.providers.list_dir(&cfg, &q.path).await?;
    Ok(Json(BrowseMediaResponse {
        provider_id: q.provider_id,
        path: q.path,
        entries,
    }))
}

pub async fn resolve_media(
    State(state): State<AppState>,
    _auth: AuthUser,
    Json(req): Json<ResolveMediaRequest>,
) -> ApiResult<Json<ResolveMediaResponse>> {
    let cfg = state
        .resolve_provider_config(req.provider_id, req.provider_kind, &req.target)
        .await?;
    let mut resolved = state.providers.resolve(&cfg, &req.target).await?;

    let qs = encode_media_qs(req.provider_id, Some(cfg.kind), &req.target);
    if resolved.sniff.needs_remux {
        resolved.url = Some(format!("/api/media/remux?{qs}"));
        resolved.engine_hint = PlaybackEngineHint::Native;
    } else if resolved.local_path.is_some() || resolved.use_proxy || !resolved.headers.is_empty() {
        resolved.url = Some(format!("/api/media/stream?{qs}"));
    }

    if cfg.kind == ProviderKind::Local
        && let Ok(root) = std::fs::canonicalize(&cfg.endpoint)
    {
        for sub in &mut resolved.subtitles {
            if let Ok(rel) = PathBuf::from(&sub.url).strip_prefix(&root) {
                let rel_str = rel.to_string_lossy().replace('\\', "/");
                let sub_qs = encode_media_qs(Some(cfg.id), Some(ProviderKind::Local), &rel_str);
                sub.url = format!("/api/media/subtitle?{sub_qs}");
            }
        }
    }

    Ok(Json(ResolveMediaResponse {
        resolved,
        media: None,
    }))
}

pub async fn stream_media(
    State(state): State<AppState>,
    Query(q): Query<MediaTargetQuery>,
    req_headers: HeaderMap,
) -> Result<Response, ApiError> {
    let cfg = state
        .resolve_provider_config(q.provider_id, q.provider_kind, &q.target)
        .await?;
    let resolved = state.providers.resolve(&cfg, &q.target).await?;

    if let Some(local_path) = resolved.local_path {
        let mime = if resolved.sniff.mime_type.is_empty() {
            None
        } else {
            Some(resolved.sniff.mime_type.as_str())
        };
        return Ok(serve_local_file_range_with_type(&PathBuf::from(local_path), &req_headers, mime).await);
    }

    let upstream_url = resolved
        .url
        .ok_or_else(|| AppError::Provider("解析后的影片没有可播放的地址".into()))?;
    let fwd_headers = to_header_map(&resolved.headers);
    Ok(proxy_http_stream(&state.http_client, &upstream_url, &fwd_headers, &req_headers).await)
}

pub async fn remux_media(
    State(state): State<AppState>,
    Query(q): Query<MediaTargetQuery>,
) -> Result<Response, ApiError> {
    let cfg = state
        .resolve_provider_config(q.provider_id, q.provider_kind, &q.target)
        .await?;
    let resolved = state.providers.resolve(&cfg, &q.target).await?;

    let input = resolved
        .local_path
        .or(resolved.url)
        .ok_or_else(|| AppError::Provider("解析后的影片没有可转封装的输入".into()))?;

    let mut opts = RemuxOptions::new(input);
    opts.headers = resolved.headers;
    opts.seek_secs = q.seek;

    let stream = spawn_remux(opts)?;
    let mut resp = Response::new(Body::from_stream(stream));
    *resp.status_mut() = StatusCode::OK;
    resp.headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("video/mp4"));
    resp.headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(resp)
}

pub async fn subtitle_media(
    State(state): State<AppState>,
    Query(q): Query<MediaTargetQuery>,
) -> Result<Response, ApiError> {
    let cfg = state
        .resolve_provider_config(q.provider_id, q.provider_kind, &q.target)
        .await?;

    let vtt = if cfg.kind == ProviderKind::Local && q.stream.is_none() {
        load_local_subtitle(&cfg, &q.target).await?
    } else {
        let resolved = state.providers.resolve(&cfg, &q.target).await?;
        let input = resolved
            .local_path
            .or(resolved.url)
            .ok_or_else(|| AppError::Provider("解析后的影片没有字幕输入".into()))?;
        extract_subtitle_vtt(&input, q.stream.unwrap_or(0), &resolved.headers).await?
    };

    let mut resp = Response::new(Body::from(vtt));
    *resp.status_mut() = StatusCode::OK;
    resp.headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("text/vtt; charset=utf-8"));
    Ok(resp)
}

pub async fn danmaku_media(
    State(state): State<AppState>,
    _auth: AuthUser,
    Query(q): Query<MediaTargetQuery>,
) -> ApiResult<Json<DanmakuListResponse>> {
    let cfg = state
        .resolve_provider_config(q.provider_id, q.provider_kind, &q.target)
        .await?;
    let items = if cfg.kind == ProviderKind::Bilibili {
        state.providers.bilibili_fetch_danmaku(&cfg, &q.target).await?
    } else {
        Vec::new()
    };
    Ok(Json(DanmakuListResponse { items }))
}

async fn load_local_subtitle(cfg: &ProviderConfig, target: &str) -> Result<String, AppError> {
    let path = LocalProvider::resolve_safe_path(&cfg.endpoint, target)?;
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    if ext == "vtt" {
        Ok(tokio::fs::read_to_string(&path).await?)
    } else if ext == "srt" {
        let raw = tokio::fs::read_to_string(&path).await?;
        Ok(convert_srt_to_vtt(&raw))
    } else {
        extract_subtitle_vtt(&path.to_string_lossy(), 0, &BTreeMap::new()).await
    }
}

fn encode_media_qs(
    provider_id: Option<Uuid>,
    provider_kind: Option<ProviderKind>,
    target: &str,
) -> String {
    let mut ser = url::form_urlencoded::Serializer::new(String::new());
    if let Some(pid) = provider_id {
        ser.append_pair("provider_id", &pid.to_string());
    }
    if let Some(kind) = provider_kind {
        ser.append_pair("provider_kind", kind.as_str());
    }
    ser.append_pair("target", target);
    ser.finish()
}

fn to_header_map(map: &BTreeMap<String, String>) -> HeaderMap {
    let mut out = HeaderMap::new();
    for (k, v) in map {
        if let (Ok(name), Ok(val)) = (
            HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(v),
        ) {
            out.insert(name, val);
        }
    }
    out
}
