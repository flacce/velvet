//! Bilibili BV/AV URL parser and public API resolver.

mod auth;
mod dash;
mod resolve;

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;
use serde::Deserialize;
use velvet_common::{
    AppResult, MediaProvider, ProviderConfig, ProviderEntry, ProviderKind, ResolvedMedia,
};

use crate::bili_wbi::{BiliRiskCache, merge_buvid_cookie};

pub use auth::{BiliAccountInfo, BiliQrCode, BiliQrPollResult, extract_cookies_from_headers};
pub use dash::{
    BiliDashResolved, BiliDashStreamInfo, bili_cdn_options, build_dash_mpd, rewrite_bili_cdn_url,
};
pub use resolve::BiliResolveOutput;

pub(super) const BILI_REFERER: &str = "https://www.bilibili.com/";
pub(super) const BILI_USER_AGENT: &str =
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
pub(super) struct BiliApiResponse<T> {
    pub(super) code: i64,
    #[serde(default)]
    pub(super) message: String,
    #[serde(default)]
    pub(super) data: Option<T>,
}

/// Bilibili provider resolving public metadata and stream URLs with graceful error reporting.
pub struct BilibiliProvider {
    pub(crate) client: reqwest::Client,
    pub(super) risk_cache: BiliRiskCache,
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

    pub(crate) async fn build_headers_with_buvid(
        &self,
        config: &ProviderConfig,
    ) -> BTreeMap<String, String> {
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

    pub(crate) async fn get_or_fetch_wbi_mixin(
        &self,
        headers: &BTreeMap<String, String>,
    ) -> Option<String> {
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
        let body: BiliApiResponse<auth::BiliNavData> = resp.json().await.ok()?;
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
