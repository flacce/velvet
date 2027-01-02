//! Bilibili discovery feeds (recommended feed, watch history) and BSB SponsorBlock skip segments.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use velvet_common::{AppError, AppResult, ProviderConfig};

use crate::bili_wbi::{current_unix_secs, sign_wbi_query};
use crate::bilibili::{BilibiliProvider, parse_bilibili_id};

const BILI_RCMD_API: &str = "https://api.bilibili.com/x/web-interface/wbi/index/top/feed/rcmd";
const BILI_HISTORY_API: &str = "https://api.bilibili.com/x/web-interface/history/cursor";
const BSB_SKIP_API: &str = "https://bsb-mesh01.mumudada.xyz/api/skipSegments";

fn bsb_skip_api_url() -> String {
    std::env::var("VELVET_BSB_API_URL")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| BSB_SKIP_API.to_string())
}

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

/// Skip segment returned by Bilibili SponsorBlock (`https://bsb-mesh01.mumudada.xyz`).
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
    #[serde(default)]
    data: Option<T>,
}

#[derive(Debug, Default, Deserialize)]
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

#[derive(Debug, Default, Deserialize)]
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

fn parse_rcmd_json(text: &str) -> AppResult<Vec<BiliFeedItem>> {
    let env: ApiEnvelope<RcmdData> = serde_json::from_str(text)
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

fn parse_history_json(text: &str) -> AppResult<BiliHistoryPage> {
    let env: ApiEnvelope<HistoryData> = serde_json::from_str(text)
        .map_err(|e| AppError::Upstream(format!("解析 B站历史响应失败: {e}")))?;
    if env.code != 0 {
        return Err(AppError::Upstream(format!(
            "B站历史接口返回错误 ({}): {}",
            env.code, env.message
        )));
    }

    let data = env.data.unwrap_or_default();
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

fn parse_sponsor_segments_json(text: &str) -> Vec<BiliSponsorSegment> {
    let Ok(raw) = serde_json::from_str::<Vec<RawSponsorSegment>>(text) else {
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
        let text = resp
            .text()
            .await
            .map_err(|e| AppError::Upstream(format!("读取 B站推荐响应失败: {e}")))?;
        parse_rcmd_json(&text)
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
        let text = resp
            .text()
            .await
            .map_err(|e| AppError::Upstream(format!("读取 B站历史响应失败: {e}")))?;
        parse_history_json(&text)
    }

    /// Fetches SponsorBlock skip segments from `VELVET_BSB_API_URL` (default `https://bsb-mesh01.mumudada.xyz/api/skipSegments`) for a Bilibili video target.
    pub async fn fetch_sponsor_segments(&self, target: &str) -> Vec<BiliSponsorSegment> {
        let Some(crate::bilibili::BiliVideoId::Bvid(bvid)) = parse_bilibili_id(target) else {
            return Vec::new();
        };
        let api_base = bsb_skip_api_url();
        let url = format!(
            "{api_base}?videoID={bvid}&categories=%5B%22sponsor%22,%22selfpromo%22,%22interaction%22,%22intro%22,%22outro%22%5D"
        );
        let resp = match self
            .client
            .get(&url)
            .timeout(Duration::from_secs(5))
            .send()
            .await
        {
            Ok(r) => r,
            Err(err) => {
                tracing::debug!(%err, %bvid, api = %api_base, "BSB sponsor segment request failed");
                return Vec::new();
            }
        };
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Vec::new();
        }
        if !resp.status().is_success() {
            tracing::debug!(status = %resp.status(), %bvid, api = %api_base, "BSB sponsor segment request returned non-success");
            return Vec::new();
        }
        let text = match resp.text().await {
            Ok(t) => t,
            Err(err) => {
                tracing::debug!(%err, %bvid, api = %api_base, "failed reading BSB sponsor segment body");
                return Vec::new();
            }
        };
        parse_sponsor_segments_json(&text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_rcmd_valid_and_filters_empty_bvid() {
        let json = r#"{
            "code": 0,
            "message": "0",
            "data": {
                "item": [
                    {
                        "bvid": "BV1xx411c7mD",
                        "title": "Test Video",
                        "pic": "https://example.com/cover.jpg",
                        "duration": 185,
                        "owner": { "name": "Uploader" },
                        "stat": { "view": 42000 }
                    },
                    {
                        "bvid": "",
                        "title": "Ad Card"
                    },
                    {
                        "bvid": "BV1ab411c7mD",
                        "title": "Minimal",
                        "pic": "",
                        "owner": { "name": "" },
                        "stat": {}
                    }
                ]
            }
        }"#;
        let items = parse_rcmd_json(json).expect("should parse valid rcmd");
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].bvid, "BV1xx411c7mD");
        assert_eq!(items[0].cover.as_deref(), Some("https://example.com/cover.jpg"));
        assert_eq!(items[0].duration_secs, Some(185.0));
        assert_eq!(items[0].owner_name.as_deref(), Some("Uploader"));
        assert_eq!(items[0].view_count, Some(42000));
        assert_eq!(items[0].progress_secs, None);

        assert_eq!(items[1].bvid, "BV1ab411c7mD");
        assert_eq!(items[1].cover, None);
        assert_eq!(items[1].duration_secs, None);
        assert_eq!(items[1].owner_name, None);
        assert_eq!(items[1].view_count, None);
    }

    #[test]
    fn parse_rcmd_handles_null_missing_error_and_invalid() {
        assert!(parse_rcmd_json(r#"{"code":0,"data":null}"#).unwrap().is_empty());
        assert!(parse_rcmd_json(r#"{"code":0}"#).unwrap().is_empty());
        assert!(parse_rcmd_json(r#"{"code":0,"data":{}}"#).unwrap().is_empty());
        let err = parse_rcmd_json(r#"{"code":-400,"message":"bad request"}"#).unwrap_err();
        assert!(err.to_string().contains("-400"));
        assert!(parse_rcmd_json("not json").is_err());
    }

    #[test]
    fn parse_history_valid_and_filters_missing_bvid_or_non_positive_progress() {
        let json = r#"{
            "code": 0,
            "data": {
                "cursor": { "max": 12345, "view_at": 1700000000 },
                "list": [
                    {
                        "title": "Watched",
                        "cover": "https://example.com/h.jpg",
                        "author_name": "Author",
                        "duration": 300,
                        "progress": 42,
                        "history": { "bvid": "BV1xx411c7mD" }
                    },
                    {
                        "title": "Finished",
                        "cover": "",
                        "author_name": "",
                        "progress": -1,
                        "history": { "bvid": "BV1yy411c7mD" }
                    },
                    {
                        "title": "ZeroProgress",
                        "progress": 0,
                        "history": { "bvid": "BV1zz411c7mD" }
                    },
                    {
                        "title": "NoHistoryMeta"
                    },
                    {
                        "title": "EmptyBvid",
                        "history": { "bvid": "" }
                    }
                ]
            }
        }"#;
        let page = parse_history_json(json).expect("should parse valid history");
        assert_eq!(page.cursor_max, 12345);
        assert_eq!(page.cursor_view_at, 1700000000);
        assert_eq!(page.items.len(), 3);
        assert_eq!(page.items[0].bvid, "BV1xx411c7mD");
        assert_eq!(page.items[0].progress_secs, Some(42.0));
        assert_eq!(page.items[0].owner_name.as_deref(), Some("Author"));
        assert_eq!(page.items[1].bvid, "BV1yy411c7mD");
        assert_eq!(page.items[1].progress_secs, None);
        assert_eq!(page.items[1].cover, None);
        assert_eq!(page.items[1].owner_name, None);
        assert_eq!(page.items[2].bvid, "BV1zz411c7mD");
        assert_eq!(page.items[2].progress_secs, None);
    }

    #[test]
    fn parse_history_handles_null_missing_error_and_invalid() {
        let null_data = parse_history_json(r#"{"code":0,"data":null}"#).unwrap();
        assert!(null_data.items.is_empty());
        assert_eq!(null_data.cursor_max, 0);
        assert_eq!(null_data.cursor_view_at, 0);

        let missing_data = parse_history_json(r#"{"code":0}"#).unwrap();
        assert!(missing_data.items.is_empty());

        let missing_fields = parse_history_json(r#"{"code":0,"data":{}}"#).unwrap();
        assert!(missing_fields.items.is_empty());
        assert_eq!(missing_fields.cursor_max, 0);

        let err = parse_history_json(r#"{"code":-101,"message":"not logged in"}"#).unwrap_err();
        assert!(err.to_string().contains("-101"));
        assert!(parse_history_json("{broken").is_err());
    }

    #[test]
    fn parse_sponsor_segments_filters_invalid_and_keeps_valid() {
        let json = r#"[
            {
                "UUID": "abc-123",
                "segment": [10.5, 25.0],
                "category": "sponsor",
                "actionType": "skip"
            },
            {
                "UUID": "too-short",
                "segment": [5.0]
            },
            {
                "UUID": "reversed",
                "segment": [30.0, 20.0],
                "category": "intro"
            },
            {
                "UUID": "zero-len",
                "segment": [12.0, 12.0]
            },
            {
                "UUID": "missing-seg"
            }
        ]"#;
        let segs = parse_sponsor_segments_json(json);
        assert_eq!(segs.len(), 1);
        assert_eq!(segs[0].uuid, "abc-123");
        assert_eq!(segs[0].start_secs, 10.5);
        assert_eq!(segs[0].end_secs, 25.0);
        assert_eq!(segs[0].category, "sponsor");
        assert_eq!(segs[0].action_type, "skip");

        assert!(parse_sponsor_segments_json("[]").is_empty());
        assert!(parse_sponsor_segments_json("null").is_empty());
        assert!(parse_sponsor_segments_json("not json").is_empty());
        assert!(parse_sponsor_segments_json(r#"{"code":404}"#).is_empty());
    }
}
