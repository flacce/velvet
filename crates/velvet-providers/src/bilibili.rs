//! Bilibili BV/AV URL parser and public API resolver.

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;
use serde::{Deserialize, Serialize};
use velvet_common::{
    AppError, AppResult, ContainerFormat, DanmakuItem, MediaCdnOption, MediaKind, MediaProvider,
    MediaQualityOption, PlaybackEngineHint, ProviderConfig, ProviderEntry, ProviderKind,
    ResolvedMedia, SniffResult,
};

use crate::bili_danmaku::{decode_danmaku_xml, parse_danmaku_xml};
use crate::bili_wbi::{BiliRiskCache, current_unix_secs, merge_buvid_cookie, sign_wbi_query};

const BILI_REFERER: &str = "https://www.bilibili.com/";
const BILI_USER_AGENT: &str =
    "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36";

static BV_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\b(BV[0-9A-Za-z]{10})\b").expect("valid BV regex"));
static AV_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\bav(\d+)\b").expect("valid AV regex"));
static MCDN_RESOURCE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"/v\d+/resource").expect("valid mcdn resource regex"));

/// Bilibili CDN list ported from PiliPlus `CDNService`.
const BILI_CDNS: &[(&str, &str, Option<&str>)] = &[
    ("backupUrl", "自动优选（避开 PCDN）", None),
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
        || (host.starts_with('[') && host.ends_with(']') && host[1..host.len() - 1].parse::<std::net::Ipv6Addr>().is_ok())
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
    pub mime_type: String,
    pub codecs: String,
    pub bandwidth: u32,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub frame_rate: Option<String>,
    pub init_range: Option<String>,
    pub index_range: Option<String>,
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

/// Output of [`BilibiliProvider::resolve_with_options`].
#[derive(Debug, Clone)]
pub enum BiliResolveOutput {
    Dash(BiliDashResolved),
    Direct(ResolvedMedia),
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

/// Parsed Bilibili video identifier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BiliVideoId {
    Bvid(String),
    Aid(u64),
}

/// Extracts a [`BiliVideoId`] from a Bilibili URL or raw `BV...` / `av...` string.
pub fn parse_bilibili_id(input: &str) -> Option<BiliVideoId> {
    if let Some(caps) = BV_RE.captures(input) {
        let raw = caps.get(1)?.as_str();
        // Canonicalize prefix to uppercase "BV"
        let normalized = format!("BV{}", &raw[2..]);
        return Some(BiliVideoId::Bvid(normalized));
    }
    if let Some(caps) = AV_RE.captures(input) {
        let aid = caps.get(1)?.as_str().parse::<u64>().ok()?;
        return Some(BiliVideoId::Aid(aid));
    }
    None
}

/// Generated Bilibili web QR login payload.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BiliQrCode {
    pub url: String,
    pub qrcode_key: String,
}

/// Bilibili account information returned from `/x/web-interface/nav`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BiliAccountInfo {
    pub logged_in: bool,
    pub mid: Option<u64>,
    pub uname: Option<String>,
    pub face: Option<String>,
    pub is_vip: bool,
    pub vip_label: Option<String>,
}

/// Result of polling a Bilibili web QR login session.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BiliQrPollResult {
    pub status: String,
    pub message: String,
    pub cookie: Option<String>,
    pub account: Option<BiliAccountInfo>,
}

/// Extracts `name=value` pairs (before the first `;`) from all `Set-Cookie` headers and joins them with `"; "`.
pub fn extract_cookies_from_headers(headers: &reqwest::header::HeaderMap) -> String {
    headers
        .get_all(reqwest::header::SET_COOKIE)
        .iter()
        .filter_map(|val| val.to_str().ok())
        .filter_map(|raw| {
            let pair = raw.split(';').next()?.trim();
            if pair.is_empty() || !pair.contains('=') {
                None
            } else {
                Some(pair)
            }
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// Extracts a 1-indexed multi-part page number (`?p=<page>`) from a Bilibili URL or query string.
pub fn parse_bilibili_page(input: &str) -> Option<u32> {
    let query = if let Ok(parsed) = url::Url::parse(input) {
        parsed.query()?.to_string()
    } else if let Some((_, q)) = input.split_once('?') {
        q.split('#').next()?.to_string()
    } else {
        return None;
    };

    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=')
            && k == "p"
            && let Ok(page) = v.parse::<u32>()
            && page >= 1
        {
            return Some(page);
        }
    }
    None
}

#[derive(Debug, Deserialize)]
struct BiliApiResponse<T> {
    code: i64,
    #[serde(default)]
    message: String,
    #[serde(default)]
    data: Option<T>,
}

#[derive(Debug, Default, Deserialize)]
struct BiliQrGenerateData {
    #[serde(default)]
    url: String,
    #[serde(default)]
    qrcode_key: String,
}

#[derive(Debug, Default, Deserialize)]
struct BiliQrPollData {
    #[serde(default)]
    code: i64,
    #[serde(default)]
    message: String,
}

#[derive(Debug, Default, Deserialize)]
struct BiliWbiImg {
    #[serde(default)]
    img_url: String,
    #[serde(default)]
    sub_url: String,
}

#[derive(Debug, Default, Deserialize)]
struct BiliNavData {
    #[serde(rename = "isLogin", default)]
    is_login: bool,
    #[serde(default)]
    mid: Option<u64>,
    #[serde(default)]
    uname: Option<String>,
    #[serde(default)]
    face: Option<String>,
    #[serde(rename = "vipStatus", default)]
    vip_status: i64,
    #[serde(default)]
    vip: Option<BiliVipInfo>,
    #[serde(default)]
    wbi_img: Option<BiliWbiImg>,
}

#[derive(Debug, Default, Deserialize)]
struct BiliVipInfo {
    #[serde(default)]
    label: Option<BiliVipLabel>,
}

#[derive(Debug, Default, Deserialize)]
struct BiliVipLabel {
    #[serde(default)]
    text: String,
}

#[derive(Debug, Default, Deserialize)]
struct BiliViewData {
    #[serde(default)]
    bvid: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    pic: Option<String>,
    #[serde(default)]
    cid: Option<u64>,
    #[serde(default)]
    duration: Option<f64>,
    #[serde(default)]
    pages: Vec<BiliPage>,
}

#[derive(Debug, Deserialize)]
struct BiliPage {
    cid: u64,
    page: u32,
    part: String,
    #[serde(default)]
    duration: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
struct BiliPlayUrlData {
    #[serde(default)]
    quality: Option<u32>,
    #[serde(default)]
    accept_quality: Vec<u32>,
    #[serde(default)]
    accept_description: Vec<String>,
    #[serde(default)]
    durl: Vec<BiliDurl>,
    #[serde(default)]
    dash: Option<BiliDashData>,
}

#[derive(Debug, Default, Deserialize)]
struct BiliDashData {
    #[serde(default)]
    duration: Option<f64>,
    #[serde(default)]
    video: Vec<BiliDashStream>,
    #[serde(default)]
    audio: Vec<BiliDashStream>,
}

#[derive(Debug, Default, Deserialize)]
struct BiliDashStream {
    #[serde(default)]
    id: u32,
    #[serde(default)]
    base_url: String,
    #[serde(default)]
    backup_url: Option<Vec<String>>,
    #[serde(default)]
    bandwidth: u32,
    #[serde(default)]
    mime_type: String,
    #[serde(default)]
    codecs: String,
    #[serde(default)]
    width: Option<u32>,
    #[serde(default)]
    height: Option<u32>,
    #[serde(default)]
    frame_rate: Option<String>,
    #[serde(default)]
    codecid: Option<u32>,
    #[serde(default)]
    segment_base: Option<BiliSegmentBase>,
}

#[derive(Debug, Default, Deserialize)]
struct BiliSegmentBase {
    #[serde(default)]
    initialization: Option<String>,
    #[serde(default)]
    index_range: Option<String>,
}

fn codec_preference_rank(codecid: Option<u32>) -> u8 {
    match codecid {
        Some(7) => 0,  // AVC / H.264
        Some(12) => 1, // HEVC / H.265
        Some(13) => 2, // AV1
        _ => 3,
    }
}

fn stream_candidate_urls(stream: &BiliDashStream) -> Vec<String> {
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

fn pick_preferred_dash_stream(streams: &[BiliDashStream], target_id: u32) -> Option<&BiliDashStream> {
    streams
        .iter()
        .filter(|s| s.id == target_id && !s.base_url.is_empty())
        .min_by_key(|s| codec_preference_rank(s.codecid))
}

fn quality_label_from_data(data: &BiliPlayUrlData, qn: u32) -> String {
    if let Some(idx) = data.accept_quality.iter().position(|&q| q == qn)
        && let Some(desc) = data.accept_description.get(idx)
        && !desc.trim().is_empty()
    {
        return desc.trim().to_string();
    }
    quality_fallback_label(qn).to_string()
}

fn quality_fallback_label(qn: u32) -> &'static str {
    match qn {
        127 => "8K 超高清",
        126 => "杜比视界",
        125 => "HDR 真彩",
        120 => "4K 超清",
        116 => "1080P60",
        112 => "1080P+",
        80 => "1080P 高清",
        64 => "720P 高清",
        32 => "480P 清晰",
        16 => "360P 流畅",
        _ => "默认画质",
    }
}

fn resolve_quality_label(data: &BiliPlayUrlData) -> Option<String> {
    let qn = data.quality?;
    Some(quality_label_from_data(data, qn))
}

#[derive(Debug, Deserialize)]
struct BiliDurl {
    url: String,
    #[serde(default)]
    backup_url: Option<Vec<String>>,
    #[serde(default)]
    length: Option<u64>,
}

/// Bilibili provider resolving public metadata and stream URLs with graceful error reporting.
pub struct BilibiliProvider {
    pub(crate) client: reqwest::Client,
    risk_cache: BiliRiskCache,
}

impl Default for BilibiliProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl BilibiliProvider {
    pub fn new() -> Self {
        let client = reqwest::Client::builder()
            .user_agent(BILI_USER_AGENT)
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(20))
            .build()
            .unwrap_or_default();
        Self {
            client,
            risk_cache: BiliRiskCache::default(),
        }
    }

    pub(crate) async fn build_headers_with_buvid(&self, config: &ProviderConfig) -> BTreeMap<String, String> {
        let mut headers = Self::build_headers(config);
        let existing_cookie = headers.get("Cookie").cloned().unwrap_or_default();
        if let Some((b3, b4)) = self.risk_cache.get_or_fetch_buvid(&self.client).await {
            let merged = merge_buvid_cookie(&existing_cookie, &b3, &b4);
            if !merged.is_empty() {
                headers.insert("Cookie".to_string(), merged);
            }
        }
        headers
    }

    pub(crate) async fn get_or_fetch_wbi_mixin(&self, headers: &BTreeMap<String, String>) -> Option<String> {
        if let Some(cached) = self.risk_cache.get_wbi_mixin().await {
            return Some(cached);
        }
        let mut req = self
            .client
            .get("https://api.bilibili.com/x/web-interface/nav");
        for (k, v) in headers {
            req = req.header(k.as_str(), v.as_str());
        }
        let resp = req.send().await.ok()?;
        let body: BiliApiResponse<BiliNavData> = resp.json().await.ok()?;
        let wbi = body.data?.wbi_img?;
        self.risk_cache
            .set_wbi_keys(&wbi.img_url, &wbi.sub_url)
            .await
    }

    fn build_headers(config: &ProviderConfig) -> BTreeMap<String, String> {
        let mut headers = BTreeMap::new();
        headers.insert("Referer".to_string(), BILI_REFERER.to_string());
        headers.insert("User-Agent".to_string(), BILI_USER_AGENT.to_string());
        if let Some(cookie) = config
            .options
            .get("cookie")
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
        {
            headers.insert("Cookie".to_string(), cookie.to_string());
        }
        headers
    }

    /// Generates a Bilibili web login QR code.
    pub async fn generate_qrcode(&self) -> AppResult<BiliQrCode> {
        let resp = self
            .client
            .get("https://passport.bilibili.com/x/passport-login/web/qrcode/generate")
            .header("Referer", BILI_REFERER)
            .header("User-Agent", BILI_USER_AGENT)
            .send()
            .await
            .map_err(|e| AppError::Upstream(format!("bilibili qrcode generate failed: {e}")))?;

        let status = resp.status();
        if !status.is_success() {
            return Err(AppError::Upstream(format!(
                "bilibili qrcode generate returned HTTP {status}"
            )));
        }

        let body: BiliApiResponse<BiliQrGenerateData> = resp
            .json()
            .await
            .map_err(|e| AppError::Upstream(format!("invalid bilibili qrcode JSON: {e}")))?;
        if body.code != 0 {
            return Err(AppError::Provider(format!(
                "bilibili qrcode generate error ({}): {}",
                body.code, body.message
            )));
        }

        let data = body
            .data
            .ok_or_else(|| AppError::Upstream("bilibili qrcode generate returned no data".to_string()))?;

        Ok(BiliQrCode {
            url: data.url,
            qrcode_key: data.qrcode_key,
        })
    }

    /// Polls a Bilibili web QR login session by `qrcode_key`.
    pub async fn poll_qrcode(&self, qrcode_key: &str) -> AppResult<BiliQrPollResult> {
        let resp = self
            .client
            .get("https://passport.bilibili.com/x/passport-login/web/qrcode/poll")
            .query(&[("qrcode_key", qrcode_key)])
            .header("Referer", BILI_REFERER)
            .header("User-Agent", BILI_USER_AGENT)
            .send()
            .await
            .map_err(|e| AppError::Upstream(format!("bilibili qrcode poll failed: {e}")))?;

        let http_status = resp.status();
        if !http_status.is_success() {
            return Err(AppError::Upstream(format!(
                "bilibili qrcode poll returned HTTP {http_status}"
            )));
        }

        let extracted_cookie = extract_cookies_from_headers(resp.headers());

        let body: BiliApiResponse<BiliQrPollData> = resp
            .json()
            .await
            .map_err(|e| AppError::Upstream(format!("invalid bilibili qrcode poll JSON: {e}")))?;
        if body.code != 0 {
            return Err(AppError::Provider(format!(
                "bilibili qrcode poll error ({}): {}",
                body.code, body.message
            )));
        }

        let data = body
            .data
            .ok_or_else(|| AppError::Upstream("bilibili qrcode poll returned no data".to_string()))?;

        let status = match data.code {
            86101 => "pending",
            86090 => "scanned",
            86038 => "expired",
            0 => "confirmed",
            _ => "error",
        }
        .to_string();

        if status == "confirmed" {
            let account = self.fetch_account_info(&extracted_cookie).await?;
            Ok(BiliQrPollResult {
                status,
                message: data.message,
                cookie: if extracted_cookie.is_empty() {
                    None
                } else {
                    Some(extracted_cookie)
                },
                account: Some(account),
            })
        } else {
            Ok(BiliQrPollResult {
                status,
                message: data.message,
                cookie: None,
                account: None,
            })
        }
    }

    /// Fetches Bilibili account information for the given cookie string.
    /// Returns `logged_in: false` immediately without network I/O if `cookie` is empty.
    pub async fn fetch_account_info(&self, cookie: &str) -> AppResult<BiliAccountInfo> {
        let trimmed = cookie.trim();
        if trimmed.is_empty() {
            return Ok(BiliAccountInfo {
                logged_in: false,
                mid: None,
                uname: None,
                face: None,
                is_vip: false,
                vip_label: None,
            });
        }

        let resp = self
            .client
            .get("https://api.bilibili.com/x/web-interface/nav")
            .header("Cookie", trimmed)
            .header("Referer", BILI_REFERER)
            .header("User-Agent", BILI_USER_AGENT)
            .send()
            .await
            .map_err(|e| AppError::Upstream(format!("bilibili nav API unreachable: {e}")))?;

        let status = resp.status();
        if !status.is_success() {
            return Err(AppError::Upstream(format!(
                "bilibili nav API returned HTTP {status}"
            )));
        }

        let body: BiliApiResponse<BiliNavData> = resp
            .json()
            .await
            .map_err(|e| AppError::Upstream(format!("invalid bilibili nav JSON: {e}")))?;

        if body.code == -101 {
            return Ok(BiliAccountInfo {
                logged_in: false,
                mid: None,
                uname: None,
                face: None,
                is_vip: false,
                vip_label: None,
            });
        }
        if body.code != 0 {
            return Err(AppError::Provider(format!(
                "bilibili nav error ({}): {}",
                body.code, body.message
            )));
        }

        let data = body.data.unwrap_or_default();
        if let Some(ref wbi) = data.wbi_img {
            let _ = self
                .risk_cache
                .set_wbi_keys(&wbi.img_url, &wbi.sub_url)
                .await;
        }
        if !data.is_login {
            return Ok(BiliAccountInfo {
                logged_in: false,
                mid: None,
                uname: None,
                face: None,
                is_vip: false,
                vip_label: None,
            });
        }

        let vip_label = data
            .vip
            .and_then(|v| v.label)
            .map(|l| l.text)
            .filter(|s| !s.is_empty());

        Ok(BiliAccountInfo {
            logged_in: true,
            mid: data.mid,
            uname: data.uname.filter(|s| !s.is_empty()),
            face: data.face.filter(|s| !s.is_empty()),
            is_vip: data.vip_status == 1,
            vip_label,
        })
    }

    async fn fetch_playurl_dash(
        &self,
        bvid: &str,
        cid: u64,
        qn: u32,
        headers: &BTreeMap<String, String>,
    ) -> AppResult<Option<BiliPlayUrlData>> {
        let cid_str = cid.to_string();
        let qn_str = qn.to_string();
        let mut urls = Vec::with_capacity(2);
        if let Some(mixin) = self.get_or_fetch_wbi_mixin(headers).await {
            let params = [
                ("bvid", bvid),
                ("cid", cid_str.as_str()),
                ("qn", qn_str.as_str()),
                ("fnval", "4048"),
                ("fnver", "0"),
                ("fourk", "1"),
            ];
            let signed = sign_wbi_query(&params, &mixin, current_unix_secs());
            urls.push(format!(
                "https://api.bilibili.com/x/player/wbi/playurl?{signed}"
            ));
        }
        urls.push(format!(
            "https://api.bilibili.com/x/player/playurl?bvid={bvid}&cid={cid}&qn={qn}&fnval=4048&fnver=0&fourk=1"
        ));

        let mut last_err: Option<AppError> = None;
        for play_url in urls {
            let mut req = self.client.get(&play_url);
            for (k, v) in headers {
                req = req.header(k.as_str(), v.as_str());
            }
            let resp = match req.send().await {
                Ok(r) => r,
                Err(e) => {
                    last_err = Some(AppError::Upstream(format!("B站 DASH playurl 接口不可达：{e}")));
                    continue;
                }
            };
            let status = resp.status();
            if !status.is_success() {
                last_err = Some(AppError::Upstream(format!(
                    "B站 DASH playurl 接口返回 HTTP {status}"
                )));
                continue;
            }
            let text = match resp.text().await {
                Ok(t) => t,
                Err(e) => {
                    last_err = Some(AppError::Upstream(format!(
                        "B站 DASH playurl 读取响应失败：{e}"
                    )));
                    continue;
                }
            };
            let body: BiliApiResponse<BiliPlayUrlData> = match serde_json::from_str(&text) {
                Ok(b) => b,
                Err(e) => {
                    last_err = Some(AppError::Upstream(format!(
                        "B站 DASH playurl 响应格式异常：{e}"
                    )));
                    continue;
                }
            };
            if body.code != 0 {
                last_err = Some(AppError::Provider(format!(
                    "B站 DASH playurl 返回错误（{}）：{}",
                    body.code, body.message
                )));
                continue;
            }
            return Ok(body.data);
        }
        if let Some(err) = last_err {
            tracing::warn!(%err, bvid, cid, "falling back from DASH playurl to direct MP4");
        }
        Ok(None)
    }

    async fn fetch_playurl_durl(
        &self,
        bvid: &str,
        cid: u64,
        qn: u32,
        high_quality: bool,
        headers: &BTreeMap<String, String>,
    ) -> AppResult<Option<(BiliDurl, Option<String>)>> {
        let cid_str = cid.to_string();
        let qn_str = qn.to_string();
        let mut urls = Vec::with_capacity(2);
        if let Some(mixin) = self.get_or_fetch_wbi_mixin(headers).await {
            let mut params = vec![
                ("bvid", bvid),
                ("cid", cid_str.as_str()),
                ("qn", qn_str.as_str()),
                ("fnval", "0"),
                ("platform", "html5"),
            ];
            if high_quality {
                params.push(("high_quality", "1"));
            }
            let signed = sign_wbi_query(&params, &mixin, current_unix_secs());
            urls.push(format!(
                "https://api.bilibili.com/x/player/wbi/playurl?{signed}"
            ));
        }
        let fallback_url = if high_quality {
            format!(
                "https://api.bilibili.com/x/player/playurl?bvid={bvid}&cid={cid}&qn={qn}&high_quality=1&fnval=0&platform=html5"
            )
        } else {
            format!(
                "https://api.bilibili.com/x/player/playurl?bvid={bvid}&cid={cid}&qn={qn}&fnval=0&platform=html5"
            )
        };
        urls.push(fallback_url);

        let mut last_err: Option<AppError> = None;
        for play_url in urls {
            let mut req = self.client.get(&play_url);
            for (k, v) in headers {
                req = req.header(k.as_str(), v.as_str());
            }

            let resp = match req.send().await {
                Ok(r) => r,
                Err(e) => {
                    last_err = Some(AppError::Upstream(format!("B站 playurl 接口不可达：{e}")));
                    continue;
                }
            };
            let status = resp.status();
            if !status.is_success() {
                last_err = Some(AppError::Upstream(format!(
                    "B站 playurl 接口返回 HTTP {status}"
                )));
                continue;
            }

            let text = match resp.text().await {
                Ok(t) => t,
                Err(e) => {
                    last_err = Some(AppError::Upstream(format!("B站 playurl 读取响应失败：{e}")));
                    continue;
                }
            };
            let body: BiliApiResponse<BiliPlayUrlData> = match serde_json::from_str(&text) {
                Ok(b) => b,
                Err(e) => {
                    last_err = Some(AppError::Upstream(format!("B站 playurl 响应格式异常：{e}")));
                    continue;
                }
            };
            if body.code != 0 {
                last_err = Some(AppError::Provider(format!(
                    "B站 playurl 返回错误（{}）：{}",
                    body.code, body.message
                )));
                continue;
            }

            return Ok(body.data.and_then(|d| {
                let quality_label = resolve_quality_label(&d);
                d.durl.into_iter().next().map(|u| (u, quality_label))
            }));
        }

        if let Some(err) = last_err {
            Err(err)
        } else {
            Ok(None)
        }
    }

    async fn fetch_view(
        &self,
        id: &BiliVideoId,
        headers: &BTreeMap<String, String>,
    ) -> AppResult<BiliViewData> {
        let url = match id {
            BiliVideoId::Bvid(bvid) => {
                format!("https://api.bilibili.com/x/web-interface/view?bvid={bvid}")
            }
            BiliVideoId::Aid(aid) => {
                format!("https://api.bilibili.com/x/web-interface/view?aid={aid}")
            }
        };

        let mut req = self.client.get(&url);
        for (k, v) in headers {
            req = req.header(k.as_str(), v.as_str());
        }

        let resp = req
            .send()
            .await
            .map_err(|e| AppError::Upstream(format!("bilibili view API unreachable: {e}")))?;
        let status = resp.status();
        if !status.is_success() {
            return Err(AppError::Upstream(format!(
                "bilibili view API returned HTTP {status}"
            )));
        }

        let body: BiliApiResponse<BiliViewData> = resp
            .json()
            .await
            .map_err(|e| AppError::Upstream(format!("invalid bilibili view JSON: {e}")))?;
        if body.code != 0 {
            return Err(AppError::Provider(format!(
                "bilibili view error ({}): {}",
                body.code, body.message
            )));
        }
        body.data
            .ok_or_else(|| AppError::NotFound("bilibili video data missing".to_string()))
    }

    async fn list_dir_inner(
        &self,
        config: &ProviderConfig,
        path: &str,
    ) -> AppResult<Vec<ProviderEntry>> {
        if path.trim().is_empty() || path.trim() == "/" {
            return Ok(Vec::new());
        }
        let id = parse_bilibili_id(path).ok_or_else(|| {
            AppError::Validation(format!("cannot parse Bilibili BV/AV id from '{path}'"))
        })?;
        let headers = self.build_headers_with_buvid(config).await;
        let view = self.fetch_view(&id, &headers).await?;
        let entries = view
            .pages
            .into_iter()
            .map(|p| ProviderEntry {
                name: format!("P{} - {}", p.page, p.part),
                path: format!("https://www.bilibili.com/video/{}?p={}", view.bvid, p.page),
                is_dir: false,
                size: p.duration,
                modified_at: None,
                thumbnail: view.pic.clone(),
                media_kind: Some(MediaKind::Video),
            })
            .collect();
        Ok(entries)
    }

    /// Fetches native XML danmaku for a Bilibili video target (`BV`/`av` or URL with optional `?p=`).
    pub async fn fetch_danmaku(
        &self,
        config: &ProviderConfig,
        target: &str,
    ) -> AppResult<Vec<DanmakuItem>> {
        let id = parse_bilibili_id(target)
            .ok_or_else(|| AppError::Validation(format!("无效的 B站视频链接或编号：'{target}'")))?;
        let headers = self.build_headers_with_buvid(config).await;
        let view = self.fetch_view(&id, &headers).await?;

        let requested_page = parse_bilibili_page(target);
        let cid = requested_page
            .and_then(|page| view.pages.iter().find(|p| p.page == page).map(|p| p.cid))
            .or(view.cid)
            .or_else(|| view.pages.first().map(|p| p.cid))
            .ok_or_else(|| AppError::Provider("B站视频缺少可用的 cid".to_string()))?;

        let urls = [
            format!("https://comment.bilibili.com/{cid}.xml"),
            format!("https://api.bilibili.com/x/v1/dm/list.so?oid={cid}"),
        ];
        let mut last_err = None;
        for url in urls {
            let mut req = self.client.get(&url);
            for (k, v) in &headers {
                req = req.header(k.as_str(), v.as_str());
            }
            match req.send().await {
                Ok(resp) if resp.status().is_success() => match resp.bytes().await {
                    Ok(bytes) => match decode_danmaku_xml(&bytes) {
                        Ok(xml) => return Ok(parse_danmaku_xml(&xml)),
                        Err(e) => last_err = Some(e),
                    },
                    Err(e) => {
                        last_err = Some(AppError::Upstream(format!("读取 B站弹幕响应失败：{e}")))
                    }
                },
                Ok(resp) => {
                    last_err = Some(AppError::Upstream(format!(
                        "B站弹幕接口返回 HTTP {}",
                        resp.status()
                    )))
                }
                Err(e) => last_err = Some(AppError::Upstream(format!("B站弹幕接口不可达：{e}"))),
            }
        }
        Err(last_err.unwrap_or_else(|| AppError::Upstream("获取 B站弹幕失败".to_string())))
    }

    /// Resolves a Bilibili target with optional quality (`qn`) and CDN selection.
    pub async fn resolve_with_options(
        &self,
        config: &ProviderConfig,
        target: &str,
        requested_qn: Option<u32>,
        requested_cdn: Option<&str>,
    ) -> AppResult<BiliResolveOutput> {
        let id = parse_bilibili_id(target).ok_or_else(|| {
            AppError::Validation(format!("invalid Bilibili URL or ID: '{target}'"))
        })?;
        let headers = self.build_headers_with_buvid(config).await;
        let view = self.fetch_view(&id, &headers).await?;

        let requested_page = parse_bilibili_page(target);
        let cid = requested_page
            .and_then(|page| view.pages.iter().find(|p| p.page == page).map(|p| p.cid))
            .or(view.cid)
            .or_else(|| view.pages.first().map(|p| p.cid))
            .ok_or_else(|| AppError::Provider("bilibili video has no playable cid".to_string()))?;

        let has_cookie = config
            .options
            .get("cookie")
            .is_some_and(|s| !s.trim().is_empty());
        let selected_cdn = requested_cdn
            .filter(|id| BILI_CDNS.iter().any(|(known, _, _)| known == id))
            .unwrap_or("backupUrl");
        let cdns = bili_cdn_options();
        let target_qn = requested_qn.unwrap_or(if has_cookie { 116 } else { 80 });
        let title = if view.title.is_empty() {
            None
        } else {
            Some(view.title.clone())
        };

        if let Some(data) = self
            .fetch_playurl_dash(&view.bvid, cid, target_qn, &headers)
            .await?
            && let Some(dash) = data.dash.as_ref()
            && !dash.video.is_empty()
        {
            let mut ids: Vec<u32> = dash.video.iter().map(|v| v.id).collect();
            ids.sort_unstable_by(|a, b| b.cmp(a));
            ids.dedup();

            let qualities: Vec<MediaQualityOption> = ids
                .iter()
                .map(|&qid| {
                    let chosen = pick_preferred_dash_stream(&dash.video, qid);
                    MediaQualityOption {
                        id: qid,
                        label: quality_label_from_data(&data, qid),
                        width: chosen.and_then(|s| s.width),
                        height: chosen.and_then(|s| s.height),
                        codec: chosen
                            .map(|s| s.codecs.clone())
                            .filter(|s| !s.is_empty()),
                        frame_rate: chosen
                            .and_then(|s| s.frame_rate.clone())
                            .filter(|s| !s.is_empty()),
                    }
                })
                .collect();

            let active_quality = if let Some(req_id) = requested_qn
                && ids.contains(&req_id)
            {
                req_id
            } else {
                ids.iter()
                    .copied()
                    .find(|&qid| qid <= 116)
                    .unwrap_or(ids[0])
            };

            if let Some(v_stream) = pick_preferred_dash_stream(&dash.video, active_quality) {
                let v_candidates = stream_candidate_urls(v_stream);
                let v_url = rewrite_bili_cdn_url(&v_candidates, selected_cdn);
                let a_info = dash
                    .audio
                    .iter()
                    .filter(|s| !s.base_url.is_empty())
                    .max_by_key(|s| s.bandwidth)
                    .map(|a_stream| {
                        let a_candidates = stream_candidate_urls(a_stream);
                        let a_url = rewrite_bili_cdn_url(&a_candidates, selected_cdn);
                        BiliDashStreamInfo {
                            id: a_stream.id,
                            url: a_url,
                            mime_type: if a_stream.mime_type.is_empty() {
                                "audio/mp4".to_string()
                            } else {
                                a_stream.mime_type.clone()
                            },
                            codecs: if a_stream.codecs.is_empty() {
                                "mp4a.40.2".to_string()
                            } else {
                                a_stream.codecs.clone()
                            },
                            bandwidth: a_stream.bandwidth,
                            width: None,
                            height: None,
                            frame_rate: None,
                            init_range: a_stream
                                .segment_base
                                .as_ref()
                                .and_then(|b| b.initialization.clone()),
                            index_range: a_stream
                                .segment_base
                                .as_ref()
                                .and_then(|b| b.index_range.clone()),
                        }
                    });

                let v_info = BiliDashStreamInfo {
                    id: v_stream.id,
                    url: v_url,
                    mime_type: if v_stream.mime_type.is_empty() {
                        "video/mp4".to_string()
                    } else {
                        v_stream.mime_type.clone()
                    },
                    codecs: if v_stream.codecs.is_empty() {
                        "avc1.640028".to_string()
                    } else {
                        v_stream.codecs.clone()
                    },
                    bandwidth: v_stream.bandwidth,
                    width: v_stream.width,
                    height: v_stream.height,
                    frame_rate: v_stream.frame_rate.clone(),
                    init_range: v_stream
                        .segment_base
                        .as_ref()
                        .and_then(|b| b.initialization.clone()),
                    index_range: v_stream
                        .segment_base
                        .as_ref()
                        .and_then(|b| b.index_range.clone()),
                };

                let duration_secs = dash.duration.or(view.duration).unwrap_or(0.0);
                return Ok(BiliResolveOutput::Dash(BiliDashResolved {
                    title,
                    duration_secs,
                    headers,
                    video: v_info,
                    audio: a_info,
                    qualities,
                    active_quality,
                    cdns,
                    active_cdn: selected_cdn.to_string(),
                }));
            }
        }

        let (durl, quality_label) = if has_cookie {
            match self
                .fetch_playurl_durl(&view.bvid, cid, requested_qn.unwrap_or(112), true, &headers)
                .await?
            {
                Some(pair) => pair,
                None => self
                    .fetch_playurl_durl(&view.bvid, cid, 80, false, &headers)
                    .await?
                    .ok_or_else(|| {
                        AppError::Provider(
                            "B站 playurl 未返回可播放直链（可能需要登录或受地区限制）".to_string(),
                        )
                    })?,
            }
        } else {
            self.fetch_playurl_durl(&view.bvid, cid, requested_qn.unwrap_or(80), false, &headers)
                .await?
                .ok_or_else(|| {
                    AppError::Provider(
                        "B站 playurl 未返回可播放直链（可能需要登录或受地区限制）".to_string(),
                    )
                })?
        };

        let backups = durl.backup_url.unwrap_or_default();
        let mut candidates = Vec::with_capacity(1 + backups.len());
        candidates.push(durl.url);
        for u in backups {
            if !u.is_empty() {
                candidates.push(u);
            }
        }
        let chosen_url = rewrite_bili_cdn_url(&candidates, selected_cdn);
        let duration_secs = durl
            .length
            .map(|ms| ms as f64 / 1000.0)
            .or(view.duration);

        Ok(BiliResolveOutput::Direct(ResolvedMedia {
            url: Some(chosen_url),
            local_path: None,
            headers,
            sniff: SniffResult {
                format: ContainerFormat::Mp4,
                needs_remux: false,
                video_codec: None,
                audio_codec: None,
                mime_type: ContainerFormat::Mp4.default_mime_type().to_string(),
                reason: quality_label.or_else(|| Some("B站播放源".to_string())),
            },
            subtitles: Vec::new(),
            engine_hint: PlaybackEngineHint::Native,
            use_proxy: true,
            title,
            duration_secs,
            qualities: Vec::new(),
            active_quality: requested_qn,
            cdns,
            active_cdn: Some(selected_cdn.to_string()),
        }))
    }

    async fn resolve_inner(
        &self,
        config: &ProviderConfig,
        target: &str,
    ) -> AppResult<ResolvedMedia> {
        match self.resolve_with_options(config, target, None, None).await? {
            BiliResolveOutput::Direct(media) => Ok(media),
            BiliResolveOutput::Dash(dash) => Ok(ResolvedMedia {
                url: Some(dash.video.url),
                local_path: None,
                headers: dash.headers,
                sniff: SniffResult {
                    format: ContainerFormat::Dash,
                    needs_remux: false,
                    video_codec: Some(dash.video.codecs),
                    audio_codec: dash.audio.map(|a| a.codecs),
                    mime_type: ContainerFormat::Dash.default_mime_type().to_string(),
                    reason: Some(format!("B站 DASH qn={}", dash.active_quality)),
                },
                subtitles: Vec::new(),
                engine_hint: PlaybackEngineHint::DashJs,
                use_proxy: true,
                title: dash.title,
                duration_secs: Some(dash.duration_secs),
                qualities: dash.qualities,
                active_quality: Some(dash.active_quality),
                cdns: dash.cdns,
                active_cdn: Some(dash.active_cdn),
            }),
        }
    }
}

impl MediaProvider for BilibiliProvider {
    type ListDirFuture<'a> = impl Future<Output = AppResult<Vec<ProviderEntry>>> + Send + 'a;
    type ResolveFuture<'a> = impl Future<Output = AppResult<ResolvedMedia>> + Send + 'a;

    fn kind(&self) -> ProviderKind {
        ProviderKind::Bilibili
    }

    fn list_dir<'a>(
        &'a self,
        config: &'a ProviderConfig,
        path: &'a str,
    ) -> Self::ListDirFuture<'a> {
        self.list_dir_inner(config, path)
    }

    fn resolve<'a>(
        &'a self,
        config: &'a ProviderConfig,
        target: &'a str,
    ) -> Self::ResolveFuture<'a> {
        self.resolve_inner(config, target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cdn_rewrite_backup_url_skips_mcdn() {
        let urls = vec![
            "https://xy123.mcdn.bilivideo.cn:8082/v1/resource/abc".to_string(),
            "https://upos-sz-mirror08c.bilivideo.com/upgcxcode/12/34/file.m4s?os=mcdn&e=1".to_string(),
            "https://upos-sz-mirrorcos.bilivideo.com/upgcxcode/12/34/file.m4s?os=upos&e=1".to_string(),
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
            "https://upos-hz-mirrorakam.akamaized.net/upgcxcode/12/34/file.m4s?hdnts=abc".to_string(),
        ];
        assert_eq!(rewrite_bili_cdn_url(&with_akamai, "akamai"), with_akamai[1]);
    }

    #[test]
    fn cdn_rewrite_os_mcdn_upgcxcode_rewritten() {
        let urls = vec![
            "https://upos-sz-mirror08c.bilivideo.com/upgcxcode/12/34/file.m4s?os=mcdn&e=1".to_string(),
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
}
