//! Dispatcher registry aggregating all built-in media providers.

use velvet_common::{
    AppResult, DanmakuItem, MediaProvider, ProviderConfig, ProviderEntry, ProviderKind,
    ResolvedMedia,
};
use uuid::Uuid;

use crate::{
    AlistLoginResult, AlistProvider, BiliAccountInfo, BiliFeedItem, BiliHistoryPage, BiliQrCode,
    BiliQrPollResult, BiliResolveOutput, BiliSponsorSegment, BilibiliProvider, DirectProvider,
    LocalProvider,
};

/// Holds all built-in media providers and dispatches requests by [`ProviderConfig::kind`].
pub struct ProviderRegistry {
    pub alist: AlistProvider,
    pub direct: DirectProvider,
    pub local: LocalProvider,
    pub bilibili: BilibiliProvider,
}

impl Default for ProviderRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ProviderRegistry {
    pub fn new() -> Self {
        let shared_client = reqwest::Client::builder()
            .user_agent(velvet_common::DEFAULT_BROWSER_USER_AGENT)
            .connect_timeout(std::time::Duration::from_secs(10))
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .unwrap_or_default();
        Self::with_shared_client(shared_client)
    }

    /// Creates a [`ProviderRegistry`] reusing a shared HTTP client pool for AList and Direct providers.
    pub fn with_shared_client(client: reqwest::Client) -> Self {
        Self {
            alist: AlistProvider::with_client(client.clone()),
            direct: DirectProvider::with_client(client),
            local: LocalProvider::new(),
            bilibili: BilibiliProvider::new(),
        }
    }

    /// Lists entries in the provider described by `config`.
    pub async fn list_dir(
        &self,
        config: &ProviderConfig,
        path: &str,
    ) -> AppResult<Vec<ProviderEntry>> {
        match config.kind {
            ProviderKind::Alist => self.alist.list_dir(config, path).await,
            ProviderKind::Direct => self.direct.list_dir(config, path).await,
            ProviderKind::Local => self.local.list_dir(config, path).await,
            ProviderKind::Bilibili => self.bilibili.list_dir(config, path).await,
        }
    }

    /// Resolves a media target using the provider described by `config`.
    pub async fn resolve(
        &self,
        config: &ProviderConfig,
        target: &str,
    ) -> AppResult<ResolvedMedia> {
        match config.kind {
            ProviderKind::Alist => self.alist.resolve(config, target).await,
            ProviderKind::Direct => self.direct.resolve(config, target).await,
            ProviderKind::Local => self.local.resolve(config, target).await,
            ProviderKind::Bilibili => self.bilibili.resolve(config, target).await,
        }
    }

    /// Tests login credentials or an existing token against an AList / OpenList v3 endpoint.
    pub async fn alist_test_login(
        &self,
        endpoint: &str,
        username: Option<&str>,
        password: Option<&str>,
        otp_code: Option<&str>,
        token: Option<&str>,
    ) -> AppResult<AlistLoginResult> {
        self.alist
            .test_login(endpoint, username, password, otp_code, token)
            .await
    }

    /// Invalidates the cached AList auth token for a provider ID.
    pub async fn alist_invalidate_token(&self, provider_id: Uuid) {
        self.alist.invalidate_token(provider_id).await;
    }

    /// Invalidates the cached AList direct link for a provider/target pair.
    pub async fn alist_invalidate_link(&self, provider_id: Uuid, target: &str) {
        self.alist.invalidate_link(provider_id, target).await;
    }

    /// Generates a Bilibili web login QR code.
    pub async fn bilibili_generate_qrcode(&self) -> AppResult<BiliQrCode> {
        self.bilibili.generate_qrcode().await
    }

    /// Polls a Bilibili web QR login session by `qrcode_key`.
    pub async fn bilibili_poll_qrcode(&self, qrcode_key: &str) -> AppResult<BiliQrPollResult> {
        self.bilibili.poll_qrcode(qrcode_key).await
    }

    /// Fetches Bilibili account information for the given cookie string.
    pub async fn bilibili_fetch_account_info(&self, cookie: &str) -> AppResult<BiliAccountInfo> {
        self.bilibili.fetch_account_info(cookie).await
    }

    /// Fetches native XML danmaku for a Bilibili video target.
    pub async fn bilibili_fetch_danmaku(
        &self,
        config: &ProviderConfig,
        target: &str,
    ) -> AppResult<Vec<DanmakuItem>> {
        self.bilibili.fetch_danmaku(config, target).await
    }

    /// Fetches Bilibili personalized home feed recommendations.
    pub async fn bilibili_fetch_rcmd(
        &self,
        config: &ProviderConfig,
        fresh_idx: u32,
        ps: u32,
    ) -> AppResult<Vec<BiliFeedItem>> {
        self.bilibili.fetch_rcmd(config, fresh_idx, ps).await
    }

    /// Fetches Bilibili cursor-paginated watch history.
    pub async fn bilibili_fetch_history(
        &self,
        config: &ProviderConfig,
        max: i64,
        view_at: i64,
        ps: u32,
    ) -> AppResult<BiliHistoryPage> {
        self.bilibili
            .fetch_history(config, max, view_at, ps)
            .await
    }

    /// Fetches Bilibili SponsorBlock skip segments (`https://bsb-mesh01.mumudada.xyz`).
    pub async fn bilibili_fetch_sponsor_segments(&self, target: &str) -> Vec<BiliSponsorSegment> {
        self.bilibili.fetch_sponsor_segments(target).await
    }

    /// Resolves a Bilibili target with optional quality (`qn`) and CDN selection.
    pub async fn bilibili_resolve_with_options(
        &self,
        config: &ProviderConfig,
        target: &str,
        requested_qn: Option<u32>,
        requested_cdn: Option<&str>,
    ) -> AppResult<BiliResolveOutput> {
        self.bilibili
            .resolve_with_options(config, target, requested_qn, requested_cdn)
            .await
    }
}
