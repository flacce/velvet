# Velvet · 绒幕

Lightweight, single-binary private synchronized watch-together cinema built in Nightly Rust (`edition = "2024"`, `rustc 1.103.0-nightly`) with SQLite WAL persistence, embedded pre-compressed WebUI assets, native Bilibili WBI/danmaku integration, and on-demand FFmpeg remuxing.

## Architecture

The workspace is organized into 6 focused crates under `crates/`:

| Crate | Responsibility |
| --- | --- |
| `velvet-common` | Shared domain models, `AppError` / `HttpStatus`, `MediaProvider` trait, WebSocket protocol (`WsClientMsg` / `WsServerMsg`), and REST DTOs. |
| `velvet-storage` | Async SQLite WAL storage (`sqlx`), Argon2id password hashing, HS256 JWT (`jsonwebtoken`), CRUD repositories, and `BTreeMap` danmaku timeline index. |
| `velvet-providers` | Media providers (`local`, `alist`, `direct`, `bilibili`), Bilibili WBI signing + `buvid3`/`buvid4` caching + DASH multi-quality + PiliPlus-style CDN switcher + pure-Rust MPD generator + native XML danmaku decoder, magic-bytes container sniffer, FFmpeg lossless fMP4 remuxing, and subtitle extraction. |
| `velvet-realtime` | `DashMap`-backed `RoomHub`, `RoomChannel` playback state machine with RTT-aware position projection, Axum WebSocket fan-out, and HTTP `206 Partial Content` local/upstream streaming proxy (256 KiB chunks). |
| `velvet-webui` | Compile-time embedded ES2024 WebUI + lazy-loaded vendor players (`hls.js`, `mpegts.js`, `dash.js`) pre-compressed with Brotli/Gzip and SHA-256 `ETag`, NTP clock-offset sync engine, offscreen-sprite danmaku canvas renderer, lazy Web Audio enhancer, and SPA fallback. |
| `velvet-server` | Single-binary CLI (`velvet`) wiring Axum `0.8.9`, `moka` resolve/MPD/segment caches, CORS/Trace/JWT middleware, REST + WS routes, and graceful `SIGINT`/`SIGTERM` shutdown. |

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
| `--allow-registration` | `VELVET_ALLOW_REGISTRATION` | `false` | Allow public registration via `/api/auth/register` (toggleable at runtime in **账号管理**) |

Reset or create an admin/user account via the `admin` subcommand:

```bash
velvet admin --db velvet.db --user root --password "new-secret"
```

### Multi-Account & Private Cinema Access

- **Public registration**: **Disabled by default** (`--allow-registration false`). Administrators can toggle it live at any time inside **账号管理** (`GET/PUT /api/admin/settings`, persisted in SQLite `app_meta`).
- **Self-service password change**: Logged-in users can click their username in the top bar to change their password (`POST /api/auth/password`).
- **Admin account management**: Administrators see **账号管理** in the top bar to list, create, ban/unban, promote/demote, reset passwords, and delete accounts (`GET/POST /api/admin/users`, `PUT/DELETE /api/admin/users/{id}`). The last active administrator cannot be deleted, banned, or demoted.

## Media Providers & Accounts

The **片源管理** modal is organized into 3 dedicated tabs: **`哔哩哔哩账号`** | **`OpenList / AList`** | **`本地目录`**. The in-room **添加影片** picker is split into 4 focused tabs: **`哔哩哔哩`** | **`OpenList / AList`** | **`本地片库`** | **`视频直链`**.

1. **`bilibili`**:
   - **Offline QR login** and **Cookie / PiliPlus JSON import** (supports single- or multi-account PiliPlus JSON auto-import).
   - Caches `buvid3`/`buvid4` (`/x/frontend/finger/spi`) and signs `/x/player/wbi/playurl` (`fnval=4048&fourk=1`) requests with WBI `w_rid`/`wts` keys from `/x/web-interface/nav`.
   - **DASH multi-quality & PiliPlus-style manual CDN selection**: Serves pure-Rust MPEG-DASH MPDs via `/api/media/mpd/{token}` and proxies segments via `/api/media/segment/{token}` backed by `moka` caches. Prefers H.264 (`avc1`) over HEVC/AV1 for broad hardware decoding; exposes live quality (`#r-quality`) and CDN node (`#r-cdn`) selectors in the room status bar (persisted in `localStorage`) with automatic `os=mcdn` / PCDN avoidance.
   - Automatically fetches and decodes native Bilibili XML danmaku (`comment.bilibili.com/{cid}.xml` / `dm/list.so`, plain/raw-deflate/zlib) via `GET /api/media/danmaku`.
   - Reports resolved quality label alongside live `<video>` pixel dimensions in the room status bar.
2. **`alist`**: OpenList/AList API v3 client with single-step **登录并添加**, SHA-256 hash login fallback, optional 2FA OTP, direct token support, and `401` cache refresh.
3. **`local`**: Canonical path-traversal-safe local directory browser with sidecar `.vtt`/`.srt`/`.ass` subtitle discovery.
4. **`direct`**: Direct HTTP(S) URL playback with remote `Range: bytes=0-4095` magic-bytes sniffing.

## Magic-Bytes Sniffing, FFmpeg Remux & Web Audio

- **Fake `.mkv` (`ftyp`)**: Files named `.mkv` that actually contain MP4/MOV `ftyp` bytes stream directly via HTTP `206 Partial Content` without remuxing.
- **Genuine Matroska (EBML)**: Remuxed on demand to fMP4 via `/api/media/remux` with optional `?seek=` and clean client-disconnect cancellation.
- **Web Audio Enhancer**: Strictly lazy `AudioContext` (native hardware audio path at 100% gain with loudness off) that activates on demand for `0%–300%` `GainNode` boost plus optional `DynamicsCompressorNode` loudness/voice enhancer persisted in `localStorage`.
- **Danmaku & Sync Performance**: Offscreen `<canvas>` sprite caching, `ResizeObserver`, sorted binary-search cursor, and pause-aware `rAF` suspension (`0%` CPU when paused), paired with NTP clock-offset estimation, host 5s heartbeats, smooth rate-nudge drift convergence, and **SQLite playback progress persistence** (`app_meta` key `room_playback:{room_id}`) so leaving/rejoining a room or restarting the server resumes where playback paused.
- **Modern Cinema Player & Shortcuts**: Aurora Teal-Cyan (`#0ea5e9` / `#2dd4bf` on `#060a12`) theme with mobile `theme-color` and safe-area polish, custom auto-hiding glassmorphic control dock with buffered scrub bar + hover time preview, speed selector (`0.5×–2×`), PiP, theater wide mode, danmaku-preserving fullscreen, collapsible Audio FX drawer, center HUD feedback, and full keyboard shortcuts (`Space/K`, `←/→/J/L`, `↑/↓`, `M`, `F`, `T`, `D`, `C`, `P`, `[ / ]`, `0–9`, `?`).

## Build & Test

```bash
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo build --release --bin velvet
```
