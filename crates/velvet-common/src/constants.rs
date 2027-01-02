//! Workspace-wide default constants and protocol timing configuration.

use std::time::Duration;

/// Default HTTP bind address for `velvet-server`.
pub const DEFAULT_BIND: &str = "0.0.0.0:8080";

/// Default administrator username bootstrapped on first run.
pub const DEFAULT_ADMIN_USER: &str = "root";

/// Default SQLite database path.
pub const DEFAULT_DB_PATH: &str = "velvet.db";

/// Default JWT token time-to-live (7 days).
pub const DEFAULT_JWT_TTL: Duration = Duration::from_days(7);

/// Default WebSocket heartbeat interval.
pub const WS_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(15);

/// Default WebSocket idle timeout before disconnecting a client.
pub const WS_IDLE_TIMEOUT: Duration = Duration::from_mins(2);

/// Default maximum drift (in seconds) before forcing a playback seek correction.
pub const DEFAULT_SYNC_DRIFT_THRESHOLD_SECS: f64 = 1.5;

/// Default maximum number of chat/danmaku messages kept in room ring buffer.
pub const DEFAULT_ROOM_HISTORY_LIMIT: usize = 200;

/// Application name reported by health/info endpoints.
pub const APP_NAME: &str = "velvet";

/// Application version from Cargo package metadata.
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Default desktop Chrome User-Agent used when fetching or proxying upstream media.
pub const DEFAULT_BROWSER_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
