//! Bilibili discovery feeds (recommended feed, watch history) and BSB SponsorBlock skip segments.

use serde::{Deserialize, Serialize};
use velvet_common::{AppError, AppResult, ProviderConfig};

use crate::bili_wbi::{current_unix_secs, sign_wbi_query};
use crate::bilibili::{BilibiliProvider, parse_bilibili_id};

const BILI_RCMD_API: &str = "https://api.bilibili.com/x/web-interface/wbi/index/top/feed/rcmd";
const BILI_HISTORY_API: &str = "https://api.bilibili.com/x/web-interface/history/cursor";
const BSB_SKIP_API: &str = "https://bsb.prts.cc/api/skipSegments";

/// Unified item returned by Bilibili recommended feed or watch history.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BiliFeedItem {
    pub bvid: String,
    pub title: String,
    pub cover: Option<String>,
    pub duration_secs: Option<f64>,
    pub owner_name: Option<String>,
    pub view_count: Option<u64>,
    /// Playback progress in seconds (populated for watch history items).
    pub progress_secs: Option<f64>,
}

/// Cursor-paginated watch history response.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BiliHistoryPage {
    pub items: Vec<BiliFeedItem>,
    pub cursor_max: i64,
    pub cursor_view_at: i64,
}

/// Skip segment returned by Bilibili SponsorBlock (`https://bsb.prts.cc`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BiliSponsorSegment {
    pub uuid: String,
    pub start_secs: f64,
    pub end_secs: f64,
    pub category: String,
    pub action_type: String,
}

#[derive(Debug, Deserialize)]
struct ApiEnvelope<T> {
    code: i64,
    #[serde(default)]
    message: String,
    data: Option<T>,
}

#[derive(Debug, Deserialize)]
struct RcmdData {
    #[serde(default)]
    item: Vec<RcmdItem>,
}

#[derive(Debug, Deserialize)]
struct RcmdItem {
    #[serde(default)]
    bvid: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    pic: String,
    #[serde(default)]
    duration: Option<f64>,
    #[serde(default)]
    owner: Option<RcmdOwner>,
    #[serde(default)]
    stat: Option<RcmdStat>,
}

#[derive(Debug, Deserialize)]
struct RcmdOwner {
    #[serde(default)]
    name: String,
}

#[derive(Debug, Deserialize)]
struct RcmdStat {
    #[serde(default)]
    view: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct HistoryData {
    #[serde(default)]
    cursor: Option<HistoryCursor>,
    #[serde(default)]
    list: Vec<HistoryItem>,
}

#[derive(Debug, Deserialize)]
struct HistoryCursor {
    #[serde(default)]
    max: i64,
    #[serde(default)]
    view_at: i64,
}

#[derive(Debug, Deserialize)]
struct HistoryItem {
    #[serde(default)]
    title: String,
    #[serde(default)]
    cover: String,
    #[serde(default)]
    author_name: String,
    #[serde(default)]
    duration: Option<f64>,
    #[serde(default)]
    progress: Option<f64>,
    #[serde(default)]
    history: Option<HistoryMeta>,
}

#[derive(Debug, Deserialize)]
struct HistoryMeta {
    #[serde(default)]
    bvid: String,
}

#[derive(Debug, Deserialize)]
struct RawSponsorSegment {
    #[serde(rename = "UUID", default)]
    uuid: String,
    #[serde(default)]
    segment: Vec<f64>,
    #[serde(default)]
    category: String,
    #[serde(rename = "actionType", default)]
    action_type: String,
}

impl BilibiliProvider {
    /// Fetches Bilibili personalized home feed recommendations using `config`'s Cookie + WBI.
    pub async fn fetch_rcmd(
        &self,
        config: &ProviderConfig,
        fresh_idx: u32,
        ps: u32,
    ) -> AppResult<Vec<BiliFeedItem>> {
        let headers = self.build_headers_with_buvid(config).await;
        let ps_s = ps.clamp(1, 30).to_string();
        let idx_s = fresh_idx.max(1).to_string();
        let params = [
            ("ps", ps_s.as_str()),
            ("fresh_idx", idx_s.as_str()),
            ("fresh_idx_1h", idx_s.as_str()),
            ("web_location", "1430650"),
            ("feed_version", "V8"),
            ("homepage_ver", "1"),
        ];
        let url = if let Some(mixin) = self.get_or_fetch_wbi_mixin(&headers).await {
            format!(
                "{BILI_RCMD_API}?{}",
                sign_wbi_query(&params, &mixin, current_unix_secs())
            )
        } else {
            format!("{BILI_RCMD_API}?ps={ps_s}&fresh_idx={idx_s}")
        };

        let mut req = self.client.get(&url);
        for (k, v) in &headers {
            req = req.header(k, v);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| AppError::Upstream(format!("获取 B站推荐失败: {e}")))?;
        let env: ApiEnvelope<RcmdData> = resp
            .json()
            .await
            .map_err(|e| AppError::Upstream(format!("解析 B站推荐响应失败: {e}")))?;
        if env.code != 0 {
            return Err(AppError::Upstream(format!(
                "B站推荐接口返回错误 ({}): {}",
                env.code, env.message
            )));
        }

        let items = env
            .data
            .map(|d| d.item)
            .unwrap_or_default()
            .into_iter()
            .filter(|it| !it.bvid.is_empty())
            .map(|it| BiliFeedItem {
                bvid: it.bvid,
                title: it.title,
                cover: (!it.pic.is_empty()).then_some(it.pic),
                duration_secs: it.duration,
                owner_name: it.owner.map(|o| o.name).filter(|s| !s.is_empty()),
                view_count: it.stat.and_then(|s| s.view),
                progress_secs: None,
            })
            .collect();
        Ok(items)
    }

    /// Fetches cursor-paginated watch history using `config`'s Cookie.
    pub async fn fetch_history(
        &self,
        config: &ProviderConfig,
        max: i64,
        view_at: i64,
        ps: u32,
    ) -> AppResult<BiliHistoryPage> {
        let headers = self.build_headers_with_buvid(config).await;
        let ps = ps.clamp(1, 30);
        let url = format!("{BILI_HISTORY_API}?type=archive&ps={ps}&max={max}&view_at={view_at}");
        let mut req = self.client.get(&url);
        for (k, v) in &headers {
            req = req.header(k, v);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| AppError::Upstream(format!("获取 B站观看历史失败: {e}")))?;
        let env: ApiEnvelope<HistoryData> = resp
            .json()
            .await
            .map_err(|e| AppError::Upstream(format!("解析 B站历史响应失败: {e}")))?;
        if env.code != 0 {
            return Err(AppError::Upstream(format!(
                "B站历史接口返回错误 ({}): {}",
                env.code, env.message
            )));
        }

        let data = env.data.unwrap_or(HistoryData {
            cursor: None,
            list: Vec::new(),
        });
        let cursor_max = data.cursor.as_ref().map(|c| c.max).unwrap_or(0);
        let cursor_view_at = data.cursor.as_ref().map(|c| c.view_at).unwrap_or(0);
        let items = data
            .list
            .into_iter()
            .filter_map(|it| {
                let bvid = it.history.map(|h| h.bvid).unwrap_or_default();
                if bvid.is_empty() {
                    return None;
                }
                Some(BiliFeedItem {
                    bvid,
                    title: it.title,
                    cover: (!it.cover.is_empty()).then_some(it.cover),
                    duration_secs: it.duration,
                    owner_name: (!it.author_name.is_empty()).then_some(it.author_name),
                    view_count: None,
                    progress_secs: it.progress.filter(|&p| p > 0.0),
                })
            })
            .collect();

        Ok(BiliHistoryPage {
            items,
            cursor_max,
            cursor_view_at,
        })
    }

    /// Fetches SponsorBlock skip segments from `https://bsb.prts.cc` for a Bilibili video target.
    pub async fn fetch_sponsor_segments(&self, target: &str) -> Vec<BiliSponsorSegment> {
        let Some(crate::bilibili::BiliVideoId::Bvid(bvid)) = parse_bilibili_id(target) else {
            return Vec::new();
        };
        let url = format!(
            "{BSB_SKIP_API}?videoID={bvid}&categories=%5B%22sponsor%22,%22selfpromo%22,%22interaction%22,%22intro%22,%22outro%22%5D"
        );
        let Ok(resp) = self.client.get(&url).send().await else {
            return Vec::new();
        };
        if !resp.status().is_success() {
            return Vec::new();
        }
        let Ok(raw) = resp.json::<Vec<RawSponsorSegment>>().await else {
            return Vec::new();
        };
        raw.into_iter()
            .filter_map(|s| {
                if s.segment.len() < 2 {
                    return None;
                }
                let start_secs = s.segment[0];
                let end_secs = s.segment[1];
                if !start_secs.is_finite() || !end_secs.is_finite() || end_secs <= start_secs {
                    return None;
                }
                Some(BiliSponsorSegment {
                    uuid: s.uuid,
                    start_secs,
                    end_secs,
                    category: s.category,
                    action_type: s.action_type,
                })
            })
            .collect()
    }
}
