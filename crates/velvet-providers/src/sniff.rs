//! Magic-bytes container sniffer for local files, byte slices, and HTTP streams.
//!
//! Fixes container misjudgment caused by misleading file extensions (e.g. an Alist
//! `.mkv` file that actually contains an ISO BMFF `ftyp` MP4 container).

use std::collections::BTreeMap;
use std::path::Path;

use futures_util::StreamExt;
use reqwest::header::RANGE;
use velvet_common::{AppError, AppResult, ContainerFormat, PlaybackEngineHint, SniffResult};
use tokio::io::AsyncReadExt;

use crate::ffmpeg::probe_media;

/// Maximum header prefix length probed from files or remote HTTP streams.
pub const SNIFF_PROBE_BYTES: usize = 4096;

/// Maps a [`SniffResult`] to the recommended frontend [`PlaybackEngineHint`].
#[inline]
pub fn engine_hint_for(sniff: &SniffResult) -> PlaybackEngineHint {
    if sniff.needs_remux {
        return PlaybackEngineHint::ProxyRemux;
    }
    match sniff.format {
        ContainerFormat::Hls => PlaybackEngineHint::HlsJs,
        ContainerFormat::Dash => PlaybackEngineHint::DashJs,
        ContainerFormat::MpegTs | ContainerFormat::Flv => PlaybackEngineHint::MpegtsJs,
        ContainerFormat::Mp4 | ContainerFormat::WebM | ContainerFormat::Unknown => {
            PlaybackEngineHint::Native
        }
        ContainerFormat::Mkv => PlaybackEngineHint::ProxyRemux,
    }
}

/// Inspects initial magic bytes to determine the true container format.
///
/// `hint` is an optional filename or URL used only as a fallback (and to annotate
/// mismatches such as a `.mkv` filename containing real MP4 `ftyp` bytes).
pub fn sniff_bytes(bytes: &[u8], hint: Option<&str>) -> SniffResult {
    let hint_ext = hint.and_then(extract_extension);

    // 1. ISO BMFF / MP4: bytes 4..8 == b"ftyp"
    if bytes.len() >= 8 && &bytes[4..8] == b"ftyp" {
        let brand = bytes
            .get(8..12)
            .map(|b| String::from_utf8_lossy(b).trim().to_string())
            .filter(|s| !s.is_empty());
        let reason = match (hint_ext.as_deref(), brand) {
            (Some(ext), Some(b)) if ext != "mp4" && ext != "m4v" && ext != "mov" => Some(format!(
                "magic bytes matched ISO BMFF ftyp ({b}), overriding .{ext} extension"
            )),
            (_, Some(b)) => Some(format!("magic bytes matched ISO BMFF ftyp ({b})")),
            (Some(ext), None) if ext != "mp4" && ext != "m4v" && ext != "mov" => Some(format!(
                "magic bytes matched ISO BMFF ftyp, overriding .{ext} extension"
            )),
            _ => None,
        };
        return SniffResult {
            format: ContainerFormat::Mp4,
            needs_remux: false,
            video_codec: None,
            audio_codec: None,
            mime_type: ContainerFormat::Mp4.default_mime_type().to_string(),
            reason,
        };
    }

    // 2. EBML header (Matroska / WebM): 1A 45 DF A3
    if bytes.len() >= 4 && bytes[0..4] == [0x1A, 0x45, 0xDF, 0xA3] {
        let doctype = extract_ebml_doctype(bytes);
        return match doctype.as_deref() {
            Some("webm") => SniffResult {
                format: ContainerFormat::WebM,
                needs_remux: false,
                video_codec: None,
                audio_codec: None,
                mime_type: ContainerFormat::WebM.default_mime_type().to_string(),
                reason: Some("magic bytes matched EBML DocType webm".to_string()),
            },
            Some("matroska") => SniffResult {
                format: ContainerFormat::Mkv,
                needs_remux: true,
                video_codec: None,
                audio_codec: None,
                mime_type: ContainerFormat::Mkv.default_mime_type().to_string(),
                reason: Some("magic bytes matched EBML DocType matroska".to_string()),
            },
            other => SniffResult {
                format: ContainerFormat::Mkv,
                needs_remux: true,
                video_codec: None,
                audio_codec: None,
                mime_type: ContainerFormat::Mkv.default_mime_type().to_string(),
                reason: Some(match other {
                    Some(dt) => format!("magic bytes matched EBML header (DocType={dt})"),
                    None => "magic bytes matched EBML header (assuming Matroska)".to_string(),
                }),
            },
        };
    }

    // 3. FLV: "FLV\x01"
    if bytes.len() >= 4 && &bytes[0..4] == b"FLV\x01" {
        return SniffResult {
            format: ContainerFormat::Flv,
            needs_remux: false,
            video_codec: None,
            audio_codec: None,
            mime_type: ContainerFormat::Flv.default_mime_type().to_string(),
            reason: Some("magic bytes matched FLV\\x01 header".to_string()),
        };
    }

    // 4. MPEG-TS: sync byte 0x47 at 188-byte intervals
    if is_mpegts(bytes) {
        return SniffResult {
            format: ContainerFormat::MpegTs,
            needs_remux: false,
            video_codec: None,
            audio_codec: None,
            mime_type: ContainerFormat::MpegTs.default_mime_type().to_string(),
            reason: Some("magic bytes matched MPEG-TS 0x47 sync cadence (188B)".to_string()),
        };
    }

    // 5. Text-based manifests: HLS (#EXTM3U) and DASH (<MPD)
    let text_prefix = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    if let Ok(text) = std::str::from_utf8(text_prefix) {
        let trimmed = text.trim_start();
        if trimmed.starts_with("#EXTM3U") {
            return SniffResult {
                format: ContainerFormat::Hls,
                needs_remux: false,
                video_codec: None,
                audio_codec: None,
                mime_type: ContainerFormat::Hls.default_mime_type().to_string(),
                reason: Some("manifest matched #EXTM3U header".to_string()),
            };
        }
        if trimmed.starts_with("<MPD")
            || (trimmed.starts_with("<?xml") && trimmed.contains("<MPD"))
        {
            return SniffResult {
                format: ContainerFormat::Dash,
                needs_remux: false,
                video_codec: None,
                audio_codec: None,
                mime_type: ContainerFormat::Dash.default_mime_type().to_string(),
                reason: Some("manifest matched DASH <MPD root".to_string()),
            };
        }
    } else if text_prefix.starts_with(b"#EXTM3U") {
        return SniffResult {
            format: ContainerFormat::Hls,
            needs_remux: false,
            video_codec: None,
            audio_codec: None,
            mime_type: ContainerFormat::Hls.default_mime_type().to_string(),
            reason: Some("manifest matched #EXTM3U header".to_string()),
        };
    }

    // 6. Fallback to extension hint when bytes are inconclusive.
    sniff_from_extension(hint_ext.as_deref())
}

/// Sniffs a local file by reading its first [`SNIFF_PROBE_BYTES`] bytes and
/// optionally enriching codec info via `ffprobe`.
pub async fn sniff_file(path: &Path) -> AppResult<SniffResult> {
    let mut file = tokio::fs::File::open(path)
        .await
        .map_err(|e| AppError::NotFound(format!("cannot open {}: {e}", path.display())))?;
    let mut buf = vec![0u8; SNIFF_PROBE_BYTES];
    let mut total = 0usize;
    while total < SNIFF_PROBE_BYTES {
        let n = file.read(&mut buf[total..]).await?;
        if n == 0 {
            break;
        }
        total += n;
    }
    buf.truncate(total);

    let hint = path.file_name().and_then(|s| s.to_str());
    let mut result = sniff_bytes(&buf, hint);
    if matches!(
        result.format,
        ContainerFormat::Mp4 | ContainerFormat::Mkv | ContainerFormat::WebM
    ) {
        let empty = BTreeMap::new();
        let path_str = path.to_string_lossy();
        enrich_with_ffprobe(&mut result, &path_str, &empty).await;
    }
    Ok(result)
}

/// Sniffs a remote HTTP(S) media URL using a `Range: bytes=0-4095` probe.
pub async fn sniff_url(
    client: &reqwest::Client,
    url: &str,
    headers: &BTreeMap<String, String>,
) -> AppResult<SniffResult> {
    let mut req = client.get(url).header(RANGE, format!("bytes=0-{}", SNIFF_PROBE_BYTES - 1));
    for (k, v) in headers {
        req = req.header(k.as_str(), v.as_str());
    }

    let resp = req
        .send()
        .await
        .map_err(|e| AppError::Upstream(format!("failed to sniff {url}: {e}")))?;

    let status = resp.status();
    if !status.is_success() && status != reqwest::StatusCode::PARTIAL_CONTENT {
        return Err(AppError::Upstream(format!(
            "HTTP {status} while sniffing {url}"
        )));
    }

    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());

    let mut stream = resp.bytes_stream();
    let mut buf = Vec::with_capacity(SNIFF_PROBE_BYTES);
    while buf.len() < SNIFF_PROBE_BYTES {
        match stream.next().await {
            Some(Ok(chunk)) => {
                let remaining = SNIFF_PROBE_BYTES - buf.len();
                let take = chunk.len().min(remaining);
                buf.extend_from_slice(&chunk[..take]);
            }
            Some(Err(e)) => {
                return Err(AppError::Upstream(format!(
                    "error reading probe bytes from {url}: {e}"
                )));
            }
            None => break,
        }
    }

    let mut result = sniff_bytes(&buf, Some(url));
    if result.format == ContainerFormat::Unknown
        && let Some(ct) = content_type.as_deref()
    {
        let ct_lower = ct.to_ascii_lowercase();
        if ct_lower.contains("mpegurl") {
            result.format = ContainerFormat::Hls;
            result.mime_type = ContainerFormat::Hls.default_mime_type().to_string();
            result.reason = Some(format!("Content-Type matched HLS ({ct})"));
        } else if ct_lower.contains("dash+xml") {
            result.format = ContainerFormat::Dash;
            result.mime_type = ContainerFormat::Dash.default_mime_type().to_string();
            result.reason = Some(format!("Content-Type matched DASH ({ct})"));
        } else if ct_lower.contains("mp4") {
            result.format = ContainerFormat::Mp4;
            result.mime_type = ContainerFormat::Mp4.default_mime_type().to_string();
            result.reason = Some(format!("Content-Type matched MP4 ({ct})"));
        } else if ct_lower.contains("webm") {
            result.format = ContainerFormat::WebM;
            result.mime_type = ContainerFormat::WebM.default_mime_type().to_string();
            result.reason = Some(format!("Content-Type matched WebM ({ct})"));
        } else if ct_lower.contains("matroska") {
            result.format = ContainerFormat::Mkv;
            result.needs_remux = true;
            result.mime_type = ContainerFormat::Mkv.default_mime_type().to_string();
            result.reason = Some(format!("Content-Type matched Matroska ({ct})"));
        }
    }

    Ok(result)
}

/// Optionally enriches a [`SniffResult`] with codec info from `ffprobe`.
/// Failures are silently logged at debug level so sniffing never blocks playback.
pub async fn enrich_with_ffprobe(
    result: &mut SniffResult,
    input: &str,
    headers: &BTreeMap<String, String>,
) {
    let info = match probe_media(input, headers).await {
        Ok(i) => i,
        Err(err) => {
            tracing::debug!(%err, input, "ffprobe enrichment skipped");
            return;
        }
    };

    if let Some(vc) = info.video_codec {
        let vc_lower = vc.to_ascii_lowercase();
        if vc_lower == "hevc" || vc_lower == "h265" || vc_lower == "mpeg2video" {
            // Note codec incompatibility for clients that cannot decode it natively.
            tracing::debug!(video_codec = %vc, input, "detected non-universal video codec");
        }
        result.video_codec = Some(vc);
    }

    if let Some(ac) = info.audio_codec {
        let ac_lower = ac.to_ascii_lowercase();
        if is_browser_incompatible_audio(&ac_lower) {
            result.needs_remux = true;
            result.reason = Some(format!(
                "audio codec '{ac}' requires transcoding to AAC for browser playback"
            ));
        }
        result.audio_codec = Some(ac);
    }
}

fn is_browser_incompatible_audio(codec: &str) -> bool {
    matches!(
        codec,
        "ac3" | "eac3" | "dts" | "truehd" | "mlp" | "mp2" | "wmav2" | "wmapro"
    ) || codec.starts_with("pcm_")
}

fn extract_ebml_doctype(bytes: &[u8]) -> Option<String> {
    // EBML DocType element ID is 0x42 0x82, followed by a VINT length and ASCII string.
    let needle = [0x42, 0x82];
    let pos = bytes.windows(2).position(|w| w == needle)?;
    let size_byte = *bytes.get(pos + 2)?;
    if size_byte == 0 {
        return None;
    }
    // Single-byte VINT (most common for "matroska" / "webm"): high bit is marker.
    let len = (size_byte & 0x7F) as usize;
    let start = pos + 3;
    let end = start.checked_add(len)?;
    let raw = bytes.get(start..end)?;
    let s = std::str::from_utf8(raw).ok()?.trim_matches('\0').trim();
    if s.is_empty() {
        None
    } else {
        Some(s.to_ascii_lowercase())
    }
}

fn is_mpegts(bytes: &[u8]) -> bool {
    const PACKET_SIZE: usize = 188;
    if bytes.len() < PACKET_SIZE * 2 {
        return false;
    }
    // Check sync byte at 0, 188, and 376 (if enough bytes exist).
    if bytes[0] != 0x47 || bytes[PACKET_SIZE] != 0x47 {
        return false;
    }
    if bytes.len() >= PACKET_SIZE * 3 && bytes[PACKET_SIZE * 2] != 0x47 {
        return false;
    }
    true
}

fn extract_extension(name_or_url: &str) -> Option<String> {
    let without_query = name_or_url
        .split('?')
        .next()
        .unwrap_or(name_or_url)
        .split('#')
        .next()
        .unwrap_or(name_or_url);
    let last_segment = without_query.rsplit('/').next().unwrap_or(without_query);
    let (_, ext) = last_segment.rsplit_once('.')?;
    let ext = ext.trim().to_ascii_lowercase();
    if ext.is_empty() || ext.len() > 8 {
        None
    } else {
        Some(ext)
    }
}

fn sniff_from_extension(ext: Option<&str>) -> SniffResult {
    let (format, needs_remux) = match ext {
        Some("mp4" | "m4v" | "mov") => (ContainerFormat::Mp4, false),
        Some("mkv") => (ContainerFormat::Mkv, true),
        Some("webm") => (ContainerFormat::WebM, false),
        Some("flv") => (ContainerFormat::Flv, false),
        Some("m3u8" | "m3u") => (ContainerFormat::Hls, false),
        Some("ts" | "mts" | "m2ts") => (ContainerFormat::MpegTs, false),
        Some("mpd") => (ContainerFormat::Dash, false),
        _ => (ContainerFormat::Unknown, false),
    };
    SniffResult {
        format,
        needs_remux,
        video_codec: None,
        audio_codec: None,
        mime_type: format.default_mime_type().to_string(),
        reason: ext.map(|e| format!("inferred from .{e} extension")),
    }
}
