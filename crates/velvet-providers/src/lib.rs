//! Media providers, magic-bytes container sniffer, and FFmpeg remux/subtitle pipeline
//! for `velvet`.

#![feature(impl_trait_in_assoc_type)]
#![feature(once_cell_try)]

pub mod alist;
pub mod bili_danmaku;
pub mod bili_extras;
pub mod bili_wbi;
pub mod bilibili;
pub mod direct;
pub mod ffmpeg;
pub mod local;
pub mod registry;
pub mod sniff;

pub use alist::{AlistLoginResult, AlistProvider, alist_password_hash};
pub use bili_extras::{BiliFeedItem, BiliHistoryPage, BiliSponsorSegment};
pub use bilibili::{
    BiliAccountInfo, BiliDashResolved, BiliDashStreamInfo, BiliQrCode, BiliQrPollResult,
    BiliResolveOutput, BiliVideoId, BilibiliProvider, bili_cdn_options, build_dash_mpd,
    extract_cookies_from_headers, parse_bilibili_id, parse_bilibili_page, rewrite_bili_cdn_url,
};
pub use direct::DirectProvider;
pub use ffmpeg::{
    FfmpegCapabilities, ProbeInfo, RemuxOptions, RemuxStream, convert_srt_to_vtt, detect_ffmpeg,
    extract_subtitle_vtt, probe_media, spawn_remux,
};
pub use local::LocalProvider;
pub use registry::ProviderRegistry;
pub use sniff::{engine_hint_for, enrich_with_ffprobe, sniff_bytes, sniff_file, sniff_url};
