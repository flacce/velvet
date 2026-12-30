//! Generic HTTP(S) direct-link provider (`MP4`, `HLS`, `FLV`, `DASH`, `WebM`).

use std::collections::BTreeMap;
use std::future::Future;
use std::time::Duration;

use velvet_common::{
    AppError, AppResult, MediaProvider, ProviderConfig, ProviderEntry, ProviderKind, ResolvedMedia,
};

use crate::sniff::{engine_hint_for, sniff_bytes, sniff_url};

/// Generic direct-URL media provider with optional remote header sniffing.
pub struct DirectProvider {
    client: reqwest::Client,
}

impl Default for DirectProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl DirectProvider {
    pub fn new() -> Self {
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(20))
            .build()
            .unwrap_or_default();
        Self { client }
    }

    fn extract_headers(config: &ProviderConfig) -> BTreeMap<String, String> {
        let mut headers = BTreeMap::new();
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

    async fn resolve_inner(
        &self,
        config: &ProviderConfig,
        target: &str,
    ) -> AppResult<ResolvedMedia> {
        let parsed = url::Url::parse(target)
            .map_err(|e| AppError::Validation(format!("invalid direct media URL '{target}': {e}")))?;

        match parsed.scheme() {
            "http" | "https" => {}
            scheme => {
                return Err(AppError::Validation(format!(
                    "unsupported URL scheme '{scheme}' for direct provider"
                )));
            }
        }

        let headers = Self::extract_headers(config);
        let skip_probe = config
            .options
            .get("skip_sniff")
            .is_some_and(|v| v == "true" || v == "1");

        let sniff = if skip_probe {
            sniff_bytes(&[], Some(target))
        } else {
            match sniff_url(&self.client, target, &headers).await {
                Ok(s) => s,
                Err(err) => {
                    tracing::debug!(%err, url = target, "remote header sniff failed; falling back to URL hint");
                    sniff_bytes(&[], Some(target))
                }
            }
        };

        let engine_hint = engine_hint_for(&sniff);
        let use_proxy = sniff.needs_remux || !headers.is_empty();
        let title = parsed
            .path_segments()
            .and_then(|mut s| s.next_back())
            .filter(|s| !s.is_empty())
            .map(|s| {
                percent_encoding::percent_decode_str(s)
                    .decode_utf8_lossy()
                    .into_owned()
            });

        Ok(ResolvedMedia {
            url: Some(target.to_string()),
            local_path: None,
            headers,
            sniff,
            subtitles: Vec::new(),
            engine_hint,
            use_proxy,
            title,
            duration_secs: None,
            qualities: Vec::new(),
            active_quality: None,
            cdns: Vec::new(),
            active_cdn: None,
            dash_tracks: None,
        })
    }
}

impl MediaProvider for DirectProvider {
    type ListDirFuture<'a> = impl Future<Output = AppResult<Vec<ProviderEntry>>> + Send + 'a;
    type ResolveFuture<'a> = impl Future<Output = AppResult<ResolvedMedia>> + Send + 'a;

    fn kind(&self) -> ProviderKind {
        ProviderKind::Direct
    }

    fn list_dir<'a>(
        &'a self,
        _config: &'a ProviderConfig,
        _path: &'a str,
    ) -> Self::ListDirFuture<'a> {
        async { Ok(Vec::new()) }
    }

    fn resolve<'a>(
        &'a self,
        config: &'a ProviderConfig,
        target: &'a str,
    ) -> Self::ResolveFuture<'a> {
        self.resolve_inner(config, target)
    }
}
