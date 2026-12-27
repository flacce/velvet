//! REST handlers for Bilibili recommended feed, watch history, and BSB SponsorBlock segments.

use axum::Json;
use axum::extract::{Path, Query, State};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use velvet_common::{AppError, ProviderKind};
use velvet_providers::{BiliFeedItem, BiliHistoryPage, BiliSponsorSegment};

use crate::auth_mw::AuthUser;
use crate::state::{ApiResult, AppState};

#[derive(Debug, Deserialize)]
pub struct RcmdQuery {
    #[serde(default = "default_fresh_idx")]
    pub fresh_idx: u32,
    #[serde(default = "default_ps")]
    pub ps: u32,
}

#[derive(Debug, Deserialize)]
pub struct HistoryQuery {
    #[serde(default)]
    pub max: i64,
    #[serde(default)]
    pub view_at: i64,
    #[serde(default = "default_ps")]
    pub ps: u32,
}

#[derive(Debug, Deserialize)]
pub struct SponsorQuery {
    pub target: String,
}

#[derive(Debug, Serialize)]
pub struct RcmdResponse {
    pub items: Vec<BiliFeedItem>,
}

#[derive(Debug, Serialize)]
pub struct SponsorResponse {
    pub segments: Vec<BiliSponsorSegment>,
}

const fn default_fresh_idx() -> u32 {
    1
}

const fn default_ps() -> u32 {
    20
}

pub async fn bilibili_rcmd(
    State(state): State<AppState>,
    _auth: AuthUser,
    Path(id): Path<Uuid>,
    Query(q): Query<RcmdQuery>,
) -> ApiResult<Json<RcmdResponse>> {
    let provider = state
        .storage
        .get_provider(id)
        .await?
        .ok_or_else(|| AppError::NotFound(format!("片源 `{id}` 不存在")))?;
    if provider.kind != ProviderKind::Bilibili {
        return Err(AppError::BadRequest("该片源不是 Bilibili 类型".to_string()).into());
    }
    let items = state
        .providers
        .bilibili_fetch_rcmd(&provider, q.fresh_idx, q.ps)
        .await?;
    Ok(Json(RcmdResponse { items }))
}

pub async fn bilibili_history(
    State(state): State<AppState>,
    _auth: AuthUser,
    Path(id): Path<Uuid>,
    Query(q): Query<HistoryQuery>,
) -> ApiResult<Json<BiliHistoryPage>> {
    let provider = state
        .storage
        .get_provider(id)
        .await?
        .ok_or_else(|| AppError::NotFound(format!("片源 `{id}` 不存在")))?;
    if provider.kind != ProviderKind::Bilibili {
        return Err(AppError::BadRequest("该片源不是 Bilibili 类型".to_string()).into());
    }
    let page = state
        .providers
        .bilibili_fetch_history(&provider, q.max, q.view_at, q.ps)
        .await?;
    Ok(Json(page))
}

pub async fn bilibili_sponsor_segments(
    State(state): State<AppState>,
    _auth: AuthUser,
    Query(q): Query<SponsorQuery>,
) -> ApiResult<Json<SponsorResponse>> {
    let segments = state
        .providers
        .bilibili_fetch_sponsor_segments(&q.target)
        .await;
    Ok(Json(SponsorResponse { segments }))
}
