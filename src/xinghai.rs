//! Native Xinghai protocol. Handle only ordinary, unencrypted media. No script
//! execution, third-party credentials or client-side decryption.
use super::{
    check_code, read_json, Client, Gateway, GatewayPass, Issue, Platform, Quality, Resolution,
    ResolvedAudio, Song,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use reqwest::Url;
use serde_json::{json, Value};
use std::{
    sync::Mutex,
    time::{Instant, SystemTime, UNIX_EPOCH},
};

pub(super) const API: &str = "https://yy.zddyr.top/lx/api/";
pub(super) const SESSION_URL: &str = "https://yy.zddyr.top/ip.php";
pub(super) const GD: &str = "https://music-api.gdstudio.xyz/api.php";
pub(super) static GD_STATE: std::sync::LazyLock<Mutex<Gateway>> =
    std::sync::LazyLock::new(|| Mutex::new(Gateway::default()));
pub(super) const CLIENT: &str = concat!("RustMusic/", env!("CARGO_PKG_VERSION"));

pub(super) fn platform_client() -> String {
    format!("{} ({})", CLIENT, std::env::consts::OS)
}

// The public v3 client describes its own installation and current session.
// Never copy another client's session, pass it to a CDN or put it in diagnostics.
pub(super) fn session(client: &Client, base: &str, id: &str) -> Result<String, Issue> {
    use ring::rand::{SecureRandom, SystemRandom};
    let address = Url::parse(base)
        .and_then(|u| u.join("/ip.php"))
        .map_err(|_| Issue::Invalid)?;
    let reply = read_json(client.get(address).header("X-Client", platform_client()))?;
    check_code(&reply)?;
    let ip = reply["ip"]
        .as_str()
        .and_then(|s| s.parse::<std::net::IpAddr>().ok())
        .ok_or(Issue::Invalid)?;
    let mut nonce = [0; 12];
    SystemRandom::new()
        .fill(&mut nonce)
        .map_err(|_| Issue::Storage)?;
    let noise = nonce.iter().map(|b| format!("{b:02x}")).collect::<String>();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Issue::Storage)?
        .as_secs();
    Ok(STANDARD.encode(
        json!({"device_id":id,"ip":ip.to_string(),"timestamp":now,"random":noise}).to_string(),
    ))
}

fn hash(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()) && !s.bytes().all(|b| b == b'0')
}
fn decimal(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 24
        && s.bytes().all(|b| b.is_ascii_digit())
        && !s.bytes().all(|b| b == b'0')
}
pub(super) fn params(song: &Song, quality: Quality) -> Result<Vec<(&'static str, String)>, Issue> {
    let (code, id) = song.catalog_id().ok_or(Issue::Missing)?;
    let source = match code {
        "kw" => "kw",
        "tx" => "qq",
        "kg" => "kg",
        "mg" => "migu",
        "wy" => "netease",
        _ => return Err(Issue::Missing),
    };
    if id.bytes().all(|c| c == b'0') {
        return Err(Issue::Missing);
    }
    let mut fields = vec![
        ("source", source.into()),
        ("quality", quality.as_str().into()),
    ];
    if song.platform == Platform::Kugou {
        let ids = song.kugou.as_deref();
        let mid = ids
            .map(|k| k.song.as_str())
            .filter(|v| decimal(v))
            .unwrap_or(id);
        let album = ids
            .map(|k| k.album.as_str())
            .filter(|v| decimal(v))
            .unwrap_or("");
        fields.extend([
            ("songmid", mid.into()),
            ("albumId", album.into()),
            ("mainHash", id.to_ascii_uppercase()),
        ]);
        let file = match quality {
            Quality::Q128k => Some(id),
            Quality::Q320k => ids.and_then(|k| k.hq.as_deref()),
            Quality::Flac => ids.and_then(|k| k.sq.as_deref()),
        };
        if let Some(value) = file.filter(|h| hash(h)) {
            fields.push(("hash", value.to_ascii_uppercase()));
        }
    } else {
        fields.push(("songmid", id.into()));
        if song.platform != Platform::Netease {
            for (name, value) in [
                ("name", &song.title),
                ("singer", &song.artist),
                ("albumName", &song.album),
            ] {
                if value.len() > 768 || value.contains("://") || value.chars().any(char::is_control)
                {
                    return Err(Issue::Missing);
                }
                fields.push((name, value.clone()));
            }
            let t = song.duration_secs;
            fields.push((
                "interval",
                if t == 0 {
                    String::new()
                } else {
                    format!("{:02}:{:02}", t / 60, t % 60)
                },
            ));
        }
    }
    Ok(fields)
}

fn yes(v: &Value) -> bool {
    matches!(v, Value::Bool(true)) || v == 1 || v == "1" || v == "true"
}
fn no(v: &Value) -> bool {
    matches!(v, Value::Bool(false)) || v == 0 || v == "0" || v == "false"
}

pub(super) fn public_media(u: &Url) -> bool {
    if !matches!(u.scheme(), "http" | "https")
        || !u.username().is_empty()
        || u.password().is_some()
        || u.port().is_some()
        || u.fragment().is_some()
        || u.as_str().len() > 8192
    {
        return false;
    }
    let Some(host) = u.domain() else { return false };
    let host = host.trim_end_matches('.');
    host.contains('.')
        && ![".local", ".localhost", ".lan", ".internal", ".home.arpa"]
            .iter()
            .any(|suffix| host.ends_with(suffix))
}

pub(super) fn parse(reply: &Value, gd: bool) -> Resolution {
    check_code(reply)?;
    if reply["code"] != 200 && reply["code"] != "200" && (!gd || reply.get("code").is_some()) {
        return Err(if reply.get("code").is_some() {
            Issue::Missing
        } else {
            Issue::Invalid
        });
    }
    let mut downloadable = !gd;
    for row in [reply, &reply["data"]] {
        if ["canPlay", "playable", "can_play"]
            .iter()
            .any(|k| no(&row[*k]))
            || ["drm", "encrypted", "needPay", "needLogin", "isVipOnly"]
                .iter()
                .any(|k| yes(&row[*k]))
            || row["ekey"].as_str().is_some_and(|s| !s.is_empty())
        {
            return Err(Issue::Restricted);
        }
        if ["trial", "preview", "isTrial", "isPreview"]
            .iter()
            .any(|k| yes(&row[*k]))
        {
            return Err(Issue::Missing);
        }
        if [
            "download",
            "downloadable",
            "canDownload",
            "can_download",
            "allowDownload",
        ]
        .iter()
        .any(|k| no(&row[*k]))
            || ["playOnly", "streamOnly"].iter().any(|k| yes(&row[*k]))
        {
            downloadable = false;
        }
    }
    let raw = reply["url"]
        .as_str()
        .or_else(|| reply["data"]["url"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or(Issue::Missing)?;
    let url = Url::parse(raw).map_err(|_| Issue::Invalid)?;
    if !public_media(&url) {
        return Err(Issue::Invalid);
    }
    let path = url.path().to_ascii_lowercase();
    let format = reply["format"]
        .as_str()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if ["mflac", "mgg", "ncm", "qmc", "kgm", "kwm"]
        .iter()
        .any(|e| path.ends_with(&format!(".{e}")) || format == *e)
        || url
            .query_pairs()
            .any(|(k, _)| k.eq_ignore_ascii_case("ekey"))
    {
        return Err(Issue::Restricted);
    }
    let via = if gd {
        "GD音乐台(music.gdstudio.xyz)"
    } else {
        "星海 · 聚合"
    };
    let format = match format.as_str() {
        "flac" | "mp3" | "m4a" | "wav" | "ogg" => format,
        _ => String::new(),
    };
    Ok(ResolvedAudio {
        url: url.into(),
        via: via.into(),
        format,
        downloadable,
    })
}

pub(super) fn gd_request(client: &Client, endpoint: &str, song: &Song, q: Quality) -> Resolution {
    let ("wy", id) = song.catalog_id().ok_or(Issue::Missing)? else {
        return Err(Issue::Missing);
    };
    let br = match q {
        Quality::Q128k => "128",
        Quality::Q320k => "320",
        Quality::Flac => "740",
    };
    let json = read_json(client.get(endpoint).query(&[
        ("types", "url"),
        ("source", "netease"),
        ("id", id),
        ("br", br),
    ]))?;
    parse(&json, true)
}
pub(super) fn gd(client: &Client, song: &Song, q: Quality, pass: &mut GatewayPass) -> Resolution {
    pass.sent = false;
    let now = Instant::now();
    if !(pass.active)() {
        return Err(Issue::Missing);
    }
    if let Some(issue) = GD_STATE.lock().unwrap().blocked(now) {
        return Err(issue);
    }
    let r = gd_request(client, GD, song, q);
    let err = r.as_ref().err().copied();
    if (pass.active)() && !pass.speculative || err == Some(Issue::Http(429)) {
        pass.sent = GD_STATE.lock().unwrap().observe(now, err, Instant::now());
    }
    r
}
