#!/bin/bash
set -euo pipefail
export PATH="$HOME/.cargo/bin:/opt/homebrew/bin:/usr/local/bin:$PATH"
command -v rustup >/dev/null || { echo "error: Install Rust via rustup, then reopen the project"; exit 1; }
cd "$SRCROOT/core"
export CARGO_TARGET_DIR="$PROJECT_TEMP_DIR/rust-build"
# Apple clang and the Rust host build scripts must select the SDK for their own target.
unset SDKROOT CC CXX AR CFLAGS CXXFLAGS LDFLAGS
libs=()
for arch in $ARCHS; do
    case "$PLATFORM_NAME-$arch" in
        iphoneos-arm64) target=aarch64-apple-ios ;;
        iphonesimulator-arm64) target=aarch64-apple-ios-sim ;;
        iphonesimulator-x86_64) target=x86_64-apple-ios ;;
        macosx-arm64) target=aarch64-apple-darwin ;;
        macosx-x86_64) target=x86_64-apple-darwin ;;
        *) echo "error: Unsupported $PLATFORM_NAME $arch"; exit 1 ;;
    esac
    if ! rustup target list --installed | grep -Fxq "$target"; then rustup target add "$target"; fi
    cargo build --lib --release --target "$target" --locked
    libs+=("$CARGO_TARGET_DIR/$target/release/librustmusic.a")
done
mkdir -p "$DERIVED_FILE_DIR"
xcrun lipo -create "${libs[@]}" -output "$DERIVED_FILE_DIR/librustmusic.a"
