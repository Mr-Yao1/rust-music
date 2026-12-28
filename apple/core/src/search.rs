use crate::model::{Platform, SearchFilter, Song};
use reqwest::blocking::Client;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::thread;
use std::time::Duration;

const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

pub fn http_client(timeout_secs: u64) -> Client {
    Client::builder()
        .timeout(Duration::from_secs(timeout_secs))
        .user_agent(UA)
        .build()
        .expect("failed to build reqwest client")
}

/// Search across selected platforms concurrently, then interleave and deduplicate softly.
pub fn search_all(query: &str, filter: SearchFilter, limit_per_platform: usize) -> Vec<Song> {
    let q = query.trim().to_string();
    if q.is_empty() {
        return Vec::new();
    }

    let (want_kw, want_qq, want_wy) = match filter {
        SearchFilter::All => (true, true, true),
        SearchFilter::Kuwo => (true, false, false),
        SearchFilter::QQ => (false, true, false),
        SearchFilter::Netease => (false, false, true),
    };

    let q_kw = q.clone();
    let q_qq = q.clone();
    let q_wy = q;

    let h_kw = want_kw.then(|| thread::spawn(move || search_kuwo(&q_kw, limit_per_platform)));
    let h_qq = want_qq.then(|| thread::spawn(move || search_qq(&q_qq, limit_per_platform)));
    let h_wy = want_wy.then(|| thread::spawn(move || search_netease(&q_wy, limit_per_platform)));

    let kw = h_kw.and_then(|h| h.join().ok()).unwrap_or_default();
    let qq = h_qq.and_then(|h| h.join().ok()).unwrap_or_default();
    let wy = h_wy.and_then(|h| h.join().ok()).unwrap_or_default();

    // Interleave results so users see Kuwo + QQ + NetEase side by side at the top
    let mut out = Vec::with_capacity(kw.len() + qq.len() + wy.len());
    let mut seen = HashSet::new();
    let max_len = kw.len().max(qq.len()).max(wy.len());
    for i in 0..max_len {
        for list in [&kw, &qq, &wy] {
            if let Some(song) = list.get(i) {
                let key = song.unique_key();
                if seen.insert(key) {
                    out.push(song.clone());
                }
            }
        }
    }
    out
}

pub fn search_kuwo(query: &str, limit: usize) -> Vec<Song> {
    let client = http_client(8);
    let url = format!(
        "https://search.kuwo.cn/r.s?all={}&ft=music&rformat=json&encoding=utf8&rn={}&pn=0&vipver=1&client=kt&mobi=1",
        urlencoding::encode(query),
        limit
    );
    let Ok(resp) = client
        .get(&url)
        .header("Referer", "https://www.kuwo.cn/")
        .send()
    else {
        return Vec::new();
    };
    let Ok(text) = resp.text() else {
        return Vec::new();
    };
    // Kuwo occasionally emits single-quoted JSON keys/values or HTML entities
    let parsed: Value = serde_json::from_str(&text)
        .or_else(|_| serde_json::from_str(&text.replace('\'', "\"")))
        .unwrap_or(Value::Null);

    let Some(list) = parsed.get("abslist").and_then(|v| v.as_array()) else {
        return Vec::new();
    };

    list.iter()
        .filter_map(|item| {
            let rid = item
                .get("DC_TARGETID")
                .or_else(|| item.get("MUSICRID"))
                .and_then(|v| v.as_str())
                .map(|s| s.trim_start_matches("MUSIC_").to_string())
                .filter(|s| !s.is_empty())?;
            let title = html_unescape(
                item.get("SONGNAME")
                    .or_else(|| item.get("NAME"))
                    .and_then(|v| v.as_str())
                    .unwrap_or_default(),
            );
            if title.is_empty() {
                return None;
            }
            let artist = html_unescape(
                item.get("ARTIST")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default(),
            )
            .replace('&', ", ");
            let album = html_unescape(
                item.get("ALBUM")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default(),
            );
            let duration_secs = item
                .get("DURATION")
                .and_then(|v| match v {
                    Value::String(s) => s.parse::<u64>().ok(),
                    Value::Number(n) => n.as_u64(),
                    _ => None,
                })
                .unwrap_or(0);
            let cover_url = item
                .get("web_albumpic_short")
                .or_else(|| item.get("hts_MVPIC"))
                .and_then(|v| v.as_str())
                .and_then(|s| {
                    if s.is_empty() {
                        None
                    } else if s.starts_with("http") {
                        Some(s.to_string())
                    } else {
                        Some(format!("https://img1.kuwo.cn/star/albumcover/{s}"))
                    }
                });
            Some(Song {
                platform: Platform::Kuwo,
                id: rid,
                title,
                artist,
                album,
                duration_secs,
                cover_url,
            })
        })
        .collect()
}

pub fn search_qq(query: &str, limit: usize) -> Vec<Song> {
    let client = http_client(8);
    let body = json!({
        "comm": { "ct": 19, "cv": 1859, "uin": "0" },
        "req": {
            "method": "DoSearchForQQMusicDesktop",
            "module": "music.search.SearchCgiService",
            "param": {
                "grp": 1,
                "num_per_page": limit,
                "page_num": 1,
                "query": query,
                "search_type": 0
            }
        }
    });
    let Ok(resp) = client
        .post("https://u.y.qq.com/cgi-bin/musicu.fcg")
        .header("Referer", "https://y.qq.com/")
        .json(&body)
        .send()
    else {
        return Vec::new();
    };
    let Ok(parsed) = resp.json::<Value>() else {
        return Vec::new();
    };
    let Some(list) = parsed
        .pointer("/req/data/body/song/list")
        .and_then(|v| v.as_array())
    else {
        return Vec::new();
    };

    list.iter()
        .filter_map(|item| {
            let mid = item.get("mid").and_then(|v| v.as_str())?.to_string();
            if mid.is_empty() {
                return None;
            }
            let title = item
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            let artist = item
                .get("singer")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|s| s.get("name").and_then(|v| v.as_str()))
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default();
            let album = item
                .pointer("/album/name")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            let duration_secs = item.get("interval").and_then(|v| v.as_u64()).unwrap_or(0);
            let cover_url = item
                .pointer("/album/mid")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(|amid| {
                    format!("https://y.gtimg.cn/music/photo_new/T002R300x300M000{amid}.jpg")
                });
            Some(Song {
                platform: Platform::QQ,
                id: mid,
                title,
                artist,
                album,
                duration_secs,
                cover_url,
            })
        })
        .collect()
}

pub fn search_netease(query: &str, limit: usize) -> Vec<Song> {
    let client = http_client(8);
    let url = format!(
        "https://music.163.com/api/cloudsearch/pc?s={}&type=1&limit={}&offset=0",
        urlencoding::encode(query),
        limit
    );
    let Ok(resp) = client
        .get(&url)
        .header("Referer", "https://music.163.com/")
        .send()
    else {
        return Vec::new();
    };
    let Ok(parsed) = resp.json::<Value>() else {
        return Vec::new();
    };
    let Some(list) = parsed.pointer("/result/songs").and_then(|v| v.as_array()) else {
        return Vec::new();
    };

    list.iter()
        .filter_map(|item| {
            let id = item.get("id").and_then(|v| v.as_u64())?.to_string();
            let title = item
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            let artist = item
                .get("ar")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|a| a.get("name").and_then(|v| v.as_str()))
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default();
            let album = item
                .pointer("/al/name")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            let duration_secs = item
                .get("dt")
                .and_then(|v| v.as_u64())
                .map(|ms| ms / 1000)
                .unwrap_or(0);
            let cover_url = item
                .pointer("/al/picUrl")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(|u| format!("{u}?param=300y300"));
            Some(Song {
                platform: Platform::Netease,
                id,
                title,
                artist,
                album,
                duration_secs,
                cover_url,
            })
        })
        .collect()
}

fn html_unescape(s: &str) -> String {
    let basic = s
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&nbsp;", " ");

    // Decode numeric HTML entities like &#233; or &#x00E9; (common in CJK/Latin/Spanish/Portuguese titles)
    let mut out = String::with_capacity(basic.len());
    let mut rest = basic.as_str();
    while let Some(pos) = rest.find("&#") {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + 2..];
        if let Some(semi) = after.find(';') {
            let body = &after[..semi];
            let decoded =
                if let Some(hex) = body.strip_prefix('x').or_else(|| body.strip_prefix('X')) {
                    u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
                } else {
                    body.parse::<u32>().ok().and_then(char::from_u32)
                };
            if let Some(ch) = decoded {
                out.push(ch);
                rest = &after[semi + 1..];
                continue;
            }
        }
        out.push_str("&#");
        rest = after;
    }
    out.push_str(rest);
    out.trim().to_string()
}
