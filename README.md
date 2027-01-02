# Velvet

Lightweight, single-binary private synchronized watch-together cinema built in Nightly Rust (`edition = "2024"`, `rustc 1.103.0-nightly`) with SQLite WAL persistence, embedded pre-compressed WebUI assets, native Bilibili WBI/danmaku integration, and on-demand FFmpeg remuxing.

## Architecture

The workspace is organized into 6 backend/shared crates plus a standalone Leptos WASM frontend crate under `crates/`:

| Crate | Responsibility |
| --- | --- |
| `velvet-common` | Shared domain models, `AppError` / `HttpStatus`, `MediaProvider` trait, WebSocket protocol (`WsClientMsg` / `WsServerMsg`), and REST DTOs. |
| `velvet-storage` | Async SQLite WAL storage (`sqlx`), Argon2id password hashing, HS256 JWT (`jsonwebtoken`), CRUD repositories, and `BTreeMap` danmaku timeline index. |
| `velvet-providers` | Media providers (`local`, `alist`, `direct`, `bilibili`), Bilibili WBI signing + `buvid3`/`buvid4` caching + DASH multi-quality + CDN switcher + **recommended feed / watch history / BSB SponsorBlock (`bsb-mesh01.mumudada.xyz`)** + pure-Rust MPD generator + native XML danmaku decoder, magic-bytes container sniffer, FFmpeg lossless fMP4 remuxing, and subtitle extraction. |
| `velvet-realtime` | `DashMap`-backed `RoomHub`, `RoomChannel` playback state machine with **monotonic `Instant` clock anchor**, **`tokio::sync::watch<PlaybackState>`** decoupling, **zero-copy `Utf8Bytes` WebSocket fan-out**, RTT-aware position projection, and HTTP `206 Partial Content` local/upstream streaming proxy (256 KiB chunks). |
| `velvet-frontend` | Pure-Rust **Leptos `0.8` CSR (WASM)** frontend (`{audio,danmaku,bridge,mse,mse_sidx}.rs` + `room/{mod,state,ws,player,sidebar,bili_feed}.rs`) with **pure-Rust WASM MSE player (`rust_mse`)** (`ManagedMediaSource`/`MediaSource` + zero-dep ISOBMFF `sidx` parser), **pure-WASM Web Audio enhancer** (`AudioContext` + `DynamicsCompressorNode` + `GainNode`), **pure-WASM HiDPI offscreen-sprite Canvas2D danmaku renderer** (`ResizeObserver` + `requestAnimationFrame`), automatic **WebSocket → SSE + HTTP POST fallback**, mobile danmaku toggle, BSB SponsorBlock auto-skip toggle, `revision` guard, NTP min-RTT filter, smooth `±3%` rate-nudge sync, and pure-Rust lazy loaders for `hls.js` / `mpegts.js`. |
| `velvet-webui` | Compile-time embedded assets (`velvet-frontend` pure-Rust WASM bundle + `css/` + lazy `vendor/` MSE players) pre-compressed with Brotli/Gzip, SHA-256 `ETag`, and SPA fallback. |
| `velvet-server` | Single-binary CLI (`velvet`) wiring Axum `0.8.9`, `moka` resolve/MPD/segment caches, configurable CORS (`VELVET_CORS_ORIGINS`), per-IP auth rate limiting (`20 req / 60s`), Trace/JWT middleware, REST + WS routes, and graceful `SIGINT`/`SIGTERM` shutdown. |

## Nightly Rust Features Used

- `duration_constructors` (`velvet-common`)
- `impl_trait_in_assoc_type` (`velvet-common`, `velvet-providers`)
- `btree_cursors` (`velvet-storage` for `O(log N)` danmaku timeline range queries)
- `once_cell_try` (`velvet-providers` for `OnceLock::get_or_try_init` FFmpeg discovery)
- `sync_nonpoison` & `nonpoison_mutex` (`velvet-realtime` for lock-poison-free `RoomState`)

## CLI Options

Running `velvet` with no subcommand starts the server (`serve`):

```bash
velvet [serve] [OPTIONS]
```

| Flag | Env Var | Default | Description |
| --- | --- | --- | --- |
| `--bind` | `VELVET_BIND` | `0.0.0.0:8080` | HTTP/WebSocket listen address |
| `--db` | `VELVET_DB` | `velvet.db` | SQLite database file path |
| `--media-dir` | `VELVET_MEDIA_DIR` | *(unset)* | Auto-registers a default `local` provider when none exists |
| `--admin-user` | `VELVET_ADMIN_USER` | `root` | Initial admin username seeded on an empty DB |
| `--admin-password` | `VELVET_ADMIN_PASSWORD` | *(random)* | Initial admin password (auto-generated & logged if unset on empty DB) |
| `--jwt-secret` | `VELVET_JWT_SECRET` | *(persisted)* | HS256 JWT secret (generated and stored in `app_meta` if omitted) |
| `--allow-registration` | `VELVET_ALLOW_REGISTRATION` | `false` | Allow public registration via `/api/auth/register` (toggleable at runtime in **Account Management**) |
| *(env only)* | `VELVET_CORS_ORIGINS` | *(same-origin)* | Allowed CORS origins: empty/unset for same-origin, `*` for any, or comma-separated origin list |

Reset or create an admin/user account via the `admin` subcommand:

```bash
velvet admin --db velvet.db --user root --password "new-secret"
```

### Multi-Account & Private Cinema Access

- **Public registration**: **Disabled by default** (`--allow-registration false`). Administrators can toggle it live at any time inside **Account Management** (`GET/PUT /api/admin/settings`, persisted in SQLite `app_meta`).
- **Auth rate limiting**: `/api/auth/login` and `/api/auth/register` enforce an in-memory per-IP sliding window (`20 req / 60s`, returning HTTP `429` with `RATE_LIMITED`). Client IP resolves from `Ali-CDN-Real-IP`, `EO-Connecting-IP`, `CF-Connecting-IP`, `True-Client-IP`, `X-Forwarded-For`, `X-Real-IP`, or socket `ConnectInfo` (each validated as an IP address; optionally restrict trusted header names via `VELVET_TRUSTED_IP_HEADER`, comma-separated).
- **Self-service password change**: Logged-in users can click their username in the top bar to change their password (`POST /api/auth/password`).
- **Admin account management**: Administrators see **Account Management** in the top bar to list, create, ban/unban, promote/demote, reset passwords, and delete accounts (`GET/POST /api/admin/users`, `PUT/DELETE /api/admin/users/{id}`). The last active administrator cannot be deleted, banned, or demoted.

### Reverse Proxy / CDN & WebSocket Fallback

Velvet prefers WebSocket (`/api/rooms/{id}/ws?token=...`) for lowest-latency room synchronization. If a CDN or reverse proxy strips `Connection: Upgrade` / `Upgrade: websocket` (for example, returning HTTP `400 Connection header did not include 'upgrade'`), the frontend **automatically falls back** to:

- `GET /api/rooms/{id}/events?token=...` — Server-Sent Events (SSE) downlink with 15s keep-alive heartbeats, `Cache-Control: no-cache, no-transform`, and `X-Accel-Buffering: no`.
- `POST /api/rooms/{id}/events?session_id=...` — Authenticated HTTP JSON uplink returning direct replies (e.g. `Pong`, `StateSync`, `Error`).

To enable native WebSocket pass-through behind Nginx, add:

```nginx
location /api/rooms/ {
    proxy_pass http://127.0.0.1:8080;
    proxy_http_version 1.1;
    proxy_set_header Upgrade $http_upgrade;
    proxy_set_header Connection "upgrade";
    proxy_set_header Host $host;
    proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
    proxy_set_header X-Forwarded-Proto $scheme;
}
```

On Tencent EdgeOne / Cloudflare, enable **WebSocket** in the domain settings for native WS; otherwise Velvet will operate seamlessly over the SSE + POST fallback.

## Edge Media Proxy (Zero Home Upload)

To offload Bilibili DASH video/audio streaming from the home server to an edge node (e.g., Alibaba Cloud ESA Edge Routine), deploy [`edge/media-proxy.js`](edge/media-proxy.js) using [`edge/esa.jsonc`](edge/esa.jsonc):

```bash
cd edge
esa-cli deploy --environment production --name velvet-media-proxy --no-bundle ./media-proxy.js
esa-cli secret put VELVET_EDGE_PROXY_SECRET -e production -n velvet-media-proxy --stdin
esa-cli route add "your-domain/edge/media*" your-site
# Redeploy to bind the latest secret snapshot to production
esa-cli deploy --environment production --name velvet-media-proxy --no-bundle ./media-proxy.js
```

> Note: Alibaba Cloud ESA Edge Routine passes `env` as the **third** argument (`fetch(request, context, env)`), unlike Cloudflare Workers.

Then configure the backend environment (e.g., via a systemd drop-in):

- `VELVET_EDGE_PROXY_URL` — Public URL of the deployed Edge Routine (e.g., `https://t1.example.com/edge/media`).
- `VELVET_EDGE_PROXY_SECRET` — Shared HMAC-SHA256 secret matching the Edge Routine secret.
- `VELVET_EDGE_PROXY_TTL_SECS` — Optional signed URL lifetime in seconds (default: `10800`).

When enabled, `velvet-server` signs both `<BaseURL>` entries in generated MPD manifests and direct `resolved.dash_tracks` URLs (consumed by `rust_mse`) with HMAC-SHA256 (`?u=<b64url>&[f=<b64url>&]exp=<unix>&sig=<hex>`), and the edge node streams `Range`/`206` segments directly from the upstream media CDN with an allowlisted host policy and `Cache-Control: public, max-age=1800`. When unset, playback falls back to the built-in `/api/media/segment/{token}` proxy (now forcing `Cache-Control: public, max-age=1800`).

## Media Providers & Accounts

The **Media Providers** modal is organized into 3 dedicated tabs: **`Bilibili Accounts`** | **`OpenList / AList`** | **`Local Directory`**. The in-room **Add Media** picker is split into 4 focused tabs: **`Bilibili`** | **`OpenList / AList`** | **`Local Library`** | **`Direct URL`**.

1. **`bilibili`**:
   - **Offline QR login** and **Cookie / PiliPlus JSON import** (supports single- or multi-account PiliPlus JSON auto-import).
   - Caches `buvid3`/`buvid4` (`/x/frontend/finger/spi`) and signs `/x/player/wbi/playurl` (`fnval=4048&fourk=1`) requests with WBI `w_rid`/`wts` keys from `/x/web-interface/nav`.
   - **DASH multi-quality, pure-Rust MSE (`rust_mse`) & automatic Aliyun CDN probing**: Returns direct `dash_tracks` metadata (`init_range`, `index_range`, signed edge or `/api/media/segment/{token}` URLs) alongside pure-Rust MPEG-DASH MPDs (`/api/media/mpd/{token}`). The frontend plays Bilibili DASH streams exclusively via the zero-dependency pure-Rust WASM MSE player (`mse.rs` + `mse_sidx.rs` with `ManagedMediaSource`/`MediaSource`, sliding buffer window, back-buffer eviction, instant abort-on-seek, and capped retry backoff; `dash.js` retired). Prefers H.264 (`avc1`) over HEVC/AV1 for broad hardware decoding, automatically probes Aliyun UPOS mirrors (`ali` / `alib` / `alio1`) to pick the lowest-latency clean node while avoiding `os=mcdn` / PCDN, and exposes a live quality selector in the room status bar (persisted in `localStorage`). Click the `RTT` badge to trigger an immediate `Ping` + `RequestState` manual sync.
   - **Recommended feed & Watch history** (`GET /api/providers/{id}/bilibili/rcmd`, `GET /api/providers/{id}/bilibili/history`) with **decoupled Feed / Playback accounts** (browse recommendations/history with one account, bind a VIP account to `MediaItem.provider_id` so all room viewers stream via the same server-side proxy without exposing cookies).
   - **BSB SponsorBlock auto-skip** (`GET /api/media/sponsor` backed by `https://bsb-mesh01.mumudada.xyz/api/skipSegments`, overrideable via `VELVET_BSB_API_URL`) with an in-player **Skip** toggle (shown only for Bilibili videos).
   - Automatically fetches and decodes native Bilibili XML danmaku (`comment.bilibili.com/{cid}.xml` / `dm/list.so`, plain/raw-deflate/zlib) via `GET /api/media/danmaku`.
   - Reports resolved quality label alongside live `<video>` pixel dimensions in the room status bar.
2. **`alist`**: OpenList/AList API v3 client with single-step **Login & Add**, SHA-256 hash login fallback, optional 2FA OTP, direct token support, and `401` cache refresh.
3. **`local`**: Canonical path-traversal-safe local directory browser with sidecar `.vtt`/`.srt`/`.ass` subtitle discovery.
4. **`direct`**: Direct HTTP(S) URL playback with remote `Range: bytes=0-4095` magic-bytes sniffing.

## Magic-Bytes Sniffing, FFmpeg Remux & Web Audio

- **Fake `.mkv` (`ftyp`)**: Files named `.mkv` that actually contain MP4/MOV `ftyp` bytes stream directly via HTTP `206 Partial Content` without remuxing.
- **Genuine Matroska (EBML)**: Remuxed on demand to fMP4 via `/api/media/remux` with optional `?seek=` and clean client-disconnect cancellation.
- **Web Audio Enhancer**: Strictly lazy `AudioContext` (native hardware audio path at 100% gain with loudness off) that activates on demand for `0%–300%` `GainNode` boost plus optional `DynamicsCompressorNode` loudness/voice enhancer persisted in `localStorage`.
- **Danmaku & Sync Performance**: Offscreen `<canvas>` sprite caching, `ResizeObserver`, sorted binary-search cursor, and pause-aware `rAF` suspension (`0%` CPU when paused), paired with NTP clock-offset estimation, host 5s heartbeats, smooth rate-nudge drift convergence, and **SQLite playback progress persistence** (`app_meta` key `room_playback:{room_id}`) so leaving/rejoining a room or restarting the server resumes where playback paused.
- **Modern Cinema Player & Shortcuts**: Aurora Teal-Cyan (`#0ea5e9` / `#2dd4bf` on `#060a12`) theme with mobile `theme-color` and safe-area polish, custom auto-hiding glassmorphic control dock (3s idle hide while playing), **auto-next episode on video end** (honoring `auto_next`) with **Previous / Next Episode** dock buttons (disabled episode buttons hidden on narrow mobile viewports), **larger mobile touch targets** and **landscape short-screen layout**, **sidebar chat input scoped to the Chat tab**, **playlist multi-select batch delete** (with per-group select-all), **adaptive mobile danmaku font size / lane density**, mobile **single-tap to toggle dock / double-tap to play or pause**, **anti-mistouch screen lock** button (`#r-unlock-btn` floating pill), buffered scrub bar with hover time preview and safe `pointercancel` handling, speed selector (`0.5×–2×`), PiP, theater wide mode, **CSS web-fullscreen fallback** (preserving danmaku & custom controls on iOS Safari) with orientation-lock attempt, collapsible Audio FX drawer, center HUD feedback, and full keyboard shortcuts (`Space/K`, `←/→/J/L`, `↑/↓`, `M`, `F`, `T`, `D`, `C`, `P`, `[ / ]`, `0–9`, `?`).

## Build & Test

```bash
# Build Leptos WASM frontend and embed into velvet-webui
(cd crates/velvet-frontend && trunk build --release)
cp crates/velvet-frontend/dist/index.html crates/velvet-webui/assets/index.html
cp crates/velvet-frontend/dist/velvet-frontend-*.{js,wasm} crates/velvet-webui/assets/

cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo build --release --bin velvet
```
