use crate::model::{LyricLine, Platform, Quality, ResolvedAudio, Song};
use crate::search::{http_client, search_kuwo, search_netease};
use crate::storage;
use reqwest::blocking::Client;
use serde_json::Value;
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const XINGHAI_HOSTS: [&str; 2] = [
    "https://yy.kxwa.top/lx/api/",
    "https://yy.zddyr.top/lx/api/",
];

struct CachedToken {
    base: String,
    token: String,
    expires_at: Instant,
}

static TOKEN_CACHE: Mutex<Option<CachedToken>> = Mutex::new(None);

fn device_id() -> &'static str {
    "rustmusic-win-01"
}

fn fetch_xinghai_token(client: &Client, base: &str, force_refresh: bool) -> Option<String> {
    if !force_refresh {
        if let Ok(guard) = TOKEN_CACHE.lock() {
            if let Some(c) = guard.as_ref() {
                if c.base == base && c.expires_at > Instant::now() {
                    return Some(c.token.clone());
                }
            }
        }
    }
    let url = format!("{base}token.php?device_id={}", device_id());
    let resp = client
        .get(&url)
        .header("User-Agent", "lx-music")
        .header("X-Client", "LX-Music-Mobile")
        .send()
        .ok()?;
    let json: Value = resp.json().ok()?;
    let token = json.pointer("/data/token")?.as_str()?.to_string();
    let expires_in = json
        .pointer("/data/expires_in")
        .and_then(|v| v.as_u64())
        .unwrap_or(240)
        .saturating_sub(30)
        .max(60);
    if let Ok(mut guard) = TOKEN_CACHE.lock() {
        *guard = Some(CachedToken {
            base: base.to_string(),
            token: token.clone(),
            expires_at: Instant::now() + Duration::from_secs(expires_in),
        });
    }
    Some(token)
}

fn request_xinghai(client: &Client, params: &[(&str, String)]) -> Option<ResolvedAudio> {
    let query = params
        .iter()
        .map(|(k, v)| format!("{}={}", urlencoding::encode(k), urlencoding::encode(v)))
        .collect::<Vec<_>>()
        .join("&");

    for base in XINGHAI_HOSTS {
        for use_fresh_token in [false, true] {
            let token = fetch_xinghai_token(client, base, use_fresh_token)?;
            let url = format!("{base}?{query}");
            let Ok(resp) = client
                .get(&url)
                .header("X-Token", token)
                .header("X-Client", "LX-Music-Mobile")
                .header("Accept", "application/json")
                .send()
            else {
                break;
            };
            let Ok(json) = resp.json::<Value>() else {
                break;
            };
            let code = json.get("code").and_then(|v| v.as_i64()).unwrap_or(0);
            if code == 200 {
                let raw_url = json
                    .get("url")
                    .or_else(|| json.pointer("/data/url"))
                    .and_then(|v| v.as_str())
                    .unwrap_or_default();
                if raw_url.starts_with("http://") || raw_url.starts_with("https://") {
                    let format = json
                        .get("format")
                        .and_then(|v| v.as_str())
                        .unwrap_or("mp3")
                        .to_string();
                    let q = json
                        .get("quality")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    return Some(ResolvedAudio {
                        url: raw_url.to_string(),
                        via: if q.is_empty() {
                            "高速通道".to_string()
                        } else {
                            format!("通道 A · {q}")
                        },
                        format,
                    });
                }
            }
            // Retry once with fresh token only on auth error
            if code != 401 && code != 403 && json.get("auth").is_none() {
                break;
            }
        }
    }
    None
}

fn resolve_kuwo_anti(client: &Client, rid: &str) -> Option<ResolvedAudio> {
    let url = format!(
        "http://antiserver.kuwo.cn/anti.s?type=convert_url&rid=MUSIC_{}&format=mp3&response=url",
        rid.trim_start_matches("MUSIC_")
    );
    let resp = client.get(&url).send().ok()?;
    let text = resp.text().ok()?.trim().to_string();
    if text.starts_with("http://") || text.starts_with("https://") {
        return Some(ResolvedAudio {
            url: text,
            via: "通道 B".to_string(),
            format: "mp3".to_string(),
        });
    }
    None
}

fn match_score(target: &Song, cand: &Song) -> i32 {
    let t1 = target.title.to_lowercase();
    let t2 = cand.title.to_lowercase();
    if !t2.contains(&t1) && !t1.contains(&t2) {
        return -1;
    }
    let mut score = 0;
    if t1 == t2 {
        score += 50;
    } else {
        score += 20;
    }
    let a1 = target.artist.to_lowercase();
    let a2 = cand.artist.to_lowercase();
    if !a1.is_empty() && !a2.is_empty() {
        let first_a1 = a1.split(',').next().unwrap_or("").trim();
        if a2.contains(first_a1) || a1.contains(&a2) {
            score += 35;
        }
    }
    if target.duration_secs > 0 && cand.duration_secs > 0 {
        let diff = target.duration_secs.abs_diff(cand.duration_secs);
        if diff <= 3 {
            score += 30;
        } else if diff <= 10 {
            score += 10;
        } else if diff > 30 {
            score -= 30;
        }
    }
    score
}

fn find_cross_match(target: &Song, dest: Platform) -> Option<Song> {
    let query = format!("{} {}", target.title, target.artist);
    let list = match dest {
        Platform::Kuwo => search_kuwo(&query, 6),
        Platform::Netease => search_netease(&query, 6),
        Platform::QQ | Platform::Local => return None,
    };
    list.into_iter()
        .map(|s| (match_score(target, &s), s))
        .filter(|(sc, _)| *sc >= 40)
        .max_by_key(|(sc, _)| *sc)
        .map(|(_, s)| s)
}

fn resolve_url_for_song(client: &Client, song: &Song, quality: Quality) -> Option<ResolvedAudio> {
    let q = quality.as_str().to_string();
    match song.platform {
        Platform::Local => return None,
        Platform::Kuwo => {
            let params = [
                ("source", "kw".to_string()),
                ("name", song.title.clone()),
                ("singer", song.artist.clone()),
                ("songmid", song.id.clone()),
                ("albumName", song.album.clone()),
                ("quality", q),
            ];
            request_xinghai(client, &params)
                .or_else(|| resolve_kuwo_anti(client, &song.id))
                .or_else(|| {
                    let wy = find_cross_match(song, Platform::Netease)?;
                    let wy_params = [
                        ("source", "netease".to_string()),
                        ("songmid", wy.id),
                        ("quality", quality.as_str().to_string()),
                    ];
                    request_xinghai(client, &wy_params).map(|mut r| {
                        r.via = format!("{} (跨源 S3)", r.via);
                        r
                    })
                })
        }
        Platform::Netease => {
            let params = [
                ("source", "netease".to_string()),
                ("songmid", song.id.clone()),
                ("quality", q),
            ];
            request_xinghai(client, &params).or_else(|| {
                let kw = find_cross_match(song, Platform::Kuwo)?;
                let kw_params = [
                    ("source", "kw".to_string()),
                    ("name", kw.title),
                    ("singer", kw.artist),
                    ("songmid", kw.id.clone()),
                    ("albumName", kw.album),
                    ("quality", quality.as_str().to_string()),
                ];
                request_xinghai(client, &kw_params)
                    .or_else(|| resolve_kuwo_anti(client, &kw.id))
                    .map(|mut r| {
                        r.via = format!("{} (跨源 S1)", r.via);
                        r
                    })
            })
        }
        Platform::QQ => {
            // Cross-match QQ songs on Kuwo first (best catalog overlap, esp. Jay Chou), then NetEase
            if let Some(kw) = find_cross_match(song, Platform::Kuwo) {
                let kw_params = [
                    ("source", "kw".to_string()),
                    ("name", kw.title),
                    ("singer", kw.artist),
                    ("songmid", kw.id.clone()),
                    ("albumName", kw.album),
                    ("quality", q.clone()),
                ];
                if let Some(mut r) = request_xinghai(client, &kw_params)
                    .or_else(|| resolve_kuwo_anti(client, &kw.id))
                {
                    r.via = format!("{} (跨源 S1)", r.via);
                    return Some(r);
                }
            }
            if let Some(wy) = find_cross_match(song, Platform::Netease) {
                let wy_params = [
                    ("source", "netease".to_string()),
                    ("songmid", wy.id),
                    ("quality", q),
                ];
                if let Some(mut r) = request_xinghai(client, &wy_params) {
                    r.via = format!("{} (跨源 S3)", r.via);
                    return Some(r);
                }
            }
            None
        }
    }
}

/// Resolve and download (or reuse cached) audio file on disk.
pub fn fetch_audio_file(song: &Song, quality: Quality) -> Result<(PathBuf, String), String> {
    if let Some(cached) = storage::cached_audio_path(song) {
        return Ok((cached, "本地缓存".to_string()));
    }

    let (bytes, ext, via) = audio_bytes(song, quality)?;
    let target = storage::target_audio_cache_path(song, ext);
    let tmp = target.with_extension("part");
    fs::write(&tmp, &bytes).map_err(|e| format!("写入缓存失败: {e}"))?;
    fs::rename(&tmp, &target).map_err(|_| "无法写入缓存")?;
    Ok((target, via))
}
pub fn download_source(
    song: &Song,
    quality: Quality,
    path: &std::path::Path,
) -> Result<(), String> {
    let (bytes, _, _) = audio_bytes(song, quality)?;
    fs::write(path, bytes).map_err(|_| "空间不足".into())
}
fn audio_bytes(song: &Song, quality: Quality) -> Result<(Vec<u8>, &'static str, String), String> {
    let client = http_client(12);
    let resolved = resolve_url_for_song(&client, song, quality)
        .ok_or_else(|| "所有解析源均未找到可播放地址（可尝试切换音质或换一首）".to_string())?;

    let dl_client = http_client(45);
    let resp = dl_client
        .get(&resolved.url)
        .send()
        .map_err(|e| format!("音频下载失败: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("音频链接返回异常状态: {}", resp.status()));
    }

    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    let ext = if content_type.contains("flac") || resolved.format.eq_ignore_ascii_case("flac") {
        "flac"
    } else if content_type.contains("ogg") {
        "ogg"
    } else if content_type.contains("mp4") || content_type.contains("aac") {
        "m4a"
    } else if content_type.contains("wav") {
        "wav"
    } else {
        "mp3"
    };

    use std::io::Read;
    const MAX: u64 = 160 * 1024 * 1024;
    if resp.content_length().unwrap_or_default() > MAX {
        return Err("文件超过 160 MB".into());
    }
    let mut bytes = Vec::new();
    resp.take(MAX + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "音频传输中断")?;
    if bytes.len() as u64 > MAX {
        return Err("文件过大".into());
    }

    if bytes.len() < 30_000 {
        return Err("返回的音频过小（可能是失效链接或试听片段）".to_string());
    }

    Ok((bytes, ext, resolved.via))
}

pub fn fetch_cover_bytes(song: &Song) -> Option<(Vec<u8>, PathBuf)> {
    let path = storage::cached_cover_path(song);
    if path.exists() {
        if let Ok(b) = fs::read(&path) {
            if b.len() > 256 {
                return Some((b, path));
            }
        }
    }
    let url = song.cover_url.as_ref()?;
    let client = http_client(10);
    let resp = client.get(url).send().ok()?;
    if !resp.status().is_success() {
        return None;
    }
    use std::io::Read;
    let mut bytes = Vec::new();
    resp.take(4000001).read_to_end(&mut bytes).ok()?;
    if bytes.len() > 4000000 {
        return None;
    }
    if bytes.len() < 256 {
        return None;
    }
    let _ = fs::write(&path, &bytes);
    Some((bytes, path))
}

pub fn fetch_lyrics(song: &Song) -> Vec<LyricLine> {
    let client = http_client(8);
    match song.platform {
        Platform::Local => Vec::new(),
        Platform::Kuwo => fetch_kuwo_lyrics(&client, &song.id),
        Platform::QQ => fetch_qq_lyrics(&client, &song.id),
        Platform::Netease => fetch_netease_lyrics(&client, &song.id),
    }
}

fn fetch_kuwo_lyrics(client: &Client, rid: &str) -> Vec<LyricLine> {
    let url = format!(
        "https://www.kuwo.cn/openapi/v1/www/lyric/getlyric?musicId={}",
        rid.trim_start_matches("MUSIC_")
    );
    let Ok(resp) = client
        .get(&url)
        .header("Referer", "https://www.kuwo.cn/")
        .send()
    else {
        return Vec::new();
    };
    let Ok(json) = resp.json::<Value>() else {
        return Vec::new();
    };
    let Some(list) = json.pointer("/data/lrclist").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    list.iter()
        .filter_map(|item| {
            let t = item.get("time").and_then(|v| match v {
                Value::String(s) => s.parse::<f64>().ok(),
                Value::Number(n) => n.as_f64(),
                _ => None,
            })?;
            let text = item
                .get("lineLyric")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            (!text.is_empty()).then_some(LyricLine {
                time_secs: t,
                text,
                translation: item
                    .get("translateLyric")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .trim()
                    .to_owned(),
            })
        })
        .collect()
}

fn fetch_qq_lyrics(client: &Client, mid: &str) -> Vec<LyricLine> {
    let url = format!(
        "https://c.y.qq.com/lyric/fcgi-bin/fcg_query_lyric_new.fcg?songmid={}&format=json&nobase64=1",
        urlencoding::encode(mid)
    );
    let Ok(resp) = client
        .get(&url)
        .header("Referer", "https://y.qq.com/")
        .send()
    else {
        return Vec::new();
    };
    let Ok(json) = resp.json::<Value>() else {
        return Vec::new();
    };
    let raw = json
        .get("lyric")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    bilingual(
        raw,
        json.pointer("/trans")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    )
}

fn fetch_netease_lyrics(client: &Client, id: &str) -> Vec<LyricLine> {
    let url = format!(
        "https://music.163.com/api/song/lyric?id={}&lv=1&tv=1",
        urlencoding::encode(id)
    );
    let Ok(resp) = client
        .get(&url)
        .header("Referer", "https://music.163.com/")
        .send()
    else {
        return Vec::new();
    };
    let Ok(json) = resp.json::<Value>() else {
        return Vec::new();
    };
    let raw = json
        .pointer("/lrc/lyric")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    bilingual(
        raw,
        json.pointer("/tlyric/lyric")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    )
}

pub fn parse_lrc(raw: &str) -> Vec<LyricLine> {
    let mut lines = Vec::new();
    for line in raw.lines() {
        let mut rest = line.trim();
        let mut times = Vec::new();
        while rest.starts_with('[') {
            let Some(end) = rest.find(']') else { break };
            let tag = &rest[1..end];
            if let Some(secs) = parse_lrc_time(tag) {
                times.push(secs);
                rest = &rest[end + 1..];
            } else {
                break;
            }
        }
        let text = rest
            .replace("&apos;", "'")
            .replace("&amp;", "&")
            .trim()
            .to_string();
        if !text.is_empty() && !times.is_empty() {
            for t in times {
                lines.push(LyricLine {
                    time_secs: t,
                    text: text.clone(),
                    translation: String::new(),
                });
            }
        }
    }
    lines.sort_by(|a, b| {
        a.time_secs
            .partial_cmp(&b.time_secs)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    lines
}

fn parse_lrc_time(tag: &str) -> Option<f64> {
    let (m_str, s_str) = tag.split_once(':')?;
    let mins: f64 = m_str.trim().parse().ok()?;
    let secs: f64 = s_str.trim().parse().ok()?;
    Some(mins * 60.0 + secs)
}

fn bilingual(raw: &str, translated: &str) -> Vec<LyricLine> {
    let mut lines = parse_lrc(raw);
    for sub in parse_lrc(translated) {
        let i = lines.partition_point(|l| l.time_secs < sub.time_secs);
        if let Some(line) = lines[i.saturating_sub(1)..(i + 1).min(lines.len())]
            .iter()
            .min_by(|a, b| {
                (a.time_secs - sub.time_secs)
                    .abs()
                    .total_cmp(&(b.time_secs - sub.time_secs).abs())
            })
        {
            if (line.time_secs - sub.time_secs).abs() <= 0.35
                && line.text != sub.text
                && sub.text != "//"
            {
                let index = if i < lines.len() && lines[i].time_secs == line.time_secs {
                    i
                } else {
                    i - 1
                };
                lines[index].translation = sub.text;
            }
        }
    }
    lines
}
#[test]
fn translation_sync() {
    let l = bilingual("[00:01]A\n[00:03]B", "[00:01.05]甲\n[00:06]丙");
    assert_eq!(l[0].translation, "甲");
    assert!(l[1].translation.is_empty());
}
