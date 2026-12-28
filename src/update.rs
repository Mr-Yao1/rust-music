//! Automatic and manual checks use GitHub's public latest-release redirect. No API key or account is needed.
use reqwest::{blocking::Client, header::LOCATION, redirect::Policy, StatusCode};
use std::time::Duration;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const REPO: &str = env!("CARGO_PKG_REPOSITORY");

#[derive(Debug, PartialEq)]
pub enum Status {
    Idle,
    Checking,
    Current,
    Available(String),
    NoRelease,
    Unconfigured,
    Failed,
    Downloading(u8),
    InstallError(crate::installer::Failure),
    Updated,
}

pub fn releases() -> String {
    format!("{REPO}/releases")
}

// This project publishes stable releases as vMAJOR.MINOR.PATCH.
fn version(tag: &str) -> Option<[u64; 3]> {
    let mut fields = tag.strip_prefix('v').unwrap_or(tag).split('.');
    let mut parts = [0; 3];
    for n in &mut parts {
        let field = fields.next()?;
        if (field.len() > 1 && field.starts_with('0')) || !field.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        *n = field.parse().ok()?;
    }
    fields.next().is_none().then_some(parts)
}

pub fn newer(tag: &str, current: &str) -> bool {
    matches!((version(tag),version(current)),(Some(a),Some(b)) if a>b)
}
fn classify(repo: &str, location: &str, installed: &str) -> Status {
    let Some(path) = repo.strip_prefix("https://github.com/") else {
        return Status::Failed;
    };
    let Some(relative) = location
        .strip_prefix("https://github.com/")
        .or_else(|| location.strip_prefix('/'))
    else {
        return Status::Failed;
    };
    if relative.trim_end_matches('/') == format!("{path}/releases") {
        return Status::NoRelease;
    }
    let Some(tag) = relative.strip_prefix(&format!("{path}/releases/tag/")) else {
        return Status::Failed;
    };
    match (version(tag), version(installed)) {
        (Some(latest), Some(current)) if latest > current => Status::Available(tag.to_owned()),
        (Some(_), Some(_)) => Status::Current,
        _ => Status::Failed,
    }
}

pub fn check() -> Status {
    if REPO.is_empty() {
        return Status::Unconfigured;
    }
    check_repo(REPO, VERSION)
}
fn check_repo(repo: &str, installed: &str) -> Status {
    let Ok(client) = Client::builder()
        .user_agent(concat!("Rust-Music/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(12))
        .redirect(Policy::none())
        .build()
    else {
        return Status::Failed;
    };
    let Ok(resp) = client.get(format!("{repo}/releases/latest")).send() else {
        return Status::Failed;
    };
    if resp.status() == StatusCode::NOT_FOUND {
        return Status::NoRelease;
    }
    if !resp.status().is_redirection() {
        return Status::Failed;
    }
    resp.headers()
        .get(LOCATION)
        .and_then(|h| h.to_str().ok())
        .map(|url| classify(repo, url, installed))
        .unwrap_or(Status::Failed)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires access to github.com"]
    fn live_release_redirect() {
        assert!(matches!(
            check_repo("https://github.com/cli/cli", "0.0.0"),
            Status::Available(_)
        ));
    }
    const BASE: &str = "https://github.com/example/music";
    #[test]
    fn project_release_url() {
        assert_eq!(releases(), "https://github.com/Mr-Yao1/rust-music/releases");
        assert!(version(VERSION).is_some());
    }
    #[test]
    fn compare_numeric_versions() {
        assert_eq!(
            classify(BASE, "/example/music/releases/tag/v0.10.0", "0.9.8"),
            Status::Available("v0.10.0".into())
        );
        for tag in ["0.4.0", "v0.3.0"] {
            assert_eq!(
                classify(BASE, &format!("{BASE}/releases/tag/{tag}"), "0.4.0"),
                Status::Current
            );
        }
    }
    #[test]
    fn reject_invalid_redirects() {
        for tag in ["v1.2", "v1.2.3-beta", "v1.2.3?x=1", "v1.0.1.0", "v01.2.3"] {
            assert_eq!(
                classify(BASE, &format!("{BASE}/releases/tag/{tag}"), "0.4.0"),
                Status::Failed
            );
        }
        assert_eq!(
            classify(
                BASE,
                "https://other.example/example/music/releases/tag/v9.0.0",
                "0.4.0"
            ),
            Status::Failed
        );
        assert_eq!(
            classify(BASE, "/example/music/releases", "0.4.0"),
            Status::NoRelease
        );
    }
}
