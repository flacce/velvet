//! Bilibili video metadata, playurl resolution, and danmaku fetching.

use std::collections::BTreeMap;

use serde::Deserialize;
use velvet_common::{
    AppError, AppResult, ContainerFormat, DanmakuItem, MediaKind, MediaQualityOption,
    PlaybackEngineHint, ProviderConfig, ProviderEntry, ResolvedMedia, SniffResult,
};

use crate::bili_danmaku::{decode_danmaku_xml, parse_danmaku_xml};
use crate::bili_wbi::{current_unix_secs, sign_wbi_query};

use super::dash::{
    BILI_CDNS, BiliDashData, BiliDashResolved, BiliDashStreamInfo, bili_cdn_options,
    build_bili_fallback_urls, pick_preferred_dash_stream, probe_and_rank_urls,
    rewrite_bili_cdn_url, stream_candidate_urls,
};
use super::{BiliApiResponse, BiliVideoId, BilibiliProvider, parse_bilibili_id, parse_bilibili_page};

/// Output of [`BilibiliProvider::resolve_with_options`].
#[derive(Debug, Clone)]
pub enum BiliResolveOutput {
    Dash(BiliDashResolved),
    Direct(ResolvedMedia),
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

#[derive(Debug, Deserialize)]
struct BiliDurl {
    url: String,
    #[serde(default)]
    backup_url: Option<Vec<String>>,
    #[serde(default)]
    length: Option<u64>,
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

impl BilibiliProvider {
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

    pub(super) async fn list_dir_inner(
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
                let v_url_initial = rewrite_bili_cdn_url(&v_candidates, selected_cdn);
                let v_fallbacks_initial = build_bili_fallback_urls(&v_url_initial, &v_candidates);

                let a_stream_opt = dash
                    .audio
                    .iter()
                    .filter(|s| !s.base_url.is_empty())
                    .max_by_key(|s| s.bandwidth);

                let a_candidates = a_stream_opt.map(stream_candidate_urls).unwrap_or_default();
                let a_url_initial = a_stream_opt
                    .map(|_| rewrite_bili_cdn_url(&a_candidates, selected_cdn))
                    .unwrap_or_default();
                let a_fallbacks_initial = if a_stream_opt.is_some() {
                    build_bili_fallback_urls(&a_url_initial, &a_candidates)
                } else {
                    Vec::new()
                };

                let ((v_url, v_fallbacks), (a_url, a_fallbacks)) = if selected_cdn == "backupUrl" {
                    let v_probe = probe_and_rank_urls(
                        &self.client,
                        v_url_initial,
                        v_fallbacks_initial,
                        &v_candidates,
                        &headers,
                        "video",
                    );
                    if a_stream_opt.is_some() {
                        let a_probe = probe_and_rank_urls(
                            &self.client,
                            a_url_initial,
                            a_fallbacks_initial,
                            &a_candidates,
                            &headers,
                            "audio",
                        );
                        tokio::join!(v_probe, a_probe)
                    } else {
                        (v_probe.await, (String::new(), Vec::new()))
                    }
                } else {
                    ((v_url_initial, v_fallbacks_initial), (a_url_initial, a_fallbacks_initial))
                };

                let a_info = a_stream_opt.map(|a_stream| BiliDashStreamInfo {
                    id: a_stream.id,
                    url: a_url,
                    fallback_urls: a_fallbacks,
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
                });

                let v_info = BiliDashStreamInfo {
                    id: v_stream.id,
                    url: v_url,
                    fallback_urls: v_fallbacks,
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

    pub(super) async fn resolve_inner(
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
