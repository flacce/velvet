//! Shared application state, error-to-HTTP response mapping, and room lookup helpers.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use axum::Json;
use axum::response::{IntoResponse, Response};
use http::StatusCode;
use moka::future::Cache;
use velvet_common::{
    AppError, AppResult, CreateProviderRequest, ProviderConfig, ProviderKind, ResolvedMedia, Room,
};
use velvet_providers::ProviderRegistry;
use velvet_realtime::RoomHub;
use velvet_storage::{JwtService, Storage};
use uuid::Uuid;

/// Cached upstream segment target for proxied DASH streams.
#[derive(Debug, Clone)]
pub struct CachedSegmentTarget {
    pub url: String,
    pub headers: BTreeMap<String, String>,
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
    pub resolve_cache: Cache<String, ResolvedMedia>,
    pub segment_cache: Cache<String, CachedSegmentTarget>,
    pub mpd_cache: Cache<String, String>,
}

impl AppState {
    pub fn new(
        storage: Storage,
        jwt: JwtService,
        allow_registration: bool,
    ) -> Self {
        let http_client = reqwest::Client::builder()
            .user_agent(concat!("velvet/", env!("CARGO_PKG_VERSION")))
            .redirect(reqwest::redirect::Policy::limited(5))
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

        Self {
            storage,
            jwt,
            hub: Arc::new(RoomHub::new()),
            providers: Arc::new(ProviderRegistry::new()),
            http_client,
            started_at: Instant::now(),
            allow_registration: Arc::new(AtomicBool::new(allow_registration)),
            resolve_cache,
            segment_cache,
            mpd_cache,
        }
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
            let cfg = self
                .storage
                .get_provider(pid)
                .await?
                .ok_or_else(|| AppError::NotFound(format!("片源 `{pid}` 不存在")))?;
            if !cfg.enabled {
                return Err(AppError::Forbidden(format!(
                    "片源「{}」已禁用",
                    cfg.name
                )));
            }
            return Ok(cfg);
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
