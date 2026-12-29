use crate::model::{Platform, SearchFilter, Song};
use reqwest::blocking::Client;
use serde_json::{json, Value};
use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, LazyLock, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

pub fn http_client(timeout_secs: u64) -> Client {
    http_with_connect_timeout(timeout_secs, timeout_secs)
}

pub(crate) fn http_with_connect_timeout(timeout_secs: u64, connect_secs: u64) -> Client {
    Client::builder()
        .connect_timeout(Duration::from_secs(connect_secs))
        .timeout(Duration::from_secs(timeout_secs))
        .user_agent(UA)
        .build()
        .expect("failed to build reqwest client")
}

static SEARCH: LazyLock<Client> = LazyLock::new(|| http_client(8));
const RECENT_TTL: Duration = Duration::from_secs(180);
const MAX_BATCHES: usize = 12;
const MAX_ROWS: usize = 25;
const MAX_METADATA: usize = 768;

// A batch represents exactly one search or one successful cross-catalogue
// lookup. Never use an unrelated search as a generic index of title matches.
#[derive(Default)]
struct Recent(VecDeque<(Instant, Arc<[Song]>)>);
static RECENT: Mutex<Recent> = Mutex::new(Recent(VecDeque::new()));

#[cfg(test)]
pub(crate) fn seed_fixture(songs: &[Song]) {
    RECENT
        .lock()
        .unwrap()
        .retain_batch(&[songs], Instant::now());
}

fn metadata(song: &Song) -> Option<Song> {
    let fields = [&song.id, &song.title, &song.artist, &song.album];
    if matches!(song.platform, Platform::Local | Platform::Open)
        || song.id.trim().is_empty()
        || song.title.trim().is_empty()
        || song.artist.trim().is_empty()
        || fields.iter().map(|s| s.len()).sum::<usize>() > MAX_METADATA
        || fields.iter().any(|s| s.contains("://") || s.contains('\0'))
    {
        return None;
    }
    Some(Song {
        platform: song.platform,
        id: song.id.clone(),
        title: song.title.clone(),
        artist: song.artist.clone(),
        album: song.album.clone(),
        duration_secs: song.duration_secs,
        kugou: song.kugou.clone(),
        cover_url: None,
    })
}

impl Recent {
    fn retain_batch(&mut self, lists: &[&[Song]], now: Instant) {
        let rows: Vec<_> = lists
            .iter()
            .flat_map(|list| list.iter().take(MAX_ROWS))
            .filter_map(metadata)
            .collect();
        let Some(first) = rows.first() else { return };
        if !rows.iter().any(|s| s.platform != first.platform) {
            return;
        }
        if self.0.len() >= MAX_BATCHES {
            self.0.pop_back();
        }
        self.0.push_front((now, rows.into()));
    }

    fn batch(&mut self, song: &Song, dest: Platform, now: Instant) -> Option<Arc<[Song]>> {
        self.0
            .retain(|(at, _)| now.saturating_duration_since(*at) < RECENT_TTL);
        let target = metadata(song)?;
        self.0.iter().find_map(|(_, rows)| {
            (rows.contains(&target) && rows.iter().any(|s| s.platform == dest))
                .then(|| rows.clone())
        })
    }
}

fn lookup(
    recent: &Mutex<Recent>,
    song: &Song,
    dest: Platform,
    score: impl Fn(&Song, &Song) -> Option<u64>,
    search: impl FnOnce() -> Vec<Song>,
) -> Option<Song> {
    if matches!(song.platform, Platform::Local | Platform::Open)
        || matches!(dest, Platform::Local | Platform::Open)
    {
        return None;
    }
    if song.platform == dest {
        return Some(song.clone());
    }
    let best = |rows: &[Song]| {
        rows.iter()
            .filter(|s| s.platform == dest)
            .filter_map(|s| Some((score(song, s)?, s)))
            .max_by_key(|(rank, _)| *rank)
            .map(|(_, s)| s.clone())
    };
    // Release the lock before rescoring or touching the network.
    let batch = recent
        .lock()
        .ok()
        .and_then(|mut c| c.batch(song, dest, Instant::now()));
    if let Some(hit) = batch.as_deref().and_then(best) {
        return Some(hit);
    }
    let candidate = best(&search())?;
    if let Ok(mut cache) = recent.lock() {
        cache.retain_batch(
            &[std::slice::from_ref(song), std::slice::from_ref(&candidate)],
            Instant::now(),
        );
    }
    Some(candidate)
}

pub(crate) fn cached_candidate(
    song: &Song,
    dest: Platform,
    score: impl Fn(&Song, &Song) -> Option<u64>,
) -> Option<Song> {
    lookup(&RECENT, song, dest, score, Vec::new)
}

pub(crate) fn matched_candidate(
    song: &Song,
    dest: Platform,
    score: impl Fn(&Song, &Song) -> Option<u64>,
) -> Option<Song> {
    lookup(&RECENT, song, dest, score, || {
        let q = format!("{} {}", song.title, song.artist);
        search_one(dest, &q, 10)
    })
}

#[path = "search_more.rs"]
mod search_more;

const DIRECTORIES: [Platform; 5] = [
    Platform::Kuwo,
    Platform::QQ,
    Platform::Netease,
    Platform::Kugou,
    Platform::Migu,
];
fn exact_first(rows: &mut [Song], query: &str) {
    fn key(s: &str) -> String {
        s.chars()
            .filter(|c| !c.is_whitespace())
            .flat_map(char::to_lowercase)
            .collect()
    }
    let q = key(query);
    // Reorder only exact matches. Preserve the directory's ranking among
    // variants and never strip version labels or substitute another artist.
    rows.sort_by_cached_key(|s| {
        let title = key(&s.title);
        let artist = key(&s.artist);
        !(title == q || format!("{title}{artist}") == q || format!("{artist}{title}") == q)
    });
}
// Public search metadata only. A transient empty reply must not replace a
// recent hit for the same directory and exact query. No stream URLs, gateway
// tokens or playback/download permissions are stored here.
#[derive(Default)]
struct DirectoryCache(VecDeque<DirectoryHit>);
struct DirectoryHit {
    at: Instant,
    platform: Platform,
    query: String,
    limit: usize,
    rows: Vec<Song>,
}
impl DirectoryCache {
    fn hit(
        &mut self,
        platform: Platform,
        query: &str,
        limit: usize,
        now: Instant,
    ) -> Option<Vec<Song>> {
        self.0
            .retain(|h| now.saturating_duration_since(h.at) < RECENT_TTL);
        let h = self
            .0
            .iter()
            .find(|h| h.platform == platform && h.query == query && h.limit >= limit)?;
        Some(h.rows.iter().take(limit).cloned().collect())
    }
    fn remember(
        &mut self,
        platform: Platform,
        query: &str,
        limit: usize,
        rows: &[Song],
        now: Instant,
    ) {
        if rows.is_empty()
            || limit > 50
            || query.is_empty()
            || query.len() > 256
            || query.contains("://")
            || rows.len() > limit
            || rows
                .iter()
                .any(|s| s.platform != platform || metadata(s).is_none())
        {
            return;
        }
        self.0
            .retain(|h| h.platform != platform || h.query != query);
        self.0.push_front(DirectoryHit {
            at: now,
            platform,
            query: query.into(),
            limit,
            rows: rows
                .iter()
                .cloned()
                .map(|mut s| {
                    if s.cover_url.as_ref().is_some_and(|u| {
                        u.len() > 1024 || u.contains('?') || !u.starts_with("https://")
                    }) {
                        s.cover_url = None
                    }
                    s
                })
                .collect(),
        });
        self.0.truncate(MAX_BATCHES);
    }
}
fn search_one(p: Platform, query: &str, limit: usize) -> Vec<Song> {
    static CACHE: LazyLock<Mutex<DirectoryCache>> = LazyLock::new(Default::default);
    let buffered = matches!(p, Platform::QQ | Platform::Kugou | Platform::Migu);
    if buffered {
        if let Ok(mut cache) = CACHE.lock() {
            if let Some(hit) = cache.hit(p, query, limit, Instant::now()) {
                return hit;
            }
        }
    }
    // Never hold the cache lock during a network request.
    let mut rows = match p {
        Platform::Kuwo => search_kuwo(query, limit),
        Platform::QQ => search_qq(query, limit),
        Platform::Netease => search_netease(query, limit),
        Platform::Kugou => search_more::kugou(query, limit),
        Platform::Migu => search_more::migu(query, limit),
        Platform::Open | Platform::Local => Vec::new(),
    };
    if buffered {
        exact_first(&mut rows, query);
        if let Ok(mut cache) = CACHE.lock() {
            cache.remember(p, query, limit, &rows, Instant::now());
        }
    }
    rows
}

// One slow directory must not hold back results from the others. Keep the
// reply channel private to this query: a late worker cannot replace a newer search.
fn combined(
    query: &str,
    limit: usize,
    budget: Duration,
    run: impl Fn(Platform, &str, usize) -> Vec<Song> + Send + Sync + 'static,
) -> [Vec<Song>; 5] {
    let deadline = Instant::now() + budget;
    let (send, rx) = std::sync::mpsc::channel();
    let run = Arc::new(run);
    let mut lists = std::array::from_fn(|_| Vec::new());
    for (i, p) in DIRECTORIES.into_iter().enumerate() {
        let send = send.clone();
        let query = query.to_owned();
        let run = run.clone();
        let _ = thread::Builder::new()
            .name(format!("catalog-{}", p.cache_prefix()))
            .spawn(move || {
                let rows = run(p, &query, limit);
                let _ = send.send((i, rows));
            });
    }
    drop(send);
    while let Ok((i, mut songs)) =
        rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
    {
        songs.retain(|song| song.platform == DIRECTORIES[i] && !song.id.is_empty());
        songs.truncate(limit);
        lists[i] = songs;
    }
    lists
}

fn interleave(lists: [Vec<Song>; 5]) -> Vec<Song> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut iters = lists.map(Vec::into_iter);
    loop {
        let mut finished = true;
        for iter in &mut iters {
            if let Some(song) = iter.next() {
                finished = false;
                if seen.insert(song.unique_key()) {
                    out.push(song);
                }
            }
        }
        if finished {
            break;
        }
    }
    out
}

pub fn search_all(query: &str, filter: SearchFilter, limit_per_platform: usize) -> Vec<Song> {
    let q = query.trim();
    let limit = limit_per_platform.min(50);
    if q.is_empty() || limit == 0 {
        return Vec::new();
    }
    let single = match filter {
        SearchFilter::Open => return crate::resolver::sources::search_open(q, limit),
        SearchFilter::All => None,
        SearchFilter::Kuwo => Some(Platform::Kuwo),
        SearchFilter::QQ => Some(Platform::QQ),
        SearchFilter::Netease => Some(Platform::Netease),
        SearchFilter::Kugou => Some(Platform::Kugou),
        SearchFilter::Migu => Some(Platform::Migu),
    };
    if let Some(platform) = single {
        let mut rows = search_one(platform, q, limit);
        rows.truncate(limit);
        return rows;
    }
    let lists = combined(q, limit, Duration::from_secs(5), search_one);
    if let Ok(mut recent) = RECENT.lock() {
        recent.retain_batch(&lists.each_ref().map(Vec::as_slice), Instant::now());
    }
    interleave(lists)
}

pub fn search_kuwo(query: &str, limit: usize) -> Vec<Song> {
    let client = &*SEARCH;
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
                kugou: None,
                cover_url,
            })
        })
        .collect()
}

pub fn search_qq(query: &str, limit: usize) -> Vec<Song> {
    let client = &*SEARCH;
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
                kugou: None,
                cover_url,
            })
        })
        .collect()
}

pub fn search_netease(query: &str, limit: usize) -> Vec<Song> {
    let client = &*SEARCH;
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
                kugou: None,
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

#[cfg(test)]
mod tests {
    use super::*;

    fn song(p: Platform, id: &str) -> Song {
        Song {
            platform: p,
            id: id.into(),
            title: "样本".into(),
            artist: "甲".into(),
            album: "录音".into(),
            duration_secs: 60,
            kugou: None,
            cover_url: Some("https://example.invalid/cover".into()),
        }
    }

    fn score(a: &Song, b: &Song) -> Option<u64> {
        let d = a.duration_secs.abs_diff(b.duration_secs);
        (a.title == b.title && a.artist == b.artist && a.album == b.album && d <= 3).then(|| 3 - d)
    }

    #[test]
    fn five_directories_keep_distinct_ids_and_a_stable_result_order() {
        let results = combined("example", 2, Duration::from_secs(2), |p, q, n| {
            assert_eq!((q, n), ("example", 2));
            vec![song(p, "same"), song(p, "same"), song(p, "discard")]
        });
        let ordered = interleave(results);
        assert_eq!(
            ordered.iter().map(|s| s.platform).collect::<Vec<_>>(),
            DIRECTORIES
        );
        assert_eq!(
            ordered
                .iter()
                .map(Song::cache_stem)
                .collect::<HashSet<_>>()
                .len(),
            5
        );
        for p in [Platform::Kugou, Platform::Migu] {
            let s = song(p, "new");
            let mut recent = Recent::default();
            recent.retain_batch(
                &[
                    std::slice::from_ref(&s),
                    &[song(Platform::Netease, "other")],
                ],
                Instant::now(),
            );
            assert_eq!(
                lookup(
                    &Mutex::new(recent),
                    &s,
                    Platform::Netease,
                    score,
                    || panic!("unnecessary request")
                )
                .unwrap()
                .id,
                "other"
            );
        }
    }
    #[test]
    fn one_missing_directory_does_not_break_the_other_four() {
        let results = combined("test", 2, Duration::from_secs(2), |p, _, _| {
            if p == Platform::Migu {
                vec![]
            } else {
                vec![song(p, "one"), song(p, "two")]
            }
        });
        assert_eq!(interleave(results).len(), 8);
        assert!(search_all("  ", SearchFilter::All, 2).is_empty());
        assert!(search_all("test", SearchFilter::Migu, 0).is_empty());
    }
    #[test]
    fn directory_cache_is_bounded_positive_and_never_crosses_queries_or_platforms() {
        for p in [Platform::QQ, Platform::Kugou, Platform::Migu] {
            let mut cache = DirectoryCache::default();
            let now = Instant::now();
            let mut s = song(p, "one");
            s.cover_url = Some("https://example.invalid/pic?token=private".into());
            cache.remember(p, "q", 10, &[s.clone(), song(p, "two")], now);
            cache.remember(p, "q", 10, &[], now);
            let hit = cache.hit(p, "q", 1, now).unwrap();
            assert_eq!(hit.len(), 1);
            assert!(hit[0].cover_url.is_none());
            assert!(cache.hit(p, "q", 11, now).is_none());
            assert!(cache.hit(p, "q2", 1, now).is_none());
            assert!(cache.hit(Platform::Kuwo, "q", 1, now).is_none());
            assert!(cache.hit(p, "q", 1, now + RECENT_TTL).is_none());
            for i in 0..MAX_BATCHES + 2 {
                cache.remember(p, &i.to_string(), 1, std::slice::from_ref(&s), now)
            }
            assert_eq!(cache.0.len(), MAX_BATCHES);
        }
    }
    #[test]
    fn exact_title_and_artist_beat_a_live_or_cover_hit_without_relabelling_them() {
        let mut exact = song(Platform::Kugou, "a");
        exact.title = "样本".into();
        exact.artist = "演唱者".into();
        let mut live = exact.clone();
        live.title.push_str(" (Live)");
        let mut other = exact.clone();
        other.artist = "其他".into();
        let mut rows = [live.clone(), other.clone(), exact.clone()];
        exact_first(&mut rows, "演唱者 样本");
        assert_eq!(rows, [exact, live, other]);
    }
    #[test]
    #[ignore = "metadata only, requires access to all five public catalogues"]
    fn live_five_catalogues_metadata() {
        let songs = search_all("钢琴", SearchFilter::All, 10);
        let hits = DIRECTORIES.map(|p| {
            songs
                .iter()
                .filter(|s| s.platform == p && !s.title.is_empty() && s.official_url().is_some())
                .count()
        });
        println!("metadata with usable identity by directory {hits:?}");
        assert!(hits.iter().all(|n| *n > 0));
    }
    #[test]
    fn same_batch_rescores_matches_without_repeating_search() {
        let s = song(Platform::QQ, "a");
        let mut live = song(Platform::Kuwo, "live");
        live.title.push_str(" (Live)");
        let mut near = song(Platform::Kuwo, "near");
        near.duration_secs += 2;
        let other = song(Platform::Netease, "other");
        let mut recent = Recent::default();
        recent.retain_batch(
            &[
                std::slice::from_ref(&s),
                &[live, song(Platform::Kuwo, "exact"), near],
                &[other],
            ],
            Instant::now(),
        );
        let cache = Mutex::new(recent);
        let s = Song {
            cover_url: None,
            ..s
        };
        let hit = lookup(&cache, &s, Platform::Kuwo, score, || {
            panic!("unexpected lookup")
        })
        .unwrap();
        assert_eq!(hit.id, "exact");
        assert!(hit.cover_url.is_none());
        let hit = lookup(&cache, &s, Platform::Netease, score, || {
            panic!("unexpected lookup")
        })
        .unwrap();
        assert_eq!(hit.id, "other");
        assert!(lookup(&cache, &s, Platform::Kuwo, |_, _| None, Vec::new).is_none());
    }

    #[test]
    fn different_result_sets_and_expired_metadata_do_not_mix() {
        let now = Instant::now();
        let target = song(Platform::QQ, "a");
        let mut recent = Recent::default();
        recent.retain_batch(
            &[
                &[target.clone(), song(Platform::Netease, "n")],
                &[song(Platform::Kuwo, "k")],
            ],
            now,
        );
        recent.retain_batch(
            &[
                &[song(Platform::QQ, "other")],
                &[song(Platform::Kuwo, "unrelated")],
            ],
            now,
        );
        for changed in [
            Song {
                id: "x".into(),
                ..target.clone()
            },
            Song {
                album: "other".into(),
                ..target.clone()
            },
            Song {
                artist: "乙".into(),
                ..target.clone()
            },
            Song {
                title: "live".into(),
                ..target.clone()
            },
            Song {
                duration_secs: 61,
                ..target.clone()
            },
        ] {
            assert!(recent.batch(&changed, Platform::Kuwo, now).is_none());
        }
        let hit = recent.batch(&target, Platform::Kuwo, now).unwrap();
        assert!(hit.iter().any(|r| r.id == "k"));
        assert!(hit.iter().all(|r| r.id != "unrelated"));
        assert!(recent
            .batch(&target, Platform::Kuwo, now + RECENT_TTL)
            .is_none());
    }

    #[test]
    fn only_positive_metadata_is_retained() {
        let cache = Mutex::new(Recent::default());
        let target = song(Platform::QQ, "a");
        let mut wrong = song(Platform::Kuwo, "different");
        wrong.duration_secs += 60;
        assert!(lookup(&cache, &target, Platform::Kuwo, score, || vec![wrong]).is_none());
        assert!(lookup(&cache, &target, Platform::Kuwo, score, Vec::new).is_none());
        assert!(cache.lock().unwrap().0.is_empty());
        let hit = lookup(&cache, &target, Platform::Kuwo, score, || {
            vec![song(Platform::Kuwo, "right")]
        })
        .unwrap();
        assert_eq!(hit.id, "right");
        let hit = lookup(&cache, &target, Platform::Kuwo, score, || {
            panic!("repeated query")
        })
        .unwrap();
        assert_eq!(hit.id, "right");
        assert!(hit.cover_url.is_none());
        let local = song(Platform::Local, "never-send");
        assert!(lookup(&cache, &local, Platform::Kuwo, score, || panic!(
            "local lookup"
        ))
        .is_none());
        assert!(lookup(&cache, &target, Platform::Local, score, || panic!(
            "local destination"
        ))
        .is_none());
    }

    #[test]
    fn metadata_limits_exclude_links_and_local_songs() {
        let mut recent = Recent::default();
        let now = Instant::now();
        let songs = vec![song(Platform::Kuwo, "k"); MAX_ROWS + 10];
        let invalid = [
            song(Platform::Local, "file"),
            song(Platform::QQ, "https://example.invalid/media"),
            song(Platform::Kuwo, &"x".repeat(MAX_METADATA)),
        ];
        recent.retain_batch(&[&invalid], now);
        assert!(recent.0.is_empty());
        for n in 0..=MAX_BATCHES {
            recent.retain_batch(
                &[&invalid, &songs, &[song(Platform::QQ, &n.to_string())]],
                now,
            );
        }
        assert_eq!(recent.0.len(), MAX_BATCHES);
        assert!(recent
            .0
            .iter()
            .all(|(_, rows)| rows.len() == MAX_ROWS + 1
                && rows.iter().all(|s| s.cover_url.is_none())));
        assert!(recent
            .batch(&song(Platform::QQ, "0"), Platform::Kuwo, now)
            .is_none());
    }
}
