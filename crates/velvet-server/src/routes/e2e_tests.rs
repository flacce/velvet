//! End-to-end integration tests over an ephemeral `127.0.0.1:0` HTTP/WebSocket listener.

use std::net::SocketAddr;
use std::time::Duration;

use http::StatusCode;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use velvet_common::{DEFAULT_JWT_TTL, WsClientMsg, WsServerMsg};
use velvet_storage::{JwtService, Storage};

use crate::routes::build_router;
use crate::state::AppState;

struct TestServer {
    addr: SocketAddr,
    task: JoinHandle<()>,
}

impl TestServer {
    async fn spawn(allow_registration: bool) -> Self {
        let storage = Storage::open_in_memory()
            .await
            .expect("open in-memory storage");
        let jwt = JwtService::new("test-secret-for-e2e-suite", DEFAULT_JWT_TTL)
            .expect("init jwt service");
        let state = AppState::new(storage, jwt, allow_registration);
        let app = build_router(state);

        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind ephemeral listener");
        let addr = listener.local_addr().expect("local addr");
        let task = tokio::spawn(async move {
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .expect("serve test app");
        });

        Self { addr, task }
    }

    fn url(&self, path: &str) -> String {
        format!("http://{}{}", self.addr, path)
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct WsClient {
    stream: TcpStream,
    buf: Vec<u8>,
}

impl WsClient {
    async fn connect(addr: SocketAddr, path_and_query: &str) -> Self {
        let mut stream = TcpStream::connect(addr).await.expect("tcp connect");
        let req = format!(
            "GET {path_and_query} HTTP/1.1\r\n\
             Host: {addr}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
             Sec-WebSocket-Version: 13\r\n\r\n"
        );
        stream.write_all(req.as_bytes()).await.expect("send upgrade");

        let mut buf = Vec::with_capacity(512);
        let mut tmp = [0u8; 256];
        let header_end = loop {
            let n = stream.read(&mut tmp).await.expect("read upgrade response");
            assert!(n > 0, "unexpected EOF during WS handshake");
            buf.extend_from_slice(&tmp[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
        };
        let header_str = String::from_utf8_lossy(&buf[..header_end]).into_owned();
        assert!(
            header_str.starts_with("HTTP/1.1 101"),
            "expected 101 Switching Protocols, got: {header_str}"
        );
        buf.drain(..header_end);
        Self { stream, buf }
    }

    async fn read_exact_buf(&mut self, out: &mut [u8]) {
        let mut filled = 0;
        if !self.buf.is_empty() {
            let take = out.len().min(self.buf.len());
            out[..take].copy_from_slice(&self.buf[..take]);
            self.buf.drain(..take);
            filled = take;
        }
        if filled < out.len() {
            self.stream
                .read_exact(&mut out[filled..])
                .await
                .expect("read ws bytes");
        }
    }

    async fn send_text(&mut self, text: &str) {
        let payload = text.as_bytes();
        let mask = [0x12u8, 0x34, 0x56, 0x78];
        let mut frame = Vec::with_capacity(payload.len() + 14);
        frame.push(0x81); // FIN + text opcode
        if payload.len() <= 125 {
            frame.push(0x80 | payload.len() as u8);
        } else if payload.len() <= u16::MAX as usize {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        } else {
            frame.push(0x80 | 127);
            frame.extend_from_slice(&(payload.len() as u64).to_be_bytes());
        }
        frame.extend_from_slice(&mask);
        for (i, &b) in payload.iter().enumerate() {
            frame.push(b ^ mask[i % 4]);
        }
        self.stream
            .write_all(&frame)
            .await
            .expect("send ws text frame");
    }

    async fn recv_text(&mut self) -> String {
        let mut hdr = [0u8; 2];
        self.read_exact_buf(&mut hdr).await;
        let opcode = hdr[0] & 0x0f;
        assert_eq!(opcode, 0x01, "expected text frame opcode, got {opcode}");
        let masked = (hdr[1] & 0x80) != 0;
        let len = match hdr[1] & 0x7f {
            126 => {
                let mut ext = [0u8; 2];
                self.read_exact_buf(&mut ext).await;
                u16::from_be_bytes(ext) as usize
            }
            127 => {
                let mut ext = [0u8; 8];
                self.read_exact_buf(&mut ext).await;
                u64::from_be_bytes(ext) as usize
            }
            n => n as usize,
        };
        let mask = if masked {
            let mut m = [0u8; 4];
            self.read_exact_buf(&mut m).await;
            Some(m)
        } else {
            None
        };
        let mut payload = vec![0u8; len];
        self.read_exact_buf(&mut payload).await;
        if let Some(m) = mask {
            for (i, b) in payload.iter_mut().enumerate() {
                *b ^= m[i % 4];
            }
        }
        String::from_utf8(payload).expect("utf8 ws payload")
    }
}

#[tokio::test]
async fn e2e_health_info_auth_room_playlist_and_ws_ping_pong() {
    let srv = TestServer::spawn(true).await;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .expect("build http client");

    // 1. Health & info
    let health: Value = client
        .get(srv.url("/api/health"))
        .send()
        .await
        .expect("GET /api/health")
        .error_for_status()
        .expect("health 2xx")
        .json()
        .await
        .expect("health json");
    assert_eq!(health["status"], "ok");

    let info: Value = client
        .get(srv.url("/api/info"))
        .send()
        .await
        .expect("GET /api/info")
        .error_for_status()
        .expect("info 2xx")
        .json()
        .await
        .expect("info json");
    assert_eq!(info["allow_registration"], true);

    // 2. Register, login, and /auth/me
    let reg_resp = client
        .post(srv.url("/api/auth/register"))
        .json(&json!({
            "username": "alice",
            "password": "secret",
            "nickname": "Alice"
        }))
        .send()
        .await
        .expect("POST /api/auth/register");
    assert_eq!(reg_resp.status(), StatusCode::CREATED);
    let reg_body: Value = reg_resp.json().await.expect("register json");
    assert_eq!(reg_body["user"]["username"], "alice");

    let login_resp = client
        .post(srv.url("/api/auth/login"))
        .json(&json!({
            "username": "alice",
            "password": "secret"
        }))
        .send()
        .await
        .expect("POST /api/auth/login");
    assert_eq!(login_resp.status(), StatusCode::OK);
    let login_body: Value = login_resp.json().await.expect("login json");
    let token = login_body["token"].as_str().expect("jwt token").to_string();

    let me_resp: Value = client
        .get(srv.url("/api/auth/me"))
        .bearer_auth(&token)
        .send()
        .await
        .expect("GET /api/auth/me")
        .error_for_status()
        .expect("me 2xx")
        .json()
        .await
        .expect("me json");
    assert_eq!(me_resp["user"]["username"], "alice");

    // 3. Room create, join, and playlist add/list
    let room_resp = client
        .post(srv.url("/api/rooms"))
        .bearer_auth(&token)
        .json(&json!({
            "name": "Test Cinema",
            "slug": "test-cinema"
        }))
        .send()
        .await
        .expect("POST /api/rooms");
    assert_eq!(room_resp.status(), StatusCode::CREATED);
    let room: Value = room_resp.json().await.expect("room json");
    let room_id = room["id"].as_str().expect("room id").to_string();

    let join_resp = client
        .post(srv.url(&format!("/api/rooms/{room_id}/join")))
        .bearer_auth(&token)
        .json(&json!({}))
        .send()
        .await
        .expect("POST /api/rooms/:id/join");
    assert_eq!(join_resp.status(), StatusCode::OK);

    let add_item_resp = client
        .post(srv.url(&format!("/api/rooms/{room_id}/playlist")))
        .bearer_auth(&token)
        .json(&json!({
            "title": "Sample Video",
            "provider_kind": "local",
            "source": "sample.mp4"
        }))
        .send()
        .await
        .expect("POST /api/rooms/:id/playlist");
    assert_eq!(add_item_resp.status(), StatusCode::CREATED);

    let playlist: Value = client
        .get(srv.url(&format!("/api/rooms/{room_id}/playlist")))
        .bearer_auth(&token)
        .send()
        .await
        .expect("GET /api/rooms/:id/playlist")
        .error_for_status()
        .expect("playlist 2xx")
        .json()
        .await
        .expect("playlist json");
    let items = playlist["items"].as_array().expect("playlist items");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["media"]["title"], "Sample Video");

    // 4. WebSocket connect + Welcome + Ping/Pong
    let mut ws = WsClient::connect(srv.addr, &format!("/api/rooms/{room_id}/ws?token={token}")).await;
    let welcome_raw = ws.recv_text().await;
    let welcome: WsServerMsg = serde_json::from_str(&welcome_raw).expect("parse welcome");
    assert!(matches!(welcome, WsServerMsg::Welcome { .. }));

    let ping_ts = 1_700_000_000_123i64;
    let ping_json = serde_json::to_string(&WsClientMsg::Ping {
        client_time_ms: ping_ts,
    })
    .expect("serialize ping");
    ws.send_text(&ping_json).await;

    let pong = loop {
        let msg_raw = ws.recv_text().await;
        let msg: WsServerMsg = serde_json::from_str(&msg_raw).expect("parse ws server msg");
        if matches!(msg, WsServerMsg::Pong { .. }) {
            break msg;
        }
    };
    match pong {
        WsServerMsg::Pong {
            client_time_ms,
            server_time_ms,
        } => {
            assert_eq!(client_time_ms, ping_ts);
            assert!(server_time_ms > 0);
        }
        other => panic!("expected Pong, got {other:?}"),
    }
}

#[tokio::test]
async fn e2e_auth_rate_limit_returns_429() {
    let srv = TestServer::spawn(false).await;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .expect("build http client");

    for i in 0..20 {
        let resp = client
            .post(srv.url("/api/auth/login"))
            .header("x-forwarded-for", "203.0.113.10")
            .json(&json!({
                "username": "nobody",
                "password": "wrong"
            }))
            .send()
            .await
            .expect("POST /api/auth/login");
        assert_ne!(
            resp.status(),
            StatusCode::TOO_MANY_REQUESTS,
            "request {i} should not be rate limited"
        );
    }

    let blocked = client
        .post(srv.url("/api/auth/login"))
        .header("x-forwarded-for", "203.0.113.10")
        .json(&json!({
            "username": "nobody",
            "password": "wrong"
        }))
        .send()
        .await
        .expect("21st POST /api/auth/login");
    assert_eq!(blocked.status(), StatusCode::TOO_MANY_REQUESTS);
    let body: Value = blocked.json().await.expect("429 json body");
    assert_eq!(body["code"], "RATE_LIMITED");
    assert_eq!(body["status"], 429);
}

#[test]
fn client_ip_prefers_cdn_real_ip_headers() {
    let mut headers = http::HeaderMap::new();
    headers.insert("x-real-ip", "198.51.100.2".parse().unwrap());
    headers.insert(
        "x-forwarded-for",
        "203.0.113.10, 198.51.100.2".parse().unwrap(),
    );
    assert_eq!(
        crate::routes::auth::extract_client_ip(&headers, None),
        "203.0.113.10"
    );

    headers.insert("cf-connecting-ip", "203.0.113.30".parse().unwrap());
    assert_eq!(
        crate::routes::auth::extract_client_ip(&headers, None),
        "203.0.113.30"
    );

    headers.insert("eo-connecting-ip", "203.0.113.20".parse().unwrap());
    assert_eq!(
        crate::routes::auth::extract_client_ip(&headers, None),
        "203.0.113.20"
    );

    headers.insert("ali-cdn-real-ip", "203.0.113.40".parse().unwrap());
    assert_eq!(
        crate::routes::auth::extract_client_ip(&headers, None),
        "203.0.113.40"
    );

    // Invalid/forged non-IP values are skipped and fall back to next valid header / ConnectInfo.
    let connect_ip: SocketAddr = "198.51.100.99:54321".parse().unwrap();
    let mut bad = http::HeaderMap::new();
    bad.insert("ali-cdn-real-ip", "not-an-ip".parse().unwrap());
    bad.insert("eo-connecting-ip", "evil<script>".parse().unwrap());
    bad.insert(
        "x-forwarded-for",
        "garbage, 203.0.113.55:8080, 198.51.100.2".parse().unwrap(),
    );
    assert_eq!(
        crate::routes::auth::extract_client_ip(&bad, Some(connect_ip)),
        "203.0.113.55"
    );

    // IPv6 and [IPv6]:port normalization.
    let mut v6 = http::HeaderMap::new();
    v6.insert("ali-cdn-real-ip", "[2001:0db8::1]:443".parse().unwrap());
    assert_eq!(
        crate::routes::auth::extract_client_ip(&v6, Some(connect_ip)),
        "2001:db8::1"
    );

    // Trusted header allowlist ignores untrusted CDN headers.
    let trusted = vec!["cf-connecting-ip".to_string()];
    assert_eq!(
        crate::routes::auth::extract_client_ip_with_trusted(
            &headers,
            Some(connect_ip),
            Some(&trusted)
        ),
        "203.0.113.30"
    );
    let mut forged = http::HeaderMap::new();
    forged.insert("ali-cdn-real-ip", "192.0.2.1".parse().unwrap());
    assert_eq!(
        crate::routes::auth::extract_client_ip_with_trusted(
            &forged,
            Some(connect_ip),
            Some(&trusted)
        ),
        "198.51.100.99"
    );
}

#[tokio::test]
async fn e2e_sse_fallback_and_post_events() {
    let srv = TestServer::spawn(true).await;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .expect("build http client");

    let reg: Value = client
        .post(srv.url("/api/auth/register"))
        .json(&json!({
            "username": "sse_user",
            "password": "secret-password",
            "nickname": "SSE User"
        }))
        .send()
        .await
        .expect("register")
        .error_for_status()
        .expect("register status")
        .json()
        .await
        .expect("register json");
    let token = reg["token"].as_str().expect("jwt token").to_string();

    let room: Value = client
        .post(srv.url("/api/rooms"))
        .bearer_auth(&token)
        .json(&json!({
            "name": "SSE Room",
            "slug": "sse-room"
        }))
        .send()
        .await
        .expect("create room")
        .error_for_status()
        .expect("create room status")
        .json()
        .await
        .expect("room json");
    let room_id = room["id"].as_str().expect("room id").to_string();

    // Open SSE stream
    let mut sse_resp = client
        .get(srv.url(&format!("/api/rooms/{room_id}/events?token={token}")))
        .send()
        .await
        .expect("GET SSE events");
    assert_eq!(sse_resp.status(), StatusCode::OK);
    assert!(
        sse_resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.starts_with("text/event-stream"))
    );
    assert_eq!(
        sse_resp
            .headers()
            .get("cache-control")
            .and_then(|v| v.to_str().ok()),
        Some("no-cache, no-transform")
    );
    assert_eq!(
        sse_resp
            .headers()
            .get("x-accel-buffering")
            .and_then(|v| v.to_str().ok()),
        Some("no")
    );

    let mut buf = String::new();
    let session_id = loop {
        let chunk = sse_resp
            .chunk()
            .await
            .expect("read sse chunk")
            .expect("unexpected EOF before welcome");
        buf.push_str(&String::from_utf8_lossy(&chunk));
        if let Some(line) = buf.lines().find(|l| l.starts_with("data:")) {
            let payload = line.trim_start_matches("data:").trim();
            let msg: WsServerMsg = serde_json::from_str(payload).expect("parse SSE welcome");
            match msg {
                WsServerMsg::Welcome { session_id, .. } => break session_id,
                other => panic!("expected Welcome as first SSE event, got {other:?}"),
            }
        }
    };

    // Wrong session ID must be rejected
    let bad = client
        .post(srv.url(&format!(
            "/api/rooms/{room_id}/events?session_id={}",
            uuid::Uuid::new_v4()
        )))
        .bearer_auth(&token)
        .json(&WsClientMsg::Ping { client_time_ms: 1 })
        .send()
        .await
        .expect("POST with wrong session");
    assert_eq!(bad.status(), StatusCode::FORBIDDEN);

    // Valid session ID returns Pong directly
    let ping_ts = 1_700_000_000_123i64;
    let replies: Vec<WsServerMsg> = client
        .post(srv.url(&format!(
            "/api/rooms/{room_id}/events?session_id={session_id}"
        )))
        .bearer_auth(&token)
        .json(&WsClientMsg::Ping {
            client_time_ms: ping_ts,
        })
        .send()
        .await
        .expect("POST Ping")
        .error_for_status()
        .expect("POST Ping status")
        .json()
        .await
        .expect("POST Ping json");

    assert!(matches!(
        replies.first(),
        Some(WsServerMsg::Pong {
            client_time_ms,
            server_time_ms
        }) if *client_time_ms == ping_ts && *server_time_ms > 0
    ));
}
