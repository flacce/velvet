//! `velvet` single-binary HTTP/WebSocket server entrypoint.

mod auth_mw;
mod cli;
mod routes;
mod state;

use clap::Parser;
use velvet_common::{APP_NAME, APP_VERSION, DEFAULT_JWT_TTL};
use velvet_storage::{JwtService, Storage, generate_random_password};
use tokio::net::TcpListener;
use tracing_subscriber::EnvFilter;

use crate::cli::{AdminArgs, Cli, Command, ServeArgs};
use crate::routes::build_router;
use crate::state::{AppState, ensure_default_media_provider};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("info,tower_http=info"));
    tracing_subscriber::fmt().with_env_filter(filter).init();

    let cli = Cli::parse();
    match cli.command {
        Some(Command::Admin(args)) => run_admin(args).await?,
        Some(Command::Serve(args)) => run_serve(args).await?,
        None => run_serve(cli.serve).await?,
    }
    Ok(())
}

async fn run_admin(args: AdminArgs) -> Result<(), Box<dyn std::error::Error>> {
    let storage = Storage::open(&args.db).await?;
    let (password, generated) = match args.password.as_deref().filter(|p| !p.is_empty()) {
        Some(p) => (p.to_string(), false),
        None => (generate_random_password(20), true),
    };

    let user = if args.reset_only {
        storage.reset_user_password(&args.user, &password).await?
    } else {
        storage.upsert_admin_password(&args.user, &password).await?
    };

    println!(
        "Updated {} account `{}` (id: {}, role: {:?}){}",
        if args.reset_only { "user" } else { "admin" },
        user.username,
        user.id,
        user.role,
        if generated {
            format!(" with generated password: {password}")
        } else {
            String::new()
        }
    );
    storage.close().await;
    Ok(())
}

async fn run_serve(args: ServeArgs) -> Result<(), Box<dyn std::error::Error>> {
    let storage = Storage::open(&args.db).await?;

    if let Some(generated_pw) = storage
        .seed_default_admin(Some(&args.admin_user), args.admin_password.as_deref())
        .await?
    {
        tracing::warn!(
            username = %args.admin_user,
            password = %generated_pw,
            "seeded initial admin account with auto-generated password (save this now)"
        );
    }

    if let Some(ref media_dir) = args.media_dir
        && let Some(prov) = ensure_default_media_provider(&storage, media_dir).await?
    {
        tracing::info!(
            provider_id = %prov.id,
            endpoint = %prov.endpoint,
            "auto-registered default Local Media provider"
        );
    }

    let jwt_secret = storage
        .get_or_create_jwt_secret(args.jwt_secret.as_deref())
        .await?;
    let jwt = JwtService::new(&jwt_secret, DEFAULT_JWT_TTL)?;
    let persisted_reg = storage
        .get_meta("allow_registration")
        .await?
        .and_then(|v| match v.trim() {
            "true" | "1" => Some(true),
            "false" | "0" => Some(false),
            _ => None,
        });
    let allow_registration = if args.allow_registration {
        true
    } else {
        persisted_reg.unwrap_or(false)
    };
    let state = AppState::new(storage.clone(), jwt, allow_registration);

    let app = build_router(state);
    let listener = TcpListener::bind(args.bind).await?;
    tracing::info!(
        name = APP_NAME,
        version = APP_VERSION,
        bind = %args.bind,
        db = %args.db,
        "velvet server listening"
    );

    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await?;

    tracing::info!("shutting down storage pool");
    storage.close().await;
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
    tracing::info!("shutdown signal received");
}
