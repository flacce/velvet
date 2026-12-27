//! SQLite WAL database initialization, idempotent schema migrations, and admin/secret bootstrap.

use std::str::FromStr;
use std::time::Duration;

use chrono::Utc;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use sqlx::{Row, SqlitePool};
use velvet_common::{AppError, AppResult, DEFAULT_ADMIN_USER, User, UserRole};
use uuid::Uuid;

use crate::auth::{generate_random_password, generate_random_secret, hash_password};

const DEFAULT_BUSY_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_MAX_CONNECTIONS: u32 = 8;
const DEFAULT_RANDOM_ADMIN_PASSWORD_LEN: usize = 20;
const META_JWT_SECRET_KEY: &str = "jwt_secret";

const SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS app_meta (
    key        TEXT PRIMARY KEY NOT NULL,
    value      TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS users (
    id            TEXT PRIMARY KEY NOT NULL,
    username      TEXT NOT NULL UNIQUE COLLATE NOCASE,
    password_hash TEXT NOT NULL,
    role          TEXT NOT NULL DEFAULT 'user',
    nickname      TEXT,
    avatar        TEXT,
    banned        INTEGER NOT NULL DEFAULT 0,
    created_at    TEXT NOT NULL,
    updated_at    TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS rooms (
    id               TEXT PRIMARY KEY NOT NULL,
    slug             TEXT NOT NULL UNIQUE COLLATE NOCASE,
    name             TEXT NOT NULL,
    description      TEXT,
    owner_id         TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    password_hash    TEXT,
    settings_json    TEXT NOT NULL,
    current_media_id TEXT,
    created_at       TEXT NOT NULL,
    updated_at       TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS playlist_items (
    id         TEXT PRIMARY KEY NOT NULL,
    room_id    TEXT NOT NULL REFERENCES rooms(id) ON DELETE CASCADE,
    position   INTEGER NOT NULL,
    media_json TEXT NOT NULL,
    added_by   TEXT REFERENCES users(id) ON DELETE SET NULL,
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_playlist_items_room_pos
    ON playlist_items (room_id, position, created_at);

CREATE TABLE IF NOT EXISTS provider_configs (
    id           TEXT PRIMARY KEY NOT NULL,
    name         TEXT NOT NULL,
    kind         TEXT NOT NULL,
    endpoint     TEXT NOT NULL,
    options_json TEXT NOT NULL DEFAULT '{}',
    enabled      INTEGER NOT NULL DEFAULT 1,
    created_at   TEXT NOT NULL,
    updated_at   TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS danmaku (
    id          TEXT PRIMARY KEY NOT NULL,
    room_id     TEXT NOT NULL REFERENCES rooms(id) ON DELETE CASCADE,
    media_id    TEXT,
    sender_id   TEXT REFERENCES users(id) ON DELETE SET NULL,
    sender_name TEXT NOT NULL,
    text        TEXT NOT NULL,
    time_secs   REAL NOT NULL,
    mode        TEXT NOT NULL DEFAULT 'scroll',
    color       TEXT NOT NULL DEFAULT '#ffffff',
    created_at  TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_danmaku_room_time
    ON danmaku (room_id, time_secs);

CREATE INDEX IF NOT EXISTS idx_danmaku_room_media_time
    ON danmaku (room_id, media_id, time_secs);
"#;

/// Async SQLite WAL storage handle.
#[derive(Clone)]
pub struct Storage {
    pub(crate) pool: SqlitePool,
}

impl Storage {
    /// Opens a SQLite database at `path` (or URL starting with `sqlite:`), configures
    /// WAL mode, `synchronous = NORMAL`, `foreign_keys = ON`, and `busy_timeout = 5s`,
    /// and runs idempotent schema migrations.
    pub async fn open(path_or_url: &str) -> AppResult<Self> {
        let is_memory =
            path_or_url == ":memory:" || path_or_url.eq_ignore_ascii_case("sqlite::memory:");
        let url = if path_or_url.starts_with("sqlite:") {
            path_or_url.to_string()
        } else {
            format!("sqlite://{path_or_url}")
        };

        let mut options = SqliteConnectOptions::from_str(&url)
            .map_err(|e| AppError::Storage(format!("invalid SQLite URL `{path_or_url}`: {e}")))?
            .create_if_missing(true)
            .foreign_keys(true)
            .busy_timeout(DEFAULT_BUSY_TIMEOUT)
            .synchronous(SqliteSynchronous::Normal);

        if !is_memory {
            options = options.journal_mode(SqliteJournalMode::Wal);
        }

        let max_conns = if is_memory {
            1
        } else {
            DEFAULT_MAX_CONNECTIONS
        };

        let pool = SqlitePoolOptions::new()
            .max_connections(max_conns)
            .connect_with(options)
            .await
            .map_err(map_sqlx_err)?;

        let storage = Self { pool };
        storage.migrate().await?;
        Ok(storage)
    }

    /// Opens an isolated in-memory SQLite database with schema migrations applied.
    pub async fn open_in_memory() -> AppResult<Self> {
        Self::open(":memory:").await
    }

    /// Returns a reference to the underlying [`SqlitePool`].
    #[inline]
    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    /// Runs idempotent schema migrations.
    pub async fn migrate(&self) -> AppResult<()> {
        sqlx::raw_sql(SCHEMA_SQL)
            .execute(&self.pool)
            .await
            .map_err(map_sqlx_err)?;
        Ok(())
    }

    /// Gracefully closes the connection pool.
    pub async fn close(&self) {
        self.pool.close().await;
    }

    /// Retrieves a metadata value by key from `app_meta`.
    pub async fn get_meta(&self, key: &str) -> AppResult<Option<String>> {
        let row = sqlx::query("SELECT value FROM app_meta WHERE key = ?")
            .bind(key)
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx_err)?;
        Ok(row.map(|r| r.get::<String, _>("value")))
    }

    /// Stores or updates a metadata key/value pair in `app_meta`.
    pub async fn set_meta(&self, key: &str, value: &str) -> AppResult<()> {
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT INTO app_meta (key, value, updated_at) VALUES (?, ?, ?)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
        )
        .bind(key)
        .bind(value)
        .bind(now)
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_err)?;
        Ok(())
    }

    /// Returns `configured_secret` when provided and non-empty; otherwise loads a persisted
    /// JWT secret from `app_meta` or generates and stores a fresh 256-bit secret.
    pub async fn get_or_create_jwt_secret(
        &self,
        configured_secret: Option<&str>,
    ) -> AppResult<String> {
        if let Some(secret) = configured_secret.map(str::trim).filter(|s| !s.is_empty()) {
            return Ok(secret.to_string());
        }
        if let Some(existing) = self.get_meta(META_JWT_SECRET_KEY).await? {
            return Ok(existing);
        }
        let generated = generate_random_secret();
        self.set_meta(META_JWT_SECRET_KEY, &generated).await?;
        Ok(generated)
    }

    /// Seeds the default administrator account when the `users` table is empty.
    ///
    /// If `configured_password` is `None` (or empty), a cryptographically random password is
    /// generated and returned as `Ok(Some(password))` so the server can display it once at
    /// startup. When the database already has users or a configured password was supplied,
    /// returns `Ok(None)`.
    pub async fn seed_default_admin(
        &self,
        username: Option<&str>,
        configured_password: Option<&str>,
    ) -> AppResult<Option<String>> {
        if self.count_users().await? > 0 {
            return Ok(None);
        }

        let admin_user = username
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_ADMIN_USER);

        let (plain_password, generated) = match configured_password
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(pw) => (pw.to_string(), None),
            None => {
                let pw = generate_random_password(DEFAULT_RANDOM_ADMIN_PASSWORD_LEN);
                (pw.clone(), Some(pw))
            }
        };

        let password_hash = hash_password(&plain_password)?;
        self.create_user(
            admin_user,
            &password_hash,
            UserRole::Admin,
            Some("管理员"),
            None,
        )
        .await?;

        Ok(generated)
    }

    /// Creates an admin account if `username` does not exist, or resets its password and
    /// ensures admin privileges if it already exists. Intended for the `velvet admin` CLI.
    pub async fn upsert_admin_password(&self, username: &str, password: &str) -> AppResult<User> {
        let trimmed = username.trim();
        if trimmed.is_empty() {
            return Err(AppError::Validation("username must not be empty".to_string()));
        }
        let password_hash = hash_password(password)?;
        if let Some(existing) = self.find_user_by_username(trimmed).await? {
            let now = Utc::now();
            sqlx::query(
                "UPDATE users SET password_hash = ?, role = ?, banned = 0, updated_at = ? WHERE id = ?",
            )
            .bind(&password_hash)
            .bind(UserRole::Admin.as_str())
            .bind(now.to_rfc3339())
            .bind(existing.id.to_string())
            .execute(&self.pool)
            .await
            .map_err(map_sqlx_err)?;

            Ok(User {
                password_hash,
                role: UserRole::Admin,
                banned: false,
                updated_at: now,
                ..existing
            })
        } else {
            self.create_user(trimmed, &password_hash, UserRole::Admin, None, None)
                .await
        }
    }

    /// Resets an existing user's password by username. Intended for CLI recovery/admin flows.
    pub async fn reset_user_password(&self, username: &str, new_password: &str) -> AppResult<User> {
        let trimmed = username.trim();
        let user = self
            .find_user_by_username(trimmed)
            .await?
            .ok_or_else(|| AppError::NotFound(format!("user `{trimmed}` not found")))?;
        let new_hash = hash_password(new_password)?;
        self.update_user_password(user.id, &new_hash).await?;
        Ok(User {
            password_hash: new_hash,
            updated_at: Utc::now(),
            ..user
        })
    }
}

pub(crate) fn map_sqlx_err(err: sqlx::Error) -> AppError {
    match &err {
        sqlx::Error::Database(db_err) => {
            if let Some(code) = db_err.code()
                && (code == "2067" || code == "1555")
            {
                let msg = db_err.message();
                if msg.contains("users.username") {
                    return AppError::Conflict("该用户名已被使用".to_string());
                }
                if msg.contains("rooms.slug") {
                    return AppError::Conflict("该房间路径已被占用".to_string());
                }
                return AppError::Conflict(format!("数据已存在：{msg}"));
            }
            AppError::Storage(err.to_string())
        }
        sqlx::Error::RowNotFound => AppError::NotFound("记录不存在".to_string()),
        _ => AppError::Storage(err.to_string()),
    }
}

pub(crate) fn parse_uuid(raw: &str, field: &str) -> AppResult<Uuid> {
    Uuid::parse_str(raw)
        .map_err(|e| AppError::Storage(format!("corrupt UUID in `{field}` (`{raw}`): {e}")))
}

pub(crate) fn parse_dt(raw: &str, field: &str) -> AppResult<chrono::DateTime<Utc>> {
    chrono::DateTime::parse_from_rfc3339(raw)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|e| AppError::Storage(format!("corrupt timestamp in `{field}` (`{raw}`): {e}")))
}
