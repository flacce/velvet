//! Health, server info, authentication, and admin user management REST handlers.

use std::net::{IpAddr, SocketAddr};
use std::sync::OnceLock;

use axum::Json;
use axum::extract::{ConnectInfo, FromRequestParts, Path, State};
use http::StatusCode;
use http::request::Parts;
use velvet_common::{
    APP_NAME, APP_VERSION, AdminCreateUserRequest, AdminSettingsRequest, AdminSettingsResponse,
    AdminUpdateUserRequest, AppError, AuthResponse, ChangePasswordRequest, HealthResponse,
    LoginRequest, MeResponse, OnlineUsersResponse, ProviderKind, PublicUser, RegisterRequest,
    ServerInfoResponse, UserListResponse, UserRole,
};
use velvet_storage::{hash_password, verify_password};
use uuid::Uuid;

use crate::auth_mw::AuthUser;
use crate::state::{ApiResult, AppState};

pub async fn health(State(state): State<AppState>) -> Json<HealthResponse> {
    Json(HealthResponse {
        status: "ok".to_string(),
        uptime_secs: state.started_at.elapsed().as_secs(),
    })
}

pub async fn info(State(state): State<AppState>) -> ApiResult<Json<ServerInfoResponse>> {
    let room_count = state.storage.count_rooms().await? as usize;
    let providers = state.storage.list_providers().await?;
    let mut providers_enabled: Vec<ProviderKind> = providers
        .into_iter()
        .filter(|p| p.enabled)
        .map(|p| p.kind)
        .collect();
    providers_enabled.sort_by_key(|k| k.as_str());
    providers_enabled.dedup();

    let default_bili_provider_id = state
        .storage
        .get_meta("bili_default_play_provider_id")
        .await?
        .and_then(|v| Uuid::parse_str(v.trim()).ok());

    Ok(Json(ServerInfoResponse {
        name: APP_NAME.to_string(),
        version: APP_VERSION.to_string(),
        allow_registration: state.registration_allowed(),
        room_count,
        online_users: state
            .hub
            .active_rooms()
            .iter()
            .map(|k| state.hub.member_count(k))
            .sum(),
        providers_enabled,
        default_bili_provider_id,
    }))
}

/// Best-effort client IP extractor supporting CDN/proxy headers and optional `ConnectInfo`.
pub struct ClientIp(pub String);

fn parse_valid_ip(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(ip) = trimmed.parse::<IpAddr>() {
        return Some(ip.to_string());
    }
    if let Ok(sock) = trimmed.parse::<SocketAddr>() {
        return Some(sock.ip().to_string());
    }
    None
}

fn header_client_ip(headers: &http::HeaderMap, name: &str) -> Option<String> {
    let raw = headers.get(name)?.to_str().ok()?;
    if name.eq_ignore_ascii_case("x-forwarded-for") {
        raw.split(',').find_map(parse_valid_ip)
    } else {
        parse_valid_ip(raw)
    }
}

fn configured_trusted_ip_headers() -> Option<&'static [String]> {
    static TRUSTED: OnceLock<Option<Vec<String>>> = OnceLock::new();
    TRUSTED
        .get_or_init(|| {
            let raw = std::env::var("VELVET_TRUSTED_IP_HEADER").ok()?;
            let list: Vec<String> = raw
                .split(',')
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .collect();
            if list.is_empty() { None } else { Some(list) }
        })
        .as_deref()
}

pub(crate) fn extract_client_ip_with_trusted(
    headers: &http::HeaderMap,
    connect_ip: Option<SocketAddr>,
    trusted_headers: Option<&[String]>,
) -> String {
    const DEFAULT_IP_HEADERS: &[&str] = &[
        "ali-cdn-real-ip",
        "eo-connecting-ip",
        "cf-connecting-ip",
        "true-client-ip",
        "x-forwarded-for",
        "x-real-ip",
    ];

    if let Some(list) = trusted_headers.filter(|l| !l.is_empty()) {
        for name in list {
            if let Some(ip) = header_client_ip(headers, name) {
                return ip;
            }
        }
    } else {
        for name in DEFAULT_IP_HEADERS {
            if let Some(ip) = header_client_ip(headers, name) {
                return ip;
            }
        }
    }

    connect_ip
        .map(|ci| ci.ip().to_string())
        .unwrap_or_else(|| "unknown".to_string())
}

#[cfg(test)]
pub(crate) fn extract_client_ip(headers: &http::HeaderMap, connect_ip: Option<SocketAddr>) -> String {
    extract_client_ip_with_trusted(headers, connect_ip, None)
}

impl<S: Send + Sync> FromRequestParts<S> for ClientIp {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        let connect_ip = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map(|ci| ci.0);
        Ok(Self(extract_client_ip_with_trusted(
            &parts.headers,
            connect_ip,
            configured_trusted_ip_headers(),
        )))
    }
}

pub async fn login(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    Json(req): Json<LoginRequest>,
) -> ApiResult<Json<AuthResponse>> {
    if !state.auth_rate_limiter.check(&client_ip) {
        return Err(AppError::RateLimited("请求过于频繁，请稍后再试".to_string()).into());
    }
    let user = state
        .storage
        .find_user_by_username(&req.username)
        .await?
        .ok_or_else(|| AppError::Unauthorized("用户名或密码错误".to_string()))?;

    if user.banned {
        return Err(AppError::Forbidden("账号已被封禁".to_string()).into());
    }

    if !verify_password(&req.password, &user.password_hash)? {
        return Err(AppError::Unauthorized("用户名或密码错误".to_string()).into());
    }

    let (token, expires_at) = state.jwt.sign(&user)?;
    Ok(Json(AuthResponse {
        token,
        expires_at,
        user: PublicUser::from(&user),
    }))
}

pub async fn register(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    Json(req): Json<RegisterRequest>,
) -> ApiResult<(StatusCode, Json<AuthResponse>)> {
    if !state.auth_rate_limiter.check(&client_ip) {
        return Err(AppError::RateLimited("请求过于频繁，请稍后再试".to_string()).into());
    }
    if !state.registration_allowed() {
        return Err(
            AppError::Forbidden("当前未开放公开注册，请联系管理员创建账号".to_string()).into(),
        );
    }
    let username = req.username.trim();
    if username.len() < 2 {
        return Err(AppError::Validation("用户名至少需要 2 个字符".to_string()).into());
    }
    if req.password.len() < 4 {
        return Err(AppError::Validation("密码至少需要 4 个字符".to_string()).into());
    }

    let password_hash = hash_password(&req.password)?;
    let user = state
        .storage
        .create_user(
            username,
            &password_hash,
            UserRole::User,
            req.nickname.as_deref().map(str::trim).filter(|s| !s.is_empty()),
            None,
        )
        .await?;

    let (token, expires_at) = state.jwt.sign(&user)?;
    Ok((
        StatusCode::CREATED,
        Json(AuthResponse {
            token,
            expires_at,
            user: PublicUser::from(&user),
        }),
    ))
}

pub async fn me(
    State(state): State<AppState>,
    AuthUser(claims): AuthUser,
) -> ApiResult<Json<MeResponse>> {
    let user = state
        .storage
        .find_user_by_id(claims.sub)
        .await?
        .ok_or_else(|| AppError::Unauthorized("用户不存在，请重新登录".to_string()))?;

    if user.banned {
        return Err(AppError::Forbidden("账号已被封禁".to_string()).into());
    }

    Ok(Json(MeResponse {
        user: PublicUser::from(&user),
    }))
}

pub async fn change_password(
    State(state): State<AppState>,
    AuthUser(claims): AuthUser,
    Json(req): Json<ChangePasswordRequest>,
) -> ApiResult<StatusCode> {
    let user = state
        .storage
        .find_user_by_id(claims.sub)
        .await?
        .ok_or_else(|| AppError::Unauthorized("用户不存在，请重新登录".to_string()))?;
    if user.banned {
        return Err(AppError::Forbidden("账号已被封禁".to_string()).into());
    }
    if !verify_password(&req.old_password, &user.password_hash)? {
        return Err(AppError::Unauthorized("原密码不正确".to_string()).into());
    }
    if req.new_password.len() < 4 {
        return Err(AppError::Validation("新密码至少需要 4 个字符".to_string()).into());
    }
    let new_hash = hash_password(&req.new_password)?;
    state
        .storage
        .update_user_password(user.id, &new_hash)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

fn ensure_admin(role: UserRole) -> ApiResult<()> {
    if role != UserRole::Admin {
        return Err(AppError::Forbidden("仅管理员可执行此操作".to_string()).into());
    }
    Ok(())
}

pub async fn admin_list_users(
    State(state): State<AppState>,
    AuthUser(claims): AuthUser,
) -> ApiResult<Json<UserListResponse>> {
    ensure_admin(claims.role)?;
    let users = state
        .storage
        .list_users()
        .await?
        .iter()
        .map(PublicUser::from)
        .collect();
    Ok(Json(UserListResponse { users }))
}

pub async fn admin_list_online(
    State(state): State<AppState>,
    AuthUser(claims): AuthUser,
) -> ApiResult<Json<OnlineUsersResponse>> {
    ensure_admin(claims.role)?;
    Ok(Json(OnlineUsersResponse {
        sessions: state.list_online_sessions(),
    }))
}

pub async fn admin_create_user(
    State(state): State<AppState>,
    AuthUser(claims): AuthUser,
    Json(req): Json<AdminCreateUserRequest>,
) -> ApiResult<(StatusCode, Json<PublicUser>)> {
    ensure_admin(claims.role)?;
    let username = req.username.trim();
    if username.len() < 2 {
        return Err(AppError::Validation("用户名至少需要 2 个字符".to_string()).into());
    }
    if req.password.len() < 4 {
        return Err(AppError::Validation("密码至少需要 4 个字符".to_string()).into());
    }
    let password_hash = hash_password(&req.password)?;
    let user = state
        .storage
        .create_user(
            username,
            &password_hash,
            req.role,
            req.nickname.as_deref().map(str::trim).filter(|s| !s.is_empty()),
            None,
        )
        .await?;
    Ok((StatusCode::CREATED, Json(PublicUser::from(&user))))
}

pub async fn admin_update_user(
    State(state): State<AppState>,
    AuthUser(claims): AuthUser,
    Path(id): Path<Uuid>,
    Json(req): Json<AdminUpdateUserRequest>,
) -> ApiResult<Json<PublicUser>> {
    ensure_admin(claims.role)?;
    let existing = state
        .storage
        .find_user_by_id(id)
        .await?
        .ok_or_else(|| AppError::NotFound("用户不存在".to_string()))?;

    let demoting = existing.role == UserRole::Admin
        && matches!(req.role, Some(UserRole::User));
    let banning = existing.role == UserRole::Admin && !existing.banned && req.banned == Some(true);
    if (demoting || banning) && state.storage.count_admins().await? <= 1 {
        return Err(AppError::Forbidden("至少需要保留一名可用管理员账号".to_string()).into());
    }

    let new_password_hash = match req.password.as_deref().filter(|p| !p.is_empty()) {
        Some(pw) => {
            if pw.len() < 4 {
                return Err(AppError::Validation("密码至少需要 4 个字符".to_string()).into());
            }
            Some(hash_password(pw)?)
        }
        None => None,
    };

    let updated = state
        .storage
        .update_user(
            id,
            req.nickname.as_deref(),
            req.role,
            req.banned,
            new_password_hash.as_deref(),
        )
        .await?;
    Ok(Json(PublicUser::from(&updated)))
}

pub async fn admin_delete_user(
    State(state): State<AppState>,
    AuthUser(claims): AuthUser,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    ensure_admin(claims.role)?;
    if id == claims.sub {
        return Err(AppError::Forbidden("不能删除当前登录账号".to_string()).into());
    }
    let existing = state
        .storage
        .find_user_by_id(id)
        .await?
        .ok_or_else(|| AppError::NotFound("用户不存在".to_string()))?;
    if existing.role == UserRole::Admin && !existing.banned && state.storage.count_admins().await? <= 1
    {
        return Err(AppError::Forbidden("至少需要保留一名可用管理员账号".to_string()).into());
    }
    state.storage.delete_user(id).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn admin_get_settings(
    State(state): State<AppState>,
    AuthUser(claims): AuthUser,
) -> ApiResult<Json<AdminSettingsResponse>> {
    ensure_admin(claims.role)?;
    let default_bili_provider_id = state
        .storage
        .get_meta("bili_default_play_provider_id")
        .await?
        .and_then(|v| Uuid::parse_str(v.trim()).ok());
    Ok(Json(AdminSettingsResponse {
        allow_registration: state.registration_allowed(),
        default_bili_provider_id,
    }))
}

pub async fn admin_update_settings(
    State(state): State<AppState>,
    AuthUser(claims): AuthUser,
    Json(req): Json<AdminSettingsRequest>,
) -> ApiResult<Json<AdminSettingsResponse>> {
    ensure_admin(claims.role)?;
    state
        .storage
        .set_meta(
            "allow_registration",
            if req.allow_registration { "true" } else { "false" },
        )
        .await?;
    state.set_registration_allowed(req.allow_registration);

    if req.clear_default_bili_provider {
        state
            .storage
            .set_meta("bili_default_play_provider_id", "")
            .await?;
        state.resolve_cache.invalidate_all();
    } else if let Some(pid) = req.default_bili_provider_id {
        let p = state
            .storage
            .get_provider(pid)
            .await?
            .ok_or_else(|| AppError::NotFound("Provider not found".into()))?;
        if p.kind != ProviderKind::Bilibili {
            return Err(AppError::Validation("Selected provider is not a Bilibili account".into()).into());
        }
        state
            .storage
            .set_meta("bili_default_play_provider_id", &pid.to_string())
            .await?;
        state.resolve_cache.invalidate_all();
    }

    let default_bili_provider_id = state
        .storage
        .get_meta("bili_default_play_provider_id")
        .await?
        .and_then(|v| Uuid::parse_str(v.trim()).ok());

    Ok(Json(AdminSettingsResponse {
        allow_registration: req.allow_registration,
        default_bili_provider_id,
    }))
}
