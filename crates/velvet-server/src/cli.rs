//! Command-line interface definition for `velvet`.

use std::net::SocketAddr;
use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};
use velvet_common::{APP_NAME, APP_VERSION, DEFAULT_ADMIN_USER, DEFAULT_BIND, DEFAULT_DB_PATH};

#[derive(Debug, Parser)]
#[command(
    name = APP_NAME,
    version = APP_VERSION,
    about = "Lightweight single-binary synchronized watch-together server"
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,

    #[command(flatten)]
    pub serve: ServeArgs,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Start the HTTP and WebSocket server (default).
    Serve(ServeArgs),
    /// Create or reset an administrator/user password in the SQLite database.
    Admin(AdminArgs),
}

#[derive(Debug, Clone, Args)]
pub struct ServeArgs {
    /// Address and port to bind the HTTP/WS server to.
    #[arg(long, env = "VELVET_BIND", default_value = DEFAULT_BIND)]
    pub bind: SocketAddr,

    /// Path to the SQLite database file.
    #[arg(long, env = "VELVET_DB", default_value = DEFAULT_DB_PATH)]
    pub db: String,

    /// Optional default local media directory to auto-register on startup.
    #[arg(long, env = "VELVET_MEDIA_DIR")]
    pub media_dir: Option<PathBuf>,

    /// Default administrator username seeded when the database is empty.
    #[arg(long, env = "VELVET_ADMIN_USER", default_value = DEFAULT_ADMIN_USER)]
    pub admin_user: String,

    /// Default administrator password (random password generated if omitted on empty DB).
    #[arg(long, env = "VELVET_ADMIN_PASSWORD")]
    pub admin_password: Option<String>,

    /// Optional HS256 JWT signing secret (persisted in SQLite if omitted).
    #[arg(long, env = "VELVET_JWT_SECRET")]
    pub jwt_secret: Option<String>,

    /// Allow public user registration via /api/auth/register (default: disabled).
    #[arg(long, env = "VELVET_ALLOW_REGISTRATION", default_value_t = false)]
    pub allow_registration: bool,
}

#[derive(Debug, Clone, Args)]
pub struct AdminArgs {
    /// Path to the SQLite database file.
    #[arg(long, env = "VELVET_DB", default_value = DEFAULT_DB_PATH)]
    pub db: String,

    /// Username to create or reset.
    #[arg(long, short = 'u', env = "VELVET_ADMIN_USER", default_value = DEFAULT_ADMIN_USER)]
    pub user: String,

    /// New password (a random password is generated if omitted).
    #[arg(long, short = 'p', env = "VELVET_ADMIN_PASSWORD")]
    pub password: Option<String>,

    /// Reset an existing non-admin user's password instead of upserting an admin.
    #[arg(long, default_value_t = false)]
    pub reset_only: bool,
}
