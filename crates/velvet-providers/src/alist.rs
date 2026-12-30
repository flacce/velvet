//! AList / OpenList v3 media provider with token caching, 302 direct-link resolution,
//! header forwarding, and magic-bytes container sniffing.

use std::collections::BTreeMap;
use std::future::Future;
use std::time::Duration;

use chrono::{DateTime, Utc};
use moka::future::Cache;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use velvet_common::{
    AppError, AppResult, MediaKind, MediaProvider, ProviderConfig, ProviderEntry, ProviderKind,
    ResolvedMedia,
};
use uuid::Uuid;

use crate::sniff::{engine_hint_for, sniff_url};

const DEFAULT_USER_AGENT: &str = "Mozilla/5.0 (X11; Linux x86_64) velvet/0.1";
const ALIST_PASSWORD_SALT: &str = "-https://github.com/alist-org/alist";

/// Result of authenticating against an AList / OpenList v3 instance.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AlistLoginResult {
    pub token: String,
    pub username: String,
    pub base_path: String,
    pub role: i64,
}

/// Computes the AList / OpenList v3 password hash (`SHA-256` hex of `<password>-https://github.com/alist-org/alist`).
pub fn alist_password_hash(password: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(format!("{password}{ALIST_PASSWORD_SALT}").as_bytes());
    hex::encode(hasher.finalize())
}

#[derive(Debug, Deserialize)]
struct AlistResponse<T> {
    code: i64,
    #[serde(default)]
    message: String,
    #[serde(default)]
    data: Option<T>,
}

#[derive(Debug, Serialize)]
struct AlistLoginReq<'a> {
    username: &'a str,
    password: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    otp_code: Option<&'a str>,
}

#[derive(Debug, Default, Deserialize)]
struct AlistLoginData {
    token: String,
}

#[derive(Debug, Default, Deserialize)]
struct AlistMeData {
    #[serde(default)]
    username: String,
    #[serde(default)]
    base_path: String,
    #[serde(default)]
    role: i64,
}

#[derive(Debug, Serialize)]
struct AlistListReq<'a> {
    path: &'a str,
    password: &'a str,
    page: u32,
    per_page: u32,
    refresh: bool,
}

#[derive(Debug, Default, Deserialize)]
struct AlistListData {
    #[serde(default)]
    content: Option<Vec<AlistFsItem>>,
}

#[derive(Debug, Serialize)]
struct AlistGetReq<'a> {
    path: &'a str,
    password: &'a str,
}

#[derive(Debug, Default, Deserialize)]
struct AlistFsItem {
    name: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    is_dir: bool,
    #[serde(default)]
    modified: Option<String>,
    #[serde(default)]
    thumb: Option<String>,
    #[serde(default)]
    raw_url: Option<String>,
}

/// AList / OpenList v3 provider implementation.
pub struct AlistProvider {
    client: reqwest::Client,
    no_redirect_client: reqwest::Client,
    token_cache: Cache<Uuid, String>,
    link_cache: Cache<String, ResolvedMedia>,
}

impl Default for AlistProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl AlistProvider {
    pub fn new() -> Self {
        let client = reqwest::Client::builder()
            .user_agent(DEFAULT_USER_AGENT)
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .build()
            .unwrap_or_default();

        let no_redirect_client = reqwest::Client::builder()
            .user_agent(DEFAULT_USER_AGENT)
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(15))
            .build()
            .unwrap_or_default();

        let token_cache = Cache::builder()
            .max_capacity(128)
            .time_to_live(Duration::from_mins(30))
            .build();

        let link_cache = Cache::builder()
            .max_capacity(1024)
            .time_to_live(Duration::from_mins(10))
            .build();

        Self {
            client,
            no_redirect_client,
            token_cache,
            link_cache,
        }
    }

    /// Invalidates the cached auth token for the given provider instance.
    pub async fn invalidate_token(&self, provider_id: Uuid) {
        self.token_cache.invalidate(&provider_id).await;
    }

    fn has_credentials(config: &ProviderConfig) -> bool {
        let has_user = config
            .options
            .get("username")
            .is_some_and(|s| !s.trim().is_empty());
        let has_pass = config
            .options
            .get("password")
            .is_some_and(|s| !s.is_empty());
        has_user && has_pass
    }

    async fn login_with_fallback(
        &self,
        base: &str,
        username: &str,
        password: &str,
        otp_code: Option<&str>,
    ) -> AppResult<String> {
        let otp = otp_code.map(str::trim).filter(|s| !s.is_empty());

        // Attempt plaintext login first (`POST /api/auth/login`).
        let plain_url = format!("{base}/api/auth/login");
        let plain_resp = self
            .client
            .post(&plain_url)
            .json(&AlistLoginReq {
                username,
                password,
                otp_code: otp,
            })
            .send()
            .await
            .map_err(|e| AppError::Upstream(format!("alist login request failed: {e}")))?;

        let plain_status = plain_resp.status();
        let should_fallback = if matches!(plain_status.as_u16(), 400 | 401 | 404) {
            true
        } else {
            let body: AlistResponse<AlistLoginData> = plain_resp
                .json()
                .await
                .map_err(|e| AppError::Upstream(format!("invalid alist login response: {e}")))?;
            if body.code == 200 {
                let token = body.data.map(|d| d.token).ok_or_else(|| {
                    AppError::Upstream("alist login returned no token".to_string())
                })?;
                return Ok(token);
            }
            tracing::debug!(
                code = body.code,
                message = %body.message,
                "alist plaintext login rejected, falling back to /api/auth/login/hash"
            );
            true
        };

        if !should_fallback {
            unreachable!();
        }

        // Fall back to hashed login (`POST /api/auth/login/hash`) for AList v3 / OpenList compatibility.
        let hashed = alist_password_hash(password);
        let hash_url = format!("{base}/api/auth/login/hash");
        let hash_resp = self
            .client
            .post(&hash_url)
            .json(&AlistLoginReq {
                username,
                password: &hashed,
                otp_code: otp,
            })
            .send()
            .await
            .map_err(|e| AppError::Upstream(format!("alist hash login request failed: {e}")))?;

        let hash_body: AlistResponse<AlistLoginData> = hash_resp
            .json()
            .await
            .map_err(|e| AppError::Upstream(format!("invalid alist hash login response: {e}")))?;

        if hash_body.code != 200 {
            return Err(AppError::Unauthorized(format!(
                "alist login rejected ({}): {}",
                hash_body.code, hash_body.message
            )));
        }

        hash_body
            .data
            .map(|d| d.token)
            .ok_or_else(|| AppError::Upstream("alist hash login returned no token".to_string()))
    }

    /// Tests login credentials or an existing token against `{endpoint}/api/me`.
    pub async fn test_login(
        &self,
        endpoint: &str,
        username: Option<&str>,
        password: Option<&str>,
        otp_code: Option<&str>,
        token: Option<&str>,
    ) -> AppResult<AlistLoginResult> {
        let base = endpoint.trim().trim_end_matches('/');
        if base.is_empty() {
            return Err(AppError::Validation("alist endpoint is empty".to_string()));
        }

        let resolved_token = if let Some(t) = token.map(str::trim).filter(|s| !s.is_empty()) {
            t.to_string()
        } else {
            let user = username
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    AppError::Validation("alist username or token is required".to_string())
                })?;
            let pass = password.filter(|s| !s.is_empty()).ok_or_else(|| {
                AppError::Validation("alist password or token is required".to_string())
            })?;
            self.login_with_fallback(base, user, pass, otp_code).await?
        };

        let me_url = format!("{base}/api/me");
        let resp = self
            .client
            .get(&me_url)
            .header(reqwest::header::AUTHORIZATION, &resolved_token)
            .send()
            .await
            .map_err(|e| AppError::Upstream(format!("alist /api/me request failed: {e}")))?;

        let body: AlistResponse<AlistMeData> = resp
            .json()
            .await
            .map_err(|e| AppError::Upstream(format!("invalid alist /api/me response: {e}")))?;

        if body.code == 401 {
            return Err(AppError::Unauthorized(format!(
                "alist token rejected (401): {}",
                body.message
            )));
        }
        if body.code != 200 {
            return Err(AppError::Provider(format!(
                "alist /api/me error ({}): {}",
                body.code, body.message
            )));
        }

        let me = body.data.unwrap_or_default();
        Ok(AlistLoginResult {
            token: resolved_token,
            username: me.username,
            base_path: me.base_path,
            role: me.role,
        })
    }

    async fn get_auth_token(&self, config: &ProviderConfig) -> AppResult<Option<String>> {
        if let Some(token) = config
            .options
            .get("token")
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
        {
            return Ok(Some(token.to_string()));
        }

        if let Some(cached) = self.token_cache.get(&config.id).await {
            return Ok(Some(cached));
        }

        let (Some(username), Some(password)) = (
            config
                .options
                .get("username")
                .map(|s| s.trim())
                .filter(|s| !s.is_empty()),
            config.options.get("password").filter(|s| !s.is_empty()),
        ) else {
            return Ok(None);
        };

        let otp_code = config
            .options
            .get("otp_code")
            .map(|s| s.trim())
            .filter(|s| !s.is_empty());

        let base = config.endpoint.trim_end_matches('/');
        let token = self
            .login_with_fallback(base, username, password, otp_code)
            .await?;

        self.token_cache.insert(config.id, token.clone()).await;
        Ok(Some(token))
    }

    async fn follow_single_302(
        &self,
        url: &str,
        headers: &BTreeMap<String, String>,
    ) -> AppResult<String> {
        let mut req = self.no_redirect_client.head(url);
        for (k, v) in headers {
            req = req.header(k.as_str(), v.as_str());
        }
        match req.send().await {
            Ok(resp) if resp.status().is_redirection() => {
                if let Some(loc) = resp
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|v| v.to_str().ok())
                {
                    let resolved = if loc.starts_with("http://") || loc.starts_with("https://") {
                        loc.to_string()
                    } else if let Ok(base) = url::Url::parse(url) {
                        base.join(loc).map(|u| u.to_string()).unwrap_or_else(|_| loc.to_string())
                    } else {
                        loc.to_string()
                    };
                    return Ok(resolved);
                }
            }
            Ok(_) | Err(_) => {}
        }
        Ok(url.to_string())
    }

    fn collect_forward_headers(config: &ProviderConfig) -> BTreeMap<String, String> {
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

    fn join_path(base_root: &str, rel: &str) -> String {
        let root = base_root.trim().trim_end_matches('/');
        let p = rel.trim();
        let normalized_rel = if p.is_empty() || p == "/" {
            ""
        } else {
            p.trim_start_matches('/')
        };

        if root.is_empty() || root == "/" {
            if normalized_rel.is_empty() {
                "/".to_string()
            } else {
                format!("/{normalized_rel}")
            }
        } else if normalized_rel.is_empty() {
            if root.starts_with('/') {
                root.to_string()
            } else {
                format!("/{root}")
            }
        } else if root.starts_with('/') {
            format!("{root}/{normalized_rel}")
        } else {
            format!("/{root}/{normalized_rel}")
        }
    }

    async fn list_dir_inner(
        &self,
        config: &ProviderConfig,
        path: &str,
    ) -> AppResult<Vec<ProviderEntry>> {
        let base = config.endpoint.trim_end_matches('/');
        if base.is_empty() {
            return Err(AppError::Validation("alist endpoint is empty".to_string()));
        }
        let mut token = self.get_auth_token(config).await?;
        let root_path = config.options.get("root_path").map(|s| s.as_str()).unwrap_or("/");
        let full_path = Self::join_path(root_path, path);
        let dir_password = config
            .options
            .get("dir_password")
            .map(|s| s.as_str())
            .unwrap_or("");

        let mut retried = false;
        let body = loop {
            let mut req = self
                .client
                .post(format!("{base}/api/fs/list"))
                .json(&AlistListReq {
                    path: &full_path,
                    password: dir_password,
                    page: 1,
                    per_page: 200,
                    refresh: false,
                });
            if let Some(t) = &token {
                req = req.header(reqwest::header::AUTHORIZATION, t.as_str());
            }

            let resp = req
                .send()
                .await
                .map_err(|e| AppError::Upstream(format!("alist fs/list failed: {e}")))?;
            let parsed: AlistResponse<AlistListData> = resp
                .json()
                .await
                .map_err(|e| AppError::Upstream(format!("invalid alist fs/list JSON: {e}")))?;

            if parsed.code == 401 && !retried && Self::has_credentials(config) {
                retried = true;
                self.invalidate_token(config.id).await;
                token = self.get_auth_token(config).await?;
                continue;
            }

            break parsed;
        };

        if body.code != 200 {
            return Err(AppError::Provider(format!(
                "alist fs/list error ({}): {}",
                body.code, body.message
            )));
        }

        let items = body.data.and_then(|d| d.content).unwrap_or_default();
        let mut entries = Vec::with_capacity(items.len());
        for item in items {
            let entry_path = if full_path == "/" {
                format!("/{}", item.name)
            } else {
                format!("{}/{}", full_path.trim_end_matches('/'), item.name)
            };
            let modified_at = item
                .modified
                .as_deref()
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.with_timezone(&Utc));
            let media_kind = if item.is_dir {
                None
            } else {
                Some(guess_media_kind(&item.name))
            };
            entries.push(ProviderEntry {
                name: item.name,
                path: entry_path,
                is_dir: item.is_dir,
                size: if item.is_dir { None } else { Some(item.size) },
                modified_at,
                thumbnail: item.thumb.filter(|s| !s.is_empty()),
                media_kind,
            });
        }
        Ok(entries)
    }

    async fn resolve_inner(
        &self,
        config: &ProviderConfig,
        target: &str,
    ) -> AppResult<ResolvedMedia> {
        let cache_key = format!("{}:{target}", config.id);
        if let Some(cached) = self.link_cache.get(&cache_key).await {
            return Ok(cached);
        }

        let base = config.endpoint.trim_end_matches('/');
        if base.is_empty() {
            return Err(AppError::Validation("alist endpoint is empty".to_string()));
        }

        let headers = Self::collect_forward_headers(config);
        let mut token = self.get_auth_token(config).await?;
        let root_path = config.options.get("root_path").map(|s| s.as_str()).unwrap_or("/");
        let full_path = if target.starts_with('/') {
            target.to_string()
        } else {
            Self::join_path(root_path, target)
        };
        let dir_password = config
            .options
            .get("dir_password")
            .map(|s| s.as_str())
            .unwrap_or("");

        let mut retried = false;
        let body = loop {
            let mut req = self
                .client
                .post(format!("{base}/api/fs/get"))
                .json(&AlistGetReq {
                    path: &full_path,
                    password: dir_password,
                });
            if let Some(t) = &token {
                req = req.header(reqwest::header::AUTHORIZATION, t.as_str());
            }

            let resp = req
                .send()
                .await
                .map_err(|e| AppError::Upstream(format!("alist fs/get failed: {e}")))?;
            let parsed: AlistResponse<AlistFsItem> = resp
                .json()
                .await
                .map_err(|e| AppError::Upstream(format!("invalid alist fs/get JSON: {e}")))?;

            if parsed.code == 401 && !retried && Self::has_credentials(config) {
                retried = true;
                self.invalidate_token(config.id).await;
                token = self.get_auth_token(config).await?;
                continue;
            }

            break parsed;
        };

        if body.code != 200 {
            return Err(AppError::Provider(format!(
                "alist fs/get error ({}): {}",
                body.code, body.message
            )));
        }

        let item = body
            .data
            .ok_or_else(|| AppError::NotFound(format!("alist item not found: {full_path}")))?;

        let raw_url = item
            .raw_url
            .filter(|s| !s.is_empty())
            .ok_or_else(|| AppError::Provider("alist fs/get returned empty raw_url".to_string()))?;

        let final_url = self.follow_single_302(&raw_url, &headers).await?;

        // Probe real container bytes instead of trusting `.mkv` extension from Alist.
        let sniff = match sniff_url(&self.client, &final_url, &headers).await {
            Ok(s) => s,
            Err(err) => {
                tracing::debug!(%err, url = %final_url, "alist sniff probe failed, falling back to extension");
                crate::sniff::sniff_bytes(&[], Some(&item.name))
            }
        };

        let engine_hint = engine_hint_for(&sniff);
        // Always proxy OpenList upstream links through Velvet so browser CORS,
        // Referer/UA requirements, and HTTP/HTTPS mixed-content blocks do not break playback.
        let use_proxy = true;

        let resolved = ResolvedMedia {
            url: Some(final_url),
            local_path: None,
            headers,
            sniff,
            subtitles: Vec::new(),
            engine_hint,
            use_proxy,
            title: Some(item.name),
            duration_secs: None,
            qualities: Vec::new(),
            active_quality: None,
            cdns: Vec::new(),
            active_cdn: None,
            dash_tracks: None,
        };

        self.link_cache.insert(cache_key, resolved.clone()).await;
        Ok(resolved)
    }
}

impl MediaProvider for AlistProvider {
    type ListDirFuture<'a> = impl Future<Output = AppResult<Vec<ProviderEntry>>> + Send + 'a;
    type ResolveFuture<'a> = impl Future<Output = AppResult<ResolvedMedia>> + Send + 'a;

    fn kind(&self) -> ProviderKind {
        ProviderKind::Alist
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

fn guess_media_kind(name: &str) -> MediaKind {
    let ext = name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "mp3" | "flac" | "wav" | "aac" | "m4a" | "ogg" | "opus" => MediaKind::Audio,
        "m3u8" | "mpd" => MediaKind::Stream,
        _ => MediaKind::Video,
    }
}
