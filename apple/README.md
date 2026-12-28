# Rust Music · iPhone 和 Mac · v0.5.6（50600）

这是本地 Xcode 源码工程，包含 Rust 核心和 SwiftUI 界面。工程目标为 iOS 16 及以上、macOS 13 及以上。Xcode 自身可能需要更新版 macOS。此包在 Windows 上做过 Rust 测试和工程静态检查，尚未在 Apple 设备上编译或签名。

本版修复了解析凭据互相覆盖的问题，增加了故障等待上限和切歌时的任务管理。升级时请保留原来的签名团队和 Bundle Identifier。

## 在 Mac 上准备

1. 解压整个工程到 Mac 的可写目录，保留 App、core、Tools 和 RustMusic.xcodeproj 的相对位置。
2. 安装完整版 Xcode，打开一次，按提示安装组件并接受许可。在 Xcode 设置的 Locations 中选好 Command Line Tools。
3. 通过 [Rust 官方安装页面](https://www.rust-lang.org/tools/install) 安装 rustup 和稳定版 Rust。在终端确认 `rustup --version` 和 `cargo --version` 可用。首次构建需要联网下载依赖和对应 Apple 目标。无需 Android SDK、CocoaPods 或 GitHub 账号。
4. 打开 RustMusic.xcodeproj，选择 RustMusic 方案。工程通过 Tools/rust.sh 生成对应架构的静态库，再与 SwiftUI 链接。编译目录可以带空格。

## 在 iPhone 上安装

1. 在 Xcode 的 Settings → Accounts 中登录自己的 Apple 账户。个人设备测试可以用免费账户。请只在 Xcode 内登录，不需要把密码或证书交给别人。
2. 连接并解锁 iPhone，按设备提示信任这台 Mac。等 Xcode 完成设备配对。首次使用可以先选一个 iPhone 模拟器运行，检查界面。
3. 在项目导航器中选择蓝色的 RustMusic 工程，选择 TARGETS 下的 RustMusic，打开 Signing & Capabilities。为 iOS 选择自己的 Team 或 Personal Team，保持 Automatically manage signing 开启。把 Bundle Identifier 改成自己的唯一值，例如 `com.yourname.rustmusic.test2026`。后续覆盖安装请沿用相同 Team 和标识符。
4. 按 Xcode 提示在手机的“设置 → 隐私与安全性 → 开发者模式”中启用开发者模式，重启后确认。若还没看到开关，先确认手机已与 Xcode 配对。
5. 在 Xcode 顶部把运行目标选成自己的 iPhone，按 ⌘R。首次构建会编译 Rust 依赖，请等待 Xcode 安装完成。若手机提示需要信任开发者，请核对开发者身份后按系统提示操作。
6. 免费个人签名需定期重新安装。遇到过期提示，用同一个工程、账户和标识符再按 ⌘R。请勿先卸载，避免丢失本地歌单。没有 Mac 和签名环境时，不能直接把这个源码压缩包安装到 iPhone。

[Apple 账户与真机测试](https://developer.apple.com/help/account/basics/about-your-developer-account/) · [开启开发者模式](https://developer.apple.com/documentation/xcode/enabling-developer-mode-on-a-device) · [运行到指定设备](https://developer.apple.com/documentation/xcode/running-your-app-on-simulated-or-physical-devices)

## 在 Mac 上安装

在 Xcode 选择 My Mac，按 ⌘R 即可测试。要生成本机可用的 Release 应用，在终端进入解压后的工程根目录运行以下命令。

```bash
bash Tools/mac.sh
```

脚本使用本机签名，构建成功后在 Finder 中选中 RustMusic.app。将它拖到“应用程序”即可。该构建未做 Developer ID 签名及公证，只面向本地测试。

## 检查更新

- **macOS 与 iOS 更新提醒**　默认在启动及回到前台时按每天一次的频率检查更新。发现新版时显示应用内提醒，可在「设置 → 关于 Rust Music」开启「系统更新通知」并授权。同一构建只自动提醒一次。系统通知由应用本地发出，完全退出或被系统挂起时不会实时推送。

检查失败会在运行期间约一小时后重试。拒绝通知权限不影响应用内提示或手动检查。

在“设置 → 关于 Rust Music”中点击“检查更新”。macOS 还可从应用菜单选择“检查更新…”。检查操作会读取 GitHub 上的 updates.json，按 Apple 工程的 CFBundleVersion 比较版本。发现较新工程后可以下载 ZIP，在 Mac 上重新构建。iOS 仍需用原来的 Apple 账户和 Bundle Identifier 签名安装。

## 备用音源

在「设置 → 备用音源」输入 Navidrome 的 HTTPS 地址和 OpenSubsonic API Key，或 Jellyfin 的 HTTPS 地址和用户访问令牌。测试通过后保存在本机钥匙串。在线播放失败时优先查找已导入音乐和缓存，再依次检查已连接的 Navidrome 和 Jellyfin。旧版导入的文件如果没有歌手标签，需重新导入带有完整标签的文件才能参与自动匹配。

## 使用与验收

- 通过“音乐库 → 导入”选择本人有权使用的音频。导入会复制到应用音乐库。“从本地列表移除”只移除条目。
- 搜索框统一检索。在线结果取决于第三方服务，未验证所有在线来源。整单收藏和收藏单曲分别保存。
- 点击底部播放条可调进度、歌词、收藏和循环模式。iPhone 请测试锁屏、控制中心、耳机切歌与来电中断恢复。
- “设置 → 歌曲下载”中选择 MP3 或原生 FLAC，MP3 提供四档码率。仅下载有权保存的音频。改变输出码率无法恢复源文件丢失的细节。
- Mac 默认保存到“下载/Rust Music”。iPhone 默认保存到“文件 → 在我的 iPhone 上 → Rust Music → Downloads”。用户可改选文件夹。如果授权失效，重新选择目录。下载时保持应用在前台。
- 首次验收建议先用本地音频测试播放、导出、重启后歌单及目录，再测试在线搜索和锁屏。设备支持的音频解码格式可能不同。

## 工程验证范围

Windows 主机上的 Rust 测试已检查 JSON/C 接口、持久化、播放模式、翻译同步和 MP3 编解码。Swift 文件与工程元数据只做了语法解析。Apple SDK 类型检查、链接、真机音频、文件授权、自动签名及安装仍需在 Mac 上验证。应用代码使用 GPL-3.0-only，授权文本随附在 App 目录。
