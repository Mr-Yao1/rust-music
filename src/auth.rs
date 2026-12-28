use crate::model::{AccountState, RemotePlaylistSummary};
use crate::search::http_client;
use qrcode::{Color as QrColor, QrCode};
use serde_json::Value;

const QR_COOKIE: &str = "os=pc; appver=3.0.18.203152; channel=netease; __remember_me=true";
const QR_ORIGIN: &str = "https://music.163.com";

#[derive(Clone, Debug)]
pub enum QrStatus {
    Expired,
    WaitingScan,
    WaitingConfirm,
    RiskBlocked,
    Authorized { cookie: String },
    Error(String),
}

pub fn normalize_cookie(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.contains("MUSIC_U=") {
        let mut parts = Vec::new();
        for seg in trimmed.split(';') {
            let s = seg.trim();
            if s.starts_with("MUSIC_U=") || s.starts_with("__csrf=") {
                parts.push(s.to_string());
            }
        }
        if !parts.is_empty() {
            return Some(parts.join("; "));
        }
    }
    // User pasted just the MUSIC_U token value
    if trimmed.len() >= 16 && !trimmed.contains(' ') {
        return Some(format!("MUSIC_U={trimmed}"));
    }
    None
}

pub fn create_qr_unikey() -> Result<String, String> {
    let client = http_client(10);
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    // Use type=3 (modern web QR flow, lower 8821 risk-control rate than legacy type=1)
    let url = format!("https://music.163.com/api/login/qrcode/unikey?type=3&t={ts}");
    let resp = client
        .get(&url)
        .header("Referer", "https://music.163.com/")
        .header("Origin", QR_ORIGIN)
        .header("Cookie", QR_COOKIE)
        .send()
        .map_err(|e| format!("网络请求失败: {e}"))?;
    let json: Value = resp.json().map_err(|e| format!("解析响应失败: {e}"))?;
    json.get("unikey")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| "未能获取二维码密钥".to_string())
}

pub fn qr_login_url(unikey: &str) -> String {
    format!("https://music.163.com/login?codekey={unikey}")
}

/// Render a crisp square RGBA bitmap for an arbitrary QR payload.
pub fn render_qr_rgba(data: &str, scale: usize, quiet: usize) -> Option<(usize, Vec<u8>)> {
    let code = QrCode::new(data.as_bytes()).ok()?;
    let width = code.width();
    let total = (width + quiet * 2) * scale;
    let mut rgba = vec![255u8; total * total * 4];
    for y in 0..width {
        for x in 0..width {
            if code[(x, y)] == QrColor::Dark {
                for dy in 0..scale {
                    for dx in 0..scale {
                        let px = (x + quiet) * scale + dx;
                        let py = (y + quiet) * scale + dy;
                        let idx = (py * total + px) * 4;
                        rgba[idx] = 20;
                        rgba[idx + 1] = 24;
                        rgba[idx + 2] = 32;
                        rgba[idx + 3] = 255;
                    }
                }
            }
        }
    }
    Some((total, rgba))
}

pub fn check_qr_status(unikey: &str) -> QrStatus {
    let client = http_client(8);
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let url = format!(
        "https://music.163.com/api/login/qrcode/client/login?key={}&type=3&t={ts}",
        urlencoding::encode(unikey)
    );
    let Ok(resp) = client
        .get(&url)
        .header("Referer", "https://music.163.com/")
        .header("Origin", QR_ORIGIN)
        .header("Cookie", QR_COOKIE)
        .send()
    else {
        return QrStatus::Error("检查扫码状态失败".to_string());
    };

    let mut cookie_parts = Vec::new();
    for val in resp.headers().get_all(reqwest::header::SET_COOKIE).iter() {
        if let Ok(s) = val.to_str() {
            if let Some(pair) = s.split(';').next() {
                let p = pair.trim();
                if p.starts_with("MUSIC_U=") || p.starts_with("__csrf=") {
                    cookie_parts.push(p.to_string());
                }
            }
        }
    }

    let Ok(json) = resp.json::<Value>() else {
        return QrStatus::Error("解析扫码结果失败".to_string());
    };
    let code = json.get("code").and_then(|v| v.as_i64()).unwrap_or(0);
    match code {
        800 => QrStatus::Expired,
        801 => QrStatus::WaitingScan,
        802 => QrStatus::WaitingConfirm,
        8821 => QrStatus::RiskBlocked,
        803 => {
            if let Some(c_str) = json.get("cookie").and_then(|v| v.as_str()) {
                for seg in c_str.split(';') {
                    let s = seg.trim();
                    if s.starts_with("MUSIC_U=") || s.starts_with("__csrf=") {
                        if !cookie_parts.iter().any(|p| p == s) {
                            cookie_parts.push(s.to_string());
                        }
                    }
                }
            }
            if cookie_parts.is_empty() {
                QrStatus::Error("登录成功但未收到凭证，请尝试 Cookie 登录".to_string())
            } else {
                QrStatus::Authorized {
                    cookie: cookie_parts.join("; "),
                }
            }
        }
        _ => {
            let msg = json.get("message").and_then(|v| v.as_str()).unwrap_or("");
            if msg.is_empty() {
                QrStatus::Error(format!("登录状态异常 ({code})"))
            } else {
                QrStatus::Error(format!("{msg} ({code})"))
            }
        }
    }
}

pub fn fetch_account(cookie: &str) -> Result<AccountState, String> {
    let client = http_client(10);
    let resp = client
        .get("https://music.163.com/api/nuser/account/get")
        .header("Referer", "https://music.163.com/")
        .header("Cookie", cookie)
        .send()
        .map_err(|e| format!("获取账号信息失败: {e}"))?;
    let json: Value = resp.json().map_err(|e| format!("解析账号响应失败: {e}"))?;
    let uid = json
        .pointer("/profile/userId")
        .or_else(|| json.pointer("/account/id"))
        .and_then(|v| v.as_u64())
        .ok_or_else(|| "凭证已失效，请重新登录或检查 MUSIC_U".to_string())?;
    let nickname = json
        .pointer("/profile/nickname")
        .and_then(|v| v.as_str())
        .unwrap_or("User")
        .to_string();
    Ok(AccountState {
        uid,
        nickname,
        cookie: cookie.to_string(),
    })
}

pub fn fetch_user_playlists(uid: u64, cookie: &str) -> Result<Vec<RemotePlaylistSummary>, String> {
    let client = http_client(10);
    let url = format!("https://music.163.com/api/user/playlist?uid={uid}&limit=50&offset=0");
    let resp = client
        .get(&url)
        .header("Referer", "https://music.163.com/")
        .header("Cookie", cookie)
        .send()
        .map_err(|e| format!("获取歌单列表失败: {e}"))?;
    let json: Value = resp.json().map_err(|e| format!("解析歌单列表失败: {e}"))?;
    let Some(arr) = json.get("playlist").and_then(|v| v.as_array()) else {
        return Err("未能读取账号歌单列表".to_string());
    };
    let out = arr
        .iter()
        .filter_map(|item| {
            let id = item.get("id").and_then(|v| v.as_u64())?.to_string();
            let name = item
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("Playlist")
                .to_string();
            let track_count = item.get("trackCount").and_then(|v| v.as_u64()).unwrap_or(0);
            let subscribed = item
                .get("subscribed")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            Some(RemotePlaylistSummary {
                id,
                name,
                track_count,
                subscribed,
            })
        })
        .collect();
    Ok(out)
}
