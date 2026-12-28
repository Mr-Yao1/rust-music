<p align="center">
  <img src="assets/R-256.png" width="88" alt="Rust Music">
</p>

# Rust Music

Windows 桌面音乐播放器，用 Rust、egui 和 rodio 构建。可以在桌面上直接切歌、看双语歌词，也可以用十段均衡器调整声音。

## 开始使用

在仓库的 [Releases](https://github.com/Mr-Yao1/rust-music/releases/latest) 页面下载以 `-setup.exe` 结尾的 Windows x64 安装包。安装时可以选择盘符和当前用户可写的目录，并勾选「创建桌面快捷方式」。也可以下载 ZIP 便携版，解压后运行 `rust-music.exe`。默认关闭窗口后仍会在托盘运行，完全退出请使用托盘菜单。

- **播放与歌单**　搜索歌曲、歌手或专辑，收藏歌曲，按网易云歌单链接或 ID 导入。在「我的歌单」中点击「收藏歌单」保存独立副本，随后可在「我的收藏」切换收藏单曲和收藏歌单。删除原歌单不会移除副本。第三方接口可用性、账号权限和地区可能影响结果。
- **桌面歌词**　点击底部的「桌」打开悬浮窗。鼠标移到歌词上可切歌、暂停、调字号和换色。没有平台译文时会显示下一句。
- **均衡器**　可用七组预设，或拖动 31 Hz 到 16 kHz 的十个频段。双击控制点归零。出现失真时请降低前置增益。
- **缓存**　可按整数 GB 限制容量，默认不限。超出限制时优先清理旧文件，保留当前曲目。
- **设置 → 常规**　管理桌面歌词、全局快捷键、托盘和 Windows 登录启动项。点击「检查更新」查询 GitHub 稳定版。出现「一键更新」后点击即可下载、验证签名并重启，当前播放会中断。
- **设置 → 外观**　切换主题、背景、强调色、字体和动画。实时模糊效果依赖 Windows 桌面合成环境。

## 安装和更新

- 从 v0.4.0 升级时请先从托盘退出，运行一次新版安装包。可在「安装选项」选择旧版的 `data` 文件夹，导入 `state.json`。使用项目源码构建的旧版本通常把它保存在项目根目录下的 `data` 中。
- 安装目录已有 `data/state.json` 时原数据优先，不会覆盖。跨目录导入不会搬移缓存。卸载时保留用户数据。
- 从 v0.5.0 起，程序内更新只替换当前 EXE，不要求管理员权限。新版本必须由同一发布密钥签名。文件校验失败时不替换，启动失败或启动后 10 秒内异常退出时尝试恢复旧版，原程序备份为同目录下的 `.bak` 文件。
- 应用内签名校验和 Windows Authenticode 是不同的机制。请从本仓库下载首次安装包并核对发布页的 SHA256SUMS.txt。

## 快捷键

| 组合键 | 操作 |
| --- | --- |
| Ctrl + Alt + P | 播放或暂停 |
| Ctrl + Alt + ← / → | 上一首或下一首 |
| Ctrl + Alt + ↑ / ↓ | 调节音量 |
| Ctrl + Alt + L | 显示或隐藏桌面歌词 |

## 数据和隐私

应用会把本地设置、收藏、历史和歌单写入 `data/state.json`。如登录账号，该文件还会包含**明文登录 Cookie**。不要上传或分享此文件、整个数据目录或包含登录信息的日志。无需登录也可使用部分功能。

便携版通常在程序旁创建 `data`。从 `target/release` 或 `target/debug` 运行时，数据目录位于项目根目录。音频和封面分别存放在 `data/cache`、`data/covers`，清空缓存不会注销账号。

搜索、播放解析、歌词和歌单功能会访问第三方服务，部分接口使用 HTTP。壁纸取色和模糊在本机进行。项目不附带歌曲、账号或登录凭据，请仅使用有权访问的内容。

## 从源码构建

在 Windows x64 上准备 Rust stable、GNU 工具链和 MinGW-w64。确认 `gcc`、`windres` 在 PATH 中，然后在项目根目录运行以下命令。

```powershell
rustup toolchain install stable-x86_64-pc-windows-gnu
cargo +stable-x86_64-pc-windows-gnu test --locked
cargo +stable-x86_64-pc-windows-gnu build --release --locked
```

产物位于 `target/release/rust-music.exe`。图标由 `build.rs` 从 `assets/R.ico` 嵌入。发布新版本时，保持 Cargo 版本与 GitHub Release 标签一致，例如 `0.4.0` 对应 `v0.4.0`。

## 打包与发布

使用 PowerShell 7、Node.js 18+ 和 NSIS 3.12 Unicode。准备一个 dist 目录，将编译好的程序和第三方许可汇总放入其中。在项目目录执行以下命令，版本号应与 Cargo.toml 一致。

```powershell
$dist = (Resolve-Path dist).Path
.\tools\sign-update.ps1 -Exe "$dist\rust-music.exe" -Tag v0.5.0
makensis /INPUTCHARSET UTF8 /DVERSION=0.5.0 "/DDIST=$dist" packaging\windows.nsi
```

打包时需要 `dist/THIRD-PARTY-NOTICES.txt`。GitHub Release 须附同名的 `rust-music.exe`、`rust-music.exe.sig` 和对应源码，标签格式为 `v主版本.次版本.补丁`。正式签名私钥仅保存在发布者电脑的 `.signing` 目录，由 Windows 当前用户保护，请勿上传。

独立分支需更改 Cargo.toml 中的仓库地址，移除分支内的上游公钥，使用 `tools/sign-update.ps1 -Initialize` 生成自己的密钥对，再构建首版。只提交公钥 `assets/update-key.bin`。不同密钥签名的版本无法互相自动更新。

## 许可证

Copyright © 2026 Mr-Yao1

Rust Music 由 [GNU GPL 第 3 版](LICENSE)（仅第 3 版，GPL-3.0-only）授权，按现状提供，不作担保。分发受许可约束的改版时，请保留版权与许可声明、标注修改，并按 GPL 第 3 版向接收者提供对应源码。

第三方依赖和字体保留各自的许可。发布包附有第三方声明。可在 [Releases](https://github.com/Mr-Yao1/rust-music/releases) 页面按版本获取项目源码及 Windows x64 构建所用的依赖源码归档。音乐、歌词、封面和第三方服务的权利不在此授权范围内。
