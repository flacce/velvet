//! Bilibili BV/AV URL parser and public API resolver.

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;
use serde::{Deserialize, Serialize};
use velvet_common::{
    AppError, AppResult, ContainerFormat, DanmakuItem, MediaKind, MediaProvider,
    PlaybackEngineHint, ProviderConfig, ProviderEntry, ProviderKind, ResolvedMedia, SniffResult,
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
    if let Some(idx) = data.accept_quality.iter().position(|&q| q == qn)
        && let Some(desc) = data.accept_description.get(idx)
        && !desc.trim().is_empty()
    {
        return Some(desc.trim().to_string());
    }
    Some(quality_fallback_label(qn).to_string())
}

#[derive(Debug, Deserialize)]
struct BiliDurl {
    url: String,
    #[serde(default)]
    length: Option<u64>,
}

/// Bilibili provider resolving public metadata and stream URLs with graceful error reporting.
pub struct BilibiliProvider {
    client: reqwest::Client,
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

    async fn build_headers_with_buvid(&self, config: &ProviderConfig) -> BTreeMap<String, String> {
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

    async fn get_or_fetch_wbi_mixin(&self, headers: &BTreeMap<String, String>) -> Option<String> {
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

            let body: BiliApiResponse<BiliPlayUrlData> = match resp.json().await {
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

    async fn resolve_inner(
        &self,
        config: &ProviderConfig,
        target: &str,
    ) -> AppResult<ResolvedMedia> {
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

        let has_cookie = headers.contains_key("Cookie");
        let (durl, quality_label) = if has_cookie {
            match self
                .fetch_playurl_durl(&view.bvid, cid, 112, true, &headers)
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
            self.fetch_playurl_durl(&view.bvid, cid, 80, false, &headers)
                .await?
                .ok_or_else(|| {
                    AppError::Provider(
                        "B站 playurl 未返回可播放直链（可能需要登录或受地区限制）".to_string(),
                    )
                })?
        };

        let duration_secs = durl
            .length
            .map(|ms| ms as f64 / 1000.0)
            .or(view.duration);

        Ok(ResolvedMedia {
            url: Some(durl.url),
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
            title: if view.title.is_empty() {
                None
            } else {
                Some(view.title)
            },
            duration_secs,
        })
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
