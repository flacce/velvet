//! Bilibili CDN selection/rewriting, codec preference, and MPEG-DASH MPD generation.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use regex::Regex;
use serde::Deserialize;
use velvet_common::{MediaCdnOption, MediaQualityOption};

static MCDN_RESOURCE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"/v\d+/resource").expect("valid mcdn resource regex"));

/// Bilibili CDN list ported from PiliPlus `CDNService`.
pub(super) const BILI_CDNS: &[(&str, &str, Option<&str>)] = &[
    ("backupUrl", "测速自动优选（避开 PCDN）", None),
    ("baseUrl", "默认直连", None),
    ("ali", "阿里云 (ali)", Some("upos-sz-mirrorali.bilivideo.com")),
    ("alib", "阿里云 (alib)", Some("upos-sz-mirroralib.bilivideo.com")),
    ("alio1", "阿里云 (alio1)", Some("upos-sz-mirroralio1.bilivideo.com")),
    ("cos", "腾讯云 (cos)", Some("upos-sz-mirrorcos.bilivideo.com")),
    ("cosb", "腾讯云 VOD (cosb)", Some("upos-sz-mirrorcosb.bilivideo.com")),
    ("coso1", "腾讯云 (coso1)", Some("upos-sz-mirrorcoso1.bilivideo.com")),
    ("hw", "华为云 (hw)", Some("upos-sz-mirrorhw.bilivideo.com")),
    ("hwb", "华为云 (hwb)", Some("upos-sz-mirrorhwb.bilivideo.com")),
    ("hwo1", "华为云 (hwo1)", Some("upos-sz-mirrorhwo1.bilivideo.com")),
    ("hw_08c", "华为云 (08c)", Some("upos-sz-mirror08c.bilivideo.com")),
    ("hw_08h", "华为云 (08h)", Some("upos-sz-mirror08h.bilivideo.com")),
    ("hw_08ct", "华为云 (08ct)", Some("upos-sz-mirror08ct.bilivideo.com")),
    ("tf_hw", "华为云 (tf_hw)", Some("upos-tf-all-hw.bilivideo.com")),
    ("tf_tx", "腾讯云 (tf_tx)", Some("upos-tf-all-tx.bilivideo.com")),
    ("aliov", "阿里云海外 (aliov)", Some("upos-sz-mirroraliov.bilivideo.com")),
    ("cosov", "腾讯云海外 (cosov)", Some("upos-sz-mirrorcosov.bilivideo.com")),
    ("hwov", "华为云海外 (hwov)", Some("upos-sz-mirrorhwov.bilivideo.com")),
    ("hk_bcache", "B站香港 (hk_bcache)", Some("cn-hk-eq-bcache-01.bilivideo.com")),
    ("akamai", "Akamai 海外", Some("upos-hz-mirrorakam.akamaized.net")),
];

/// Returns selectable Bilibili CDN options for frontend menus.
pub fn bili_cdn_options() -> Vec<MediaCdnOption> {
    BILI_CDNS
        .iter()
        .map(|(id, label, _)| MediaCdnOption {
            id: (*id).to_string(),
            label: (*label).to_string(),
        })
        .collect()
}

fn rewrite_url_host(raw: &str, new_host: &str) -> Option<String> {
    let mut parsed = url::Url::parse(raw).ok()?;
    parsed.set_scheme("https").ok()?;
    parsed.set_host(Some(new_host)).ok()?;
    parsed.set_port(None).ok()?;
    Some(parsed.into())
}

fn is_standard_upos_mirror(host: &str, path: &str) -> bool {
    if !path.contains("/upgcxcode/") {
        return false;
    }
    let h = host.to_ascii_lowercase();
    (h.starts_with("upos-") && h.contains("-mirror") && h.ends_with(".bilivideo.com"))
        || (h.starts_with("upos-tf-") && h.ends_with(".bilivideo.com"))
        || (h.starts_with("proxy-tf-") && h.ends_with(".bilivideo.com"))
}

fn is_ip_host(host: &str) -> bool {
    host.parse::<std::net::IpAddr>().is_ok()
        || (host.starts_with('[')
            && host.ends_with(']')
            && host[1..host.len() - 1].parse::<std::net::Ipv6Addr>().is_ok())
}

/// Rewrites/selects a Bilibili stream URL according to the chosen CDN ID (ported from PiliPlus `VideoUtils.getCdnUrl`).
pub fn rewrite_bili_cdn_url(urls: &[String], cdn_id: &str) -> String {
    if urls.is_empty() {
        return String::new();
    }
    if cdn_id == "baseUrl" {
        return urls[0].clone();
    }
    if cdn_id == "akamai" {
        for raw in urls {
            if let Ok(parsed) = url::Url::parse(raw)
                && parsed
                    .host_str()
                    .is_some_and(|h| h.eq_ignore_ascii_case("upos-hz-mirrorakam.akamaized.net"))
            {
                return raw.clone();
            }
        }
        return urls[0].clone();
    }

    let target_host = BILI_CDNS
        .iter()
        .find(|(id, _, _)| *id == cdn_id)
        .and_then(|(_, _, host)| *host);

    let mut mcdn_upgcxcode: Option<String> = None;
    let mut mcdn_tf: Option<String> = None;

    for raw in urls {
        if let Ok(parsed) = url::Url::parse(raw) {
            let host = parsed.host_str().unwrap_or("");
            let path = parsed.path();
            if is_standard_upos_mirror(host, path) {
                let is_mcdn = parsed
                    .query_pairs()
                    .any(|(k, v)| k == "os" && v == "mcdn");
                if is_mcdn {
                    if mcdn_upgcxcode.is_none() {
                        mcdn_upgcxcode = Some(raw.clone());
                    }
                    continue;
                }
                if cdn_id == "backupUrl" {
                    return raw.clone();
                }
                if let Some(target) = target_host
                    && let Some(rewritten) = rewrite_url_host(raw, target)
                {
                    return rewritten;
                }
            } else if host.contains(".mcdn.bilivideo.")
                || (is_ip_host(host) && MCDN_RESOURCE_RE.is_match(path))
            {
                if mcdn_tf.is_none() {
                    mcdn_tf = Some(raw.clone());
                }
            } else if path.contains("/upgcxcode/") {
                if mcdn_upgcxcode.is_none() {
                    mcdn_upgcxcode = Some(raw.clone());
                }
            } else if host.contains("szbdyd.com") {
                let xy_usource = parsed
                    .query_pairs()
                    .find(|(k, _)| k == "xy_usource")
                    .map(|(_, v)| v.into_owned())
                    .filter(|s| !s.is_empty());
                if let Some(new_host) = xy_usource.as_deref().or(target_host)
                    && let Some(rewritten) = rewrite_url_host(raw, new_host)
                {
                    return rewritten;
                }
            }
        } else if raw.contains(".mcdn.bilivideo.") {
            if mcdn_tf.is_none() {
                mcdn_tf = Some(raw.clone());
            }
        } else if raw.contains("/upgcxcode/") && mcdn_upgcxcode.is_none() {
            mcdn_upgcxcode = Some(raw.clone());
        }
    }

    if let Some(u) = mcdn_upgcxcode {
        let fallback_host = target_host.unwrap_or("upos-sz-mirrorali.bilivideo.com");
        return rewrite_url_host(&u, fallback_host).unwrap_or(u);
    }
    if let Some(u) = mcdn_tf {
        let encoded = url::form_urlencoded::byte_serialize(u.as_bytes()).collect::<String>();
        return format!("https://proxy-tf-all-ws.bilivideo.com?url={encoded}");
    }
    urls.last().cloned().unwrap_or_default()
}

/// Selected DASH stream metadata prepared for MPD generation and segment proxying.
#[derive(Debug, Clone)]
pub struct BiliDashStreamInfo {
    pub id: u32,
    pub url: String,
    pub fallback_urls: Vec<String>,
    pub mime_type: String,
    pub codecs: String,
    pub bandwidth: u32,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub frame_rate: Option<String>,
    pub init_range: Option<String>,
    pub index_range: Option<String>,
}

const AUTO_PROBE_HOSTS: &[&str] = &[
    "upos-sz-mirrorali.bilivideo.com",
    "upos-sz-mirrorcos.bilivideo.com",
    "upos-sz-mirrorhw.bilivideo.com",
    "upos-sz-mirrorcosb.bilivideo.com",
    "upos-sz-mirroralib.bilivideo.com",
];

const MAX_PROBE_CANDIDATES: usize = 8;
const PROBE_TIMEOUT_MS: u64 = 2000;

fn is_clean_upos_url(raw: &str) -> bool {
    let Ok(parsed) = url::Url::parse(raw) else {
        return false;
    };
    let host = parsed.host_str().unwrap_or("");
    let path = parsed.path();
    if !is_standard_upos_mirror(host, path) || path.contains("/v1/resource") || path.contains("/v2/resource") {
        return false;
    }
    !parsed.query_pairs().any(|(k, v)| k == "os" && v == "mcdn")
}

/// Builds deduplicated fallback URLs for a Bilibili DASH stream (raw candidates + clean ali/cos mirrors).
pub fn build_bili_fallback_urls(primary: &str, candidates: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut push_unique = |u: String| {
        if !u.is_empty() && u != primary && !out.contains(&u) {
            out.push(u);
        }
    };
    for c in candidates {
        if is_clean_upos_url(c) {
            for host in ["upos-sz-mirrorali.bilivideo.com", "upos-sz-mirrorcos.bilivideo.com"] {
                if let Some(rewritten) = rewrite_url_host(c, host) {
                    push_unique(rewritten);
                }
            }
            push_unique(c.clone());
        }
    }
    for c in candidates {
        push_unique(c.clone());
    }
    out
}

/// Builds a bounded, deduplicated list of candidate URLs for parallel CDN speed probing.
pub fn build_bili_probe_urls(primary: &str, candidates: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut push_unique = |u: String| {
        if out.len() < MAX_PROBE_CANDIDATES && !u.is_empty() && !out.contains(&u) {
            out.push(u);
        }
    };
    push_unique(primary.to_string());
    // Include raw clean UPOS candidates before synthetic mirror rewrites.
    for c in candidates {
        if is_clean_upos_url(c) {
            push_unique(c.clone());
        }
    }
    // Only rewrite a genuine non-mcdn UPOS URL; rewriting an mcdn /v1/resource/ URL yields 403.
    let base = candidates
        .iter()
        .map(String::as_str)
        .find(|c| is_clean_upos_url(c))
        .or_else(|| is_clean_upos_url(primary).then_some(primary));
    if let Some(base) = base {
        for host in AUTO_PROBE_HOSTS {
            if let Some(rewritten) = rewrite_url_host(base, host) {
                push_unique(rewritten);
            }
        }
    }
    for c in candidates {
        push_unique(c.clone());
    }
    out
}

/// Concurrently probes candidate CDN URLs with a small Range request and returns `(best_url, fallback_urls)`.
/// Healthy `200`/`206` URLs are ordered by lowest latency; failed/timed-out URLs stay at the tail as fallbacks.
pub async fn probe_and_rank_urls(
    client: &reqwest::Client,
    primary: String,
    fallbacks: Vec<String>,
    candidates: &[String],
    headers: &BTreeMap<String, String>,
    stream_label: &str,
) -> (String, Vec<String>) {
    let probe_urls = build_bili_probe_urls(&primary, candidates);
    if probe_urls.len() <= 1 {
        return (primary, fallbacks);
    }

    let mut join_set = tokio::task::JoinSet::new();
    for (idx, target_url) in probe_urls.iter().cloned().enumerate() {
        let client = client.clone();
        let headers = headers.clone();
        join_set.spawn(async move {
            let start = std::time::Instant::now();
            let mut req = client.get(&target_url).header("Range", "bytes=0-65535");
            for (k, v) in &headers {
                req = req.header(k.as_str(), v.as_str());
            }
            let fut = async {
                let mut resp = req.send().await.ok()?;
                let status = resp.status();
                if status != reqwest::StatusCode::PARTIAL_CONTENT && status != reqwest::StatusCode::OK
                {
                    return None;
                }
                // Confirm the server actually delivers payload bytes, not just headers.
                let _ = resp.chunk().await.ok()?;
                Some((status.as_u16(), start.elapsed().as_millis() as u64))
            };
            let res = tokio::time::timeout(
                std::time::Duration::from_millis(PROBE_TIMEOUT_MS),
                fut,
            )
            .await
            .ok()
            .flatten();
            (idx, target_url, res)
        });
    }

    let mut healthy: Vec<(u64, usize, String)> = Vec::new();
    let mut unhealthy: Vec<(usize, String)> = Vec::new();

    while let Some(joined) = join_set.join_next().await {
        if let Ok((idx, target_url, outcome)) = joined {
            let host = url::Url::parse(&target_url)
                .ok()
                .and_then(|u| u.host_str().map(str::to_string))
                .unwrap_or_default();
            match outcome {
                Some((status, ms)) => {
                    tracing::debug!(stream = stream_label, %host, status, latency_ms = ms, "bili cdn probe ok");
                    healthy.push((ms, idx, target_url));
                }
                None => {
                    tracing::debug!(stream = stream_label, %host, "bili cdn probe failed");
                    unhealthy.push((idx, target_url));
                }
            }
        }
    }

    healthy.sort_by_key(|(ms, idx, _)| (*ms, *idx));
    unhealthy.sort_by_key(|(idx, _)| *idx);

    let mut ordered = Vec::new();
    let mut push_unique = |u: String| {
        if !u.is_empty() && !ordered.contains(&u) {
            ordered.push(u);
        }
    };

    if let Some((best_ms, _, best_url)) = healthy.first() {
        let best_host = url::Url::parse(best_url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_string))
            .unwrap_or_default();
        tracing::info!(
            stream = stream_label,
            %best_host,
            latency_ms = best_ms,
            healthy_count = healthy.len(),
            total_probed = probe_urls.len(),
            "selected fastest bili CDN"
        );
    } else {
        tracing::warn!(
            stream = stream_label,
            total_probed = probe_urls.len(),
            "no healthy bili CDN responded during probe, keeping original order"
        );
        return (primary, fallbacks);
    }

    for (_, _, u) in healthy {
        push_unique(u);
    }
    for (_, u) in unhealthy {
        push_unique(u);
    }
    push_unique(primary);
    for u in fallbacks {
        push_unique(u);
    }

    let best = ordered.remove(0);
    (best, ordered)
}

/// Resolved Bilibili DASH playback bundle.
#[derive(Debug, Clone)]
pub struct BiliDashResolved {
    pub title: Option<String>,
    pub duration_secs: f64,
    pub headers: BTreeMap<String, String>,
    pub video: BiliDashStreamInfo,
    pub audio: Option<BiliDashStreamInfo>,
    pub qualities: Vec<MediaQualityOption>,
    pub active_quality: u32,
    pub cdns: Vec<MediaCdnOption>,
    pub active_cdn: String,
}

fn xml_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Generates a static MPEG-DASH MPD XML document pointing at proxied segment URLs.
pub fn build_dash_mpd(dash: &BiliDashResolved, video_url: &str, audio_url: Option<&str>) -> String {
    let dur = if dash.duration_secs.is_finite() && dash.duration_secs > 0.0 {
        dash.duration_secs
    } else {
        0.0
    };
    let dur_str = format!("PT{dur:.3}S");
    let v = &dash.video;
    let v_mime = xml_escape(&v.mime_type);
    let v_codecs = xml_escape(&v.codecs);
    let v_url = xml_escape(video_url);
    let mut v_attrs = format!(
        "id=\"v-{}\" bandwidth=\"{}\" mimeType=\"{v_mime}\" codecs=\"{v_codecs}\"",
        v.id, v.bandwidth
    );
    if let Some(w) = v.width {
        v_attrs.push_str(&format!(" width=\"{w}\""));
    }
    if let Some(h) = v.height {
        v_attrs.push_str(&format!(" height=\"{h}\""));
    }
    if let Some(ref fps) = v.frame_rate
        && !fps.trim().is_empty()
    {
        v_attrs.push_str(&format!(" frameRate=\"{}\"", xml_escape(fps.trim())));
    }

    let v_seg = match (v.init_range.as_deref(), v.index_range.as_deref()) {
        (Some(init), Some(idx)) if !init.is_empty() && !idx.is_empty() => format!(
            "<SegmentBase indexRange=\"{}\"><Initialization range=\"{}\"/></SegmentBase>",
            xml_escape(idx),
            xml_escape(init)
        ),
        _ => String::new(),
    };

    let audio_set = match (dash.audio.as_ref(), audio_url) {
        (Some(a), Some(a_raw_url)) => {
            let a_mime = xml_escape(&a.mime_type);
            let a_codecs = xml_escape(&a.codecs);
            let a_url = xml_escape(a_raw_url);
            let a_seg = match (a.init_range.as_deref(), a.index_range.as_deref()) {
                (Some(init), Some(idx)) if !init.is_empty() && !idx.is_empty() => format!(
                    "<SegmentBase indexRange=\"{}\"><Initialization range=\"{}\"/></SegmentBase>",
                    xml_escape(idx),
                    xml_escape(init)
                ),
                _ => String::new(),
            };
            format!(
                "\n    <AdaptationSet contentType=\"audio\" mimeType=\"{a_mime}\" startWithSAP=\"1\">\n      <Representation id=\"a-{}\" bandwidth=\"{}\" mimeType=\"{a_mime}\" codecs=\"{a_codecs}\">\n        <BaseURL>{a_url}</BaseURL>\n        {a_seg}\n      </Representation>\n    </AdaptationSet>",
                a.id, a.bandwidth
            )
        }
        _ => String::new(),
    };

    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" type=\"static\" mediaPresentationDuration=\"{dur_str}\" minBufferTime=\"PT1.5S\" profiles=\"urn:mpeg:dash:profile:isoff-on-demand:2011\">\n  <Period id=\"0\" start=\"PT0S\" duration=\"{dur_str}\">\n    <AdaptationSet contentType=\"video\" mimeType=\"{v_mime}\" startWithSAP=\"1\">\n      <Representation {v_attrs}>\n        <BaseURL>{v_url}</BaseURL>\n        {v_seg}\n      </Representation>\n    </AdaptationSet>{audio_set}\n  </Period>\n</MPD>\n"
    )
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct BiliDashData {
    #[serde(default)]
    pub(super) duration: Option<f64>,
    #[serde(default)]
    pub(super) video: Vec<BiliDashStream>,
    #[serde(default)]
    pub(super) audio: Vec<BiliDashStream>,
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct BiliDashStream {
    #[serde(default)]
    pub(super) id: u32,
    #[serde(default)]
    pub(super) base_url: String,
    #[serde(default)]
    pub(super) backup_url: Option<Vec<String>>,
    #[serde(default)]
    pub(super) bandwidth: u32,
    #[serde(default)]
    pub(super) mime_type: String,
    #[serde(default)]
    pub(super) codecs: String,
    #[serde(default)]
    pub(super) width: Option<u32>,
    #[serde(default)]
    pub(super) height: Option<u32>,
    #[serde(default)]
    pub(super) frame_rate: Option<String>,
    #[serde(default)]
    pub(super) codecid: Option<u32>,
    #[serde(default)]
    pub(super) segment_base: Option<BiliSegmentBase>,
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct BiliSegmentBase {
    #[serde(default)]
    pub(super) initialization: Option<String>,
    #[serde(default)]
    pub(super) index_range: Option<String>,
}

fn codec_preference_rank(codecid: Option<u32>) -> u8 {
    match codecid {
        Some(7) => 0,  // AVC / H.264
        Some(12) => 1, // HEVC / H.265
        Some(13) => 2, // AV1
        _ => 3,
    }
}

pub(super) fn stream_candidate_urls(stream: &BiliDashStream) -> Vec<String> {
    let backups = stream.backup_url.as_deref().unwrap_or(&[]);
    let mut urls = Vec::with_capacity(1 + backups.len());
    if !stream.base_url.is_empty() {
        urls.push(stream.base_url.clone());
    }
    for u in backups {
        if !u.is_empty() {
            urls.push(u.clone());
        }
    }
    urls
}

pub(super) fn pick_preferred_dash_stream(
    streams: &[BiliDashStream],
    target_id: u32,
) -> Option<&BiliDashStream> {
    streams
        .iter()
        .filter(|s| s.id == target_id && !s.base_url.is_empty())
        .min_by_key(|s| codec_preference_rank(s.codecid))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cdn_rewrite_backup_url_skips_mcdn() {
        let urls = vec![
            "https://xy123.mcdn.bilivideo.cn:8082/v1/resource/abc".to_string(),
            "https://upos-sz-mirror08c.bilivideo.com/upgcxcode/12/34/file.m4s?os=mcdn&e=1"
                .to_string(),
            "https://upos-sz-mirrorcos.bilivideo.com/upgcxcode/12/34/file.m4s?os=upos&e=1"
                .to_string(),
        ];
        let picked = rewrite_bili_cdn_url(&urls, "backupUrl");
        assert_eq!(
            picked,
            "https://upos-sz-mirrorcos.bilivideo.com/upgcxcode/12/34/file.m4s?os=upos&e=1"
        );
    }

    #[test]
    fn cdn_rewrite_replaces_upos_host() {
        let urls = vec![
            "https://upos-sz-mirrorhw.bilivideo.com/upgcxcode/12/34/file.m4s?e=1".to_string(),
        ];
        let picked = rewrite_bili_cdn_url(&urls, "cos");
        assert_eq!(
            picked,
            "https://upos-sz-mirrorcos.bilivideo.com/upgcxcode/12/34/file.m4s?e=1"
        );
    }

    #[test]
    fn cdn_rewrite_akamai_never_overwrites_other_host() {
        let urls = vec![
            "https://upos-sz-mirrorhw.bilivideo.com/upgcxcode/12/34/file.m4s?e=1".to_string(),
        ];
        assert_eq!(rewrite_bili_cdn_url(&urls, "akamai"), urls[0]);

        let with_akamai = vec![
            "https://upos-sz-mirrorhw.bilivideo.com/upgcxcode/12/34/file.m4s?e=1".to_string(),
            "https://upos-hz-mirrorakam.akamaized.net/upgcxcode/12/34/file.m4s?hdnts=abc"
                .to_string(),
        ];
        assert_eq!(rewrite_bili_cdn_url(&with_akamai, "akamai"), with_akamai[1]);
    }

    #[test]
    fn cdn_rewrite_os_mcdn_upgcxcode_rewritten() {
        let urls = vec![
            "https://upos-sz-mirror08c.bilivideo.com/upgcxcode/12/34/file.m4s?os=mcdn&e=1"
                .to_string(),
        ];
        assert_eq!(
            rewrite_bili_cdn_url(&urls, "backupUrl"),
            "https://upos-sz-mirrorali.bilivideo.com/upgcxcode/12/34/file.m4s?os=mcdn&e=1"
        );
    }

    #[test]
    fn codec_preference_prefers_avc_over_hevc_and_av1() {
        let streams = vec![
            BiliDashStream {
                id: 80,
                base_url: "https://example.com/av1.m4s".to_string(),
                codecid: Some(13),
                codecs: "av01.0.05M.08".to_string(),
                ..Default::default()
            },
            BiliDashStream {
                id: 80,
                base_url: "https://example.com/hevc.m4s".to_string(),
                codecid: Some(12),
                codecs: "hev1.1.6.L120.90".to_string(),
                ..Default::default()
            },
            BiliDashStream {
                id: 80,
                base_url: "https://example.com/avc.m4s".to_string(),
                codecid: Some(7),
                codecs: "avc1.640028".to_string(),
                ..Default::default()
            },
        ];
        let picked = pick_preferred_dash_stream(&streams, 80).expect("should pick avc");
        assert_eq!(picked.codecs, "avc1.640028");
    }

    #[test]
    fn build_dash_mpd_escapes_xml() {
        let dash = BiliDashResolved {
            title: Some("A&B".to_string()),
            duration_secs: 12.345,
            headers: BTreeMap::new(),
            video: BiliDashStreamInfo {
                id: 80,
                url: "https://example.com/v?a=1&b=2".to_string(),
                fallback_urls: Vec::new(),
                mime_type: "video/mp4".to_string(),
                codecs: "avc1.640028".to_string(),
                bandwidth: 1500000,
                width: Some(1920),
                height: Some(1080),
                frame_rate: Some("30".to_string()),
                init_range: Some("0-999".to_string()),
                index_range: Some("1000-1999".to_string()),
            },
            audio: Some(BiliDashStreamInfo {
                id: 30280,
                url: "https://example.com/a?x=1&y=2".to_string(),
                fallback_urls: Vec::new(),
                mime_type: "audio/mp4".to_string(),
                codecs: "mp4a.40.2".to_string(),
                bandwidth: 128000,
                width: None,
                height: None,
                frame_rate: None,
                init_range: Some("0-888".to_string()),
                index_range: Some("889-1200".to_string()),
            }),
            qualities: Vec::new(),
            active_quality: 80,
            cdns: bili_cdn_options(),
            active_cdn: "backupUrl".to_string(),
        };
        let xml = build_dash_mpd(
            &dash,
            "/api/media/segment/v?a=1&b=2",
            Some("/api/media/segment/a?x=1&y=2"),
        );
        assert!(xml.contains("mediaPresentationDuration=\"PT12.345S\""));
        assert!(xml.contains("<BaseURL>/api/media/segment/v?a=1&amp;b=2</BaseURL>"));
        assert!(xml.contains("<BaseURL>/api/media/segment/a?x=1&amp;y=2</BaseURL>"));
        assert!(xml.contains("indexRange=\"1000-1999\""));
        assert!(xml.contains("range=\"0-999\""));
    }

    #[test]
    fn build_bili_probe_urls_dedupes_and_caps() {
        let primary = "https://upos-sz-mirrorhw.bilivideo.com/upgcxcode/12/34/file.m4s?e=1";
        let candidates = vec![
            primary.to_string(),
            "https://upos-sz-mirrorali.bilivideo.com/upgcxcode/12/34/file.m4s?e=1".to_string(),
            "https://upos-sz-mirrorcos.bilivideo.com/upgcxcode/12/34/file.m4s?e=1".to_string(),
        ];
        let probed = build_bili_probe_urls(primary, &candidates);
        assert!(probed.len() <= MAX_PROBE_CANDIDATES);
        assert_eq!(probed[0], primary);
        assert!(probed.iter().any(|u| u.contains("upos-sz-mirrorali.bilivideo.com")));
        assert!(probed.iter().any(|u| u.contains("upos-sz-mirrorcos.bilivideo.com")));
        let mut uniq = probed.clone();
        uniq.sort();
        uniq.dedup();
        assert_eq!(uniq.len(), probed.len());
    }

    #[test]
    fn build_bili_probe_urls_never_rewrites_mcdn_url() {
        let mcdn = "https://xy123.mcdn.bilivideo.cn:8082/v1/resource/upgcxcode/58/77/file.m4s?e=1";
        let upos = "https://upos-sz-mirrorhw.bilivideo.com/upgcxcode/58/77/file.m4s?e=1";
        let candidates = vec![mcdn.to_string(), upos.to_string()];
        let probed = build_bili_probe_urls(upos, &candidates);
        assert!(probed.iter().all(|u| !u.contains("mirrorali.bilivideo.com/v1/resource")));
        assert!(probed.iter().all(|u| !u.contains("mirrorcos.bilivideo.com/v1/resource")));
        assert!(probed.iter().any(|u| u.contains("mirrorali.bilivideo.com/upgcxcode/")));
        assert!(probed.iter().any(|u| u == upos));
        let fallbacks = build_bili_fallback_urls(upos, &candidates);
        assert!(fallbacks.iter().all(|u| !u.contains("mirrorali.bilivideo.com/v1/resource")));
    }
}
