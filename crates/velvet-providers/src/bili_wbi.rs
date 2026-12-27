//! Bilibili WBI signing (`w_rid` / `wts`) and `buvid3`/`buvid4` cookie caching.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use md5::{Digest, Md5};
use serde::Deserialize;
use tokio::sync::RwLock;

const MIXIN_KEY_ENC_TAB: [usize; 64] = [
    46, 47, 18, 2, 53, 8, 23, 32, 15, 50, 10, 31, 58, 3, 45, 35, 27, 43, 5, 49, 33, 9, 42, 19, 29,
    28, 14, 39, 12, 38, 41, 13, 37, 48, 7, 16, 24, 55, 40, 61, 26, 17, 0, 1, 60, 51, 30, 4, 22, 25,
    54, 21, 56, 59, 6, 63, 57, 62, 11, 36, 20, 34, 44, 52,
];

const WBI_TTL: Duration = Duration::from_secs(12 * 3600);
const BUVID_TTL: Duration = Duration::from_secs(12 * 3600);

#[derive(Debug, Clone)]
pub struct WbiKeys {
    pub mixin_key: String,
    pub fetched_at: Instant,
}

#[derive(Debug, Clone)]
pub struct BuvidPair {
    pub buvid3: String,
    pub buvid4: String,
    pub fetched_at: Instant,
}

#[derive(Default)]
pub struct BiliRiskCache {
    wbi: RwLock<Option<WbiKeys>>,
    buvid: RwLock<Option<BuvidPair>>,
}

#[derive(Debug, Deserialize)]
struct SpiResp {
    #[serde(default)]
    code: i64,
    #[serde(default)]
    data: Option<SpiData>,
}

#[derive(Debug, Deserialize)]
struct SpiData {
    #[serde(rename = "b_3", default)]
    b_3: String,
    #[serde(rename = "b_4", default)]
    b_4: String,
}

/// Extracts the filename stem key from a Bilibili WBI `img_url` or `sub_url`.
pub fn extract_key_from_url(url: &str) -> String {
    url.rsplit('/')
        .next()
        .unwrap_or("")
        .split('.')
        .next()
        .unwrap_or("")
        .to_string()
}

/// Derives the 32-character WBI `mixin_key` from `img_key` and `sub_key`.
pub fn derive_mixin_key(img_key: &str, sub_key: &str) -> String {
    let raw: Vec<char> = img_key.chars().chain(sub_key.chars()).collect();
    MIXIN_KEY_ENC_TAB
        .iter()
        .filter_map(|&idx| raw.get(idx).copied())
        .take(32)
        .collect()
}

/// Filters characters excluded by Bilibili WBI signing (`!`, `'`, `(`, `)`, `*`).
fn sanitize_value(v: &str) -> String {
    v.chars()
        .filter(|c| !matches!(c, '!' | '\'' | '(' | ')' | '*'))
        .collect()
}

/// Signs query parameters with WBI `wts` and `w_rid` (MD5), returning the signed query string.
pub fn sign_wbi_query(params: &[(&str, &str)], mixin_key: &str, wts: u64) -> String {
    let mut items: Vec<(String, String)> = params
        .iter()
        .map(|(k, v)| (k.to_string(), sanitize_value(v)))
        .collect();
    items.push(("wts".to_string(), wts.to_string()));
    items.sort_by(|a, b| a.0.cmp(&b.0));

    let query = items
        .iter()
        .map(|(k, v)| format!("{}={}", percent_encode_wbi(k), percent_encode_wbi(v)))
        .collect::<Vec<_>>()
        .join("&");

    let mut hasher = Md5::new();
    hasher.update(query.as_bytes());
    hasher.update(mixin_key.as_bytes());
    let w_rid = hex::encode(hasher.finalize());
    format!("{query}&w_rid={w_rid}")
}

fn percent_encode_wbi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn current_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl BiliRiskCache {
    pub async fn get_wbi_mixin(&self) -> Option<String> {
        let guard = self.wbi.read().await;
        guard
            .as_ref()
            .filter(|k| k.fetched_at.elapsed() < WBI_TTL)
            .map(|k| k.mixin_key.clone())
    }

    pub async fn set_wbi_keys(&self, img_url: &str, sub_url: &str) -> Option<String> {
        let img_key = extract_key_from_url(img_url);
        let sub_key = extract_key_from_url(sub_url);
        if img_key.is_empty() || sub_key.is_empty() {
            return None;
        }
        let mixin_key = derive_mixin_key(&img_key, &sub_key);
        let mut guard = self.wbi.write().await;
        *guard = Some(WbiKeys {
            mixin_key: mixin_key.clone(),
            fetched_at: Instant::now(),
        });
        Some(mixin_key)
    }

    pub async fn get_or_fetch_buvid(&self, client: &reqwest::Client) -> Option<(String, String)> {
        {
            let guard = self.buvid.read().await;
            if let Some(pair) = guard.as_ref()
                && pair.fetched_at.elapsed() < BUVID_TTL
            {
                return Some((pair.buvid3.clone(), pair.buvid4.clone()));
            }
        }
        let resp = client
            .get("https://api.bilibili.com/x/frontend/finger/spi")
            .header("Referer", "https://www.bilibili.com/")
            .send()
            .await
            .ok()?;
        let body: SpiResp = resp.json().await.ok()?;
        if body.code != 0 {
            return None;
        }
        let data = body.data?;
        if data.b_3.is_empty() || data.b_4.is_empty() {
            return None;
        }
        let mut guard = self.buvid.write().await;
        *guard = Some(BuvidPair {
            buvid3: data.b_3.clone(),
            buvid4: data.b_4.clone(),
            fetched_at: Instant::now(),
        });
        Some((data.b_3, data.b_4))
    }
}

/// Appends `buvid3`/`buvid4` to an existing cookie string when absent.
pub fn merge_buvid_cookie(existing: &str, buvid3: &str, buvid4: &str) -> String {
    let mut parts: Vec<String> = existing
        .split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    if !existing.contains("buvid3=") && !buvid3.is_empty() {
        parts.push(format!("buvid3={buvid3}"));
    }
    if !existing.contains("buvid4=") && !buvid4.is_empty() {
        parts.push(format!("buvid4={buvid4}"));
    }
    parts.join("; ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derives_expected_wbi_mixin_and_signature() {
        let img = extract_key_from_url("https://i0.hdslb.com/bfs/wbi/7cd084941338484aae1ad9425b84077c.png");
        let sub = extract_key_from_url("https://i0.hdslb.com/bfs/wbi/4932caff0ff746eab6f01bf08b70ac45.png");
        let mixin = derive_mixin_key(&img, &sub);
        assert_eq!(mixin, "ea1db124af3c7062474693fa704f4ff8");

        let signed = sign_wbi_query(&[("foo", "114"), ("bar", "514"), ("baz", "1919810")], &mixin, 1702204169);
        assert_eq!(
            signed,
            "bar=514&baz=1919810&foo=114&wts=1702204169&w_rid=6149fdadf571698ca7e6a567265cd0ee"
        );
    }

    #[test]
    fn merges_buvid_without_overwriting_existing() {
        let merged = merge_buvid_cookie("SESSDATA=abc; buvid3=keep", "new3", "new4");
        assert!(merged.contains("SESSDATA=abc"));
        assert!(merged.contains("buvid3=keep"));
        assert!(!merged.contains("new3"));
        assert!(merged.contains("buvid4=new4"));
    }
}
