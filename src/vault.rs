//! The address and key are sealed together so editing settings can't redirect credentials.
use crate::{resolver::libraries, storage};
use std::fs;

#[cfg(windows)]
fn seal(input: &[u8], encrypt: bool) -> Result<Vec<u8>, ()> {
    use windows::Win32::{
        Foundation::{LocalFree, HLOCAL},
        Security::Cryptography::{
            CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
        },
    };
    let data = CRYPT_INTEGER_BLOB {
        cbData: input.len().try_into().map_err(|_| ())?,
        pbData: input.as_ptr() as *mut u8,
    };
    let mut out = CRYPT_INTEGER_BLOB::default();
    unsafe {
        if encrypt {
            CryptProtectData(
                &data,
                None,
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        } else {
            CryptUnprotectData(
                &data,
                None,
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        }
        .map_err(|_| ())?;
        if out.pbData.is_null() {
            return Err(());
        }
        let bytes = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        let _ = LocalFree(HLOCAL(out.pbData.cast()));
        Ok(bytes)
    }
}
#[cfg(not(windows))]
fn seal(_: &[u8], _: bool) -> Result<Vec<u8>, ()> {
    Err(())
}
fn file(i: usize) -> std::path::PathBuf {
    storage::app_dir().join(format!("library-{i}.dpapi"))
}
pub fn restore(i: usize) -> String {
    if let Ok(data) = fs::read(file(i)) {
        if let Ok(plain) = seal(&data, false) {
            if let Ok((url, key)) = serde_json::from_slice::<(String, String)>(&plain) {
                let _ = libraries::connect(i, &url, &key, false);
            }
        }
    }
    libraries::address(i)
}
pub fn change(i: usize, url: &str, key: &str) -> Result<(), String> {
    let path = file(i);
    if url.is_empty() && key.is_empty() {
        if path.exists() {
            fs::remove_file(path).map_err(|_| "不能移除保存的连接")?;
        }
        libraries::connect(i, "", "", false)?;
        return Ok(());
    }
    if (i != 2 && key.trim().is_empty()) || url.trim().is_empty() {
        return Err("请输入服务器地址和访问密钥".into());
    }
    let message = "无法保护或保存密钥";
    let bytes =
        seal(&serde_json::to_vec(&(url, key)).map_err(|_| message)?, true).map_err(|_| message)?;
    let previous = fs::read(&path).ok();
    libraries::connect(i, url, key, true)?;
    let tmp = path.with_extension("tmp");
    if fs::write(&tmp, bytes)
        .and_then(|_| fs::rename(&tmp, &path))
        .is_err()
    {
        let _ = libraries::connect(i, "", "", false);
        if previous.is_some() {
            restore(i);
        }
        return Err(message.into());
    }
    Ok(())
}
#[test]
#[cfg(windows)]
fn dpapi_roundtrip() {
    let raw = b"dummy-credential";
    let protected = seal(raw, true).unwrap();
    assert_ne!(raw.as_slice(), protected);
    assert_eq!(seal(&protected, false).unwrap(), raw);
}

/// Keep the peer identity separate from user-editable settings. An unreadable
/// existing key is never silently rotated (all device pins would be lost).
pub fn unlock_peer() -> Result<(), String> {
    use ring::rand::SecureRandom;
    use zeroize::Zeroizing;
    const ERROR: &str = "无法解锁本机设备密钥，请检查 Windows 账户与目录权限";
    let file = storage::app_dir().join("peer-identity.dpapi");
    let mut key = Zeroizing::new([0u8; 32]);
    match fs::read(&file) {
        Ok(data) => {
            let raw = Zeroizing::new(seal(&data, false).map_err(|_| ERROR)?);
            if raw.len() != key.len() {
                return Err(ERROR.into());
            }
            key.copy_from_slice(&raw);
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            ring::rand::SystemRandom::new()
                .fill(&mut *key)
                .map_err(|_| ERROR)?;
            let sealed = seal(&*key, true).map_err(|_| ERROR)?;
            storage::ensure_dirs();
            let temp = file.with_extension("new");
            fs::write(&temp, &sealed)
                .and_then(|_| fs::rename(&temp, &file))
                .map_err(|_| ERROR)?;
        }
        _ => return Err(ERROR.into()),
    }
    crate::resolver::peer::unlock(*key)
}
