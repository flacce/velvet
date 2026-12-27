//! Provider configuration repository CRUD methods.

use chrono::Utc;
use sqlx::Row;
use sqlx::sqlite::SqliteRow;
use velvet_common::{
    AppError, AppResult, CreateProviderRequest, ProviderConfig, ProviderKind, UpdateProviderRequest,
};
use uuid::Uuid;

use crate::db::{Storage, map_sqlx_err, parse_dt, parse_uuid};

impl Storage {
    /// Creates a new media provider configuration.
    pub async fn create_provider(&self, req: &CreateProviderRequest) -> AppResult<ProviderConfig> {
        let name = req.name.trim();
        if name.is_empty() {
            return Err(AppError::Validation("provider name must not be empty".to_string()));
        }
        let id = Uuid::now_v7();
        let now = Utc::now();
        let now_str = now.to_rfc3339();
        let options_json = serde_json::to_string(&req.options)?;

        sqlx::query(
            "INSERT INTO provider_configs (id, name, kind, endpoint, options_json, enabled, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(id.to_string())
        .bind(name)
        .bind(req.kind.as_str())
        .bind(req.endpoint.trim())
        .bind(&options_json)
        .bind(i64::from(req.enabled))
        .bind(&now_str)
        .bind(&now_str)
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_err)?;

        Ok(ProviderConfig {
            id,
            name: name.to_string(),
            kind: req.kind,
            endpoint: req.endpoint.trim().to_string(),
            options: req.options.clone(),
            enabled: req.enabled,
            created_at: now,
            updated_at: now,
        })
    }

    /// Fetches a provider configuration by UUID.
    pub async fn get_provider(&self, id: Uuid) -> AppResult<Option<ProviderConfig>> {
        let row = sqlx::query(
            "SELECT id, name, kind, endpoint, options_json, enabled, created_at, updated_at
             FROM provider_configs WHERE id = ?",
        )
        .bind(id.to_string())
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_err)?;
        row.as_ref().map(row_to_provider).transpose()
    }

    /// Lists all configured media providers ordered by creation time ascending.
    pub async fn list_providers(&self) -> AppResult<Vec<ProviderConfig>> {
        let rows = sqlx::query(
            "SELECT id, name, kind, endpoint, options_json, enabled, created_at, updated_at
             FROM provider_configs ORDER BY created_at ASC",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_err)?;
        rows.iter().map(row_to_provider).collect()
    }

    /// Updates an existing provider configuration.
    pub async fn update_provider(
        &self,
        id: Uuid,
        req: &UpdateProviderRequest,
    ) -> AppResult<ProviderConfig> {
        let mut cfg = self
            .get_provider(id)
            .await?
            .ok_or_else(|| AppError::NotFound(format!("provider `{id}` not found")))?;

        if let Some(ref name) = req.name {
            let trimmed = name.trim();
            if trimmed.is_empty() {
                return Err(AppError::Validation("provider name must not be empty".to_string()));
            }
            cfg.name = trimmed.to_string();
        }
        if let Some(ref endpoint) = req.endpoint {
            cfg.endpoint = endpoint.trim().to_string();
        }
        if let Some(ref options) = req.options {
            cfg.options = options.clone();
        }
        if let Some(enabled) = req.enabled {
            cfg.enabled = enabled;
        }

        let options_json = serde_json::to_string(&cfg.options)?;
        let now = Utc::now();
        sqlx::query(
            "UPDATE provider_configs
             SET name = ?, endpoint = ?, options_json = ?, enabled = ?, updated_at = ?
             WHERE id = ?",
        )
        .bind(&cfg.name)
        .bind(&cfg.endpoint)
        .bind(&options_json)
        .bind(i64::from(cfg.enabled))
        .bind(now.to_rfc3339())
        .bind(id.to_string())
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_err)?;

        cfg.updated_at = now;
        Ok(cfg)
    }

    /// Deletes a provider configuration by UUID.
    pub async fn delete_provider(&self, id: Uuid) -> AppResult<bool> {
        let res = sqlx::query("DELETE FROM provider_configs WHERE id = ?")
            .bind(id.to_string())
            .execute(&self.pool)
            .await
            .map_err(map_sqlx_err)?;
        Ok(res.rows_affected() > 0)
    }
}

fn row_to_provider(row: &SqliteRow) -> AppResult<ProviderConfig> {
    let kind_str: String = row.get("kind");
    let kind = match kind_str.as_str() {
        "alist" => ProviderKind::Alist,
        "direct" => ProviderKind::Direct,
        "local" => ProviderKind::Local,
        "bilibili" => ProviderKind::Bilibili,
        other => {
            return Err(AppError::Storage(format!(
                "unknown provider kind `{other}`"
            )));
        }
    };
    let options_json: String = row.get("options_json");
    let options = serde_json::from_str(&options_json)
        .map_err(|e| AppError::Storage(format!("corrupt provider_configs.options_json: {e}")))?;

    Ok(ProviderConfig {
        id: parse_uuid(&row.get::<String, _>("id"), "provider_configs.id")?,
        name: row.get("name"),
        kind,
        endpoint: row.get("endpoint"),
        options,
        enabled: row.get::<i64, _>("enabled") != 0,
        created_at: parse_dt(
            &row.get::<String, _>("created_at"),
            "provider_configs.created_at",
        )?,
        updated_at: parse_dt(
            &row.get::<String, _>("updated_at"),
            "provider_configs.updated_at",
        )?,
    })
}
