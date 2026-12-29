//! Public catalogue metadata only. Never follow a result's media or lyric links.
use crate::model::{Platform, Song};
use reqwest::{blocking::Client, Url};
use serde_json::Value;
use std::{collections::HashSet, io::Read, sync::LazyLock};

static CLIENT: LazyLock<Client> = LazyLock::new(|| super::http_with_connect_timeout(5, 3));

fn catalogue(endpoint: &str, fields: &[(&str, &str)]) -> Option<Value> {
    const MAX: u64 = 2 * 1024 * 1024;
    let request = CLIENT.get(endpoint).query(fields).build().ok()?;
    let url = request.url().clone();
    let response = CLIENT.execute(request).ok()?.error_for_status().ok()?;
    if response.url() != &url || response.content_length().is_some_and(|n| n > MAX) {
        return None;
    }
    let mut data = Vec::new();
    response.take(MAX + 1).read_to_end(&mut data).ok()?;
    if data.len() as u64 > MAX {
        return None;
    }
    serde_json::from_slice(&data).ok()
}

fn number(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| v.as_str()?.parse().ok())
}

fn text(v: &Value) -> Option<String> {
    let s = v.as_str()?.trim();
    if s.is_empty() || s.len() > 768 {
        return None;
    }
    let s = super::html_unescape(s)
        .replace("<em>", "")
        .replace("</em>", "");
    (!s.trim().is_empty() && !s.contains("://") && !s.chars().any(char::is_control)).then_some(s)
}

fn artists(v: &Value) -> Option<String> {
    let mut names = String::new();
    for artist in v.as_array()? {
        if !names.is_empty() {
            names.push_str(", ");
        }
        names.push_str(&text(&artist["name"])?);
        if names.len() > 768 {
            return None;
        }
    }
    (!names.is_empty()).then_some(names)
}

fn cover(value: &Value, host: &str) -> Option<String> {
    let raw = value.as_str()?;
    if raw.len() > 1024 {
        return None;
    }
    let mut url = Url::parse(&raw.replace("{size}", "400")).ok()?;
    if !matches!(url.scheme(), "https" | "http")
        || url.host_str() != Some(host)
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !matches!(
            url.path().rsplit_once('.')?.1.to_ascii_lowercase().as_str(),
            "jpg" | "jpeg" | "png" | "webp"
        )
    {
        return None;
    }
    url.set_scheme("https").ok()?;
    Some(url.into())
}

fn rows(value: &Value, limit: usize, parse: fn(&Value) -> Option<Song>) -> Vec<Song> {
    let mut seen = HashSet::new();
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(parse)
        .filter(|s| seen.insert(s.id.clone()))
        .take(limit)
        .collect()
}

fn kugou_song(r: &Value) -> Option<Song> {
    let hash = r["FileHash"].as_str()?;
    if hash.len() != 32
        || !hash.bytes().all(|b| b.is_ascii_hexdigit())
        || hash.bytes().all(|b| b == b'0')
    {
        return None;
    }
    let value = |name: &str| number(&r[name]).filter(|n| *n > 0).map(|n| n.to_string());
    let variant = |name: &str| {
        r[name]
            .as_str()
            .filter(|s| {
                s.len() == 32
                    && s.bytes().all(|c| c.is_ascii_hexdigit())
                    && !s.bytes().all(|c| c == b'0')
            })
            .map(str::to_ascii_uppercase)
    };
    let ids = crate::model::KugouIds {
        song: value("Audioid")
            .or_else(|| value("MixSongID"))
            .or_else(|| value("SongID"))
            .unwrap_or_default(),
        album: value("AlbumID").unwrap_or_default(),
        hq: variant("HQFileHash"),
        sq: variant("SQFileHash"),
    };
    Some(Song {
        platform: Platform::Kugou,
        id: hash.to_ascii_uppercase(),
        title: text(&r["SongName"])?,
        artist: artists(&r["Singers"]).or_else(|| text(&r["SingerName"]))?,
        album: text(&r["AlbumName"]).unwrap_or_default(),
        duration_secs: number(&r["Duration"]).filter(|n| (1..=86400).contains(n))?,
        kugou: Some(Box::new(ids)),
        cover_url: cover(&r["Image"], "imge.kugou.com"),
    })
}

pub(super) fn kugou(query: &str, limit: usize) -> Vec<Song> {
    let limit = limit.min(50);
    if query.trim().is_empty() || limit == 0 {
        return Vec::new();
    }
    let data = catalogue(
        "https://songsearch.kugou.com/song_search_v2",
        &[
            ("keyword", query.trim()),
            ("page", "1"),
            ("pagesize", &limit.to_string()),
        ],
    );
    match data {
        Some(r) if number(&r["status"]) == Some(1) => rows(&r["data"]["lists"], limit, kugou_song),
        _ => Vec::new(),
    }
}

// Search often omits duration. Estimate only if two independent constant-rate
// MP3 size fields agree to within two seconds. Never request either file.
fn migu_seconds(r: &Value) -> Option<u64> {
    if let Some(secs) = number(&r["duration"]).filter(|n| (1..=86400).contains(n)) {
        return Some(secs);
    }
    let mut estimates = [None; 3];
    for field in ["rateFormats", "newRateFormats"] {
        for f in r[field].as_array().into_iter().flatten() {
            if f["fileType"] != "mp3" {
                continue;
            }
            let (i, bytes_per_sec) = match f["formatType"].as_str() {
                Some("HQ") => (0, 40_000),
                Some("PQ") => (1, 16_000),
                Some("LQ") => (2, 8_000),
                _ => continue,
            };
            if let Some(size) =
                number(&f["size"]).filter(|n| (bytes_per_sec..=86400 * bytes_per_sec).contains(n))
            {
                estimates[i] = Some((size + bytes_per_sec / 2) / bytes_per_sec);
            }
        }
    }
    estimates.into_iter().flatten().find(|n| {
        estimates
            .iter()
            .flatten()
            .filter(|m| n.abs_diff(**m) <= 2)
            .count()
            >= 2
    })
}

fn migu_song(r: &Value) -> Option<Song> {
    let id = r["copyrightId"].as_str()?;
    if id.is_empty()
        || id.len() > 64
        || !id.bytes().all(|b| b.is_ascii_alphanumeric())
        || id.bytes().all(|b| b == b'0')
    {
        return None;
    }
    Some(Song {
        platform: Platform::Migu,
        id: id.into(),
        title: text(&r["name"])?,
        artist: artists(&r["singers"])?,
        album: text(&r["albums"][0]["name"]).unwrap_or_default(),
        duration_secs: migu_seconds(r)?,
        kugou: None,
        cover_url: r["imgItems"]
            .as_array()
            .into_iter()
            .flatten()
            .find_map(|v| cover(&v["img"], "d.musicapp.migu.cn")),
    })
}

fn migu_rows(data: &Value, limit: usize) -> Vec<Song> {
    let result = &data["songResultData"];
    // Some empty searches return unrelated recommendations under this flag.
    if data["code"] != "000000"
        || number(&result["isFromCache"]) == Some(1)
        || number(&result["totalCount"]) == Some(0)
    {
        return Vec::new();
    }
    rows(&result["result"], limit, migu_song)
}

pub(super) fn migu(query: &str, limit: usize) -> Vec<Song> {
    let limit = limit.min(50);
    if query.trim().is_empty() || limit == 0 {
        return Vec::new();
    }
    let size = limit.to_string();
    let fields = [
        ("text", query.trim()),
        ("pageNo", "1"),
        ("pageSize", size.as_str()),
        (
            "searchSwitch",
            r#"{"song":1,"album":0,"singer":0,"tagSong":0,"mvSong":0,"bestShow":0}"#,
        ),
    ];
    catalogue(
        "https://c.musicapp.migu.cn/v1.0/content/search_all.do",
        &fields,
    )
    .map(|r| migu_rows(&r, limit))
    .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn kugou_keeps_main_and_quality_hashes_distinct() {
        let mut row = json!({
            "FileHash":"abcdef0123456789abcdef0123456789",
            "HQFileHash":"abcdef0123456789abcdef0123456788",
            "SongName":"<em>Test</em> (Live)", "SingerName":"Artist", "AlbumName":"A &amp; B",
            "Duration":125, "Image":"http://imge.kugou.com/stdmusic/{size}/test.jpg"
        });
        let song = kugou_song(&row).unwrap();
        assert_eq!(song.id, "ABCDEF0123456789ABCDEF0123456789");
        assert_eq!(
            song.kugou.as_ref().unwrap().hq.as_deref(),
            Some("ABCDEF0123456789ABCDEF0123456788")
        );
        assert_eq!(
            (song.title.as_str(), song.album.as_str()),
            ("Test (Live)", "A & B")
        );
        assert_eq!(
            song.cover_url.as_deref(),
            Some("https://imge.kugou.com/stdmusic/400/test.jpg")
        );
        let list = json!([row, row]);
        assert_eq!(rows(&list, 3, kugou_song).len(), 1);
        for id in [
            "",
            "not-a-hash",
            "00000000000000000000000000000000",
            "zbcdef0123456789abcdef0123456789",
        ] {
            row["FileHash"] = json!(id);
            assert!(kugou_song(&row).is_none());
        }
    }

    #[test]
    fn migu_preserves_copyright_id_and_rejects_unrelated_results() {
        let mut data = json!({"code":"000000","songResultData":{"isFromCache":"0","result":[{
            "copyrightId":"0001AbC", "contentId":"123", "name":"Test",
            "singers":[{"name":"A"},{"name":"B"}], "albums":[{"name":"Edition"}],
            "duration":184, "imgItems":[{"img":"https://d.musicapp.migu.cn.invalid/a.jpg"}]
        }]}});
        let list = migu_rows(&data, 2);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, "0001AbC");
        assert_eq!(list[0].artist, "A, B");
        assert_eq!(list[0].duration_secs, 184);
        assert!(list[0].cover_url.is_none());
        data["songResultData"]["isFromCache"] = json!("1");
        assert!(migu_rows(&data, 2).is_empty());
        data["songResultData"]["isFromCache"] = json!(0);
        data["songResultData"]["result"][0]["copyrightId"] = json!("bad/id");
        assert!(migu_rows(&data, 2).is_empty());
    }

    #[test]
    fn estimated_duration_requires_two_different_matching_rates() {
        let mut row = json!({
            "rateFormats":[{"fileType":"mp3","formatType":"HQ","size":"7160000"}],
            "newRateFormats":[{"fileType":"mp3","formatType":"HQ","size":7160000}]
        });
        assert_eq!(migu_seconds(&row), None);
        row["newRateFormats"][0] = json!({"fileType":"mp3","formatType":"PQ","size":3152000});
        assert_eq!(migu_seconds(&row), None);
        row["newRateFormats"][0]["size"] = json!("2864010");
        assert_eq!(migu_seconds(&row), Some(179));
    }

    #[test]
    #[ignore = "live public search metadata only"]
    fn live_metadata() {
        for songs in [kugou("茉莉花", 6), migu("茉莉花", 6)] {
            assert!(songs.len() <= 6);
            assert!(songs.iter().any(|s| s.title.contains("茉莉花")
                && s.duration_secs > 30
                && !s.artist.is_empty()));
        }
    }
}
