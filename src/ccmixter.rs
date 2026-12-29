//! ccHost Query API. Resolve each upload against its official metadata only.
use super::*;
use crate::model::Platform;

const CATALOGUE: &str = "ccMixter";
const ENDPOINT: &str = "https://ccmixter.org/api/query";

fn query(
    c: &Client,
    field: &str,
    value: &str,
    end: Instant,
    limit: usize,
) -> Result<Vec<Value>, ()> {
    let limit = limit.to_string();
    match json(
        c.get(ENDPOINT).query(&[
            ("f", "json"),
            ("lic", "pd"),
            (field, value),
            ("limit", limit.as_str()),
        ]),
        end,
    ) {
        Some(Value::Array(rows)) => Ok(rows),
        _ => Err(()),
    }
}

fn duration(text: &str) -> Option<u64> {
    let (minutes, seconds) = text.split_once(':')?;
    if minutes.is_empty()
        || seconds.len() != 2
        || !minutes
            .bytes()
            .chain(seconds.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let s = seconds.parse::<u64>().ok()?;
    let total = minutes
        .parse::<u64>()
        .ok()?
        .checked_mul(60)?
        .checked_add(s)?;
    (s < 60 && total > 0).then_some(total)
}

fn segment(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

// Uploads can contain unrelated stems, samples and archives. Only the main mix
// and explicit alternate encodings of it represent the uploaded track.
fn file(f: &Value, id: u64, owner: &str, flac_only: bool) -> Option<(Url, u64)> {
    let info = &f["file_format_info"];
    let name = f["file_name"].as_str()?;
    let kind = &f["file_extra"]["type"];
    if f["file_upload"] != id
        || f["file_is_remote"] != 0
        || !(1..=MAX).contains(&f["file_rawsize"].as_u64()?)
        || !(kind == "multiple_formats" || kind.is_null() && f["file_order"] == 0)
        || info["media-type"] != "audio"
        || !segment(name)
        || !allowed_format(name, flac_only)
        || !name
            .rsplit_once('.')?
            .1
            .eq_ignore_ascii_case(info["default-ext"].as_str()?)
    {
        return None;
    }
    let raw = f["download_url"].as_str()?;
    if raw != format!("https://ccmixter.org/content/{owner}/{name}") {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    trusted(&url).then_some((url, duration(info["ps"].as_str()?)?))
}

fn item(row: &Value, target: Option<&Song>, flac_only: bool) -> Option<(Song, Recording)> {
    let id = row["upload_id"].as_u64()?;
    let owner = row["user_name"].as_str()?;
    let license = row["license_url"].as_str()?;
    if id == 0
        || !segment(owner)
        || row["file_page_url"] != format!("https://ccmixter.org/files/{owner}/{id}")
        || row["license_name"] != "CC0 (CC Zero)"
        || !free_license(license)
        || !license.contains("/publicdomain/zero/1.0")
        || row["upload_extra"]["nsfw"] == true
    {
        return None;
    }
    let title = row["upload_name"].as_str()?.trim();
    let artist = row["user_real_name"].as_str()?.trim();
    if [title, artist]
        .iter()
        .any(|s| s.is_empty() || s.len() > 512 || s.chars().any(char::is_control))
    {
        return None;
    }
    let key = format!("mix-{id}");
    if target.is_some_and(|s| s.platform == Platform::Open && (s.id != key || s.album != CATALOGUE))
    {
        return None;
    }
    let (url, duration_secs) = row["files"]
        .as_array()?
        .iter()
        .filter_map(|f| file(f, id, owner, flac_only))
        .find(|(_, secs)| target.is_none_or(|s| same(s, title, artist, "", *secs)))?;
    let song = Song {
        platform: Platform::Open,
        id: key,
        title: title.into(),
        artist: artist.into(),
        album: CATALOGUE.into(),
        duration_secs,
        kugou: None,
        cover_url: None,
    };
    Some((song, Recording { url, origin: None }))
}

pub(super) fn search(c: &Client, text: &str, end: Instant, limit: usize) -> Result<Vec<Song>, ()> {
    let text = text.trim();
    if text.is_empty() || limit == 0 {
        return Ok(Vec::new());
    }
    let limit = limit.min(20);
    let rows = query(c, "search", text, end, limit)?;
    Ok(rows
        .iter()
        .filter_map(|r| item(r, None, false).map(|(song, _)| song))
        .take(limit)
        .collect())
}

fn selector(s: &Song) -> Option<(&'static str, &str, usize)> {
    if s.duration_secs == 0 || s.title.trim().is_empty() || s.artist.trim().is_empty() {
        return None;
    }
    match s.platform {
        Platform::Local => None,
        Platform::Open => {
            let id = s.id.strip_prefix("mix-")?;
            (s.album == CATALOGUE
                && !id.starts_with('0')
                && id.bytes().all(|b| b.is_ascii_digit())
                && id.parse::<u64>().is_ok())
            .then_some(("ids", id, 1))
        }
        _ => Some(("search", s.title.trim(), 12)),
    }
}

pub(super) fn lookup(
    c: &Client,
    s: &Song,
    end: Instant,
    flac_only: bool,
) -> Result<Option<Recording>, ()> {
    let Some((field, value, limit)) = selector(s) else {
        return Ok(None);
    };
    let rows = query(c, field, value, end, limit)?;
    Ok(rows
        .iter()
        .find_map(|r| item(r, Some(s), flac_only).map(|(_, recording)| recording)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn example() -> Value {
        json!({
            "upload_id":42, "upload_name":"Test Wave", "user_name":"test", "user_real_name":"Example",
            "file_page_url":"https://ccmixter.org/files/test/42",
            "license_url":"http://creativecommons.org/publicdomain/zero/1.0/", "license_name":"CC0 (CC Zero)",
            "files":[{
                "file_upload":42,"file_name":"sample.mp3","file_order":0,"file_is_remote":0,"file_rawsize":4096,
                "file_format_info":{"media-type":"audio","default-ext":"mp3","ps":"8:04"},
                "download_url":"https://ccmixter.org/content/test/sample.mp3"
            }]
        })
    }
    #[test]
    fn open_id_and_ordinary_search_require_the_same_recording() {
        let row = example();
        let (mut song, rec) = item(&row, None, false).unwrap();
        assert_eq!(selector(&song), Some(("ids", "42", 1)));
        assert_eq!(song.duration_secs, 484);
        assert!(rec.origin.is_none());
        assert!(item(&row, Some(&song), false).is_some());
        song.id = "mix-43".into();
        assert!(item(&row, Some(&song), false).is_none());
        for id in ["other-42", "mix-42,43", "mix-042", "mix-0", "mix-"] {
            song.id = id.into();
            assert!(selector(&song).is_none());
        }
        song.platform = Platform::Local;
        assert!(selector(&song).is_none());
        song.platform = Platform::QQ;
        song.album = "Studio".into();
        assert_eq!(selector(&song), Some(("search", "Test Wave", 12)));
        assert!(item(&row, Some(&song), false).is_some());
        song.duration_secs -= 10;
        assert!(item(&row, Some(&song), false).is_none());
        song.duration_secs += 10;
        song.artist = "Different".into();
        assert!(item(&row, Some(&song), false).is_none());
    }
    #[test]
    fn rejects_unknown_rights_or_unbound_files() {
        for (path, value) in [
            ("/license_name", json!("CC BY")),
            (
                "/license_url",
                json!("https://creativecommons.org/publicdomain/mark/1.0/"),
            ),
            ("/files/0/file_upload", json!(43)),
            ("/files/0/file_rawsize", json!(0)),
            ("/files/0/file_is_remote", json!(1)),
            ("/files/0/file_format_info/ps", json!("8:61")),
            (
                "/files/0/download_url",
                json!("http://ccmixter.org/content/test/sample.mp3"),
            ),
            (
                "/files/0/download_url",
                json!("https://ccmixter.org/content/other/sample.mp3"),
            ),
            (
                "/files/0/download_url",
                json!("https://ccmixter.org.example/content/test/sample.mp3"),
            ),
        ] {
            let mut row = example();
            *row.pointer_mut(path).unwrap() = value;
            assert!(item(&row, None, false).is_none(), "{path}");
        }
    }
    #[test]
    fn flac_must_be_a_full_alternate_encoding() {
        let mut row = example();
        let (song, _) = item(&row, None, false).unwrap();
        assert!(item(&row, Some(&song), true).is_none());
        let mut second = row["files"][0].clone();
        second["file_order"] = json!(1);
        second["file_name"] = json!("sample.flac");
        second["file_format_info"]["default-ext"] = json!("flac");
        second["download_url"] = json!("https://ccmixter.org/content/test/sample.flac");
        second["file_extra"] = json!({"type":"samples"});
        row["files"].as_array_mut().unwrap().push(second);
        assert!(item(&row, Some(&song), true).is_none());
        row["files"][1]["file_extra"]["type"] = json!("multiple_formats");
        assert!(item(&row, Some(&song), true).is_some());
    }
    #[test]
    #[ignore = "metadata only, requires ccMixter Query API"]
    fn ccmixter_live_metadata() {
        let c = client().unwrap();
        let end = Instant::now() + Duration::from_secs(12);
        let songs = search(&c, "Sunrise", end, 5).unwrap();
        let song = songs.iter().find(|s| s.id == "mix-71509").unwrap();
        assert_eq!(song.duration_secs, 484);
        assert!(lookup(&c, song, end, true).unwrap().is_some());
    }
}
