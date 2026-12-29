use crate::model::{Platform, Playlist, Song};
use crate::search::http_client;
use serde_json::Value;
use std::collections::HashSet;

pub const MAX_PLAYLIST_TRACKS: usize = 10_000;
const BATCH_SIZE: usize = 500;

/// Extract a numeric playlist ID from raw ID, query URL, or full share link.
pub fn extract_playlist_id(input: &str) -> Option<String> {
    let trimmed = input.trim();
    if !trimmed.is_empty() && trimmed.chars().all(|c| c.is_ascii_digit()) {
        return Some(trimmed.to_string());
    }
    if let Some(pos) = trimmed.find("id=") {
        let rest = &trimmed[pos + 3..];
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !digits.is_empty() {
            return Some(digits);
        }
    }
    let mut best = String::new();
    let mut cur = String::new();
    for ch in trimmed.chars() {
        if ch.is_ascii_digit() {
            cur.push(ch);
        } else {
            if cur.len() > best.len() {
                best = std::mem::take(&mut cur);
            } else {
                cur.clear();
            }
        }
    }
    if cur.len() > best.len() {
        best = cur;
    }
    (best.len() >= 5).then_some(best)
}

/// Fetch an online playlist by share URL or numeric ID (up to 10,000 tracks)
/// using batched POST detail requests with live progress reporting.
pub fn import_playlist<F>(
    input: &str,
    cookie: Option<&str>,
    on_progress: F,
) -> Result<Playlist, String>
where
    F: Fn(usize, usize),
{
    let id = extract_playlist_id(input)
        .ok_or_else(|| "无法识别歌单 ID，请输入纯数字 ID 或歌单链接".to_string())?;
    let client = http_client(20);
    let url = format!(
        "https://music.163.com/api/v6/playlist/detail?id={}&n=100",
        urlencoding::encode(&id)
    );
    let mut req = client.get(&url).header("Referer", "https://music.163.com/");
    if let Some(ck) = cookie.filter(|s| !s.is_empty()) {
        req = req.header("Cookie", ck);
    }
    let resp = req.send().map_err(|e| format!("网络请求失败: {e}"))?;
    let json: Value = resp.json().map_err(|e| format!("解析歌单响应失败: {e}"))?;
    let code = json.get("code").and_then(|v| v.as_i64()).unwrap_or(0);
    if code != 200 {
        return Err(format!("歌单接口返回异常 (code={code})"));
    }
    let Some(pl) = json.get("playlist") else {
        return Err("未找到歌单信息（可能是私密歌单，请先扫码或 Cookie 登录）".to_string());
    };
    let name = pl
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("Imported Playlist")
        .to_string();
    let description = pl
        .get("description")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .lines()
        .next()
        .unwrap_or("")
        .to_string();

    // Collect unique track IDs up to MAX_PLAYLIST_TRACKS preserving order
    let mut seen_ids = HashSet::new();
    let track_ids: Vec<u64> = pl
        .get("trackIds")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| item.get("id").and_then(|v| v.as_u64()))
                .filter(|tid| seen_ids.insert(*tid))
                .take(MAX_PLAYLIST_TRACKS)
                .collect()
        })
        .unwrap_or_default();

    let mut songs = Vec::with_capacity(track_ids.len());
    if !track_ids.is_empty() {
        let total = track_ids.len();
        on_progress(0, total);
        for chunk in track_ids.chunks(BATCH_SIZE) {
            let c_param = format!(
                "[{}]",
                chunk
                    .iter()
                    .map(|tid| format!("{{\"id\":{tid}}}"))
                    .collect::<Vec<_>>()
                    .join(",")
            );
            let form_body = format!("c={}", urlencoding::encode(&c_param));

            let mut fetched = None;
            for attempt in 0..2 {
                let mut dreq = client
                    .post("https://music.163.com/api/v3/song/detail")
                    .header("Referer", "https://music.163.com/")
                    .header("Content-Type", "application/x-www-form-urlencoded")
                    .body(form_body.clone());
                if let Some(ck) = cookie.filter(|s| !s.is_empty()) {
                    dreq = dreq.header("Cookie", ck);
                }
                if let Ok(r) = dreq.send() {
                    if let Ok(dj) = r.json::<Value>() {
                        if let Some(arr) = dj.get("songs").and_then(|v| v.as_array()) {
                            let mut batch = Vec::with_capacity(arr.len());
                            for item in arr {
                                if let Some(song) = parse_song_item(item) {
                                    batch.push(song);
                                }
                            }
                            fetched = Some(batch);
                            break;
                        }
                    }
                }
                if attempt == 0 {
                    std::thread::sleep(std::time::Duration::from_millis(180));
                }
            }
            if let Some(mut batch) = fetched {
                songs.append(&mut batch);
            }
            on_progress(songs.len().min(total), total);
        }
    } else if let Some(arr) = pl.get("tracks").and_then(|v| v.as_array()) {
        for item in arr.iter().take(MAX_PLAYLIST_TRACKS) {
            if let Some(song) = parse_song_item(item) {
                songs.push(song);
            }
        }
    }

    if songs.is_empty() {
        return Err("歌单中没有可读取的曲目".to_string());
    }

    Ok(Playlist {
        id,
        name,
        description,
        songs,
    })
}

fn parse_song_item(item: &Value) -> Option<Song> {
    let id = item.get("id").and_then(|v| v.as_u64())?.to_string();
    let title = item.get("name").and_then(|v| v.as_str())?.to_string();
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
        kugou: None,
        cover_url,
    })
}
