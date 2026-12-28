use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=assets/R.ico");
    println!("cargo:rerun-if-changed=assets/icon.rc");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let msvc = env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    let file = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join(if msvc {
        "icon.res"
    } else {
        "icon.o"
    });
    let status = if msvc {
        Command::new("rc.exe")
            .args(["/nologo", "/fo"])
            .arg(&file)
            .arg("assets/icon.rc")
            .status()
    } else {
        Command::new("windres")
            .args(["-i", "assets/icon.rc", "-O", "coff", "-o"])
            .arg(&file)
            .status()
    }
    .expect("Windows resource compiler required");
    assert!(status.success(), "Could not compile Rust Music icon");
    println!("cargo:rustc-link-arg={}", file.display());
}
