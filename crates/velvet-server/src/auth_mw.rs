//! JWT authentication extractors for REST and WebSocket endpoints.

use axum::extract::FromRequestParts;
use http::header::AUTHORIZATION;
use http::request::Parts;
use velvet_common::AppError;
use velvet_storage::JwtClaims;

use crate::state::{ApiError, AppState};

/// Authenticated user extracted from `Authorization: Bearer <token>` or `?token=<token>`.
#[derive(Debug, Clone)]
pub struct AuthUser(pub JwtClaims);

impl FromRequestParts<AppState> for AuthUser {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let token = extract_token_from_parts(parts).ok_or_else(|| {
            ApiError(AppError::Unauthorized("未登录或登录已过期，请重新登录".to_string()))
        })?;
        let claims = state.jwt.verify(&token).map_err(ApiError)?;
        Ok(Self(claims))
    }
}

pub fn extract_token_from_parts(parts: &Parts) -> Option<String> {
    if let Some(auth_val) = parts
        .headers
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        && let Some(bearer) = auth_val.strip_prefix("Bearer ").or_else(|| auth_val.strip_prefix("bearer "))
    {
        let trimmed = bearer.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }

    if let Some(query) = parts.uri.query() {
        for (k, v) in url::form_urlencoded::parse(query.as_bytes()) {
            if k == "token" && !v.trim().is_empty() {
                return Some(v.into_owned());
            }
        }
    }

    None
}
