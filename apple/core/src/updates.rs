//! Android and Apple releases use their own build numbers, independent of Windows.
use reqwest::{blocking::Client, redirect::Policy};
use serde_json::{json, Value};
use std::{io::Read, time::Duration};

const REPO: &str = "Mr-Yao1/rust-music";
const NETWORK: &str = "连接 GitHub 失败，请检查网络后重试";
const INVALID: &str = "未能确认此平台的发布版本，请稍后重试";

fn valid_part(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 96
        && !s.contains("..")
        && !s.starts_with('.')
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}
fn resolve(data: &Value, platform: &str, local: u64) -> Result<Value, String> {
    let group = match platform {
        "apple" => "apple",
        "arm64-v8a" | "armeabi-v7a" | "x86_64" => "android",
        _ => return Err(INVALID.into()),
    };
    let entry = &data[group];
    let build = entry["build"].as_u64().filter(|b| *b > 0).ok_or(INVALID)?;
    let version = entry["version"]
        .as_str()
        .filter(|v| valid_part(v))
        .ok_or(INVALID)?;
    let tag = entry["tag"]
        .as_str()
        .filter(|v| valid_part(v) && v.starts_with('v'))
        .ok_or(INVALID)?;
    let file = entry["assets"][platform]
        .as_str()
        .filter(|f| valid_part(f))
        .ok_or(INVALID)?;
    if platform == "apple" {
        if file != "Rust-Music-Apple-Xcode.zip" {
            return Err(INVALID.into());
        }
    } else if !file.starts_with("Rust-Music-Android-")
        || !file.ends_with(&format!("-{platform}.apk"))
    {
        return Err(INVALID.into());
    }
    let url = format!("https://github.com/{REPO}/releases/download/{tag}/{file}");
    Ok(verdict(local, build, version, tag, &url))
}
fn verdict(local: u64, build: u64, version: &str, tag: &str, url: &str) -> Value {
    let newer = build > local;
    json!({"available":newer,"version":version,"build":build,"tag":tag,
       "url":if newer {url}else{""},
       "message":if newer {format!("发现新版本 {version}（{build}）")}else if local==build{"已是最新版本".to_string()}else{format!("当前已安装较新的构建，公开版为 {version}（{build}）")}})
}
pub fn check(platform: &str, local: u64) -> Result<Value, String> {
    if local == 0 {
        return Err("无法读取本机版本".into());
    }
    let client = Client::builder()
        .user_agent("Rust-Music-update")
        .redirect(Policy::none())
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|_| NETWORK)?;
    let raw = client
        .get(format!(
            "https://raw.githubusercontent.com/{REPO}/main/updates.json"
        ))
        .send()
        .map_err(|_| NETWORK)?;
    if !raw.status().is_success() {
        return Err(NETWORK.into());
    }
    let mut text = String::new();
    raw.take(16384)
        .read_to_string(&mut text)
        .map_err(|_| NETWORK)?;
    let data: Value = serde_json::from_str(&text).map_err(|_| INVALID)?;
    let result = resolve(&data, platform, local)?;
    if result["available"] == true {
        let response = client
            .head(result["url"].as_str().ok_or(INVALID)?)
            .send()
            .map_err(|_| NETWORK)?;
        if !(response.status().is_success() || response.status().is_redirection()) {
            return Err("此平台暂未提供对应下载，请稍后重试".into());
        }
    }
    Ok(result)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn independent_versions() {
        let mut data = json!({
            "apple":{"build":50104,"version":"0.5.1","tag":"v0.5.1-beta.4","assets":{"apple":"Rust-Music-Apple-Xcode.zip"}},
            "android":{"build":50110,"version":"0.5.1-beta.10","tag":"v0.5.1-beta.10","assets":{}}
        });
        for abi in ["arm64-v8a", "armeabi-v7a", "x86_64"] {
            let file = format!("Rust-Music-Android-beta10-{abi}.apk");
            data["android"]["assets"][abi] = json!(file);
            let new = resolve(&data, abi, 50109).unwrap();
            assert!(new["url"].as_str().unwrap().ends_with(&file));
            for local in [50110, 50111] {
                assert_eq!(resolve(&data, abi, local).unwrap()["url"], "");
            }
        }
        assert_eq!(resolve(&data, "apple", 50104).unwrap()["available"], false);
        assert!(resolve(&data, "../", 1).is_err());
        data["apple"]["tag"] = json!("v1/../../x");
        assert!(resolve(&data, "apple", 1).is_err());
        data["android"]["assets"]["x86_64"] = json!("Rust-Music-Android-beta10-arm64-v8a.apk");
        assert!(resolve(&data, "x86_64", 1).is_err());
    }
    #[test]
    #[ignore = "requires github.com"]
    fn public_release() {
        for platform in ["apple", "arm64-v8a", "armeabi-v7a", "x86_64"] {
            let result = check(platform, 1).unwrap();
            println!("{platform} {result}");
            assert_eq!(result["available"], true);
        }
    }
}
