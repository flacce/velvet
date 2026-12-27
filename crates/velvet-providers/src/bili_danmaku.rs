//! Bilibili XML danmaku decoder (plain UTF-8 / raw deflate / zlib) and parser.

use std::io::Read;
use std::sync::LazyLock;

use chrono::Utc;
use flate2::read::{DeflateDecoder, ZlibDecoder};
use regex::Regex;
use velvet_common::{AppError, AppResult, DanmakuItem, DanmakuMode};
use uuid::Uuid;

const MAX_DANMAKU_ITEMS: usize = 3000;

static DM_TAG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"<d p="([^"]+)">([^<]*)</d>"#).expect("valid danmaku regex"));

/// Decodes Bilibili danmaku response bytes into a UTF-8 XML string.
/// Bilibili serves either plain UTF-8 XML, raw RFC 1951 deflate, or zlib-wrapped deflate.
pub fn decode_danmaku_xml(bytes: &[u8]) -> AppResult<String> {
    if let Ok(text) = std::str::from_utf8(bytes)
        && (text.contains("<d ") || text.contains("<i"))
    {
        return Ok(text.to_string());
    }

    let mut out = String::new();
    if DeflateDecoder::new(bytes).read_to_string(&mut out).is_ok()
        && (out.contains("<d ") || out.contains("<i"))
    {
        return Ok(out);
    }

    out.clear();
    if ZlibDecoder::new(bytes).read_to_string(&mut out).is_ok()
        && (out.contains("<d ") || out.contains("<i"))
    {
        return Ok(out);
    }

    Err(AppError::Upstream("无法解压或解析 B站弹幕 XML 数据".to_string()))
}

/// Parses Bilibili XML danmaku into sorted [`DanmakuItem`] entries capped at `MAX_DANMAKU_ITEMS`.
pub fn parse_danmaku_xml(xml: &str) -> Vec<DanmakuItem> {
    let now = Utc::now();
    let mut items = Vec::new();

    for caps in DM_TAG_RE.captures_iter(xml) {
        let Some(p_attr) = caps.get(1).map(|m| m.as_str()) else {
            continue;
        };
        let Some(raw_text) = caps.get(2).map(|m| m.as_str()) else {
            continue;
        };
        let text = unescape_xml(raw_text);
        let trimmed = text.trim();
        if trimmed.is_empty() {
            continue;
        }

        let mut parts = p_attr.split(',');
        let time_secs = parts
            .next()
            .and_then(|s| s.parse::<f64>().ok())
            .filter(|v| v.is_finite() && *v >= 0.0)
            .unwrap_or(0.0);
        let mode = match parts.next().and_then(|s| s.parse::<u32>().ok()).unwrap_or(1) {
            4 => DanmakuMode::Bottom,
            5 => DanmakuMode::Top,
            _ => DanmakuMode::Scroll,
        };
        let _font_size = parts.next();
        let color = parts
            .next()
            .and_then(|s| s.parse::<u32>().ok())
            .map(|c| format!("#{:06x}", c & 0x00FF_FFFF))
            .unwrap_or_else(|| "#ffffff".to_string());

        items.push(DanmakuItem {
            id: Uuid::now_v7(),
            room_id: Uuid::nil(),
            media_id: None,
            sender_id: None,
            sender_name: "B站弹幕".to_string(),
            text: trimmed.to_string(),
            time_secs,
            mode,
            color,
            created_at: now,
        });
    }

    items.sort_by(|a, b| a.time_secs.total_cmp(&b.time_secs));
    if items.len() > MAX_DANMAKU_ITEMS {
        let step = items.len() as f64 / MAX_DANMAKU_ITEMS as f64;
        items = (0..MAX_DANMAKU_ITEMS)
            .map(|i| items[((i as f64 * step) as usize).min(items.len() - 1)].clone())
            .collect();
    }
    items
}

fn unescape_xml(input: &str) -> String {
    if !input.contains('&') {
        return input.to_string();
    }
    let mut out = input
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&");

    while let Some(start) = out.find("&#") {
        let Some(rel_end) = out[start..].find(';') else {
            break;
        };
        let end = start + rel_end;
        let entity = &out[start + 2..end];
        let ch = if let Some(hex) = entity.strip_prefix('x').or_else(|| entity.strip_prefix('X')) {
            u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
        } else {
            entity.parse::<u32>().ok().and_then(char::from_u32)
        };
        if let Some(c) = ch {
            out.replace_range(start..=end, &c.to_string());
        } else {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::DeflateEncoder;
    use std::io::Write;

    #[test]
    fn parses_scroll_top_bottom_colors_and_entities() {
        let xml = r#"<i>
            <d p="12.5,1,25,16777215,1700000000,0,abc,1">前排 &amp; 围观</d>
            <d p="2.0,5,25,16711680,1700000000,0,abc,2">顶部红字</d>
            <d p="5.5,4,25,65280,1700000000,0,abc,3">底部绿字</d>
        </i>"#;
        let items = parse_danmaku_xml(xml);
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].mode, DanmakuMode::Top);
        assert_eq!(items[0].color, "#ff0000");
        assert_eq!(items[0].text, "顶部红字");
        assert_eq!(items[1].mode, DanmakuMode::Bottom);
        assert_eq!(items[1].color, "#00ff00");
        assert_eq!(items[2].mode, DanmakuMode::Scroll);
        assert_eq!(items[2].color, "#ffffff");
        assert_eq!(items[2].text, "前排 & 围观");
    }

    #[test]
    fn decodes_raw_deflate_xml() {
        let xml = r#"<i><d p="1.0,1,25,16777215,0,0,a,1">你好</d></i>"#;
        let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
        enc.write_all(xml.as_bytes()).unwrap();
        let compressed = enc.finish().unwrap();
        let decoded = decode_danmaku_xml(&compressed).unwrap();
        assert_eq!(decoded, xml);
    }
}
