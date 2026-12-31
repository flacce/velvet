# Changelog

All notable changes to **Velvet** will be documented in this file.

## [Unreleased]

### Added
- **Pure-Rust WASM MSE player (`rust_mse`)**:
  - Added optional backwards-compatible `DashTrackInfo` / `DashTracksMeta` (`ResolvedMedia.dash_tracks`) in `velvet-common` and populated it in `velvet-server` `/api/media/resolve` for Bilibili DASH streams (reusing signed ESA Edge Routine URLs or `/api/media/segment/{token}` while keeping `/api/media/mpd/{token}` intact for fallback).
  - Added zero-dependency ISOBMFF `sidx` parser [`crates/velvet-frontend/src/mse_sidx.rs`](crates/velvet-frontend/src/mse_sidx.rs) supporting version 0 (32-bit) and version 1 (64-bit) offsets/times, `largesize`, preceding `styp` boxes, binary-search segment lookup, and malformed-input guards with unit tests.
  - Added pure-Rust MSE engine [`crates/velvet-frontend/src/mse.rs`](crates/velvet-frontend/src/mse.rs) using `js_sys::Reflect` (`ManagedMediaSource` with `disableRemotePlayback` and `startstreaming`/`endstreaming` handling on iOS 17.1+, `MediaSource` fallback), parallel `init` + `sidx` Range fetches, serialized `SourceBuffer` append/remove waits with `sourceclose`/detach cancellation, sliding ahead-buffer window (`28s` desktop / `20s` mobile) anchored to `initial_pos` until playback seeks, `30s` back-buffer eviction with `QuotaExceededError` recovery, abort-on-seek, generational cancellation tied to `attach_gen`, capped retry backoff, and transparent `dash.js` fallback with console warning diagnostics wired into `room/ws.rs` (displaying the `rust_mse` status badge).
- **Stop / clear room playback control**: Added Stop buttons in the room header and playlist toolbar that broadcast `SetMedia { playlist_item_id: None, media: None }`, clear persisted `current_media_id`, and reset player state (`danmaku`, timeline, quality, and engine badge) without deleting the playlist.
- **Global default Bilibili playback account**: Added `default_bili_provider_id` to `ServerInfoResponse` and `AdminSettingsRequest`/`AdminSettingsResponse` (persisted in `app_meta` as `bili_default_play_provider_id`). When set, all rooms and devices resolve Bilibili streams through that account first and invalidate `resolve_cache` immediately on change.
- **ESA Edge Media Proxy**: Added [`edge/media-proxy.js`](edge/media-proxy.js) and [`edge/esa.jsonc`](edge/esa.jsonc) (Alibaba Cloud ESA Edge Routine using the 3-argument `fetch(request, context, env)` signature) with constant-time HMAC-SHA256 verification, host allowlist (Bilibili CDNs and `.quark.cn` for headerless AList/QuarkTV direct links), per-host `Referer` handling, fallback CDN retry, streaming `Range`/`206` pass-through, and forced `Cache-Control: public, max-age=1800`; added optional `VELVET_EDGE_PROXY_URL` / `VELVET_EDGE_PROXY_SECRET` signing in `velvet-server` with RFC 4231 unit tests.
- **Batch playlist delete API**: Added atomic `POST /api/rooms/{id}/playlist/batch-delete` backed by a single SQLite transaction (chunked at 500 IDs) and wired it into the frontend multi-select bar.
- **Mobile & iOS resilience**: Added muted-sync fallback on autoplay block, `visibilitychange` `AudioContext` resume, web-fullscreen background scroll lock, PWA `manifest.json`, playlist group auto-expand, and feed cover error fallback.
- **Frontend `dom.rs` helper**: Centralized browser capability `Reflect` helpers (fullscreen, orientation lock, PiP, focus) and replaced bare HUD `set_timeout` with a cancelable timer handle.
- **Mobile web UX**: CSS web-fullscreen fallback (preserves danmaku and controls on iOS Safari) with orientation lock, landscape short-screen layout, adaptive danmaku sizing, larger dock touch targets, and chat input scoped to the Chat tab.
- **Playlist batch delete**: Multi-select mode with item/group checkboxes, select-all, and sequential delete.
- **Player shortcuts & feed covers**: Bound all remaining keyboard shortcuts (`←/→`, `J/L`, `↑/↓`, `M`, `D`, `C`, `P`, `[ / ]`, `0–9`), added lazy 16:9 cover thumbnails to Bilibili feed lists, unified overlay click-to-close across modals, and fixed the 4-tab picker grid layout.
- **UI polish**: Compact collapsible mobile composer bar, statusbar scroll fade, desktop stage max-height cap, touch hover guard, topbar accessibility labels, and WASM boot loader.
- **WS auto-reconnect**: Exponential backoff (`1s → 2s → 4s → 8s → 15s max`) with stale-socket generation guards, unmount cleanup, and `RequestState` resync on reconnect.
- **SponsorBlock scrub-rail markers**: Renders BSB segments directly on `.scrub-rail` with reactive percentage positioning, category coloring, and time-range tooltips.
- **Bilibili history resume pill**: Shows a one-click dismissible resume prompt when loading a history item with `progress_secs > 10`.
- **Auth rate limiting & configurable CORS**: Replaced permissive CORS with `VELVET_CORS_ORIGINS` (same-origin default, `*`, or comma-separated allowlist) and added a `20 req / 60s` per-IP sliding-window limiter on `/api/auth/login` and `/api/auth/register` (`HTTP 429`).
- **Tests**: Added `bili_extras` JSON parser unit tests and `velvet-server` ephemeral-listener E2E tests covering health/info, auth, rate limiting, rooms/playlist, and WS `Ping`/`Pong`.

### Fixed
- **Clear separation of «片源账号» (`ProviderAccountsModal`) and «片源管理» (`MediaBrowserModal`)**:
  - Topbar order is now: current account (change password), admin accounts (`UsersModal`), **片源账号** (`ProviderAccountsModal` — dedicated strictly to logging in / managing Bilibili, AList / OpenList, and Local / Direct credentials, cookie status badges, root-path badges, in-place OpenList re-login, and admin global default Bilibili playback selection), and **片源管理** (`MediaBrowserModal` — dedicated strictly to selecting a source and browsing OpenList/Local paths & files or Bilibili recommended/history feeds, adding directly to the room playlist when inside a room).
  - Extracted reusable `ProviderDirBrowser` component (`crates/velvet-frontend/src/media_browser.rs`) shared by both `MediaBrowserModal` and the room `AddMediaModal`, displaying `root_path`, auth status, current path, parent/refresh controls, and loading/empty/error states.
  - Updated `BiliFeedPanel` to auto-prefer Bilibili accounts with a non-empty Cookie, guard against duplicate concurrent fetches, and updated `AddMediaModal` to default to Bilibili Recommended (when available) or Browse Provider.
  - Added `alist_login` API client helper and restored full `AList / OpenList` credentials fields (username, password, Token, root path, OTP).
  - Cleared `bili_default_play_provider_id` and invalidated `resolve_cache` on the server when the global default Bilibili provider is deleted.

### Changed
- **Retired `dash-5.3.0.min.js` (`831 KB`)**: Removed the vendored `dash.js` bundle and its fallback loader in `bridge.rs` / `room/ws.rs` / `velvet-webui`; Bilibili DASH playback now runs exclusively on the pure-Rust WASM MSE engine (`rust_mse`) with explicit toast and console warnings on unsupported streams.
- **Mobile iOS player fixes**: Changed `.watch` / `.watch.theater` grid columns to `minmax(0, 1fr)` with `overflow-x: clip` to prevent horizontal blowout, added a safe-area-aware top-left `.web-fs-bar` with Exit (`#r-exit-webfs-btn`), optional 90-degree rotated landscape toggle (`#r-rotate-webfs-btn` with Y-axis scrub coordinate mapping in `player.rs`), and iOS-only native `webkitEnterFullscreen` button (`#r-native-webfs-btn`), added `webkit-playsinline`, swapped the dock button icon to `exitfs`, and switched `.stage.web-fs` to `inset: 0; width: 100%; height: 100%;` (Android/desktop native fullscreen paths unchanged).
- **ESA Edge Routine Bilibili mirror allowlist**: Added `.mountaintoys.cn` to `DEFAULT_ALLOWED_SUFFIXES` and `shouldSendBiliReferer` in `edge/media-proxy.js`.
- **Pure-Rust media bridge & zero-warning frontend**:
  - Replaced legacy `media_bridge.js` and `crates/velvet-webui/assets/js/player.js` with pure-Rust/WASM [`crates/velvet-frontend/src/bridge.rs`](crates/velvet-frontend/src/bridge.rs) (lazy vendor loading, `<track>` subtitles, `dash.js` error events, generational detach cancellation), removing the extra boot script request and bringing Velvet itself to **95.12% Rust** (0 bytes of app JS; **94.17%** including `edge/media-proxy.js`).
  - Removed unused `CDN_KEY` / `BILI_PLAY_PID_KEY` constants in `velvet-frontend/src/storage.rs` and handled all `sleep_ms` `Result`s in `velvet-frontend/src/mse.rs` for zero frontend compiler warnings.
  - Updated `velvet-webui` tests, `README.md`, and `.github/workflows/ci-release.yml` accordingly.
- **Admin, accounts & providers modal polish**: Split `ProvidersModal` into 3 tabs (`Bilibili`, `AList / OpenList`, `Local / Direct`) with one-click global default playback selection and PiliPlus multi-account JSON import; upgraded `UsersModal` with system settings summary, online session badges, nickname display, and two-step delete confirmation; replaced the local-only playback account dropdown in `BiliFeedPanel` with a global default indicator.
- **Mobile danmaku dock icon**: Replaced the plain-text mobile danmaku toggle with matching `dm-on`/`dm-off` line SVG icons styled in the Aurora Teal-Cyan palette.
- **Default 4K quality & mobile selector placement**: Raised default Bilibili DASH quality target from `116` (1080p60) to `120` (4K) without capping auto-selection below 4K, moved `.quality-select` forward in `.statusbar` before `Drift`/resolution badges, and improved mobile tap comfort.
- **Auto Aliyun CDN probing**: Restricted Bilibili automatic CDN probing to Aliyun UPOS mirrors (`ali`, `alib`, `alio1`) and removed the manual CDN selector from the room status bar.
- **Manual RTT sync button**: Made the room `RTT` badge clickable (`#r-rtt-sync-btn`) to trigger an immediate `Ping` + `RequestState` and force playback alignment regardless of drift threshold.
- Forced `Cache-Control: public, max-age=1800` on `/api/media/segment/{token}` fallback responses so upstream `no-cache` headers cannot bypass CDN caching.
- Split `crates/velvet-providers/src/bilibili.rs` into `bilibili/{mod,auth,dash,resolve}.rs` with all public exports preserved.
- Split `crates/velvet-storage/src/repos.rs` into `repos/{mod,users,rooms,providers,danmaku}.rs` with all `Storage` methods unchanged.

## [0.2.0] - 2026-12-28

### Added
- **Pure-Rust Leptos `0.8` CSR (WASM) Frontend** (`crates/velvet-frontend`): Modularized into `room/{mod,state,ws,player,sidebar,bili_feed}.rs`, replacing the legacy JS UI and pushing the repository to **91.6% Rust** (`3.4%` JS glue only).
- **Bilibili Recommended Feed & Watch History**: Added `GET /api/providers/{id}/bilibili/rcmd` (WBI-signed) and `GET /api/providers/{id}/bilibili/history` (cursor-paginated) with **decoupled Feed / Playback accounts** — browse with one account and bind a VIP account to `MediaItem.provider_id` so every room member plays via the same server-side proxy without exposing cookies.
- **BSB SponsorBlock Auto-Skip**: Integrated `https://bsb.prts.cc/api/skipSegments` (`GET /api/media/sponsor`) with automatic skipping of `sponsor` / `selfpromo` / `interaction` / `intro` / `outro` segments and an in-player **Skip** toggle.
- **Mobile Danmaku Quick Toggle**: Dedicated touch-friendly danmaku toggle button inside `#r-dock` (visible at `≤ 640px`, accessible in fullscreen).

### Changed
- **Real-time Sync Engine (`velvet-realtime` & `velvet-frontend`)**:
  - Decoupled playback state via `tokio::sync::watch<PlaybackState>` for lossless latest-state snapshots on lag recovery.
  - Upgraded WebSocket fan-out to **true zero-copy `Utf8Bytes`** (single JSON serialization per broadcast, zero `to_owned()` clones).
  - Replaced wall-clock `Utc::now()` projection with a **monotonic `OnceLock<(Instant, i64)>` clock anchor** immune to NTP jumps.
  - Added client-side `revision` anti-reorder guard, **6-sample min-RTT NTP filter**, and smooth **`±3%` rate-nudge** drift convergence.
- **Release & Bundle Optimization**:
  - Enabled `wasm-opt -Oz` (`data-wasm-opt="z"`), shrinking the WASM bundle from `7.8 MB` to **`1003 KB`** (`392 KB` gzip).
  - Added Brotli quality-9 pre-compression for `.wasm` and `public, max-age=31536000, immutable` caching for content-hashed frontend assets.
  - Enabled `lto = true` (fat LTO) for release builds.
  - CI now builds and embeds the Leptos WASM bundle automatically, publishes raw ready-to-run Linux binaries (no tarball extraction needed), and uses Node.js 24-native Actions (`@v7` / `@v3`).

### Fixed
- Fixed Bilibili DASH black screen by preserving server-proxied `/api/media/mpd/{token}` URLs instead of rewriting them to `/api/media/stream`.
- Removed unsupported `streaming.buffer.stableBufferTime` parameter from `dash.js` 5.3.0 config.
- Fixed shared Bilibili playback account precedence so `MediaItem.provider_id` takes priority over viewers' local preferences.

## [0.1.0] - 2026-12-28

### Added
- **Single-binary Nightly Rust cinema server** (`edition = "2024"`, `rustc nightly`) with 6 modular workspace crates (`velvet-common`, `velvet-storage`, `velvet-providers`, `velvet-realtime`, `velvet-webui`, `velvet-server`).
- **Real-time synchronized watch rooms** powered by Axum WebSockets, `DashMap`, NTP clock-offset estimation, host 5s heartbeats, smooth playback-rate nudge convergence, and automatic host transfer.
- **Persistent playback progress**: Saves room `media_id`, `position_secs`, and `playback_rate` to SQLite `app_meta` (`room_playback:{room_id}`) on playback actions and member leave so rejoining or restarting resumes where playback paused.
- **Bilibili DASH multi-quality & PiliPlus-style CDN switcher**:
  - WBI signing + `buvid3`/`buvid4` caching + offline QR login + Cookie / PiliPlus JSON multi-account import.
  - Pure-Rust MPEG-DASH MPD generation (`/api/media/mpd/{token}`) and range-aware segment proxying (`/api/media/segment/{token}`) backed by `moka` caches.
  - 21 selectable CDN nodes with automatic `os=mcdn` / PCDN avoidance and `avc1 > hev1 > av01` codec preference.
  - Native Bilibili XML danmaku fetching & decoding (plain / raw-deflate / zlib).
- **Additional media providers**: `local` (traversal-safe + sidecar `.vtt`/`.srt`/`.ass`), `alist` / OpenList v3, and `direct` HTTP(S) URLs with magic-bytes sniffing (`ftyp` vs EBML) and on-demand FFmpeg fMP4 remuxing.
- **Modern Aurora Teal-Cyan WebUI**:
  - Pre-compressed (Brotli/Gzip) embedded ES2024 frontend with SHA-256 `ETag`.
  - Custom auto-hiding glassmorphic player dock (buffered scrub bar + hover preview, speed `0.5×–2×`, PiP, theater wide mode, danmaku-preserving fullscreen, collapsible Audio FX drawer, center HUD feedback).
  - Full keyboard shortcuts (`Space/K`, `←/→/J/L`, `↑/↓`, `M`, `F`, `T`, `D`, `C`, `P`, `[ / ]`, `0–9`, `?`, `Esc`).
  - Offscreen-sprite danmaku renderer with `ResizeObserver`, binary-search cursor, and pause-aware `rAF` suspension (`0%` CPU idle).
  - Strictly lazy Web Audio API enhancer (`0%–300%` gain + dynamics compressor).
  - Mobile-first polish (`theme-color: #060a12`, `safe-area-inset-*`, scrollable statusbar, touch-friendly dock).
- **Multi-account private cinema auth**: Argon2id password hashing, HS256 JWT, disabled-by-default public registration toggleable live in admin settings, and full user management.
