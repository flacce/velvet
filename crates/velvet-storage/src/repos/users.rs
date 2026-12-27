//! User repository CRUD methods.

use chrono::Utc;
use sqlx::Row;
use sqlx::sqlite::SqliteRow;
use velvet_common::{AppError, AppResult, User, UserRole};
use uuid::Uuid;

use crate::db::{Storage, map_sqlx_err, parse_dt, parse_uuid};

impl Storage {
    /// Finds a user by username (case-insensitive).
    pub async fn find_user_by_username(&self, username: &str) -> AppResult<Option<User>> {
        let row = sqlx::query(
            "SELECT id, username, password_hash, role, nickname, avatar, banned, created_at, updated_at
             FROM users WHERE username = ?",
        )
        .bind(username.trim())
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_err)?;
        row.as_ref().map(row_to_user).transpose()
    }

    /// Finds a user by UUID.
    pub async fn find_user_by_id(&self, id: Uuid) -> AppResult<Option<User>> {
        let row = sqlx::query(
            "SELECT id, username, password_hash, role, nickname, avatar, banned, created_at, updated_at
             FROM users WHERE id = ?",
        )
        .bind(id.to_string())
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_err)?;
        row.as_ref().map(row_to_user).transpose()
    }

    /// Creates a new user with an already-hashed password.
    pub async fn create_user(
        &self,
        username: &str,
        password_hash: &str,
        role: UserRole,
        nickname: Option<&str>,
        avatar: Option<&str>,
    ) -> AppResult<User> {
        let trimmed = username.trim();
        if trimmed.is_empty() {
            return Err(AppError::Validation("username must not be empty".to_string()));
        }
        let id = Uuid::now_v7();
        let now = Utc::now();
        let now_str = now.to_rfc3339();

        sqlx::query(
            "INSERT INTO users (id, username, password_hash, role, nickname, avatar, banned, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, 0, ?, ?)",
        )
        .bind(id.to_string())
        .bind(trimmed)
        .bind(password_hash)
        .bind(role.as_str())
        .bind(nickname)
        .bind(avatar)
        .bind(&now_str)
        .bind(&now_str)
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_err)?;

        Ok(User {
            id,
            username: trimmed.to_string(),
            password_hash: password_hash.to_string(),
            role,
            nickname: nickname.map(str::to_string),
            avatar: avatar.map(str::to_string),
            banned: false,
            created_at: now,
            updated_at: now,
        })
    }

    /// Updates a user's stored password hash.
    pub async fn update_user_password(
        &self,
        user_id: Uuid,
        new_password_hash: &str,
    ) -> AppResult<()> {
        let now_str = Utc::now().to_rfc3339();
        let res = sqlx::query("UPDATE users SET password_hash = ?, updated_at = ? WHERE id = ?")
            .bind(new_password_hash)
            .bind(now_str)
            .bind(user_id.to_string())
            .execute(&self.pool)
            .await
            .map_err(map_sqlx_err)?;
        if res.rows_affected() == 0 {
            return Err(AppError::NotFound(format!("user `{user_id}` not found")));
        }
        Ok(())
    }

    /// Lists all users ordered by creation time ascending.
    pub async fn list_users(&self) -> AppResult<Vec<User>> {
        let rows = sqlx::query(
            "SELECT id, username, password_hash, role, nickname, avatar, banned, created_at, updated_at
             FROM users ORDER BY created_at ASC",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_err)?;
        rows.iter().map(row_to_user).collect()
    }

    /// Returns the total number of registered users.
    pub async fn count_users(&self) -> AppResult<i64> {
        let row = sqlx::query("SELECT COUNT(*) AS cnt FROM users")
            .fetch_one(&self.pool)
            .await
            .map_err(map_sqlx_err)?;
        Ok(row.get::<i64, _>("cnt"))
    }

    /// Returns the number of active (non-banned) administrator accounts.
    pub async fn count_admins(&self) -> AppResult<i64> {
        let row = sqlx::query("SELECT COUNT(*) AS cnt FROM users WHERE role = 'admin' AND banned = 0")
            .fetch_one(&self.pool)
            .await
            .map_err(map_sqlx_err)?;
        Ok(row.get::<i64, _>("cnt"))
    }

    /// Updates editable fields of a user account.
    pub async fn update_user(
        &self,
        user_id: Uuid,
        nickname: Option<&str>,
        role: Option<UserRole>,
        banned: Option<bool>,
        new_password_hash: Option<&str>,
    ) -> AppResult<User> {
        let existing = self
            .find_user_by_id(user_id)
            .await?
            .ok_or_else(|| AppError::NotFound("用户不存在".to_string()))?;

        let updated_nickname = match nickname {
            Some(n) => {
                let t = n.trim();
                if t.is_empty() {
                    None
                } else {
                    Some(t.to_string())
                }
            }
            None => existing.nickname.clone(),
        };
        let updated_role = role.unwrap_or(existing.role);
        let updated_banned = banned.unwrap_or(existing.banned);
        let updated_hash = new_password_hash
            .map(str::to_string)
            .unwrap_or_else(|| existing.password_hash.clone());
        let now = Utc::now();

        sqlx::query(
            "UPDATE users SET nickname = ?, role = ?, banned = ?, password_hash = ?, updated_at = ? WHERE id = ?",
        )
        .bind(updated_nickname.as_deref())
        .bind(updated_role.as_str())
        .bind(i64::from(updated_banned))
        .bind(&updated_hash)
        .bind(now.to_rfc3339())
        .bind(user_id.to_string())
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_err)?;

        Ok(User {
            nickname: updated_nickname,
            role: updated_role,
            banned: updated_banned,
            password_hash: updated_hash,
            updated_at: now,
            ..existing
        })
    }

    /// Deletes a user by UUID. Returns `true` if a row was removed.
    pub async fn delete_user(&self, user_id: Uuid) -> AppResult<bool> {
        let res = sqlx::query("DELETE FROM users WHERE id = ?")
            .bind(user_id.to_string())
            .execute(&self.pool)
            .await
            .map_err(map_sqlx_err)?;
        Ok(res.rows_affected() > 0)
    }
}

fn row_to_user(row: &SqliteRow) -> AppResult<User> {
    let role_str = row.get::<String, _>("role");
    let role = match role_str.as_str() {
        "admin" => UserRole::Admin,
        _ => UserRole::User,
    };
    Ok(User {
        id: parse_uuid(&row.get::<String, _>("id"), "users.id")?,
        username: row.get("username"),
        password_hash: row.get("password_hash"),
        role,
        nickname: row.get("nickname"),
        avatar: row.get("avatar"),
        banned: row.get::<i64, _>("banned") != 0,
        created_at: parse_dt(&row.get::<String, _>("created_at"), "users.created_at")?,
        updated_at: parse_dt(&row.get::<String, _>("updated_at"), "users.updated_at")?,
    })
}
