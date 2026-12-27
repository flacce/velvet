//! Danmaku repository CRUD methods.

use sqlx::Row;
use sqlx::sqlite::SqliteRow;
use velvet_common::{AppResult, DanmakuItem, DanmakuMode};
use uuid::Uuid;

use crate::danmaku_index::DanmakuTimelineIndex;
use crate::db::{Storage, map_sqlx_err, parse_dt, parse_uuid};

impl Storage {
    /// Persists a danmaku comment.
    pub async fn insert_danmaku(&self, item: &DanmakuItem) -> AppResult<DanmakuItem> {
        let mode_str = danmaku_mode_to_str(item.mode);
        let time_secs = if item.time_secs.is_finite() && item.time_secs >= 0.0 {
            item.time_secs
        } else {
            0.0
        };

        sqlx::query(
            "INSERT INTO danmaku (id, room_id, media_id, sender_id, sender_name, text, time_secs, mode, color, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(item.id.to_string())
        .bind(item.room_id.to_string())
        .bind(item.media_id.map(|m| m.to_string()))
        .bind(item.sender_id.map(|u| u.to_string()))
        .bind(&item.sender_name)
        .bind(&item.text)
        .bind(time_secs)
        .bind(mode_str)
        .bind(&item.color)
        .bind(item.created_at.to_rfc3339())
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_err)?;

        Ok(DanmakuItem {
            time_secs,
            ..item.clone()
        })
    }

    /// Queries persisted danmaku for a room, optionally filtered by `media_id`,
    /// inclusive playback range `[from_secs, to_secs]`, and result limit.
    pub async fn query_danmaku(
        &self,
        room_id: Uuid,
        media_id: Option<Uuid>,
        from_secs: Option<f64>,
        to_secs: Option<f64>,
        limit: Option<u32>,
    ) -> AppResult<Vec<DanmakuItem>> {
        let mut qb = sqlx::QueryBuilder::new(
            "SELECT id, room_id, media_id, sender_id, sender_name, text, time_secs, mode, color, created_at
             FROM danmaku WHERE room_id = ",
        );
        qb.push_bind(room_id.to_string());

        if let Some(mid) = media_id {
            qb.push(" AND media_id = ");
            qb.push_bind(mid.to_string());
        }
        if let Some(from) = from_secs {
            qb.push(" AND time_secs >= ");
            qb.push_bind(from);
        }
        if let Some(to) = to_secs {
            qb.push(" AND time_secs <= ");
            qb.push_bind(to);
        }
        qb.push(" ORDER BY time_secs ASC, created_at ASC");
        if let Some(lim) = limit {
            qb.push(" LIMIT ");
            qb.push_bind(i64::from(lim));
        }

        let rows = qb
            .build()
            .fetch_all(&self.pool)
            .await
            .map_err(map_sqlx_err)?;
        rows.iter().map(row_to_danmaku).collect()
    }

    /// Loads persisted danmaku for a room into an in-memory [`DanmakuTimelineIndex`].
    pub async fn load_danmaku_index(
        &self,
        room_id: Uuid,
        media_id: Option<Uuid>,
    ) -> AppResult<DanmakuTimelineIndex> {
        let items = self
            .query_danmaku(room_id, media_id, None, None, None)
            .await?;
        Ok(DanmakuTimelineIndex::from_items(items))
    }

    /// Deletes a single danmaku comment by ID.
    pub async fn delete_danmaku(&self, id: Uuid) -> AppResult<bool> {
        let res = sqlx::query("DELETE FROM danmaku WHERE id = ?")
            .bind(id.to_string())
            .execute(&self.pool)
            .await
            .map_err(map_sqlx_err)?;
        Ok(res.rows_affected() > 0)
    }

    /// Deletes all danmaku comments in a room.
    pub async fn delete_room_danmaku(&self, room_id: Uuid) -> AppResult<u64> {
        let res = sqlx::query("DELETE FROM danmaku WHERE room_id = ?")
            .bind(room_id.to_string())
            .execute(&self.pool)
            .await
            .map_err(map_sqlx_err)?;
        Ok(res.rows_affected())
    }
}

fn row_to_danmaku(row: &SqliteRow) -> AppResult<DanmakuItem> {
    let mode_str: String = row.get("mode");
    let mode = match mode_str.as_str() {
        "top" => DanmakuMode::Top,
        "bottom" => DanmakuMode::Bottom,
        _ => DanmakuMode::Scroll,
    };
    let media_id = row
        .get::<Option<String>, _>("media_id")
        .map(|s| parse_uuid(&s, "danmaku.media_id"))
        .transpose()?;
    let sender_id = row
        .get::<Option<String>, _>("sender_id")
        .map(|s| parse_uuid(&s, "danmaku.sender_id"))
        .transpose()?;

    Ok(DanmakuItem {
        id: parse_uuid(&row.get::<String, _>("id"), "danmaku.id")?,
        room_id: parse_uuid(&row.get::<String, _>("room_id"), "danmaku.room_id")?,
        media_id,
        sender_id,
        sender_name: row.get("sender_name"),
        text: row.get("text"),
        time_secs: row.get("time_secs"),
        mode,
        color: row.get("color"),
        created_at: parse_dt(&row.get::<String, _>("created_at"), "danmaku.created_at")?,
    })
}

fn danmaku_mode_to_str(mode: DanmakuMode) -> &'static str {
    match mode {
        DanmakuMode::Scroll => "scroll",
        DanmakuMode::Top => "top",
        DanmakuMode::Bottom => "bottom",
    }
}
