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

/// Extracts forwarding HTTP headers (`User-Agent`, `Referer`, `Cookie`, and `header_*`)
/// from a [`velvet_common::ProviderConfig`]'s options map.
pub(crate) fn collect_forward_headers(
    config: &velvet_common::ProviderConfig,
) -> std::collections::BTreeMap<String, String> {
    let mut headers = std::collections::BTreeMap::new();
    for (k, v) in &config.options {
        if v.trim().is_empty() {
            continue;
        }
        match k.as_str() {
            "user_agent" | "User-Agent" => {
                headers.insert("User-Agent".to_string(), v.clone());
            }
            "referer" | "Referer" => {
                headers.insert("Referer".to_string(), v.clone());
            }
            "cookie" | "Cookie" => {
                headers.insert("Cookie".to_string(), v.clone());
            }
            other if other.starts_with("header_") => {
                let name = &other["header_".len()..];
                if !name.is_empty() {
                    headers.insert(name.to_string(), v.clone());
                }
            }
            _ => {}
        }
    }
    headers
}
