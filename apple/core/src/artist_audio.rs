//! Public artist APIs. Search results never grant access on their own.
//! Playback and saving use separate, explicit permissions and URLs.
use super::{
    allowed_format, json, same, seconds, Client, Duration, Instant, Recording, Song, Url, Value,
};
use std::sync::Mutex;

const AUDIUS: &str = "https://api.audius.co/v1/tracks/search";
const HEAR: &str = "https://api-v2.hearthis.at/search/";
static NEXT: Mutex<[Option<Instant>; 2]> = Mutex::new([None; 2]);

fn reserve(index: usize, now: Instant, delay: Duration) -> bool {
    let mut next = NEXT.lock().unwrap();
    if next[index].is_some_and(|t| t > now) {
        return false;
    }
    next[index] = Some(now + delay);
    true
}

fn safe(url: &Url) -> bool {
    url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
        && url.as_str().len() <= 8192
}
fn audius_node(url: &Url) -> bool {
    let Some(host) = url.domain() else {
        return false;
    };
    let sub = host.split('.').next().unwrap_or("");
    let known = host == "creatornode.audius.co"
        || host == "v.monophonic.digital"
        || (host.ends_with(".theblueprint.xyz") && sub.starts_with("audius-creator-"))
        || (host.ends_with(".figment.io") && sub.starts_with("audius-"))
        || (host.ends_with(".open-audio-validator.com") && sub.starts_with("val"))
        || (host.ends_with(".mainnet.audiusindex.org") && sub.starts_with("cn"))
        || (host.ends_with(".staked.cloud") && sub.starts_with("audius-"));
    known && url.path().starts_with("/tracks/cidstream/")
}
fn hear_node(url: &Url) -> bool {
    url.domain().is_some_and(|h| {
        matches!(h, "hearthis.at" | "hearthis.app")
            || h.ends_with(".hearthis.at")
            || h.ends_with(".hearthis.app")
    })
}
pub(super) fn media(url: &Url) -> bool {
    safe(url) && (audius_node(url) || hear_node(url))
}
// The hearthis API hands out hearthis.app links which move to hearthis.at.
// No cross-provider redirects, user credentials or resolver headers.
pub(super) fn redirect(from: &Url, to: &Url) -> bool {
    safe(from) && safe(to) && hear_node(from) && hear_node(to)
}

fn audius(s: &Song, v: &Value, download: bool, flac: bool) -> Option<Url> {
    if v["is_delete"] != false
        || v["is_unlisted"] != false
        || v["is_available"] != true
        || v["is_streamable"] != true
        || v["is_stream_gated"] != false
        || v["access"]["stream"] != true
        || !v["stream_conditions"].is_null()
        || v["remix_of"]["tracks"]
            .as_array()
            .is_some_and(|t| !t.is_empty())
        || v["cover_original_artist"]
            .as_str()
            .is_some_and(|s| !s.trim().is_empty())
        || !same(
            s,
            v["title"].as_str()?,
            v["user"]["name"].as_str()?,
            "",
            seconds(&v["duration"])?,
        )
    {
        return None;
    }
    let (links, cid) = if download {
        if v["is_downloadable"] != true
            || v["is_original_available"] != true
            || v["is_download_gated"] != false
            || v["access"]["download"] != true
            || !v["download_conditions"].is_null()
            || !allowed_format(v["orig_filename"].as_str()?, flac)
        {
            return None;
        }
        (&v["download"], v["orig_file_cid"].as_str()?)
    } else {
        (&v["stream"], v["track_cid"].as_str()?)
    };
    if !(32..=128).contains(&cid.len()) || !cid.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return None;
    }
    let path = format!("/tracks/cidstream/{cid}");
    std::iter::once(&links["url"])
        .chain(links["mirrors"].as_array().into_iter().flatten())
        .filter_map(|v| Url::parse(v.as_str()?).ok())
        .find(|url| safe(url) && audius_node(url) && url.path() == path)
}
fn zero(v: &Value) -> bool {
    v == 0 || v == "0" || v == false
}
fn hear(s: &Song, v: &Value, download: bool, flac: bool) -> Option<Url> {
    if !zero(&v["private"])
        || !zero(&v["fan_exclusive_play"])
        || !zero(&v["selling"])
        || !same(
            s,
            v["title"].as_str()?,
            v["user"]["username"].as_str()?,
            "",
            seconds(&v["duration"])?,
        )
    {
        return None;
    }
    let (field, action) = if download {
        if !(v["downloadable"] == 1 || v["downloadable"] == "1" || v["downloadable"] == true)
            || !zero(&v["fan_exclusive_download"])
            || !allowed_format(v["download_filename"].as_str()?, flac)
        {
            return None;
        }
        ("download_url", "download")
    } else {
        ("stream_url", "listen")
    };
    let url = Url::parse(v[field].as_str()?).ok()?;
    let artist = v["user"]["permalink"].as_str()?;
    let song = v["permalink"].as_str()?;
    if [artist, song]
        .iter()
        .any(|p| p.is_empty() || p.contains(['/', '\\', '?', '#']))
    {
        return None;
    }
    (safe(&url)
        && matches!(url.domain(), Some("hearthis.app" | "hearthis.at"))
        && url.path() == format!("/{artist}/{song}/{action}/"))
    .then_some(url)
}

fn select(
    index: usize,
    s: &Song,
    data: &Value,
    download: bool,
    flac: bool,
) -> Result<Option<Recording>, ()> {
    let rows = if index == 0 { &data["data"] } else { data };
    let rows = rows.as_array().ok_or(())?;
    Ok(rows.iter().take(20).find_map(|v| {
        let url = if index == 0 {
            audius(s, v, download, flac)
        } else {
            hear(s, v, download, flac)
        }?;
        Some(Recording { url, origin: None })
    }))
}
pub(super) fn lookup(
    c: &Client,
    index: usize,
    s: &Song,
    end: Instant,
    download: bool,
    flac: bool,
) -> Result<Option<Recording>, ()> {
    if [s.title.as_str(), s.artist.as_str()]
        .iter()
        .any(|t| t.len() > 256 || t.contains("://") || t.chars().any(char::is_control))
    {
        return Ok(None);
    }
    // Keep the query short. The result must also match the complete artist list
    // and duration locally. Do not send file paths, IDs, albums or device IDs.
    let q = s.title.trim();
    if !reserve(
        index,
        Instant::now(),
        if index == 0 {
            Duration::from_millis(500)
        } else {
            Duration::from_secs(30)
        },
    ) {
        return Ok(None);
    }
    let req = if index == 0 {
        c.get(AUDIUS)
            .query(&[("query", q), ("limit", "20"), ("app_name", "RustMusic")])
    } else {
        c.get(HEAR).query(&[("t", q), ("count", "20")])
    };
    let result = json(req, end)
        .ok_or(())
        .and_then(|data| select(index, s, &data, download, flac));
    if result.is_err() {
        NEXT.lock().unwrap()[index] = Some(Instant::now() + Duration::from_secs(60));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::super::super::{tests::song, Platform};
    use super::*;
    use serde_json::json;
    #[test]
    fn artist_permissions_are_specific_to_the_operation_and_recording() {
        let mut s = song();
        let cid = "a".repeat(48);
        let mut r = json!({"is_available":true, "is_streamable":true, "is_delete":false, "is_unlisted":false,
        "is_stream_gated":false,"is_download_gated":false, "is_downloadable":true,"is_original_available":true,
        "access":{"stream":true,"download":true},"user":{"name":"乙／甲"},"title":s.title,"duration":180,
        "track_cid":cid,"orig_file_cid":cid,"orig_filename":"recording.mp3","remix_of":{"tracks":[]},
        "stream":{"url":format!("https://creatornode.audius.co/tracks/cidstream/{cid}")},
        "download":{"url":format!("https://val001.open-audio-validator.com/tracks/cidstream/{cid}")}});
        for platform in [Platform::QQ, Platform::Kugou, Platform::Migu] {
            s.platform = platform;
            assert!(audius(&s, &r, false, false).is_some());
            assert!(audius(&s, &r, true, false).is_some());
            assert!(audius(&s, &r, true, true).is_none());
        }
        for (field, value) in [
            ("is_stream_gated", json!(true)),
            ("is_delete", json!(true)),
            ("duration", json!(30)),
            ("title", json!("样本 (Live)")),
            ("user", json!({"name":"甲"})),
            ("track_cid", json!("b".repeat(48))),
        ] {
            let mut v = r.clone();
            v[field] = value;
            assert!(audius(&s, &v, false, false).is_none());
        }
        r["access"]["download"] = false.into();
        assert!(audius(&s, &r, false, false).is_some());
        assert!(audius(&s, &r, true, false).is_none());
        r["access"]["download"] = true.into();
        r["download_conditions"] = json!({"purchase":{}});
        assert!(audius(&s, &r, true, false).is_none());
        assert!(!media(
            &Url::parse("https://creatornode.audius.co.invalid/tracks/cidstream/hidden").unwrap()
        ));
    }
    #[test]
    fn hearthis_excludes_previews_paid_or_members_only_tracks() {
        let s = song();
        let mut v = json!({"private":"0","fan_exclusive_play":0,"fan_exclusive_download":0,"selling":0,
        "user":{"username":s.artist,"permalink":"artist"},"permalink":"sample","duration":"180","title":s.title,
        "stream_url":"https://hearthis.app/artist/sample/listen/?s=1",
        "download_url":"https://hearthis.app/artist/sample/download/",
        "download_filename":"sample.mp3","downloadable":"1"});
        let original = hear(&s, &v, false, false).unwrap();
        assert!(redirect(
            &original,
            &Url::parse("https://hearthis.at/artist/sample/listen/").unwrap()
        ));
        assert!(!redirect(
            &original,
            &Url::parse("https://localhost/file").unwrap()
        ));
        assert!(hear(&s, &v, true, false).is_some());
        v["fan_exclusive_download"] = 1.into();
        assert!(hear(&s, &v, true, false).is_none());
        v["stream_url"] = "https://hearthis.app/artist/sample/preview/".into();
        assert!(hear(&s, &v, false, false).is_none());
        v["stream_url"] = original.as_str().into();
        v["selling"] = 1.into();
        assert!(hear(&s, &v, false, false).is_none());
        assert!(select(
            1,
            &s,
            &json!({"success":false,"message":"limit reached"}),
            false,
            false
        )
        .is_err());
    }
    #[test]
    #[ignore = "live public directory metadata only; no audio requests"]
    fn artist_api_metadata() {
        let c = super::super::client().unwrap();
        for (index, endpoint) in [AUDIUS, HEAR].iter().enumerate() {
            let req = if index == 0 {
                c.get(*endpoint).query(&[
                    ("query", "piano"),
                    ("limit", "20"),
                    ("app_name", "RustMusic"),
                ])
            } else {
                c.get(*endpoint).query(&[("t", "piano"), ("count", "20")])
            };
            let data = json(req, Instant::now() + Duration::from_secs(5)).unwrap();
            let rows = if index == 0 { &data["data"] } else { &data };
            let rows = rows.as_array().unwrap();
            let mut counts = [0; 2];
            for v in rows {
                let mut s = song();
                s.platform = Platform::QQ;
                s.title = v["title"].as_str().unwrap().into();
                s.artist = v["user"][if index == 0 { "name" } else { "username" }]
                    .as_str()
                    .unwrap()
                    .into();
                s.duration_secs = seconds(&v["duration"]).unwrap();
                for (op, count) in counts.iter_mut().enumerate() {
                    let m = if index == 0 {
                        audius(&s, v, op == 1, false)
                    } else {
                        hear(&s, v, op == 1, false)
                    };
                    if m.as_ref().is_some_and(media) {
                        *count += 1;
                    }
                }
            }
            println!(
                "artist api {index} total={} eligible metadata only {counts:?}",
                rows.len()
            );
            assert!(counts[0] > 0);
        }
    }
}
