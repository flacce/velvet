use std::collections::BTreeMap;
use std::time::Duration;

use chrono::Utc;
use sqlx::Row;
use velvet_common::{
    AddPlaylistItemRequest, CreateProviderRequest, CreateRoomRequest, DEFAULT_ADMIN_USER,
    DanmakuItem, DanmakuMode, MediaKind, ProviderKind, RoomSettings, UpdateProviderRequest,
    UpdateRoomRequest, UserRole,
};
use velvet_storage::{JwtService, Storage, hash_password, verify_password};
use uuid::Uuid;

fn make_danmaku(room_id: Uuid, media_id: Option<Uuid>, time_secs: f64, text: &str) -> DanmakuItem {
    DanmakuItem {
        id: Uuid::now_v7(),
        room_id,
        media_id,
        sender_id: None,
        sender_name: "tester".to_string(),
        text: text.to_string(),
        time_secs,
        mode: DanmakuMode::Scroll,
        color: "#ffffff".to_string(),
        created_at: Utc::now(),
    }
}

#[tokio::test]
async fn wal_mode_and_idempotent_migrations() {
    let dir = std::env::temp_dir().join(format!("velvet-storage-test-{}", Uuid::now_v7()));
    std::fs::create_dir_all(&dir).unwrap();
    let db_path = dir.join("test.db");

    let storage = Storage::open(db_path.to_str().unwrap()).await.unwrap();
    // Calling migrate again must be idempotent.
    storage.migrate().await.unwrap();

    let mode: String = sqlx::query("PRAGMA journal_mode;")
        .fetch_one(storage.pool())
        .await
        .unwrap()
        .get(0);
    assert_eq!(mode.to_lowercase(), "wal");

    let fk: i64 = sqlx::query("PRAGMA foreign_keys;")
        .fetch_one(storage.pool())
        .await
        .unwrap()
        .get(0);
    assert_eq!(fk, 1);

    storage.close().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn argon2_hash_and_verify() {
    let hash = hash_password("s3cr3t-p@ssw0rd").unwrap();
    assert!(hash.starts_with("$argon2"));
    assert!(verify_password("s3cr3t-p@ssw0rd", &hash).unwrap());
    assert!(!verify_password("wrong-password", &hash).unwrap());
    assert!(hash_password("").is_err());
}

#[tokio::test]
async fn jwt_sign_verify_and_secret_persistence() {
    let storage = Storage::open_in_memory().await.unwrap();
    let s1 = storage.get_or_create_jwt_secret(None).await.unwrap();
    let s2 = storage.get_or_create_jwt_secret(None).await.unwrap();
    assert_eq!(s1, s2);
    assert_eq!(s1.len(), 64);

    let override_secret = storage
        .get_or_create_jwt_secret(Some("custom-secret"))
        .await
        .unwrap();
    assert_eq!(override_secret, "custom-secret");

    let pw_hash = hash_password("pw").unwrap();
    let user = storage
        .create_user("alice", &pw_hash, UserRole::Admin, None, None)
        .await
        .unwrap();

    let jwt = JwtService::new(&s1, Duration::from_secs(3600)).unwrap();
    let (token, exp) = jwt.sign(&user).unwrap();
    assert!(exp > Utc::now().timestamp());

    let claims = jwt.verify(&token).unwrap();
    assert_eq!(claims.sub, user.id);
    assert_eq!(claims.username, "alice");
    assert_eq!(claims.role, UserRole::Admin);

    let wrong_jwt = JwtService::new("different-secret", Duration::from_secs(3600)).unwrap();
    assert!(wrong_jwt.verify(&token).is_err());
}

#[tokio::test]
async fn default_admin_seeding_and_cli_reset() {
    let storage = Storage::open_in_memory().await.unwrap();
    let generated = storage.seed_default_admin(None, None).await.unwrap();
    let pw = generated.expect("empty DB should return generated admin password");

    let root = storage
        .find_user_by_username(DEFAULT_ADMIN_USER)
        .await
        .unwrap()
        .expect("root user must exist");
    assert_eq!(root.role, UserRole::Admin);
    assert!(verify_password(&pw, &root.password_hash).unwrap());

    // Second seed is a no-op.
    assert!(storage.seed_default_admin(None, None).await.unwrap().is_none());
    assert_eq!(storage.count_users().await.unwrap(), 1);

    // Case-insensitive lookup and upsert_admin_password.
    let updated = storage
        .upsert_admin_password("ROOT", "new-cli-pass")
        .await
        .unwrap();
    assert_eq!(updated.id, root.id);
    assert!(verify_password("new-cli-pass", &updated.password_hash).unwrap());

    // Configured password seeding on fresh DB returns None.
    let fresh = Storage::open_in_memory().await.unwrap();
    assert!(
        fresh
            .seed_default_admin(Some("admin"), Some("fixed-pass"))
            .await
            .unwrap()
            .is_none()
    );
    let admin = fresh
        .find_user_by_username("admin")
        .await
        .unwrap()
        .expect("configured admin must exist");
    assert!(verify_password("fixed-pass", &admin.password_hash).unwrap());

    // Reset password helper.
    let reset = fresh
        .reset_user_password("admin", "rotated-pass")
        .await
        .unwrap();
    assert!(verify_password("rotated-pass", &reset.password_hash).unwrap());
}

#[tokio::test]
async fn rooms_playlist_and_providers_crud() {
    let storage = Storage::open_in_memory().await.unwrap();
    storage
        .seed_default_admin(None, Some("rootpw"))
        .await
        .unwrap();
    let owner = storage
        .find_user_by_username(DEFAULT_ADMIN_USER)
        .await
        .unwrap()
        .unwrap();
    let cohost = storage
        .create_user("bob", &hash_password("bobpw").unwrap(), UserRole::User, None, None)
        .await
        .unwrap();

    // Room create & fetch
    let room = storage
        .create_room(
            owner.id,
            &CreateRoomRequest {
                name: "Anime Night!".to_string(),
                slug: Some("anime-night".to_string()),
                description: Some("Weekly watch party".to_string()),
                password: Some("room-secret".to_string()),
                settings: RoomSettings::default(),
            },
        )
        .await
        .unwrap();
    assert!(room.has_password);
    assert!(verify_password("room-secret", room.password_hash.as_deref().unwrap()).unwrap());
    assert!(storage.get_room_by_slug("ANIME-NIGHT").await.unwrap().is_some());

    // Playlist add, reorder, summary
    let p1 = storage
        .add_playlist_item(
            room.id,
            &AddPlaylistItemRequest {
                title: "Ep 1".to_string(),
                kind: MediaKind::Video,
                provider_id: None,
                provider_kind: ProviderKind::Direct,
                source: "https://example.com/1.mp4".to_string(),
                duration_secs: Some(1440.0),
                thumbnail: None,
                headers: BTreeMap::new(),
                subtitles: vec![],
            },
            Some(owner.id),
        )
        .await
        .unwrap();
    let p2 = storage
        .add_playlist_item(
            room.id,
            &AddPlaylistItemRequest {
                title: "Ep 2".to_string(),
                kind: MediaKind::Video,
                provider_id: None,
                provider_kind: ProviderKind::Direct,
                source: "https://example.com/2.mp4".to_string(),
                duration_secs: Some(1440.0),
                thumbnail: None,
                headers: BTreeMap::new(),
                subtitles: vec![],
            },
            Some(owner.id),
        )
        .await
        .unwrap();
    let p3 = storage
        .add_playlist_item(
            room.id,
            &AddPlaylistItemRequest {
                title: "Ep 3".to_string(),
                kind: MediaKind::Video,
                provider_id: None,
                provider_kind: ProviderKind::Direct,
                source: "https://example.com/3.mp4".to_string(),
                duration_secs: Some(1440.0),
                thumbnail: None,
                headers: BTreeMap::new(),
                subtitles: vec![],
            },
            Some(owner.id),
        )
        .await
        .unwrap();

    // Omitted p1 must be appended at the end.
    let reordered = storage.reorder_playlist(room.id, &[p3.id, p2.id]).await.unwrap();
    assert_eq!(reordered.len(), 3);
    assert_eq!(reordered[0].id, p3.id);
    assert_eq!(reordered[1].id, p2.id);
    assert_eq!(reordered[2].id, p1.id);

    storage
        .update_room_current_media(room.id, Some(p2.id))
        .await
        .unwrap();
    let summaries = storage.list_room_summaries().await.unwrap();
    assert_eq!(summaries.len(), 1);
    assert_eq!(summaries[0].current_media_title.as_deref(), Some("Ep 2"));

    // Update room settings, clear password, transfer owner
    let new_settings = RoomSettings {
        allow_guest_control: true,
        ..RoomSettings::default()
    };
    let updated_room = storage
        .update_room(
            room.id,
            &UpdateRoomRequest {
                name: Some("Updated Room".to_string()),
                clear_password: Some(true),
                settings: Some(new_settings),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(!updated_room.has_password);
    assert!(updated_room.settings.allow_guest_control);
    storage.update_room_owner(room.id, cohost.id).await.unwrap();
    assert_eq!(storage.get_room(room.id).await.unwrap().unwrap().owner_id, cohost.id);

    // Removing current media clears rooms.current_media_id
    assert!(storage.remove_playlist_item(room.id, p2.id).await.unwrap());
    assert_eq!(storage.get_room(room.id).await.unwrap().unwrap().current_media_id, None);

    // Providers CRUD
    let mut opts = BTreeMap::new();
    opts.insert("token".to_string(), "abc".to_string());
    let provider = storage
        .create_provider(&CreateProviderRequest {
            name: "Main AList".to_string(),
            kind: ProviderKind::Alist,
            endpoint: "https://alist.example.com".to_string(),
            options: opts,
            enabled: true,
        })
        .await
        .unwrap();
    assert_eq!(storage.list_providers().await.unwrap().len(), 1);

    let updated_provider = storage
        .update_provider(
            provider.id,
            &UpdateProviderRequest {
                name: Some("Backup AList".to_string()),
                enabled: Some(false),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(updated_provider.name, "Backup AList");
    assert!(!updated_provider.enabled);
    assert!(storage.delete_provider(provider.id).await.unwrap());
    assert!(storage.get_provider(provider.id).await.unwrap().is_none());

    // Delete room cascades
    assert!(storage.delete_room(room.id).await.unwrap());
    assert!(storage.list_playlist(room.id).await.unwrap().is_empty());
}

#[tokio::test]
async fn danmaku_persistence_and_btree_cursor_range_queries() {
    let storage = Storage::open_in_memory().await.unwrap();
    storage
        .seed_default_admin(None, Some("rootpw"))
        .await
        .unwrap();
    let owner = storage
        .find_user_by_username(DEFAULT_ADMIN_USER)
        .await
        .unwrap()
        .unwrap();
    let room = storage
        .create_room(
            owner.id,
            &CreateRoomRequest {
                name: "Danmaku Room".to_string(),
                slug: None,
                description: None,
                password: None,
                settings: RoomSettings::default(),
            },
        )
        .await
        .unwrap();

    let media_a = Uuid::now_v7();
    let media_b = Uuid::now_v7();

    let d1 = make_danmaku(room.id, Some(media_a), 5.0, "early");
    let d2 = make_danmaku(room.id, Some(media_a), 10.5, "mid-a1");
    let d3 = make_danmaku(room.id, Some(media_b), 12.0, "mid-b");
    let d4 = make_danmaku(room.id, Some(media_a), 15.25, "mid-a2");
    let d5 = make_danmaku(room.id, Some(media_a), 30.0, "late");

    for d in [&d1, &d2, &d3, &d4, &d5] {
        storage.insert_danmaku(d).await.unwrap();
    }

    // SQL range query
    let db_range = storage
        .query_danmaku(room.id, Some(media_a), Some(10.0), Some(20.0), None)
        .await
        .unwrap();
    assert_eq!(db_range.len(), 2);
    assert_eq!(db_range[0].text, "mid-a1");
    assert_eq!(db_range[1].text, "mid-a2");

    // In-memory BTreeMap cursor index
    let mut index = storage.load_danmaku_index(room.id, None).await.unwrap();
    assert_eq!(index.len(), 5);

    let all_mid = index.query_range(Some(10.5), Some(15.25), None, None);
    assert_eq!(all_mid.len(), 3);

    let filtered = index.query_range(Some(10.0), Some(20.0), Some(media_a), None);
    assert_eq!(filtered.len(), 2);
    assert_eq!(filtered[0].id, d2.id);
    assert_eq!(filtered[1].id, d4.id);

    let limited = index.query_range(None, None, Some(media_a), Some(2));
    assert_eq!(limited.len(), 2);
    assert_eq!(limited[0].id, d1.id);
    assert_eq!(limited[1].id, d2.id);

    assert!(index.query_range(Some(20.0), Some(10.0), None, None).is_empty());
    assert!(index.query_range(Some(0.0), Some(1.0), None, None).is_empty());
    assert_eq!(index.latest_at_or_before(14.0).unwrap().id, d3.id);

    assert!(index.remove(d2.time_secs, d2.id).is_some());
    assert_eq!(index.len(), 4);

    assert!(storage.delete_danmaku(d1.id).await.unwrap());
    assert_eq!(storage.delete_room_danmaku(room.id).await.unwrap(), 4);
}
