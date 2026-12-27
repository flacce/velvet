//! Bilibili web QR login and account info helpers.

use serde::{Deserialize, Serialize};
use velvet_common::{AppError, AppResult};

use super::{BILI_REFERER, BILI_USER_AGENT, BiliApiResponse, BilibiliProvider};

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
pub(super) struct BiliWbiImg {
    #[serde(default)]
    pub(super) img_url: String,
    #[serde(default)]
    pub(super) sub_url: String,
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct BiliNavData {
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
    pub(super) wbi_img: Option<BiliWbiImg>,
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

impl BilibiliProvider {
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

        let data = body.data.ok_or_else(|| {
            AppError::Upstream("bilibili qrcode generate returned no data".to_string())
        })?;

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

        let data = body.data.ok_or_else(|| {
            AppError::Upstream("bilibili qrcode poll returned no data".to_string())
        })?;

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
}
