use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Command;

use chrono::Utc;
use futures_util::StreamExt;
use velvet_common::{ContainerFormat, MediaProvider, PlaybackEngineHint, ProviderConfig, ProviderKind};
use velvet_providers::{
    BiliVideoId, BilibiliProvider, LocalProvider, RemuxOptions, alist_password_hash,
    convert_srt_to_vtt, detect_ffmpeg, engine_hint_for, extract_cookies_from_headers,
    parse_bilibili_id, parse_bilibili_page, sniff_bytes, sniff_file, spawn_remux,
};
use uuid::Uuid;

fn make_temp_dir(prefix: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("{prefix}-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn make_local_config(root: &std::path::Path) -> ProviderConfig {
    ProviderConfig {
        id: Uuid::new_v4(),
        name: "test-local".to_string(),
        kind: ProviderKind::Local,
        endpoint: root.to_string_lossy().into_owned(),
        options: BTreeMap::new(),
        enabled: true,
        created_at: Utc::now(),
        updated_at: Utc::now(),
    }
}

#[test]
fn sniff_fake_mkv_with_mp4_ftyp_magic_bytes() {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&[0x00, 0x00, 0x00, 0x18]);
    bytes.extend_from_slice(b"ftypisom");
    bytes.extend_from_slice(&[0x00, 0x00, 0x02, 0x00]);
    bytes.extend_from_slice(b"isomiso2mp41");

    let res = sniff_bytes(&bytes, Some("movie.mkv"));
    assert_eq!(res.format, ContainerFormat::Mp4);
    assert!(!res.needs_remux);
    assert_eq!(res.mime_type, "video/mp4");
    assert_eq!(engine_hint_for(&res), PlaybackEngineHint::Native);
    assert!(
        res.reason
            .as_deref()
            .is_some_and(|r| r.contains("overriding .mkv")),
        "unexpected reason: {:?}",
        res.reason
    );
}

#[test]
fn sniff_genuine_ebml_matroska_bytes() {
    let mut bytes = vec![0x1A, 0x45, 0xDF, 0xA3, 0x9F, 0x42, 0x86, 0x81, 0x01];
    bytes.extend_from_slice(&[0x42, 0x82, 0x88]); // DocType element + VINT len 8
    bytes.extend_from_slice(b"matroska");

    let res = sniff_bytes(&bytes, Some("video.mkv"));
    assert_eq!(res.format, ContainerFormat::Mkv);
    assert!(res.needs_remux);
    assert_eq!(engine_hint_for(&res), PlaybackEngineHint::ProxyRemux);
}

#[test]
fn sniff_webm_flv_hls_dash_mpegts() {
    // WebM
    let mut webm = vec![0x1A, 0x45, 0xDF, 0xA3, 0x42, 0x82, 0x84];
    webm.extend_from_slice(b"webm");
    let res = sniff_bytes(&webm, Some("clip.webm"));
    assert_eq!(res.format, ContainerFormat::WebM);
    assert!(!res.needs_remux);

    // FLV
    let res = sniff_bytes(b"FLV\x01\x05\x00\x00\x00\x09", Some("stream.flv"));
    assert_eq!(res.format, ContainerFormat::Flv);
    assert!(!res.needs_remux);
    assert_eq!(engine_hint_for(&res), PlaybackEngineHint::MpegtsJs);

    // HLS
    let res = sniff_bytes(b"#EXTM3U\n#EXT-X-VERSION:3\n", Some("live.m3u8"));
    assert_eq!(res.format, ContainerFormat::Hls);
    assert!(!res.needs_remux);
    assert_eq!(engine_hint_for(&res), PlaybackEngineHint::HlsJs);

    // DASH
    let res = sniff_bytes(
        b"<?xml version=\"1.0\"?><MPD type=\"static\"></MPD>",
        Some("manifest.mpd"),
    );
    assert_eq!(res.format, ContainerFormat::Dash);
    assert!(!res.needs_remux);
    assert_eq!(engine_hint_for(&res), PlaybackEngineHint::DashJs);

    // MPEG-TS
    let mut ts = vec![0u8; 188 * 3];
    ts[0] = 0x47;
    ts[188] = 0x47;
    ts[376] = 0x47;
    let res = sniff_bytes(&ts, Some("channel.ts"));
    assert_eq!(res.format, ContainerFormat::MpegTs);
    assert!(!res.needs_remux);
}

#[tokio::test]
async fn local_provider_lists_and_blocks_traversal() {
    let dir = make_temp_dir("velvet-local-test");
    let sub = dir.join("movies");
    std::fs::create_dir_all(&sub).expect("create subdir");

    // Fake .mkv containing MP4 ftyp bytes
    let fake_mkv = sub.join("fake.mkv");
    std::fs::write(&fake_mkv, b"\x00\x00\x00\x18ftypisom\x00\x00\x02\x00isom").expect("write fake");
    // Sidecar subtitle
    let sidecar = sub.join("fake.vtt");
    std::fs::write(&sidecar, "WEBVTT\n\n").expect("write vtt");

    let provider = LocalProvider::new();
    let cfg = make_local_config(&dir);

    let root_entries = provider.list_dir(&cfg, "").await.expect("list root");
    assert_eq!(root_entries.len(), 1);
    assert!(root_entries[0].is_dir);
    assert_eq!(root_entries[0].name, "movies");

    let resolved = provider.resolve(&cfg, "movies/fake.mkv").await.expect("resolve fake mkv");
    assert_eq!(resolved.sniff.format, ContainerFormat::Mp4);
    assert!(!resolved.sniff.needs_remux);
    assert_eq!(resolved.subtitles.len(), 1);

    // Traversal attempts must be rejected
    assert!(provider.resolve(&cfg, "../etc/passwd").await.is_err());
    assert!(provider.list_dir(&cfg, "movies/../../").await.is_err());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn srt_to_vtt_conversion() {
    let srt = "1\r\n00:00:01,250 --> 00:00:04,500\r\nHello world!\r\n\r\n2\r\n00:00:05,000 --> 00:00:08,123\r\nSecond line\r\n";
    let vtt = convert_srt_to_vtt(srt);
    assert!(vtt.starts_with("WEBVTT\n\n"));
    assert!(vtt.contains("00:00:01.250 --> 00:00:04.500"));
    assert!(vtt.contains("00:00:05.000 --> 00:00:08.123"));
    assert!(!vtt.contains("\r\n"));
}

#[test]
fn bilibili_id_parser() {
    assert_eq!(
        parse_bilibili_id("https://www.bilibili.com/video/BV1xx411c7mD?p=2"),
        Some(BiliVideoId::Bvid("BV1xx411c7mD".to_string()))
    );
    assert_eq!(
        parse_bilibili_id("https://www.bilibili.com/video/av170001"),
        Some(BiliVideoId::Aid(170001))
    );
    assert_eq!(parse_bilibili_id("not-a-video"), None);
}

#[test]
fn alist_password_hash_matches_sha256_salted() {
    // Expected SHA-256 hex of "secret-https://github.com/alist-org/alist"
    let hash = alist_password_hash("secret");
    assert_eq!(hash.len(), 64);
    assert!(hash.chars().all(|c| c.is_ascii_hexdigit()));
    assert_eq!(hash, alist_password_hash("secret"));
    assert_ne!(hash, alist_password_hash("other"));
    assert_eq!(
        alist_password_hash("secret"),
        "8a119a191d7f34278647d21217ff550a9f6748d48a6952379405487747a840c3"
    );
}

#[test]
fn extract_cookies_joins_name_value_pairs() {
    let mut headers = reqwest::header::HeaderMap::new();
    headers.append(
        reqwest::header::SET_COOKIE,
        "SESSDATA=abc123; Path=/; Domain=.bilibili.com; HttpOnly"
            .parse()
            .unwrap(),
    );
    headers.append(
        reqwest::header::SET_COOKIE,
        "bili_jct=xyz789; Path=/; Secure".parse().unwrap(),
    );
    headers.append(
        reqwest::header::SET_COOKIE,
        "DedeUserID=42".parse().unwrap(),
    );

    assert_eq!(
        extract_cookies_from_headers(&headers),
        "SESSDATA=abc123; bili_jct=xyz789; DedeUserID=42"
    );
    assert_eq!(
        extract_cookies_from_headers(&reqwest::header::HeaderMap::new()),
        ""
    );
}

#[test]
fn bilibili_page_parser() {
    assert_eq!(
        parse_bilibili_page("https://www.bilibili.com/video/BV1xx411c7mD?p=3&t=12"),
        Some(3)
    );
    assert_eq!(
        parse_bilibili_page("https://www.bilibili.com/video/BV1xx411c7mD?spm_id=1&p=2#reply"),
        Some(2)
    );
    assert_eq!(parse_bilibili_page("BV1xx411c7mD?p=4"), Some(4));
    assert_eq!(parse_bilibili_page("BV1xx411c7mD?p=0"), None);
    assert_eq!(
        parse_bilibili_page("https://www.bilibili.com/video/BV1xx411c7mD"),
        None
    );
}

#[tokio::test]
async fn bilibili_fetch_account_info_empty_cookie_is_logged_out() {
    let provider = BilibiliProvider::new();
    let info = provider
        .fetch_account_info("")
        .await
        .expect("empty cookie should succeed without network");
    assert!(!info.logged_in);
    assert!(info.mid.is_none());
    assert!(info.uname.is_none());
    assert!(info.face.is_none());
    assert!(!info.is_vip);
    assert!(info.vip_label.is_none());
}

#[tokio::test]
async fn real_ffmpeg_remux_synthetic_mkv_starts_with_ftyp_mp4() {
    let caps = detect_ffmpeg().expect("ffmpeg should be installed");
    let dir = make_temp_dir("velvet-remux-test");
    let mkv_path = dir.join("sample.mkv");

    // Generate a tiny 1-second synthetic Matroska file with video + audio.
    let status = Command::new(&caps.ffmpeg_path)
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc=duration=1:size=160x120:rate=10",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=1",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-y",
        ])
        .arg(&mkv_path)
        .status()
        .expect("run ffmpeg to generate sample.mkv");
    assert!(status.success(), "ffmpeg sample generation failed");

    // Verify sniff detects real MKV.
    let sniff = sniff_file(&mkv_path).await.expect("sniff sample.mkv");
    assert_eq!(sniff.format, ContainerFormat::Mkv);
    assert!(sniff.needs_remux);

    // Spawn remux stream and verify output starts with valid ISO BMFF ftyp MP4 header.
    let mut stream = spawn_remux(RemuxOptions::new(mkv_path.to_string_lossy().into_owned()))
        .expect("spawn remux");
    let mut collected = Vec::new();
    while collected.len() < 16 {
        match stream.next().await {
            Some(Ok(chunk)) => collected.extend_from_slice(&chunk),
            Some(Err(e)) => panic!("remux stream error: {e}"),
            None => break,
        }
    }
    stream.terminate().await;

    assert!(
        collected.len() >= 8 && &collected[4..8] == b"ftyp",
        "expected fragmented MP4 starting with ftyp, got {:?}",
        &collected[..collected.len().min(16)]
    );

    let _ = std::fs::remove_dir_all(&dir);
}
