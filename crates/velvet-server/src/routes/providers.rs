//! Media provider CRUD and authentication REST handlers.

use axum::Json;
use axum::extract::{Path, Query, State};
use http::StatusCode;
use serde::Deserialize;
use velvet_common::{
    AppError, CreateProviderRequest, ProviderConfig, ProviderListResponse, UpdateProviderRequest,
};
use velvet_providers::{AlistLoginResult, BiliAccountInfo, BiliQrCode, BiliQrPollResult};
use uuid::Uuid;

use crate::auth_mw::AuthUser;
use crate::state::{ApiResult, AppState};

#[derive(Debug, Deserialize)]
pub struct AlistLoginRequest {
    pub provider_id: Option<Uuid>,
    pub endpoint: String,
    pub username: Option<String>,
    pub password: Option<String>,
    pub otp_code: Option<String>,
    pub token: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct BiliQrPollQuery {
    pub qrcode_key: String,
    pub provider_id: Option<Uuid>,
}

#[derive(Debug, Deserialize)]
pub struct BiliStatusRequest {
    pub provider_id: Option<Uuid>,
    pub cookie: Option<String>,
    pub save: Option<bool>,
}

async fn merge_provider_options(
    state: &AppState,
    id: Uuid,
    updates: Vec<(&'static str, String)>,
) -> ApiResult<()> {
    let provider = state
        .storage
        .get_provider(id)
        .await?
        .ok_or_else(|| AppError::NotFound(format!("片源 `{id}` 不存在")))?;
    let mut options = provider.options;
    for (k, v) in updates {
        options.insert(k.to_string(), v);
    }
    state
        .storage
        .update_provider(
            id,
            &UpdateProviderRequest {
                name: None,
                endpoint: None,
                options: Some(options),
                enabled: None,
            },
        )
        .await?;
    Ok(())
}

pub async fn list_providers(
    State(state): State<AppState>,
    _auth: AuthUser,
) -> ApiResult<Json<ProviderListResponse>> {
    let providers = state.storage.list_providers().await?;
    Ok(Json(ProviderListResponse { providers }))
}

pub async fn create_provider(
    State(state): State<AppState>,
    _auth: AuthUser,
    Json(req): Json<CreateProviderRequest>,
) -> ApiResult<(StatusCode, Json<ProviderConfig>)> {
    let created = state.storage.create_provider(&req).await?;
    Ok((StatusCode::CREATED, Json(created)))
}

pub async fn get_provider(
    State(state): State<AppState>,
    _auth: AuthUser,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<ProviderConfig>> {
    let provider = state
        .storage
        .get_provider(id)
        .await?
        .ok_or_else(|| AppError::NotFound(format!("片源 `{id}` 不存在")))?;
    Ok(Json(provider))
}

pub async fn update_provider(
    State(state): State<AppState>,
    _auth: AuthUser,
    Path(id): Path<Uuid>,
    Json(req): Json<UpdateProviderRequest>,
) -> ApiResult<Json<ProviderConfig>> {
    let updated = state.storage.update_provider(id, &req).await?;
    state.providers.alist_invalidate_token(id).await;
    Ok(Json(updated))
}

pub async fn delete_provider(
    State(state): State<AppState>,
    _auth: AuthUser,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    if !state.storage.delete_provider(id).await? {
        return Err(AppError::NotFound(format!("片源 `{id}` 不存在")).into());
    }
    state.providers.alist_invalidate_token(id).await;
    if let Ok(Some(cur)) = state.storage.get_meta("bili_default_play_provider_id").await
        && cur.trim() == id.to_string()
    {
        let _ = state
            .storage
            .set_meta("bili_default_play_provider_id", "")
            .await;
        state.resolve_cache.invalidate_all();
    }
    Ok(StatusCode::NO_CONTENT)
}

pub async fn alist_login(
    State(state): State<AppState>,
    _auth: AuthUser,
    Json(req): Json<AlistLoginRequest>,
) -> ApiResult<Json<AlistLoginResult>> {
    let result = state
        .providers
        .alist_test_login(
            &req.endpoint,
            req.username.as_deref(),
            req.password.as_deref(),
            req.otp_code.as_deref(),
            req.token.as_deref(),
        )
        .await?;

    if let Some(id) = req.provider_id {
        let mut updates = vec![("token", result.token.clone())];
        if !result.username.is_empty() {
            updates.push(("username", result.username.clone()));
        }
        merge_provider_options(&state, id, updates).await?;
        state.providers.alist_invalidate_token(id).await;
    }

    Ok(Json(result))
}

pub async fn bilibili_qrcode_generate(
    State(state): State<AppState>,
    _auth: AuthUser,
) -> ApiResult<Json<BiliQrCode>> {
    let qr = state.providers.bilibili_generate_qrcode().await?;
    Ok(Json(qr))
}

pub async fn bilibili_qrcode_poll(
    State(state): State<AppState>,
    _auth: AuthUser,
    Query(query): Query<BiliQrPollQuery>,
) -> ApiResult<Json<BiliQrPollResult>> {
    let result = state
        .providers
        .bilibili_poll_qrcode(&query.qrcode_key)
        .await?;

    if result.status == "confirmed"
        && let Some(id) = query.provider_id
        && let Some(cookie) = result.cookie.as_deref().filter(|c| !c.is_empty())
    {
        merge_provider_options(&state, id, vec![("cookie", cookie.to_string())]).await?;
    }

    Ok(Json(result))
}

pub async fn bilibili_status(
    State(state): State<AppState>,
    _auth: AuthUser,
    Json(req): Json<BiliStatusRequest>,
) -> ApiResult<Json<BiliAccountInfo>> {
    let provided = req
        .cookie
        .as_deref()
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .map(str::to_string);

    let cookie = match provided {
        Some(c) => c,
        None => {
            if let Some(id) = req.provider_id {
                let provider = state
                    .storage
                    .get_provider(id)
                    .await?
                    .ok_or_else(|| AppError::NotFound(format!("片源 `{id}` 不存在")))?;
                provider
                    .options
                    .get("cookie")
                    .map(|c| c.trim().to_string())
                    .unwrap_or_default()
            } else {
                String::new()
            }
        }
    };

    let info = state.providers.bilibili_fetch_account_info(&cookie).await?;

    if req.save == Some(true)
        && let Some(id) = req.provider_id
        && !cookie.is_empty()
        && info.logged_in
    {
        merge_provider_options(&state, id, vec![("cookie", cookie)]).await?;
    }

    Ok(Json(info))
}
