//! Public-domain audio fallback. No account, scripts, application secrets or resolver headers.
use super::sources::{Problem, Work};
use super::{score, storage, Client, Duration, Instant, PathBuf, Song, MAX};
use reqwest::{blocking::RequestBuilder, redirect::Policy, Url};
use serde_json::Value;
use std::io::Read;

fn config() -> PathBuf {
    storage::cache_dir().with_file_name("public-audio.json")
}
pub fn settings() -> [bool; 3] {
    match std::fs::read(config()) {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or([false; 3]),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => [true; 3],
        Err(_) => [false; 3],
    }
}
fn trusted(url: &Url) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && (matches!(
            host,
            "archive.org"
                | "commons.wikimedia.org"
                | "upload.wikimedia.org"
                | "api.openverse.org"
                | "cdn.freesound.org"
                | "freesound.org"
        ) || host.ends_with(".archive.org"))
}
fn client() -> Option<Client> {
    Client::builder()
        .user_agent(concat!(
            "RustMusic/",
            env!("CARGO_PKG_VERSION"),
            " (https://github.com/Mr-Yao1/rust-music)"
        ))
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(5))
        .redirect(Policy::custom(|a| {
            if a.previous().len() < 4 && trusted(a.url()) {
                a.follow()
            } else {
                a.stop()
            }
        }))
        .build()
        .ok()
}
fn json(r: RequestBuilder, until: Instant) -> Option<Value> {
    let remaining = until.checked_duration_since(Instant::now())?;
    let res = r
        .timeout(remaining.min(Duration::from_secs(5)))
        .send()
        .ok()?;
    if !res.status().is_success() {
        return None;
    }
    const LIMIT: u64 = 2 * 1024 * 1024;
    let mut data = Vec::new();
    res.take(LIMIT + 1).read_to_end(&mut data).ok()?;
    if data.len() as u64 > LIMIT {
        return None;
    }
    serde_json::from_slice(&data).ok()
}
fn free_license(s: &str) -> bool {
    let Some(link) = s
        .strip_prefix("https://")
        .or_else(|| s.strip_prefix("http://"))
    else {
        return false;
    };
    let link = link.trim_end_matches('/');
    let link = match link.rsplit_once("/deed.") {
        Some((canonical, locale))
            if !locale.is_empty()
                && locale
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_')) =>
        {
            canonical
        }
        _ => link,
    };
    matches!(
        link,
        "creativecommons.org/publicdomain/zero/1.0" | "creativecommons.org/publicdomain/mark/1.0"
    )
}
fn seconds(v: &Value) -> Option<u64> {
    let n = v.as_f64().or_else(|| v.as_str()?.parse().ok())?;
    (n.is_finite() && n >= 1.0).then(|| n.round() as u64)
}
fn same(s: &Song, title: &str, artist: &str, album: &str, duration: u64) -> bool {
    if duration == 0 || s.duration_secs == 0 {
        return false;
    }
    let candidate = Song {
        title: title.into(),
        artist: artist.into(),
        album: album.into(),
        duration_secs: duration,
        cover_url: None,
        ..s.clone()
    };
    score(s, &candidate).is_some()
}
fn is_audio(path: &str) -> bool {
    matches!(
        path.rsplit('.')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase()
            .as_str(),
        "mp3" | "wav" | "flac" | "m4a" | "ogg" | "oga"
    )
}
fn archive_item(s: &Song, identifier: &str, v: &Value) -> Option<Url> {
    let m = &v["metadata"];
    if m["mediatype"] != "audio"
        || m["identifier"] != identifier
        || !free_license(m["licenseurl"].as_str()?)
        || m.get("access-restricted-item").is_some()
        || m.get("noindex").is_some()
    {
        return None;
    }
    let files: Vec<_> = v["files"]
        .as_array()?
        .iter()
        .filter(|f| f["source"] == "original" && f["name"].as_str().is_some_and(is_audio))
        .collect();
    for f in &files {
        if f.get("private").is_some()
            || f.get("licenseurl")
                .is_some_and(|l| !free_license(l.as_str().unwrap_or("")))
        {
            continue;
        }
        let Some(length) = seconds(&f["length"]) else {
            continue;
        };
        let title = f["title"].as_str().or_else(|| {
            if files.len() == 1 {
                m["title"].as_str()
            } else {
                None
            }
        });
        let creator = f["artist"].as_str().or_else(|| m["creator"].as_str());
        if !same(
            s,
            title.unwrap_or(""),
            creator.unwrap_or(""),
            f["album"].as_str().unwrap_or(""),
            length,
        ) {
            continue;
        }
        let name = f["name"].as_str()?;
        if name.contains(['/', '\\']) {
            continue;
        }
        let mut u = Url::parse("https://archive.org/download/").ok()?;
        u.path_segments_mut()
            .ok()?
            .pop_if_empty()
            .push(identifier)
            .push(name);
        return Some(u);
    }
    None
}
fn archive(c: &Client, s: &Song, end: Instant) -> Result<Option<Url>, ()> {
    let quote = |t: &str| t.replace(['\\', '"', '\r', '\n'], " ");
    let q = format!(
        "mediatype:audio AND licenseurl:(*publicdomain*) AND title:\"{}\" AND creator:\"{}\"",
        quote(&s.title),
        quote(&s.artist)
    );
    let data = json(
        c.get("https://archive.org/advancedsearch.php").query(&[
            ("q", q.as_str()),
            ("fl[]", "identifier"),
            ("rows", "3"),
            ("output", "json"),
        ]),
        end,
    )
    .ok_or(())?;
    let mut failed = false;
    for row in data
        .pointer("/response/docs")
        .and_then(Value::as_array)
        .ok_or(())?
        .iter()
        .take(3)
    {
        let Some(id) = row["identifier"].as_str() else {
            continue;
        };
        if id.is_empty()
            || id.starts_with('.')
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
        {
            continue;
        }
        if let Some(v) = json(c.get(format!("https://archive.org/metadata/{id}")), end) {
            if let Some(url) = archive_item(s, id, &v) {
                return Ok(Some(url));
            }
        } else {
            failed = true
        }
    }
    if failed {
        Err(())
    } else {
        Ok(None)
    }
}
fn plain(t: &str) -> String {
    let mut tag = false;
    t.chars()
        .filter(|c| match c {
            '<' => {
                tag = true;
                false
            }
            '>' => {
                tag = false;
                false
            }
            _ => !tag,
        })
        .collect::<String>()
        .replace("&amp;", "&")
        .replace("&quot;", "\"")
}
fn wiki_item(s: &Song, i: &Value) -> Option<Url> {
    let m = &i["extmetadata"];
    let license = m["LicenseShortName"]["value"].as_str()?;
    if i["mediatype"] != "AUDIO"
        || !(license == "CC0" && free_license(m["LicenseUrl"]["value"].as_str()?)
            || license == "Public domain" && m["Copyrighted"]["value"] == "False")
    {
        return None;
    }
    if !same(
        s,
        &plain(m["ObjectName"]["value"].as_str()?),
        &plain(m["Artist"]["value"].as_str()?),
        "",
        seconds(&i["duration"])?,
    ) {
        return None;
    }
    let u = Url::parse(i["url"].as_str()?).ok()?;
    (trusted(&u)
        && u.host_str() == Some("upload.wikimedia.org")
        && u.path().starts_with("/wikipedia/commons/")
        && is_audio(u.path()))
    .then_some(u)
}
fn commons(c: &Client, s: &Song, end: Instant) -> Result<Option<Url>, ()> {
    let q = format!("{} filetype:audio", s.title.replace([':', '"', '|'], " "));
    let list = json(
        c.get("https://commons.wikimedia.org/w/rest.php/v1/search/page")
            .query(&[("q", q.as_str()), ("limit", "10")]),
        end,
    )
    .ok_or(())?;
    let titles = list["pages"]
        .as_array()
        .ok_or(())?
        .iter()
        .take(10)
        .filter_map(|v| v["title"].as_str())
        .filter(|t| t.starts_with("File:") && is_audio(t) && !t.contains('|'))
        .collect::<Vec<_>>()
        .join("|");
    if titles.is_empty() {
        return Ok(None);
    }
    let info = json(
        c.get("https://commons.wikimedia.org/w/api.php").query(&[
            ("action", "query"),
            ("format", "json"),
            ("formatversion", "2"),
            ("titles", titles.as_str()),
            ("prop", "imageinfo"),
            ("iiprop", "url|extmetadata|mediatype|size"),
        ]),
        end,
    )
    .ok_or(())?;
    Ok(info
        .pointer("/query/pages")
        .and_then(Value::as_array)
        .ok_or(())?
        .iter()
        .find_map(|p| wiki_item(s, &p["imageinfo"][0])))
}
fn open_item(s: &Song, r: &Value) -> Option<Url> {
    if !matches!(r["license"].as_str()?, "cc0" | "pdm")
        || !free_license(r["license_url"].as_str()?)
        || r["category"] != "music"
        || r["mature"] == true
    {
        return None;
    }
    if !same(
        s,
        r["title"].as_str()?,
        r["creator"].as_str()?,
        "",
        r["duration"].as_u64()?.saturating_add(500) / 1000,
    ) {
        return None;
    }
    let u = Url::parse(r["url"].as_str()?).ok()?;
    (trusted(&u)
        && matches!(
            u.host_str()?,
            "upload.wikimedia.org" | "cdn.freesound.org" | "freesound.org"
        )
        && is_audio(u.path())
        && !u.path().contains("/previews/"))
    .then_some(u)
}
fn openverse(c: &Client, s: &Song, end: Instant) -> Result<Option<Url>, ()> {
    let query = format!("{} {}", s.title, s.artist);
    let info = json(
        c.get("https://api.openverse.org/v1/audio/").query(&[
            ("q", query.as_str()),
            ("category", "music"),
            ("license", "cc0,pdm"),
            ("page_size", "12"),
        ]),
        end,
    )
    .ok_or(())?;
    Ok(info["results"]
        .as_array()
        .ok_or(())?
        .iter()
        .find_map(|r| open_item(s, r)))
}
fn fetch(c: &Client, url: Url, s: &Song, until: Instant) -> Option<(Vec<u8>, &'static str)> {
    if !trusted(&url) {
        return None;
    }
    let r = c
        .get(url)
        .timeout(
            until
                .checked_duration_since(Instant::now())?
                .min(Duration::from_secs(15)),
        )
        .send()
        .ok()?;
    let size = r.content_length();
    if r.status().as_u16() != 200 || size.is_some_and(|n| n > MAX) {
        return None;
    }
    let mut bytes = Vec::new();
    r.take(MAX + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > MAX || size.is_some_and(|n| n != bytes.len() as u64) {
        return None;
    }
    super::inspect(bytes, s.duration_secs)
        .map_err(|e| super::sources::note("公开目录", &e))
        .ok()
}
pub(super) fn audio(i: usize, s: &Song, w: &Work) -> Result<(Vec<u8>, &'static str), Problem> {
    if s.duration_secs == 0 || s.artist.trim().is_empty() || s.title.trim().is_empty() {
        return Err(Problem::missing());
    }
    let c = client().ok_or_else(|| Problem::failed("网络初始化失败"))?;
    let search = [archive, commons, openverse][i];
    let url = search(&c, s, Instant::now() + Duration::from_secs(7))
        .map_err(|_| Problem::failed("目录请求失败"))?
        .ok_or_else(Problem::missing)?;
    let mut permit = w.acquire().ok_or_else(Problem::cancelled)?;
    let result = fetch(&c, url, s, Instant::now() + Duration::from_secs(16))
        .ok_or_else(|| Problem::failed("音频传输或校验失败"))?;
    *permit = true;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn track(title: &str, artist: &str, seconds: u64) -> Song {
        Song {
            title: title.into(),
            artist: artist.into(),
            duration_secs: seconds,
            album: String::new(),
            platform: super::super::Platform::QQ,
            id: "test".into(),
            cover_url: None,
        }
    }
    const CC0: &str = "https://creativecommons.org/publicdomain/zero/1.0/";
    #[test]
    fn localized_deeds() {
        assert!(free_license(&format!("{CC0}deed.en")));
        assert!(!free_license(&format!("{CC0}deed.en/bad")));
        assert!(!free_license(
            "https://example.com/publicdomain/zero/1.0/deed.en"
        ));
    }
    #[test]
    fn archive_needs_rights_and_version() {
        let song = track("Test", "Artist", 72);
        let mut item = json!({"metadata":{"identifier":"sample","mediatype":"audio","title":"Test","creator":"Artist","licenseurl":CC0},"files":[{"source":"original","length":"72.2","name":"Track 1.mp3"}]});
        assert_eq!(
            archive_item(&song, "sample", &item).unwrap().as_str(),
            "https://archive.org/download/sample/Track%201.mp3"
        );
        item["files"][0]["artist"] = json!("Other");
        assert!(archive_item(&song, "sample", &item).is_none());
        item["files"][0]["artist"] = json!("Artist");
        item["metadata"]["licenseurl"] = json!("https://creativecommons.org/licenses/by/4.0/");
        assert!(archive_item(&song, "sample", &item).is_none());
        item["metadata"]["licenseurl"] = json!(CC0);
        item["metadata"]["access-restricted-item"] = json!("true");
        assert!(archive_item(&song, "sample", &item).is_none());
    }
    #[test]
    fn wiki_and_openverse_require_exact_audio() {
        let song = track("Test", "Artist", 72);
        let mut info = json!({"mediatype":"AUDIO","duration":72.2,"url":"https://upload.wikimedia.org/wikipedia/commons/0/00/test.ogg","extmetadata":{"LicenseShortName":{"value":"CC0"},"LicenseUrl":{"value":CC0},"ObjectName":{"value":"Test"},"Artist":{"value":"<a>Artist</a>"}}});
        assert!(wiki_item(&song, &info).is_some());
        info["duration"] = json!(30);
        assert!(wiki_item(&song, &info).is_none());
        let mut row = json!({"category":"music","duration":72000,"title":"Test","creator":"Artist","license":"cc0","license_url":CC0,"url":"https://cdn.freesound.org/sounds/1.wav"});
        assert!(open_item(&song, &row).is_some());
        row["url"] = json!("https://cdn.freesound.org/previews/12.mp3");
        assert!(open_item(&song, &row).is_none());
        row["url"] = json!("https://upload.wikimedia.org.attacker.invalid/1.mp3");
        assert!(open_item(&song, &row).is_none());
        assert!(!trusted(&Url::parse("http://archive.org/x.mp3").unwrap()));
    }
    #[test]
    #[ignore = "metadata only, requires Internet Archive"]
    fn archive_live_metadata() {
        let song = track("Cyberpunk Moonlight Sonata", "Joth", 117);
        assert!(archive(
            &client().unwrap(),
            &song,
            Instant::now() + Duration::from_secs(10)
        )
        .unwrap()
        .is_some())
    }
    #[test]
    #[ignore = "metadata only, requires Commons"]
    fn commons_live_metadata() {
        let song = track("Gymnopédie no.3", "Teknopazzo", 156);
        assert!(commons(
            &client().unwrap(),
            &song,
            Instant::now() + Duration::from_secs(10)
        )
        .unwrap()
        .is_some())
    }
}
