//! Media browsing, resolution, HTTP 206 range streaming/proxy, FFmpeg remux, and subtitle handlers.

use std::collections::BTreeMap;
use std::path::PathBuf;

use axum::Json;
use axum::body::Body;
use axum::extract::{Path as AxumPath, Query, State};
use axum::response::Response;
use http::header::{CACHE_CONTROL, CONTENT_TYPE};
use http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use velvet_common::{
    AppError, BrowseMediaQuery, BrowseMediaResponse, ContainerFormat, DanmakuListResponse,
    DashTrackInfo, DashTracksMeta, MediaCdnOption, PlaybackEngineHint, ProviderConfig, ProviderKind,
    ResolveMediaRequest, ResolveMediaResponse, ResolvedMedia, SniffResult,
};
use velvet_providers::{
    BiliResolveOutput, LocalProvider, RemuxOptions, build_dash_mpd, convert_srt_to_vtt,
    extract_subtitle_vtt, spawn_remux,
};
use velvet_realtime::{
    proxy_http_stream, proxy_http_stream_with_fallback, proxy_http_stream_with_type,
    serve_local_file_range_with_type,
};
use uuid::Uuid;

use crate::auth_mw::AuthUser;
use crate::state::{ApiError, ApiResult, AppState, CachedSegmentTarget};

#[derive(Debug, Deserialize)]
pub struct MediaTargetQuery {
    pub provider_id: Option<Uuid>,
    pub provider_kind: Option<ProviderKind>,
    pub target: String,
    pub seek: Option<f64>,
    pub stream: Option<usize>,
    pub qn: Option<u32>,
    pub cdn: Option<String>,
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

fn effective_content_type(mime: &str) -> Option<&str> {
    if mime.is_empty() || mime.eq_ignore_ascii_case("application/octet-stream") {
        None
    } else {
        Some(mime)
    }
}

#[allow(clippy::too_many_arguments)]
async fn register_dash_track_proxy(
    state: &AppState,
    target: &str,
    active_quality: u32,
    active_cdn: &str,
    track_name: &str,
    primary_url: &str,
    fallback_urls: &[String],
    headers: &BTreeMap<String, String>,
) -> String {
    if let Some(ref edge) = state.edge_proxy {
        return edge.sign_url(primary_url, fallback_urls.first().map(String::as_str));
    }
    let mut urls = Vec::with_capacity(1 + fallback_urls.len());
    urls.push(primary_url.to_string());
    urls.extend(fallback_urls.iter().cloned());
    let tok = deterministic_media_token(target, active_quality, active_cdn, track_name);
    state
        .segment_cache
        .insert(
            tok.clone(),
            CachedSegmentTarget {
                urls,
                headers: headers.clone(),
            },
        )
        .await;
    format!("/api/media/segment/{tok}")
}

fn deterministic_media_token(
    target: &str,
    qn: u32,
    cdn: &str,
    track: &str,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(target.trim().as_bytes());
    hasher.update(b"|");
    hasher.update(qn.to_string().as_bytes());
    hasher.update(b"|");
    hasher.update(cdn.as_bytes());
    hasher.update(b"|");
    hasher.update(track.as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(24);
    for b in &digest[..12] {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

fn resolve_cache_key(
    cfg: &ProviderConfig,
    target: &str,
    qn: Option<u32>,
    cdn: Option<&str>,
) -> String {
    format!(
        "{}|{}|{}|{}|{}|{}",
        cfg.id,
        cfg.updated_at.timestamp_millis(),
        cfg.kind.as_str(),
        target.trim(),
        qn.map(|v| v.to_string()).unwrap_or_default(),
        cdn.unwrap_or_default()
    )
}

pub async fn resolve_media(
    State(state): State<AppState>,
    _auth: AuthUser,
    Json(req): Json<ResolveMediaRequest>,
) -> ApiResult<Json<ResolveMediaResponse>> {
    let cfg = state
        .resolve_provider_config(req.provider_id, req.provider_kind, &req.target)
        .await?;

    let mut resolved = if cfg.kind == ProviderKind::Bilibili {
        // Build failover list: global default Bilibili playback account first (so all rooms/devices
        // stay in sync), then requested/primary config, then any other enabled Bilibili accounts.
        let global_default_pid = state
            .storage
            .get_meta("bili_default_play_provider_id")
            .await
            .ok()
            .flatten()
            .and_then(|v| Uuid::parse_str(v.trim()).ok());
        let mut candidates = Vec::new();
        if let Ok(all_providers) = state.storage.list_providers().await {
            if let Some(def_id) = global_default_pid
                && let Some(def_p) = all_providers
                    .iter()
                    .find(|p| p.enabled && p.kind == ProviderKind::Bilibili && p.id == def_id)
            {
                candidates.push(def_p.clone());
            }
            if !candidates.iter().any(|c| c.id == cfg.id) {
                candidates.push(cfg.clone());
            }
            for p in all_providers {
                if p.enabled
                    && p.kind == ProviderKind::Bilibili
                    && !candidates.iter().any(|c| c.id == p.id)
                {
                    candidates.push(p);
                }
            }
        } else {
            candidates.push(cfg.clone());
        }
        // If caller passed an ad-hoc empty config, try stored enabled accounts before ad-hoc.
        if cfg.id.is_nil()
            && candidates.len() > 1
            && let Some(pos) = candidates.iter().position(|c| c.id.is_nil())
        {
            let adhoc = candidates.remove(pos);
            candidates.push(adhoc);
        }

        let mut last_err: Option<AppError> = None;
        let mut chosen: Option<(ProviderConfig, BiliResolveOutput)> = None;
        for cand in candidates {
            match state
                .providers
                .bilibili_resolve_with_options(&cand, &req.target, req.quality, req.cdn.as_deref())
                .await
            {
                Ok(out) => {
                    chosen = Some((cand, out));
                    break;
                }
                Err(err) => {
                    tracing::warn!(
                        provider_id = %cand.id,
                        provider_name = %cand.name,
                        %err,
                        "bilibili resolve failed, trying next enabled account"
                    );
                    last_err = Some(err);
                }
            }
        }
        let (used_cfg, output) = match chosen {
            Some(pair) => pair,
            None => {
                return Err(last_err
                    .unwrap_or_else(|| AppError::Provider("所有 B 站账号均解析失败".into()))
                    .into());
            }
        };
        match output {
            BiliResolveOutput::Dash(dash) => {
                let video_proxy = register_dash_track_proxy(
                    &state,
                    &req.target,
                    dash.active_quality,
                    &dash.active_cdn,
                    "video",
                    &dash.video.url,
                    &dash.video.fallback_urls,
                    &dash.headers,
                )
                .await;

                let audio_proxy = if let Some(ref audio) = dash.audio {
                    Some(
                        register_dash_track_proxy(
                            &state,
                            &req.target,
                            dash.active_quality,
                            &dash.active_cdn,
                            "audio",
                            &audio.url,
                            &audio.fallback_urls,
                            &dash.headers,
                        )
                        .await,
                    )
                } else {
                    None
                };

                let dash_tracks = if let (Some(v_init), Some(v_idx)) = (
                    dash.video
                        .init_range
                        .as_deref()
                        .filter(|s| !s.trim().is_empty()),
                    dash.video
                        .index_range
                        .as_deref()
                        .filter(|s| !s.trim().is_empty()),
                ) {
                    let audio_result = match (dash.audio.as_ref(), audio_proxy.as_deref()) {
                        (Some(a), Some(a_url)) => {
                            if let (Some(a_init), Some(a_idx)) = (
                                a.init_range.as_deref().filter(|s| !s.trim().is_empty()),
                                a.index_range.as_deref().filter(|s| !s.trim().is_empty()),
                            ) {
                                Some(Some(DashTrackInfo {
                                    url: a_url.to_string(),
                                    mime_type: a.mime_type.clone(),
                                    codecs: a.codecs.clone(),
                                    init_range: a_init.trim().to_string(),
                                    index_range: a_idx.trim().to_string(),
                                    width: None,
                                    height: None,
                                }))
                            } else {
                                None
                            }
                        }
                        (None, _) => Some(None),
                        (Some(_), None) => None,
                    };
                    audio_result.map(|audio| DashTracksMeta {
                        video: DashTrackInfo {
                            url: video_proxy.clone(),
                            mime_type: dash.video.mime_type.clone(),
                            codecs: dash.video.codecs.clone(),
                            init_range: v_init.trim().to_string(),
                            index_range: v_idx.trim().to_string(),
                            width: dash.video.width,
                            height: dash.video.height,
                        },
                        audio,
                        duration_secs: dash.duration_secs,
                    })
                } else {
                    None
                };

                let mpd_xml = build_dash_mpd(&dash, &video_proxy, audio_proxy.as_deref());
                let mpd_tok = deterministic_media_token(
                    &req.target,
                    dash.active_quality,
                    &dash.active_cdn,
                    "mpd",
                );
                state.mpd_cache.insert(mpd_tok.clone(), mpd_xml).await;

                let label = dash
                    .qualities
                    .iter()
                    .find(|q| q.id == dash.active_quality)
                    .map(|q| q.label.clone())
                    .unwrap_or_else(|| format!("qn={}", dash.active_quality));

                return Ok(Json(ResolveMediaResponse {
                    resolved: ResolvedMedia {
                        url: Some(format!("/api/media/mpd/{mpd_tok}")),
                        local_path: None,
                        headers: BTreeMap::new(),
                        sniff: SniffResult {
                            format: ContainerFormat::Dash,
                            needs_remux: false,
                            video_codec: Some(dash.video.codecs),
                            audio_codec: dash.audio.map(|a| a.codecs),
                            mime_type: ContainerFormat::Dash.default_mime_type().to_string(),
                            reason: Some(format!("B站 DASH · {label}")),
                        },
                        subtitles: Vec::new(),
                        engine_hint: PlaybackEngineHint::DashJs,
                        use_proxy: true,
                        title: dash.title,
                        duration_secs: Some(dash.duration_secs),
                        qualities: dash.qualities,
                        active_quality: Some(dash.active_quality),
                        cdns: dash.cdns,
                        active_cdn: Some(dash.active_cdn),
                        dash_tracks,
                    },
                    media: None,
                }));
            }
            BiliResolveOutput::Direct(media) => {
                let key = resolve_cache_key(&used_cfg, &req.target, req.quality, req.cdn.as_deref());
                state.resolve_cache.insert(key, media.clone()).await;
                media
            }
        }
    } else {
        let key = resolve_cache_key(&cfg, &req.target, req.quality, req.cdn.as_deref());
        if let Some(cached) = state.resolve_cache.get(&key).await {
            cached
        } else {
            let fresh = state.providers.resolve(&cfg, &req.target).await?;
            state.resolve_cache.insert(key, fresh.clone()).await;
            fresh
        }
    };

    let qs = encode_media_qs(
        req.provider_id,
        Some(cfg.kind),
        &req.target,
        req.quality,
        req.cdn.as_deref(),
    );
    if resolved.sniff.needs_remux {
        resolved.url = Some(format!("/api/media/remux?{qs}"));
        resolved.engine_hint = PlaybackEngineHint::Native;
    } else if cfg.kind == ProviderKind::Alist
        && resolved.headers.is_empty()
        && let Some(ref edge) = state.edge_proxy
        && let Some(ref raw_url) = resolved.url
        && is_quark_edge_url(raw_url)
    {
        resolved.cdns = vec![
            MediaCdnOption {
                id: "proxy".to_string(),
                label: "服务端代理".to_string(),
            },
            MediaCdnOption {
                id: "edge".to_string(),
                label: "ESA 边缘代理".to_string(),
            },
        ];
        if req.cdn.as_deref() == Some("edge") {
            resolved.url = Some(edge.sign_url(raw_url, None));
            resolved.use_proxy = false;
            resolved.active_cdn = Some("edge".to_string());
        } else {
            resolved.url = Some(format!("/api/media/stream?{qs}"));
            resolved.use_proxy = true;
            resolved.active_cdn = Some("proxy".to_string());
        }
    } else if resolved.local_path.is_some() || resolved.use_proxy || !resolved.headers.is_empty() {
        resolved.url = Some(format!("/api/media/stream?{qs}"));
    }

    if cfg.kind == ProviderKind::Local
        && let Ok(root) = std::fs::canonicalize(&cfg.endpoint)
    {
        for sub in &mut resolved.subtitles {
            if let Ok(rel) = PathBuf::from(&sub.url).strip_prefix(&root) {
                let rel_str = rel.to_string_lossy().replace('\\', "/");
                let sub_qs =
                    encode_media_qs(Some(cfg.id), Some(ProviderKind::Local), &rel_str, None, None);
                sub.url = format!("/api/media/subtitle?{sub_qs}");
            }
        }
    }

    Ok(Json(ResolveMediaResponse {
        resolved,
        media: None,
    }))
}

pub async fn mpd_media(
    State(state): State<AppState>,
    AxumPath(token): AxumPath<String>,
) -> Result<Response, ApiError> {
    let xml = state
        .mpd_cache
        .get(&token)
        .await
        .ok_or_else(|| AppError::NotFound("MPD 清单已过期或不存在，请重新解析影片".into()))?;
    let mut resp = Response::new(Body::from(xml));
    *resp.status_mut() = StatusCode::OK;
    resp.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/dash+xml; charset=utf-8"),
    );
    resp.headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(resp)
}

pub async fn segment_media(
    State(state): State<AppState>,
    AxumPath(token): AxumPath<String>,
    req_headers: HeaderMap,
) -> Result<Response, ApiError> {
    let target = state
        .segment_cache
        .get(&token)
        .await
        .ok_or_else(|| AppError::NotFound("分片令牌已过期或不存在，请重新解析影片".into()))?;
    let fwd_headers = to_header_map(&target.headers);
    let mut resp = proxy_http_stream_with_fallback(
        &state.http_client,
        &target.urls,
        &fwd_headers,
        &req_headers,
    )
    .await;
    if matches!(resp.status(), StatusCode::OK | StatusCode::PARTIAL_CONTENT) {
        resp.headers_mut()
            .insert(CACHE_CONTROL, HeaderValue::from_static("public, max-age=1800"));
    }
    Ok(resp)
}

pub async fn stream_media(
    State(state): State<AppState>,
    Query(q): Query<MediaTargetQuery>,
    req_headers: HeaderMap,
) -> Result<Response, ApiError> {
    let cfg = state
        .resolve_provider_config(q.provider_id, q.provider_kind, &q.target)
        .await?;
    let key = resolve_cache_key(&cfg, &q.target, q.qn, q.cdn.as_deref());
    let (resolved, from_cache) = if let Some(cached) = state.resolve_cache.get(&key).await {
        (cached, true)
    } else {
        let fresh = if cfg.kind == ProviderKind::Bilibili {
            match state
                .providers
                .bilibili_resolve_with_options(&cfg, &q.target, q.qn, q.cdn.as_deref())
                .await?
            {
                BiliResolveOutput::Direct(m) => m,
                BiliResolveOutput::Dash(dash) => {
                    let fwd_headers = to_header_map(&dash.headers);
                    return Ok(proxy_http_stream(
                        &state.http_client,
                        &dash.video.url,
                        &fwd_headers,
                        &req_headers,
                    )
                    .await);
                }
            }
        } else {
            state.providers.resolve(&cfg, &q.target).await?
        };
        state.resolve_cache.insert(key.clone(), fresh.clone()).await;
        (fresh, false)
    };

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
    let content_type_override = effective_content_type(&resolved.sniff.mime_type);
    let resp = proxy_http_stream_with_type(
        &state.http_client,
        &upstream_url,
        &fwd_headers,
        &req_headers,
        content_type_override,
    )
    .await;

    if matches!(
        resp.status(),
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::GONE
    ) && (from_cache || cfg.kind == ProviderKind::Alist)
        && cfg.kind != ProviderKind::Bilibili
    {
        state.resolve_cache.invalidate(&key).await;
        if cfg.kind == ProviderKind::Alist {
            state
                .providers
                .alist_invalidate_link(cfg.id, &q.target)
                .await;
        }
        if let Ok(fresh) = state.providers.resolve(&cfg, &q.target).await
            && let Some(fresh_url) = fresh.url.clone()
        {
            state.resolve_cache.insert(key, fresh.clone()).await;
            let fresh_headers = to_header_map(&fresh.headers);
            let fresh_ct = effective_content_type(&fresh.sniff.mime_type);
            return Ok(proxy_http_stream_with_type(
                &state.http_client,
                &fresh_url,
                &fresh_headers,
                &req_headers,
                fresh_ct,
            )
            .await);
        }
    }

    Ok(resp)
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

fn is_quark_edge_url(raw: &str) -> bool {
    url::Url::parse(raw)
        .ok()
        .is_some_and(|u| {
            matches!(u.scheme(), "https" | "http")
                && u.host_str().is_some_and(|h| {
                    let host = h.to_ascii_lowercase();
                    host == "quark.cn" || host.ends_with(".quark.cn")
                })
        })
}

fn encode_media_qs(
    provider_id: Option<Uuid>,
    provider_kind: Option<ProviderKind>,
    target: &str,
    qn: Option<u32>,
    cdn: Option<&str>,
) -> String {
    let mut ser = url::form_urlencoded::Serializer::new(String::new());
    if let Some(pid) = provider_id {
        ser.append_pair("provider_id", &pid.to_string());
    }
    if let Some(kind) = provider_kind {
        ser.append_pair("provider_kind", kind.as_str());
    }
    ser.append_pair("target", target);
    if let Some(q) = qn {
        ser.append_pair("qn", &q.to_string());
    }
    if let Some(c) = cdn
        && !c.is_empty()
    {
        ser.append_pair("cdn", c);
    }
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
