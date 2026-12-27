# Changelog

All notable changes to **Velvet · 绒幕** will be documented in this file.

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
