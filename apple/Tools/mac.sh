#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
export PATH="$HOME/.cargo/bin:/opt/homebrew/bin:/usr/local/bin:$PATH"
if ! command -v rustup >/dev/null; then echo "请先从 rustup.rs 安装 Rust 和 rustup"; exit 1; fi
xcodebuild -version
xcodebuild -project RustMusic.xcodeproj -scheme RustMusic -configuration Release \
  -destination 'platform=macOS' -derivedDataPath "$PWD/.build/mac" \
  CODE_SIGN_STYLE=Manual CODE_SIGN_IDENTITY=- ONLY_ACTIVE_ARCH=YES build
open -R "$PWD/.build/mac/Build/Products/Release/RustMusic.app"
