//! Room and playlist repository CRUD methods.

use chrono::Utc;
use sqlx::Row;
use sqlx::sqlite::SqliteRow;
use velvet_common::{
    AddPlaylistItemRequest, AppError, AppResult, CreateRoomRequest, MediaItem, PlaylistItem, Room,
    RoomSettings, RoomSummary, UpdateRoomRequest,
};
use uuid::Uuid;

use crate::auth::hash_password;
use crate::db::{Storage, map_sqlx_err, parse_dt, parse_uuid};

impl Storage {
    // -----------------------------------------------------------------------
    // Rooms
    // -----------------------------------------------------------------------

    /// Creates a new watch-together room owned by `owner_id`.
    pub async fn create_room(&self, owner_id: Uuid, req: &CreateRoomRequest) -> AppResult<Room> {
        let name = req.name.trim();
        if name.is_empty() {
            return Err(AppError::Validation("room name must not be empty".to_string()));
        }
        let id = Uuid::now_v7();
        let slug = req
            .slug
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(slugify)
            .unwrap_or_else(|| {
                let short = &id.simple().to_string()[..8];
                let base = slugify(name);
                if base.is_empty() {
                    short.to_string()
                } else {
                    format!("{base}-{short}")
                }
            });

        let password_hash = match req.password.as_deref().filter(|p| !p.is_empty()) {
            Some(pw) => Some(hash_password(pw)?),
            None => None,
        };
        let settings_json = serde_json::to_string(&req.settings)?;
        let now = Utc::now();
        let now_str = now.to_rfc3339();

        sqlx::query(
            "INSERT INTO rooms (id, slug, name, description, owner_id, password_hash, settings_json, current_media_id, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, NULL, ?, ?)",
        )
        .bind(id.to_string())
        .bind(&slug)
        .bind(name)
        .bind(req.description.as_deref())
        .bind(owner_id.to_string())
        .bind(password_hash.as_deref())
        .bind(&settings_json)
        .bind(&now_str)
        .bind(&now_str)
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_err)?;

        Ok(Room {
            id,
            slug,
            name: name.to_string(),
            description: req.description.clone(),
            owner_id,
            has_password: password_hash.is_some(),
            password_hash,
            settings: req.settings.clone(),
            current_media_id: None,
            created_at: now,
            updated_at: now,
        })
    }

    /// Fetches a room by UUID.
    pub async fn get_room(&self, id: Uuid) -> AppResult<Option<Room>> {
        let row = sqlx::query(
            "SELECT id, slug, name, description, owner_id, password_hash, settings_json, current_media_id, created_at, updated_at
             FROM rooms WHERE id = ?",
        )
        .bind(id.to_string())
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_err)?;
        row.as_ref().map(row_to_room).transpose()
    }

    /// Fetches a room by its slug (case-insensitive).
    pub async fn get_room_by_slug(&self, slug: &str) -> AppResult<Option<Room>> {
        let row = sqlx::query(
            "SELECT id, slug, name, description, owner_id, password_hash, settings_json, current_media_id, created_at, updated_at
             FROM rooms WHERE slug = ?",
        )
        .bind(slug.trim())
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_err)?;
        row.as_ref().map(row_to_room).transpose()
    }

    /// Lists all rooms ordered by creation time descending.
    pub async fn list_rooms(&self) -> AppResult<Vec<Room>> {
        let rows = sqlx::query(
            "SELECT id, slug, name, description, owner_id, password_hash, settings_json, current_media_id, created_at, updated_at
             FROM rooms ORDER BY created_at DESC",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_err)?;
        rows.iter().map(row_to_room).collect()
    }

    /// Lists rooms as [`RoomSummary`] entries including current media title when present.
    ///
    /// `member_count` is initialized to `0`; the server/realtime layer populates live counts.
    pub async fn list_room_summaries(&self) -> AppResult<Vec<RoomSummary>> {
        let rows = sqlx::query(
            "SELECT r.id, r.slug, r.name, r.description, r.owner_id, r.password_hash,
                    r.settings_json, r.current_media_id, r.created_at, r.updated_at,
                    p.media_json AS current_media_json
             FROM rooms r
             LEFT JOIN playlist_items p ON p.id = r.current_media_id
             ORDER BY r.created_at DESC",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_err)?;

        let mut summaries = Vec::with_capacity(rows.len());
        for row in &rows {
            let room = row_to_room(row)?;
            let current_media_title = row
                .get::<Option<String>, _>("current_media_json")
                .and_then(|raw| serde_json::from_str::<MediaItem>(&raw).ok())
                .map(|m| m.title);
            summaries.push(RoomSummary {
                room,
                member_count: 0,
                current_media_title,
            });
        }
        Ok(summaries)
    }

    /// Updates mutable room fields (name, description, password, settings).
    pub async fn update_room(&self, id: Uuid, req: &UpdateRoomRequest) -> AppResult<Room> {
        let mut room = self
            .get_room(id)
            .await?
            .ok_or_else(|| AppError::NotFound(format!("room `{id}` not found")))?;

        if let Some(ref name) = req.name {
            let trimmed = name.trim();
            if trimmed.is_empty() {
                return Err(AppError::Validation("room name must not be empty".to_string()));
            }
            room.name = trimmed.to_string();
        }
        if let Some(ref desc) = req.description {
            room.description = Some(desc.clone());
        }
        if req.clear_password == Some(true) {
            room.password_hash = None;
            room.has_password = false;
        } else if let Some(ref pw) = req.password
            && !pw.is_empty()
        {
            room.password_hash = Some(hash_password(pw)?);
            room.has_password = true;
        }
        if let Some(ref settings) = req.settings {
            room.settings = settings.clone();
        }

        let settings_json = serde_json::to_string(&room.settings)?;
        let now = Utc::now();
        sqlx::query(
            "UPDATE rooms
             SET name = ?, description = ?, password_hash = ?, settings_json = ?, updated_at = ?
             WHERE id = ?",
        )
        .bind(&room.name)
        .bind(room.description.as_deref())
        .bind(room.password_hash.as_deref())
        .bind(&settings_json)
        .bind(now.to_rfc3339())
        .bind(id.to_string())
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_err)?;

        room.updated_at = now;
        Ok(room)
    }

    /// Replaces a room's settings.
    pub async fn update_room_settings(
        &self,
        id: Uuid,
        settings: &RoomSettings,
    ) -> AppResult<Room> {
        self.update_room(
            id,
            &UpdateRoomRequest {
                settings: Some(settings.clone()),
                ..Default::default()
            },
        )
        .await
    }

    /// Updates the room's currently selected media/playlist item ID.
    pub async fn update_room_current_media(
        &self,
        id: Uuid,
        media_id: Option<Uuid>,
    ) -> AppResult<()> {
        let now_str = Utc::now().to_rfc3339();
        let res = sqlx::query(
            "UPDATE rooms SET current_media_id = ?, updated_at = ? WHERE id = ?",
        )
        .bind(media_id.map(|m| m.to_string()))
        .bind(now_str)
        .bind(id.to_string())
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_err)?;
        if res.rows_affected() == 0 {
            return Err(AppError::NotFound(format!("room `{id}` not found")));
        }
        Ok(())
    }

    /// Transfers room ownership (host persistence) to `new_owner_id`.
    pub async fn update_room_owner(&self, id: Uuid, new_owner_id: Uuid) -> AppResult<()> {
        let now_str = Utc::now().to_rfc3339();
        let res = sqlx::query("UPDATE rooms SET owner_id = ?, updated_at = ? WHERE id = ?")
            .bind(new_owner_id.to_string())
            .bind(now_str)
            .bind(id.to_string())
            .execute(&self.pool)
            .await
            .map_err(map_sqlx_err)?;
        if res.rows_affected() == 0 {
            return Err(AppError::NotFound(format!("room `{id}` not found")));
        }
        Ok(())
    }

    /// Deletes a room and cascades to its playlist items and danmaku.
    pub async fn delete_room(&self, id: Uuid) -> AppResult<bool> {
        let res = sqlx::query("DELETE FROM rooms WHERE id = ?")
            .bind(id.to_string())
            .execute(&self.pool)
            .await
            .map_err(map_sqlx_err)?;
        Ok(res.rows_affected() > 0)
    }

    /// Returns the total number of rooms.
    pub async fn count_rooms(&self) -> AppResult<i64> {
        let row = sqlx::query("SELECT COUNT(*) AS cnt FROM rooms")
            .fetch_one(&self.pool)
            .await
            .map_err(map_sqlx_err)?;
        Ok(row.get::<i64, _>("cnt"))
    }

    // -----------------------------------------------------------------------
    // Playlist Items
    // -----------------------------------------------------------------------

    /// Lists all playlist items for a room ordered by `position ASC, created_at ASC`.
    pub async fn list_playlist(&self, room_id: Uuid) -> AppResult<Vec<PlaylistItem>> {
        let rows = sqlx::query(
            "SELECT id, room_id, position, media_json, added_by, created_at
             FROM playlist_items WHERE room_id = ?
             ORDER BY position ASC, created_at ASC",
        )
        .bind(room_id.to_string())
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_err)?;
        rows.iter().map(row_to_playlist_item).collect()
    }

    /// Fetches a single playlist item by ID.
    pub async fn get_playlist_item(&self, item_id: Uuid) -> AppResult<Option<PlaylistItem>> {
        let row = sqlx::query(
            "SELECT id, room_id, position, media_json, added_by, created_at
             FROM playlist_items WHERE id = ?",
        )
        .bind(item_id.to_string())
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_err)?;
        row.as_ref().map(row_to_playlist_item).transpose()
    }

    /// Appends a new media item to a room's playlist.
    pub async fn add_playlist_item(
        &self,
        room_id: Uuid,
        req: &AddPlaylistItemRequest,
        added_by: Option<Uuid>,
    ) -> AppResult<PlaylistItem> {
        let title = req.title.trim();
        if title.is_empty() {
            return Err(AppError::Validation("media title must not be empty".to_string()));
        }

        let pos_row = sqlx::query(
            "SELECT COALESCE(MAX(position), -1) + 1 AS next_pos FROM playlist_items WHERE room_id = ?",
        )
        .bind(room_id.to_string())
        .fetch_one(&self.pool)
        .await
        .map_err(map_sqlx_err)?;
        let position = pos_row.get::<i64, _>("next_pos");

        let item_id = Uuid::now_v7();
        let media = MediaItem {
            id: Uuid::now_v7(),
            title: title.to_string(),
            kind: req.kind,
            provider_id: req.provider_id,
            provider_kind: req.provider_kind,
            source: req.source.clone(),
            duration_secs: req.duration_secs,
            thumbnail: req.thumbnail.clone(),
            headers: req.headers.clone(),
            subtitles: req.subtitles.clone(),
            sniff: None,
        };
        let media_json = serde_json::to_string(&media)?;
        let now = Utc::now();

        sqlx::query(
            "INSERT INTO playlist_items (id, room_id, position, media_json, added_by, created_at)
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(item_id.to_string())
        .bind(room_id.to_string())
        .bind(position)
        .bind(&media_json)
        .bind(added_by.map(|u| u.to_string()))
        .bind(now.to_rfc3339())
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_err)?;

        Ok(PlaylistItem {
            id: item_id,
            room_id,
            position,
            media,
            added_by,
            created_at: now,
        })
    }

    /// Removes a playlist item from a room, clearing `rooms.current_media_id` if it pointed to it.
    pub async fn remove_playlist_item(&self, room_id: Uuid, item_id: Uuid) -> AppResult<bool> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx_err)?;

        let res = sqlx::query("DELETE FROM playlist_items WHERE id = ? AND room_id = ?")
            .bind(item_id.to_string())
            .bind(room_id.to_string())
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_err)?;

        if res.rows_affected() > 0 {
            sqlx::query(
                "UPDATE rooms SET current_media_id = NULL, updated_at = ?
                 WHERE id = ? AND current_media_id = ?",
            )
            .bind(Utc::now().to_rfc3339())
            .bind(room_id.to_string())
            .bind(item_id.to_string())
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_err)?;
        }

        tx.commit().await.map_err(map_sqlx_err)?;
        Ok(res.rows_affected() > 0)
    }

    /// Removes multiple playlist items in a single transaction, clearing `rooms.current_media_id`
    /// if it pointed to any deleted item.
    pub async fn remove_playlist_items(
        &self,
        room_id: Uuid,
        item_ids: &[Uuid],
    ) -> AppResult<usize> {
        if item_ids.is_empty() {
            return Ok(0);
        }
        let room_id_str = room_id.to_string();
        let now_str = Utc::now().to_rfc3339();
        let mut tx = self.pool.begin().await.map_err(map_sqlx_err)?;
        let mut deleted_total = 0usize;

        for chunk in item_ids.chunks(500) {
            let mut del_qb: sqlx::QueryBuilder<sqlx::Sqlite> =
                sqlx::QueryBuilder::new("DELETE FROM playlist_items WHERE room_id = ");
            del_qb.push_bind(room_id_str.clone());
            del_qb.push(" AND id IN (");
            let mut del_sep = del_qb.separated(", ");
            for id in chunk {
                del_sep.push_bind(id.to_string());
            }
            del_sep.push_unseparated(")");
            let res = del_qb
                .build()
                .execute(&mut *tx)
                .await
                .map_err(map_sqlx_err)?;
            deleted_total += res.rows_affected() as usize;

            if res.rows_affected() > 0 {
                let mut upd_qb: sqlx::QueryBuilder<sqlx::Sqlite> = sqlx::QueryBuilder::new(
                    "UPDATE rooms SET current_media_id = NULL, updated_at = ",
                );
                upd_qb.push_bind(now_str.clone());
                upd_qb.push(" WHERE id = ");
                upd_qb.push_bind(room_id_str.clone());
                upd_qb.push(" AND current_media_id IN (");
                let mut upd_sep = upd_qb.separated(", ");
                for id in chunk {
                    upd_sep.push_bind(id.to_string());
                }
                upd_sep.push_unseparated(")");
                upd_qb
                    .build()
                    .execute(&mut *tx)
                    .await
                    .map_err(map_sqlx_err)?;
            }
        }

        tx.commit().await.map_err(map_sqlx_err)?;
        Ok(deleted_total)
    }

    /// Reorders a room's playlist items according to `item_ids`.
    ///
    /// Any existing items omitted from `item_ids` are preserved and placed after the explicitly
    /// ordered items in their prior relative order.
    pub async fn reorder_playlist(
        &self,
        room_id: Uuid,
        item_ids: &[Uuid],
    ) -> AppResult<Vec<PlaylistItem>> {
        let existing = self.list_playlist(room_id).await?;
        let mut ordered_ids = Vec::with_capacity(existing.len());

        for id in item_ids {
            if existing.iter().any(|item| item.id == *id) && !ordered_ids.contains(id) {
                ordered_ids.push(*id);
            }
        }
        for item in &existing {
            if !ordered_ids.contains(&item.id) {
                ordered_ids.push(item.id);
            }
        }

        let mut tx = self.pool.begin().await.map_err(map_sqlx_err)?;
        for (idx, id) in ordered_ids.iter().enumerate() {
            sqlx::query("UPDATE playlist_items SET position = ? WHERE id = ? AND room_id = ?")
                .bind(idx as i64)
                .bind(id.to_string())
                .bind(room_id.to_string())
                .execute(&mut *tx)
                .await
                .map_err(map_sqlx_err)?;
        }
        tx.commit().await.map_err(map_sqlx_err)?;

        self.list_playlist(room_id).await
    }
}

fn row_to_room(row: &SqliteRow) -> AppResult<Room> {
    let password_hash: Option<String> = row.get("password_hash");
    let settings_json: String = row.get("settings_json");
    let settings: RoomSettings = serde_json::from_str(&settings_json)
        .map_err(|e| AppError::Storage(format!("corrupt rooms.settings_json: {e}")))?;
    let current_media_id = row
        .get::<Option<String>, _>("current_media_id")
        .map(|s| parse_uuid(&s, "rooms.current_media_id"))
        .transpose()?;

    Ok(Room {
        id: parse_uuid(&row.get::<String, _>("id"), "rooms.id")?,
        slug: row.get("slug"),
        name: row.get("name"),
        description: row.get("description"),
        owner_id: parse_uuid(&row.get::<String, _>("owner_id"), "rooms.owner_id")?,
        has_password: password_hash.is_some(),
        password_hash,
        settings,
        current_media_id,
        created_at: parse_dt(&row.get::<String, _>("created_at"), "rooms.created_at")?,
        updated_at: parse_dt(&row.get::<String, _>("updated_at"), "rooms.updated_at")?,
    })
}

fn row_to_playlist_item(row: &SqliteRow) -> AppResult<PlaylistItem> {
    let media_json: String = row.get("media_json");
    let media: MediaItem = serde_json::from_str(&media_json)
        .map_err(|e| AppError::Storage(format!("corrupt playlist_items.media_json: {e}")))?;
    let added_by = row
        .get::<Option<String>, _>("added_by")
        .map(|s| parse_uuid(&s, "playlist_items.added_by"))
        .transpose()?;

    Ok(PlaylistItem {
        id: parse_uuid(&row.get::<String, _>("id"), "playlist_items.id")?,
        room_id: parse_uuid(&row.get::<String, _>("room_id"), "playlist_items.room_id")?,
        position: row.get("position"),
        media,
        added_by,
        created_at: parse_dt(
            &row.get::<String, _>("created_at"),
            "playlist_items.created_at",
        )?,
    })
}

fn slugify(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut last_dash = true;
    for ch in input.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash {
            out.push('-');
            last_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    out
}
