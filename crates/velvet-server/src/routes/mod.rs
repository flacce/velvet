//! Axum router assembly, middleware layers, and embedded WebUI fallback.

pub mod auth;
pub mod bili_extras;
pub mod media;
pub mod providers;
pub mod rooms;
pub mod ws;

#[cfg(test)]
mod e2e_tests;

use axum::Router;
use axum::response::Response;
use axum::routing::{delete, get, post, put};
use http::{HeaderMap, HeaderValue, Method, Uri, header};
use tower_http::cors::{AllowOrigin, Any, CorsLayer};
use tower_http::trace::TraceLayer;

use crate::state::AppState;

/// Builds the CORS layer from `VELVET_CORS_ORIGINS`:
/// - empty or unset: same-origin (no `Access-Control-Allow-Origin` emitted)
/// - `*`: allow any origin
/// - comma-separated list: allow those origins with standard API methods/headers
pub fn build_cors_layer() -> CorsLayer {
    let raw = std::env::var("VELVET_CORS_ORIGINS").unwrap_or_default();
    build_cors_layer_from_value(&raw)
}

fn build_cors_layer_from_value(raw: &str) -> CorsLayer {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return CorsLayer::new();
    }

    let methods = [
        Method::GET,
        Method::POST,
        Method::PUT,
        Method::DELETE,
        Method::OPTIONS,
    ];
    let headers = [header::AUTHORIZATION, header::CONTENT_TYPE];

    if trimmed == "*" {
        return CorsLayer::new()
            .allow_origin(Any)
            .allow_methods(methods)
            .allow_headers(headers);
    }

    let origins: Vec<HeaderValue> = trimmed
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .filter_map(|s| HeaderValue::from_str(s).ok())
        .collect();

    if origins.is_empty() {
        return CorsLayer::new();
    }

    CorsLayer::new()
        .allow_origin(AllowOrigin::list(origins))
        .allow_methods(methods)
        .allow_headers(headers)
}

pub fn build_router(state: AppState) -> Router {
    let api = Router::new()
        .route("/health", get(auth::health))
        .route("/info", get(auth::info))
        .route("/auth/login", post(auth::login))
        .route("/auth/register", post(auth::register))
        .route("/auth/me", get(auth::me))
        .route("/auth/password", post(auth::change_password))
        .route(
            "/admin/users",
            get(auth::admin_list_users).post(auth::admin_create_user),
        )
        .route(
            "/admin/users/{id}",
            put(auth::admin_update_user).delete(auth::admin_delete_user),
        )
        .route(
            "/admin/settings",
            get(auth::admin_get_settings).put(auth::admin_update_settings),
        )
        .route("/admin/online", get(auth::admin_list_online))
        .route("/rooms", get(rooms::list_rooms).post(rooms::create_room))
        .route(
            "/rooms/{id}",
            get(rooms::get_room)
                .put(rooms::update_room)
                .delete(rooms::delete_room),
        )
        .route("/rooms/{id}/join", post(rooms::join_room))
        .route(
            "/rooms/{id}/playlist",
            get(rooms::get_playlist).post(rooms::add_playlist_item),
        )
        .route("/rooms/{id}/playlist/reorder", put(rooms::reorder_playlist))
        .route(
            "/rooms/{id}/playlist/batch-delete",
            post(rooms::batch_remove_playlist_items),
        )
        .route(
            "/rooms/{id}/playlist/{item_id}",
            delete(rooms::remove_playlist_item),
        )
        .route(
            "/rooms/{id}/danmaku",
            get(rooms::list_danmaku).post(rooms::send_danmaku),
        )
        .route("/rooms/{id}/ws", get(ws::ws_room_handler))
        .route(
            "/rooms/{id}/events",
            get(ws::sse_room_events).post(ws::post_room_event),
        )
        .route(
            "/providers",
            get(providers::list_providers).post(providers::create_provider),
        )
        .route("/providers/alist/login", post(providers::alist_login))
        .route(
            "/providers/bilibili/qrcode/generate",
            post(providers::bilibili_qrcode_generate),
        )
        .route(
            "/providers/bilibili/qrcode/poll",
            get(providers::bilibili_qrcode_poll),
        )
        .route(
            "/providers/bilibili/status",
            post(providers::bilibili_status),
        )
        .route(
            "/providers/{id}",
            get(providers::get_provider)
                .put(providers::update_provider)
                .delete(providers::delete_provider),
        )
        .route("/media/browse", get(media::browse_media))
        .route("/media/resolve", post(media::resolve_media))
        .route("/media/mpd/{token}", get(media::mpd_media))
        .route("/media/segment/{token}", get(media::segment_media))
        .route("/media/stream", get(media::stream_media))
        .route("/media/remux", get(media::remux_media))
        .route("/media/subtitle", get(media::subtitle_media))
        .route(
            "/providers/{id}/bilibili/rcmd",
            get(bili_extras::bilibili_rcmd),
        )
        .route(
            "/providers/{id}/bilibili/history",
            get(bili_extras::bilibili_history),
        )
        .route("/media/sponsor", get(bili_extras::bilibili_sponsor_segments))
        .route("/media/danmaku", get(media::danmaku_media));

    Router::new()
        .nest("/api", api)
        .route("/ws/rooms/{id}", get(ws::ws_room_handler))
        .route("/favicon.ico", get(|| async { http::StatusCode::NO_CONTENT }))
        .fallback(serve_webui_fallback)
        .layer(TraceLayer::new_for_http())
        .layer(build_cors_layer())
        .with_state(state)
}

async fn serve_webui_fallback(uri: Uri, headers: HeaderMap) -> Response {
    velvet_webui::serve_asset(uri.path(), &headers)
}
