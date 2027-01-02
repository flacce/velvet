//! Shared application state, error-to-HTTP response mapping, and room lookup helpers.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Json;
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::Utc;
use http::StatusCode;
use moka::future::Cache;
use sha2::{Digest, Sha256};
use velvet_common::{
    AppError, AppResult, CreateProviderRequest, OnlineSessionInfo, ProviderConfig, ProviderKind,
    ResolvedMedia, Room,
};
use velvet_providers::ProviderRegistry;
use velvet_realtime::RoomHub;
use velvet_storage::{JwtService, Storage};
use uuid::Uuid;

/// Lightweight in-memory per-IP sliding-window rate limiter.
pub struct RateLimiter {
    max_requests: usize,
    window: Duration,
    buckets: Mutex<HashMap<String, VecDeque<Instant>>>,
}

impl RateLimiter {
    pub fn new(max_requests: usize, window: Duration) -> Self {
        Self {
            max_requests,
            window,
            buckets: Mutex::new(HashMap::new()),
        }
    }

    /// Returns `true` if the request is allowed, or `false` when the window limit is exceeded.
    pub fn check(&self, key: &str) -> bool {
        let now = Instant::now();
        let mut buckets = self.buckets.lock().unwrap_or_else(|e| e.into_inner());
        let entry = buckets.entry(key.to_string()).or_default();
        while let Some(&front) = entry.front() {
            if now.duration_since(front) >= self.window {
                entry.pop_front();
            } else {
                break;
            }
        }
        let allowed = if entry.len() >= self.max_requests {
            false
        } else {
            entry.push_back(now);
            true
        };
        if buckets.len() > 1024 {
            let window = self.window;
            buckets.retain(|_, q| {
                while let Some(&front) = q.front() {
                    if now.duration_since(front) >= window {
                        q.pop_front();
                    } else {
                        break;
                    }
                }
                !q.is_empty()
            });
        }
        allowed
    }
}

/// Cached upstream segment target for proxied DASH streams.
#[derive(Debug, Clone)]
pub struct CachedSegmentTarget {
    pub urls: Vec<String>,
    pub headers: BTreeMap<String, String>,
}

/// Optional edge media proxy configuration (e.g. Alibaba Cloud ESA Edge Routine).
///
/// Enabled when both `VELVET_EDGE_PROXY_URL` and `VELVET_EDGE_PROXY_SECRET` are set.
#[derive(Debug, Clone)]
pub struct EdgeProxyConfig {
    pub base_url: String,
    pub secret: String,
    pub ttl_secs: u64,
}

impl EdgeProxyConfig {
    pub fn from_env() -> Option<Self> {
        let base_url = std::env::var("VELVET_EDGE_PROXY_URL")
            .ok()
            .map(|s| s.trim().trim_end_matches('/').trim_end_matches('?').to_string())
            .filter(|s| !s.is_empty())?;
        let secret = std::env::var("VELVET_EDGE_PROXY_SECRET")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())?;
        let ttl_secs = std::env::var("VELVET_EDGE_PROXY_TTL_SECS")
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .filter(|&v| v > 0)
            .unwrap_or(3 * 60 * 60);
        Some(Self {
            base_url,
            secret,
            ttl_secs,
        })
    }

    pub fn sign_url(&self, primary_url: &str, fallback_url: Option<&str>) -> String {
        let u_b64 = URL_SAFE_NO_PAD.encode(primary_url.as_bytes());
        let f_b64 = fallback_url
            .map(|f| URL_SAFE_NO_PAD.encode(f.as_bytes()))
            .unwrap_or_default();
        let exp = Utc::now().timestamp().saturating_add(self.ttl_secs as i64);
        let msg = format!("{u_b64}|{f_b64}|{exp}");
        let sig = hmac_sha256_hex(self.secret.as_bytes(), msg.as_bytes());
        let sep = if self.base_url.contains('?') { '&' } else { '?' };
        if f_b64.is_empty() {
            format!("{}{sep}u={u_b64}&exp={exp}&sig={sig}", self.base_url)
        } else {
            format!(
                "{}{sep}u={u_b64}&f={f_b64}&exp={exp}&sig={sig}",
                self.base_url
            )
        }
    }
}

/// Computes lowercase hex RFC 2104 HMAC-SHA256 without adding an extra crate dependency.
fn hmac_sha256_hex(key: &[u8], message: &[u8]) -> String {
    const BLOCK_SIZE: usize = 64;
    let mut key_block = [0u8; BLOCK_SIZE];
    if key.len() > BLOCK_SIZE {
        let hashed = Sha256::digest(key);
        key_block[..hashed.len()].copy_from_slice(&hashed);
    } else {
        key_block[..key.len()].copy_from_slice(key);
    }

    let mut ipad = [0x36u8; BLOCK_SIZE];
    let mut opad = [0x5cu8; BLOCK_SIZE];
    for i in 0..BLOCK_SIZE {
        ipad[i] ^= key_block[i];
        opad[i] ^= key_block[i];
    }

    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(message);
    let inner_digest = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_digest);
    let digest = outer.finalize();

    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

#[derive(Clone)]
pub struct AppState {
    pub storage: Storage,
    pub jwt: JwtService,
    pub hub: Arc<RoomHub>,
    pub providers: Arc<ProviderRegistry>,
    pub http_client: reqwest::Client,
    pub started_at: Instant,
    pub allow_registration: Arc<AtomicBool>,
    pub auth_rate_limiter: Arc<RateLimiter>,
    pub edge_proxy: Option<EdgeProxyConfig>,
    pub resolve_cache: Cache<String, ResolvedMedia>,
    pub segment_cache: Cache<String, CachedSegmentTarget>,
    pub mpd_cache: Cache<String, String>,
    pub online_sessions: Arc<Mutex<HashMap<Uuid, OnlineSessionInfo>>>,
}

impl AppState {
    pub fn new(
        storage: Storage,
        jwt: JwtService,
        allow_registration: bool,
    ) -> Self {
        let http_client = reqwest::Client::builder()
            .user_agent(velvet_common::DEFAULT_BROWSER_USER_AGENT)
            .redirect(reqwest::redirect::Policy::limited(5))
            .connect_timeout(Duration::from_secs(8))
            .pool_idle_timeout(Duration::from_secs(30))
            .tcp_keepalive(Duration::from_secs(30))
            .build()
            .unwrap_or_default();

        let resolve_cache = Cache::builder()
            .max_capacity(256)
            .time_to_live(Duration::from_secs(5 * 60))
            .build();
        let segment_cache = Cache::builder()
            .max_capacity(512)
            .time_to_live(Duration::from_secs(15 * 60))
            .build();
        let mpd_cache = Cache::builder()
            .max_capacity(256)
            .time_to_live(Duration::from_secs(15 * 60))
            .build();

        let edge_proxy = EdgeProxyConfig::from_env();
        if let Some(ref cfg) = edge_proxy {
            tracing::info!(
                base_url = %cfg.base_url,
                ttl_secs = cfg.ttl_secs,
                "edge media proxy signing enabled"
            );
        }

        Self {
            storage,
            jwt,
            hub: Arc::new(RoomHub::new()),
            providers: Arc::new(ProviderRegistry::with_shared_client(http_client.clone())),
            http_client,
            started_at: Instant::now(),
            allow_registration: Arc::new(AtomicBool::new(allow_registration)),
            auth_rate_limiter: Arc::new(RateLimiter::new(20, Duration::from_secs(60))),
            edge_proxy,
            resolve_cache,
            segment_cache,
            mpd_cache,
            online_sessions: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn register_online_session(&self, info: OnlineSessionInfo) {
        if let Ok(mut map) = self.online_sessions.lock() {
            map.insert(info.session_id, info);
        }
    }

    pub fn unregister_online_session(&self, session_id: Uuid) {
        if let Ok(mut map) = self.online_sessions.lock() {
            map.remove(&session_id);
        }
    }

    pub fn list_online_sessions(&self) -> Vec<OnlineSessionInfo> {
        let mut list: Vec<OnlineSessionInfo> = self
            .online_sessions
            .lock()
            .map(|map| map.values().cloned().collect())
            .unwrap_or_default();
        list.sort_by_key(|s| std::cmp::Reverse(s.connected_at));
        list
    }

    pub fn registration_allowed(&self) -> bool {
        self.allow_registration.load(Ordering::Relaxed)
    }

    pub fn set_registration_allowed(&self, allowed: bool) {
        self.allow_registration.store(allowed, Ordering::Relaxed);
    }

    /// Resolves a room by UUID or case-insensitive slug.
    pub async fn resolve_room(&self, id_or_slug: &str) -> AppResult<Room> {
        let trimmed = id_or_slug.trim();
        let found = if let Ok(uuid) = Uuid::parse_str(trimmed) {
            self.storage.get_room(uuid).await?
        } else {
            self.storage.get_room_by_slug(trimmed).await?
        };
        found.ok_or_else(|| AppError::NotFound(format!("放映厅 `{trimmed}` 不存在")))
    }

    /// Resolves a [`ProviderConfig`] from `provider_id` or synthesizes an ad-hoc config
    /// when `provider_kind` is supplied without a stored provider ID.
    pub async fn resolve_provider_config(
        &self,
        provider_id: Option<Uuid>,
        provider_kind: Option<ProviderKind>,
        target: &str,
    ) -> AppResult<ProviderConfig> {
        if let Some(pid) = provider_id {
            if let Some(cfg) = self.storage.get_provider(pid).await? {
                if cfg.enabled {
                    return Ok(cfg);
                }
                // If a disabled Bilibili account ID is cached in a client's localStorage,
                // fall back gracefully to another enabled Bilibili account instead of failing.
                if cfg.kind == ProviderKind::Bilibili
                    && let Ok(all) = self.storage.list_providers().await
                    && let Some(alt) = all.into_iter().find(|p| p.enabled && p.kind == ProviderKind::Bilibili)
                {
                    tracing::info!(
                        disabled_id = %cfg.id,
                        fallback_id = %alt.id,
                        "falling back from disabled bilibili provider to enabled account"
                    );
                    return Ok(alt);
                }
                return Err(AppError::Forbidden(format!(
                    "片源「{}」已禁用",
                    cfg.name
                )));
            }
            if provider_kind == Some(ProviderKind::Bilibili)
                && let Ok(all) = self.storage.list_providers().await
                && let Some(alt) = all.into_iter().find(|p| p.enabled && p.kind == ProviderKind::Bilibili)
            {
                return Ok(alt);
            }
            return Err(AppError::NotFound(format!("片源 `{pid}` 不存在")));
        }

        let kind = provider_kind.ok_or_else(|| {
            AppError::BadRequest("必须指定片源 ID 或片源类型".to_string())
        })?;
        let now = chrono::Utc::now();
        Ok(ProviderConfig {
            id: Uuid::nil(),
            name: format!("adhoc-{}", kind.as_str()),
            kind,
            endpoint: match kind {
                ProviderKind::Local => ".".to_string(),
                _ => target.to_string(),
            },
            options: BTreeMap::new(),
            enabled: true,
            created_at: now,
            updated_at: now,
        })
    }
}

/// Ensures a default `Local` provider exists when `--media-dir` is configured.
pub async fn ensure_default_media_provider(
    storage: &Storage,
    media_dir: &std::path::Path,
) -> AppResult<Option<ProviderConfig>> {
    let existing = storage.list_providers().await?;
    if existing.iter().any(|p| p.kind == ProviderKind::Local) {
        return Ok(None);
    }
    let endpoint = std::fs::canonicalize(media_dir)
        .unwrap_or_else(|_| media_dir.to_path_buf())
        .to_string_lossy()
        .into_owned();
    let cfg = storage
        .create_provider(&CreateProviderRequest {
            name: "本地片库".to_string(),
            kind: ProviderKind::Local,
            endpoint,
            options: BTreeMap::new(),
            enabled: true,
        })
        .await?;
    Ok(Some(cfg))
}

/// Axum-compatible wrapper around [`AppError`].
pub struct ApiError(pub AppError);

impl From<AppError> for ApiError {
    fn from(err: AppError) -> Self {
        Self(err)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = StatusCode::from_u16(self.0.status_code())
            .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        let body = Json(self.0.to_response());
        (status, body).into_response()
    }
}

pub type ApiResult<T> = Result<T, ApiError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hmac_sha256_matches_rfc4231_case2() {
        let got = hmac_sha256_hex(b"Jefe", b"what do ya want for nothing?");
        assert_eq!(
            got,
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    #[test]
    fn edge_proxy_sign_url_contains_valid_params_and_hmac() {
        let cfg = EdgeProxyConfig {
            base_url: "https://t1.bbbb.host/edge/media".to_string(),
            secret: "test-secret".to_string(),
            ttl_secs: 3600,
        };
        let signed = cfg.sign_url(
            "https://upos-sz-mirrorali.bilivideo.com/v.m4s",
            Some("https://upos-sz-mirrorcos.bilivideo.com/v.m4s"),
        );
        let parsed = url::Url::parse(&signed).expect("valid signed URL");
        assert_eq!(parsed.host_str(), Some("t1.bbbb.host"));
        assert_eq!(parsed.path(), "/edge/media");
        let params: HashMap<_, _> = parsed.query_pairs().collect();
        let u = params.get("u").expect("u param");
        let f = params.get("f").expect("f param");
        let exp = params.get("exp").expect("exp param");
        let sig = params.get("sig").expect("sig param");
        let expected = hmac_sha256_hex(
            cfg.secret.as_bytes(),
            format!("{u}|{f}|{exp}").as_bytes(),
        );
        assert_eq!(sig.as_ref(), expected);
    }
}
