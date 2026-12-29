//! Signed single-file updates. Neither extraction paths nor launch commands come from the network.
use crate::update::{newer, releases, VERSION};
use reqwest::{blocking::Client, redirect::Policy};
use ring::signature::{UnparsedPublicKey, ED25519};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
    time::Duration,
};

const KEY: &[u8; 32] = include_bytes!("../assets/update-key.bin");
const LIMIT: u64 = 64 * 1024 * 1024;
#[derive(Debug, PartialEq)]
pub enum Failure {
    Network,
    Signature,
    Storage,
    State,
    Restart,
}
pub struct Download(Vec<u8>);

fn verified(tag: &str, bytes: &[u8], sig: &[u8], key: &[u8]) -> bool {
    let mut message = format!("Rust Music windows-x64 {tag}\n").into_bytes();
    message.extend_from_slice(bytes);
    UnparsedPublicKey::new(&ED25519, key)
        .verify(&message, sig)
        .is_ok()
}
pub fn download(tag: &str, progress: impl Fn(u8)) -> Result<Download, Failure> {
    use Failure::*;
    if !newer(tag, VERSION) {
        return Err(Signature);
    }
    let client = Client::builder()
        .https_only(true)
        .user_agent(concat!("Rust-Music/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(12))
        .timeout(Duration::from_secs(180))
        .redirect(Policy::custom(|attempt| {
            let host = attempt.url().host_str().unwrap_or_default();
            if attempt.previous().len() < 5
                && attempt.url().scheme() == "https"
                && (host == "github.com" || host.ends_with(".githubusercontent.com"))
            {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .build()
        .map_err(|_| Network)?;
    let url = format!("{}/download/{tag}/rust-music.exe", releases());
    let fetch = |address: &str| {
        let resp = client.get(address).send().map_err(|_| Network)?;
        if resp.status() != reqwest::StatusCode::OK {
            return Err(Network);
        }
        Ok(resp)
    };
    let mut sig = Vec::new();
    fetch(&format!("{url}.sig"))?
        .take(65)
        .read_to_end(&mut sig)
        .map_err(|_| Network)?;
    if sig.len() != 64 {
        return Err(Signature);
    }
    let mut stream = fetch(&url)?;
    let len = stream.content_length().unwrap_or(0);
    if len > LIMIT {
        return Err(Signature);
    }
    let mut data = Vec::with_capacity(len as usize);
    let mut buffer = [0; 65536];
    let mut last = 0;
    loop {
        let n = stream.read(&mut buffer).map_err(|_| Network)?;
        if n == 0 {
            break;
        }
        data.extend_from_slice(&buffer[..n]);
        if data.len() as u64 > LIMIT {
            return Err(Signature);
        }
        if let Some(value) = (data.len() as u64 * 99).checked_div(len) {
            let pct = value.min(99) as u8;
            if pct != last {
                progress(pct);
                last = pct;
            }
        }
    }
    if !data.starts_with(b"MZ") || !verified(tag, &data, &sig, KEY) {
        return Err(Signature);
    }
    progress(100);
    Ok(Download(data))
}

// MoveFileW fails instead of overwriting an existing destination.
fn move_new(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    extern "system" {
        fn MoveFileW(old: *const u16, new: *const u16) -> i32;
    }
    let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
    if unsafe { MoveFileW(wide(from).as_ptr(), wide(to).as_ptr()) } == 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}
struct Installed {
    exe: PathBuf,
    backup: PathBuf,
}
static PENDING: OnceLock<Installed> = OnceLock::new();
fn replace(exe: PathBuf, bytes: &[u8]) -> std::io::Result<Installed> {
    let work = exe.with_extension(format!("update-{}", std::process::id()));
    fs::create_dir(&work)?;
    let stage = work.join("new.tmp");
    let backup = exe.with_extension(format!("v{VERSION}-{}.bak", std::process::id()));
    let result = (|| {
        let mut file = fs::File::create_new(&stage)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        if fs::read(&stage)? != bytes {
            return Err(std::io::Error::other("write verification failed"));
        }
        move_new(&exe, &backup)?;
        if let Err(err) = move_new(&stage, &exe) {
            move_new(&backup, &exe)?;
            return Err(err);
        }
        Ok(Installed { exe, backup })
    })();
    let _ = fs::remove_file(stage);
    let _ = fs::remove_dir(work);
    result
}
pub fn install(file: Download) -> Result<(), Failure> {
    let exe = std::env::current_exe().map_err(|_| Failure::Storage)?;
    if PENDING.get().is_some() {
        return Err(Failure::Storage);
    }
    let installed = replace(exe, &file.0).map_err(|_| Failure::Storage)?;
    PENDING.set(installed).map_err(|_| Failure::Storage)
}
impl Installed {
    fn rollback(&self) -> std::io::Result<()> {
        let failed = self
            .exe
            .with_extension(format!("failed-{}.tmp", std::process::id()));
        move_new(&self.exe, &failed)?;
        if let Err(err) = move_new(&self.backup, &self.exe) {
            let _ = move_new(&failed, &self.exe);
            return Err(err);
        }
        let _ = fs::remove_file(failed);
        Ok(())
    }
    fn start(&self) -> std::io::Result<()> {
        let mut child = Command::new(&self.exe).arg("--updated").spawn()?;
        // A clean exit is the user's choice. Never kill a slow startup.
        for _ in 0..100 {
            std::thread::sleep(Duration::from_millis(100));
            match child.try_wait() {
                Ok(Some(code)) if !code.success() => {
                    return Err(std::io::Error::other("startup failed"))
                }
                Ok(None) => continue,
                _ => break,
            }
        }
        Ok(())
    }
}
// Called only after eframe releases the window, tray and global hotkeys.
pub fn restart() {
    if let Some(app) = PENDING.get() {
        if app.start().is_err() && app.rollback().is_ok() {
            let _ = Command::new(&app.exe).arg("--update-failed").spawn();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn signatures_bind_version_and_payload() {
        use ring::{
            rand::SystemRandom,
            signature::{Ed25519KeyPair, KeyPair},
        };
        let doc = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
        let pair = Ed25519KeyPair::from_pkcs8(doc.as_ref()).unwrap();
        let sig = pair.sign(b"Rust Music windows-x64 v1.2.3\nMZtest");
        let ok = |tag, data: &[u8]| verified(tag, data, sig.as_ref(), pair.public_key().as_ref());
        assert!(ok("v1.2.3", b"MZtest"));
        assert!(!ok("v1.2.4", b"MZtest"));
        assert!(!ok("v1.2.3", b"MZtampered"));
    }
    #[test]
    fn swap_and_restore() {
        let dir = std::env::temp_dir().join(format!("Rust Music 更新 {}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let exe = dir.join("custom.exe");
        let state = dir.join("state.json");
        fs::write(&state, b"playlists and settings").unwrap();
        fs::write(&exe, b"old").unwrap();
        let installed = replace(exe.clone(), b"new").unwrap();
        assert_eq!(fs::read(&exe).unwrap(), b"new");
        assert!(replace(exe.clone(), b"other").is_err());
        assert!(installed.start().is_err());
        installed.rollback().unwrap();
        assert_eq!(fs::read(&exe).unwrap(), b"old");
        assert_eq!(fs::read(&state).unwrap(), b"playlists and settings");
        fs::remove_file(state).unwrap();
        fs::remove_file(exe).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
