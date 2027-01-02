//! Real-time watch-together room hub, playback clock synchronization, WebSocket fan-out,
//! and HTTP `206 Partial Content` streaming reverse proxy.

#![feature(sync_nonpoison, nonpoison_mutex)]

pub mod proxy;
pub mod room;
pub mod ws;

pub use proxy::{
    ByteRange, RangeNotSatisfiable, STREAM_CHUNK_SIZE, guess_content_type,
    is_client_disconnect_error, parse_range_header, proxy_http_stream,
    proxy_http_stream_with_fallback, proxy_http_stream_with_fallback_and_type,
    proxy_http_stream_with_type, serve_local_file_range, serve_local_file_range_with_type,
    stream_async_reader,
};
pub use room::{
    DEFAULT_BROADCAST_CAPACITY, JoinOutcome, RoomChannel, RoomHub, RoomState, now_unix_ms,
    project_position_with_rtt,
};
pub use velvet_common::{AppError, AppResult, WsClientMsg, WsServerMsg};
pub use ws::{handle_ws_connection, handle_ws_with_channel};

#[cfg(test)]
mod tests {
    use super::*;
    use http::header::{ACCEPT_RANGES, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, RANGE};
    use http::{HeaderMap, HeaderValue, StatusCode};
    use http_body_util::BodyExt;
    use velvet_common::models::{DanmakuMode, MediaItem, MediaKind, PlaybackState, ProviderKind, RoomSettings};
    use uuid::Uuid;

    #[test]
    fn range_header_parsing_cases() {
        // Absent or empty -> None
        assert_eq!(parse_range_header(None, 100).unwrap(), None);
        assert_eq!(parse_range_header(Some("   "), 100).unwrap(), None);

        // Bounded range
        assert_eq!(
            parse_range_header(Some("bytes=0-9"), 100).unwrap(),
            Some(ByteRange { start: 0, end: 9 })
        );
        // Bounded range exceeding EOF clamps end
        assert_eq!(
            parse_range_header(Some("bytes=90-999"), 100).unwrap(),
            Some(ByteRange { start: 90, end: 99 })
        );
        // Open-ended range
        assert_eq!(
            parse_range_header(Some("bytes=50-"), 100).unwrap(),
            Some(ByteRange { start: 50, end: 99 })
        );
        // Suffix range
        assert_eq!(
            parse_range_header(Some("bytes=-10"), 100).unwrap(),
            Some(ByteRange { start: 90, end: 99 })
        );
        // Suffix larger than file returns entire file
        assert_eq!(
            parse_range_header(Some("bytes=-500"), 100).unwrap(),
            Some(ByteRange { start: 0, end: 99 })
        );

        // Invalid / unsatisfiable cases
        assert!(parse_range_header(Some("bytes=100-"), 100).is_err());
        assert!(parse_range_header(Some("bytes=50-40"), 100).is_err());
        assert!(parse_range_header(Some("bytes=-0"), 100).is_err());
        assert!(parse_range_header(Some("bytes=-"), 100).is_err());
        assert!(parse_range_header(Some("items=0-5"), 100).is_err());
        assert!(parse_range_header(Some("bytes=0-1,2-3"), 100).is_err());
        assert!(parse_range_header(Some("bytes=0-0"), 0).is_err());

        let resp = parse_range_header(Some("bytes=200-300"), 100)
            .unwrap_err()
            .into_response(100);
        assert_eq!(resp.status(), StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(
            resp.headers().get(CONTENT_RANGE).unwrap(),
            "bytes */100"
        );
    }

    #[test]
    fn room_join_leave_and_auto_host_transfer() {
        let hub = RoomHub::new();
        let ch = hub.get_or_create("room-1", Uuid::new_v4(), RoomSettings::default());

        let alice = ch.join(Some(Uuid::new_v4()), "alice".into()).unwrap();
        assert!(alice.member.is_host);
        assert_eq!(ch.host_session_id(), Some(alice.session_id));

        let bob = ch.join(Some(Uuid::new_v4()), "bob".into()).unwrap();
        assert!(!bob.member.is_host);
        assert_eq!(ch.member_count(), 2);

        let mut rx = ch.subscribe();
        let removed = ch.leave(alice.session_id).unwrap();
        assert_eq!(removed.username, "alice");
        assert_eq!(ch.host_session_id(), Some(bob.session_id));

        let left_msg = rx.try_recv().unwrap();
        assert!(matches!(left_msg, WsServerMsg::MemberLeft { .. }));

        let host_changed = rx.try_recv().unwrap();
        assert!(matches!(
            host_changed,
            WsServerMsg::HostChanged {
                new_host_session_id,
                ..
            } if new_host_session_id == bob.session_id
        ));

        ch.leave(bob.session_id);
        assert!(ch.is_empty());
        assert!(hub.remove_if_empty("room-1"));
        assert_eq!(hub.room_count(), 0);
    }

    #[test]
    fn playback_transitions_and_permission_rejection() {
        let hub = RoomHub::new();
        let ch = hub.get_or_create(
            "sync-room",
            Uuid::new_v4(),
            RoomSettings {
                allow_guest_control: false,
                ..RoomSettings::default()
            },
        );

        let host = ch.join(None, "host".into()).unwrap();
        let guest = ch.join(None, "guest".into()).unwrap();
        let mut rx = ch.subscribe();

        // Guest rejected when allow_guest_control is false
        let denied = ch.handle_message_at(
            guest.session_id,
            WsClientMsg::Play {
                position_secs: Some(5.0),
            },
            1_000,
        );
        assert_eq!(denied.len(), 1);
        assert!(matches!(&denied[0], WsServerMsg::Error { code, .. } if code == "FORBIDDEN"));

        // Host Play at t=1000
        let replies = ch.handle_message_at(
            host.session_id,
            WsClientMsg::Play {
                position_secs: Some(10.0),
            },
            1_000,
        );
        assert!(replies.is_empty());
        let st = ch.snapshot_state();
        assert!(st.playing);
        assert!((st.position_secs - 10.0).abs() < 1e-6);
        assert_eq!(st.revision, 1);

        // RTT projection check (+1000ms server elapsed, 200ms RTT -> +100ms one-way)
        let projected = project_position_with_rtt(&st, 2_000, 200);
        assert!((projected - 11.1).abs() < 1e-6);

        // Host SetRate at t=3000 (2s elapsed -> position becomes 12.0, rate 2.0)
        ch.handle_message_at(
            host.session_id,
            WsClientMsg::SetRate { playback_rate: 2.0 },
            3_000,
        );
        let st2 = ch.snapshot_state();
        assert!((st2.position_secs - 12.0).abs() < 1e-6);
        assert!((st2.playback_rate - 2.0).abs() < 1e-6);

        // Host Pause at t=4500 (1.5s * 2.0x = +3.0s -> 15.0)
        ch.handle_message_at(
            host.session_id,
            WsClientMsg::Pause {
                position_secs: None,
            },
            4_500,
        );
        let st3 = ch.snapshot_state();
        assert!(!st3.playing);
        assert!((st3.position_secs - 15.0).abs() < 1e-6);

        // Host Seek
        ch.handle_message_at(
            host.session_id,
            WsClientMsg::Seek {
                position_secs: 42.5,
            },
            5_000,
        );
        assert!((ch.snapshot_state().position_secs - 42.5).abs() < 1e-6);

        // Drain broadcast channel and confirm StateSync frames arrived
        let mut sync_count = 0;
        while let Ok(msg) = rx.try_recv() {
            if matches!(msg, WsServerMsg::StateSync { .. }) {
                sync_count += 1;
            }
        }
        assert_eq!(sync_count, 4);

        // Ping/Pong
        let pong = ch.handle_message_at(
            guest.session_id,
            WsClientMsg::Ping { client_time_ms: 123 },
            999,
        );
        assert_eq!(
            pong,
            vec![WsServerMsg::Pong {
                client_time_ms: 123,
                server_time_ms: 999
            }]
        );
    }

    #[test]
    fn chat_danmaku_and_media_broadcast() {
        let hub = RoomHub::new();
        let ch = hub.get_or_create("chat-room", Uuid::new_v4(), RoomSettings::default());
        let host = ch.join(Some(Uuid::new_v4()), "host".into()).unwrap();
        let mut rx = ch.subscribe();

        ch.handle_message_at(
            host.session_id,
            WsClientMsg::Chat {
                text: "hello room".into(),
            },
            1_000,
        );
        assert!(matches!(rx.try_recv().unwrap(), WsServerMsg::Chat { text, .. } if text == "hello room"));
        assert_eq!(ch.recent_chat().len(), 1);

        ch.handle_message_at(
            host.session_id,
            WsClientMsg::Danmaku {
                text: "nice!".into(),
                time_secs: 12.5,
                mode: DanmakuMode::Top,
                color: "#00ff00".into(),
            },
            1_500,
        );
        assert!(matches!(rx.try_recv().unwrap(), WsServerMsg::Danmaku { item } if item.text == "nice!"));
        assert_eq!(ch.danmaku_in_range(10.0, 15.0).len(), 1);
        assert_eq!(ch.danmaku_in_range(20.0, 30.0).len(), 0);

        let media = MediaItem {
            id: Uuid::new_v4(),
            title: "demo.mp4".into(),
            kind: MediaKind::Video,
            provider_id: None,
            provider_kind: ProviderKind::Local,
            source: "/demo.mp4".into(),
            duration_secs: Some(60.0),
            thumbnail: None,
            headers: Default::default(),
            subtitles: Vec::new(),
            sniff: None,
        };
        ch.handle_message_at(
            host.session_id,
            WsClientMsg::SetMedia {
                playlist_item_id: None,
                media: Some(Box::new(media.clone())),
            },
            2_000,
        );
        assert!(matches!(rx.try_recv().unwrap(), WsServerMsg::MediaChanged { media: Some(m), .. } if m == media));
    }

    #[test]
    fn rtt_projection_math() {
        let state = PlaybackState {
            media: None,
            playing: true,
            position_secs: 20.0,
            playback_rate: 1.5,
            updated_at_ms: 10_000,
            revision: 1,
        };
        // 2000ms elapsed + 100ms one-way (200ms RTT) = 2.1s * 1.5 = +3.15s
        let pos = project_position_with_rtt(&state, 12_000, 200);
        assert!((pos - 23.15).abs() < 1e-6);

        let paused = PlaybackState {
            playing: false,
            ..state
        };
        assert!((project_position_with_rtt(&paused, 12_000, 500) - 20.0).abs() < 1e-6);
    }

    #[tokio::test]
    async fn local_file_partial_content_response() {
        let temp_path = std::env::temp_dir().join(format!("velvet_rt_test_{}.mp4", Uuid::new_v4()));
        let content: Vec<u8> = (0u8..100).collect();
        tokio::fs::write(&temp_path, &content).await.unwrap();

        // Bounded range: bytes=10-29
        let mut headers = HeaderMap::new();
        headers.insert(RANGE, HeaderValue::from_static("bytes=10-29"));
        let resp = serve_local_file_range(&temp_path, &headers).await;
        assert_eq!(resp.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(resp.headers().get(ACCEPT_RANGES).unwrap(), "bytes");
        assert_eq!(resp.headers().get(CONTENT_TYPE).unwrap(), "video/mp4");
        assert_eq!(resp.headers().get(CONTENT_RANGE).unwrap(), "bytes 10-29/100");
        assert_eq!(resp.headers().get(CONTENT_LENGTH).unwrap(), "20");
        let body = resp.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(&body[..], &content[10..30]);

        // Suffix range: bytes=-10
        let mut suffix_headers = HeaderMap::new();
        suffix_headers.insert(RANGE, HeaderValue::from_static("bytes=-10"));
        let resp = serve_local_file_range(&temp_path, &suffix_headers).await;
        assert_eq!(resp.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(resp.headers().get(CONTENT_RANGE).unwrap(), "bytes 90-99/100");
        let body = resp.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(&body[..], &content[90..100]);

        // Invalid range: 416
        let mut bad_headers = HeaderMap::new();
        bad_headers.insert(RANGE, HeaderValue::from_static("bytes=500-600"));
        let resp = serve_local_file_range(&temp_path, &bad_headers).await;
        assert_eq!(resp.status(), StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(resp.headers().get(CONTENT_RANGE).unwrap(), "bytes */100");

        let _ = tokio::fs::remove_file(&temp_path).await;
    }

    #[tokio::test]
    async fn stream_async_reader_pipes_bytes() {
        let data = b"fmp4-chunk-payload".to_vec();
        let cursor = std::io::Cursor::new(data.clone());
        let resp = stream_async_reader(cursor, "video/mp4");
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(resp.headers().get(CONTENT_TYPE).unwrap(), "video/mp4");
        let body = resp.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(&body[..], &data[..]);
    }
}
