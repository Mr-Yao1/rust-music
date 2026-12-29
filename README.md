<p align="center">
  <img src="assets/R-256.png" width="88" alt="Rust Music">
</p>

# Rust Music

Rust Music 是一款以 Rust 为核心的音乐播放器。可以搜索和播放音乐、导入歌单、单独收藏整张歌单，也可以调节均衡器、查看双语歌词。各端的数据保存在本机。

## 按系统下载

| 系统 OS | 下载 Download | 版本与说明 |
| :--- | :--- | :--- |
| Android | [![APK ARMv8](https://img.shields.io/badge/APK-ARMv8-278458?style=flat-square&logo=android&logoColor=51E997)](https://github.com/Mr-Yao1/rust-music/releases/download/v0.5.11/Rust-Music-Android-v0.5.11-arm64-v8a.apk)<br>[![APK ARMv7](https://img.shields.io/badge/APK-ARMv7-278458?style=flat-square&logo=android&logoColor=51E997)](https://github.com/Mr-Yao1/rust-music/releases/download/v0.5.11/Rust-Music-Android-v0.5.11-armeabi-v7a.apk)<br>[![APK x64](https://img.shields.io/badge/APK-x64-278458?style=flat-square&logo=android&logoColor=51E997)](https://github.com/Mr-Yao1/rust-music/releases/download/v0.5.11/Rust-Music-Android-v0.5.11-x86_64.apk) | v0.5.11 · Android 8.0 及以上。大多数手机选 ARMv8，32 位 ARM 手机选 ARMv7，x86_64 模拟器选 x64。 |
| Windows | [![Setup x64](https://img.shields.io/badge/Setup-x64-087DB8?style=flat-square)](https://github.com/Mr-Yao1/rust-music/releases/download/v0.5.11/Rust-Music-v0.5.11-windows-x64-setup.exe)<br>[![Portable x64](https://img.shields.io/badge/Portable-x64-087DB8?style=flat-square)](https://github.com/Mr-Yao1/rust-music/releases/download/v0.5.11/Rust-Music-v0.5.11-windows-x64.zip) | v0.5.11 · 首次安装选 Setup，免安装选 Portable。 |
| macOS | [![Xcode macOS](https://img.shields.io/badge/Xcode-macOS-343943?style=flat-square&logo=apple&logoColor=white)](https://github.com/Mr-Yao1/rust-music/releases/download/v0.5.11/Rust-Music-Apple-Xcode.zip) | v0.5.11 · 构建 51100 · macOS 13+ · [本机构建说明](https://github.com/Mr-Yao1/rust-music/blob/v0.5.11/apple/README.md#在-mac-上安装)，支持 Apple Silicon 和 Intel 构建目标。 |
| iOS | [![Xcode iOS](https://img.shields.io/badge/Xcode-iOS-4357A7?style=flat-square&logo=apple&logoColor=white)](https://github.com/Mr-Yao1/rust-music/releases/download/v0.5.11/Rust-Music-Apple-Xcode.zip) | v0.5.11 · 构建 51100 · iOS 16+ · [iPhone 安装步骤](https://github.com/Mr-Yao1/rust-music/blob/v0.5.11/apple/README.md#在-iphone-上安装)，需在 Mac 上用 Xcode 签名。 |

[查看 v0.5.11 更新说明](https://github.com/Mr-Yao1/rust-music/releases/tag/v0.5.11) · [文件校验值](https://github.com/Mr-Yao1/rust-music/releases/download/v0.5.11/SHA256SUMS.txt) · [Android 源码](android/) · [Apple 工程](apple/)

macOS 和 iOS 使用同一份 Xcode 工程。当前仅提供源码，尚未在 Apple 设备上编译验证，暂无 DMG 或已签名 IPA。

## v0.5.11 更新内容

- **预热下一首**　当前歌曲播放约 2 秒后，提前向默认音源查询下一首的播放地址。随机播放沿用预选曲目，单曲循环和本地文件跳过。默认开启，可在「音源管理」关闭。预热不下载音频，实际切歌仍需传输并校验文件。
- **管理音源**　四端均可调整音源顺序、启停音源、测试连接或为单曲指定音源。自动模式记住上次成功的来源，也可清除记录。
- **自动切换**　首选音源响应慢时，可并行查询其他可用来源。默认解析单次请求限时 12 秒，按节点单独记录故障，减少短暂网络波动对后续播放的影响。
- **扩展曲库**　支持公开的公有领域及 CC0 录音目录，也可连接 Navidrome、Jellyfin 或自定义 HTTPS 曲库。备用录音需通过匹配和音频校验。

## 解析与通知

- **更换设备后首次播放**　四端分别为每次安装生成并保存随机标识，解析服务的临时凭据按服务地址独立缓存，避免不同服务互相覆盖。搜索与备用解析请求改用 HTTPS。
- **服务故障处理**　默认解析单次请求限时 12 秒。同一节点在 90 秒内连续两次请求失败后暂停 20 秒，同一次播放只计一次。权限受限或请求过于频繁时停止该服务的尝试，仍可匹配个人曲库。
- **macOS 与 iOS 更新提醒**　默认在启动及回到前台时按每天一次的频率检查更新。发现新版时显示应用内提醒，可在「设置 → 关于 Rust Music」开启「系统更新通知」并授权。同一构建只自动提醒一次。系统通知由应用本地发出，完全退出或被系统挂起时不会实时推送。
- **切歌响应**　Android、macOS 和 iOS 允许新曲目与仍在等待的上一首并行处理，并跳过尚未开始的过时任务。
- **错误提示**　区分解析连接失败、超时、部分 HTTP 错误、权限限制和没有匹配版本。已验证的缓存仍可在本机使用，其他设备需独立获取音频。第三方服务中断时，未缓存曲目仍可能暂时无法播放。

## 音源管理

Windows 打开「设置 → 常规 → 音源管理」，Android、macOS 和 iOS 打开「设置 → 音源管理」。

- **调整顺序**　点击 ↑ 或 ↓。Android 通过每行的「⋯」上移、下移或测试。停用的音源和未连接的曲库不会参与新的网络请求。恢复默认顺序会保留开关和单曲选择。
- **切换单曲**　在 Windows 右键歌曲，Android 长按或点「⋯」，Mac 和 iPhone 打开歌曲菜单，选择「切换音源」。选择后从头播放，仅为这首歌保存首选。切回「自动选择」会清除这首歌的首选和上次成功记录。
- **上次成功**　自动模式优先尝试这首歌上次通过音频校验的来源，其余来源按列表顺序补位。最多记住 1000 首。清除成功记录不会改变手动选择、收藏、歌单和音频文件。
- **连接测试**　检测服务能否响应，个人曲库还会校验访问凭据。耗时指本次连接或播放准备时间，不能保证某首歌一定存在。默认在线解析的两个节点并行测试，各自最多等待 12 秒。测试成功后可以提前解除该节点的网络故障冷却，服务端限流仍会保留。

### 预热下一首

「音源管理」中的「预热下一首」默认开启。当前曲目播放约 2 秒后，如果下一首优先使用默认在线音源，播放器会提前向该音源查询播放地址。需要跨曲库匹配时，会先用曲名和歌手搜索。关闭开关可停止后续预热并清空待用结果。

- 每次只准备下一首，随机模式会沿用提前选好的曲目。单曲循环、本地文件、同一首歌和已命中默认缓存的曲目会跳过。
- 地址只在内存中保留 90 秒。长曲进入最后 30 秒时可再查询一次。切歌时如果预热尚未完成、地址失效或音质发生变化，按正常流程解析。权限限制和限流仍然生效。
- 预热不会提前下载音频。实际播放仍要传输和校验文件，因此无法消除所有等待。可在音源诊断中查看是否复用了解析结果。

### 网络波动与冷却

默认在线解析按节点计数。一次播放中多次匹配不同曲库时，已发生网络故障的节点不会被反复请求。首次故障不影响下一次播放。90 秒内连续两次网络故障后，该节点暂停 20 秒，其他通道仍可使用。收到 HTTP 429 限流时立即暂停该节点 60 秒。其余独立音源在 90 秒内连续两次服务故障后暂停 60 秒。没有匹配录音不会触发冷却。

### 音源诊断

选择「默认在线解析」的「测试」，再展开「音源诊断」。两个默认节点分别检测，任意一个响应正常即显示可达。日志中可以分别查看两个节点的连接结果、HTTP 状态或失败原因。测试不请求歌曲，服务可达也可能遇到曲目未授权、版本不匹配或试听限制。

播放时若解码时长与已知时长相差超过 3.5 秒，会显示实际时长和预期时长，并继续匹配其他可用来源。时长不足可能来自试听片段或不完整传输。日志只在内存中保留本次运行最近 40 条记录，使用 UTC 时间，可以复制或清空。记录不包含歌名、链接、令牌或服务器返回的原文。

### 自定义 HTTPS 曲库

在「设置 → 曲库连接 → 自定义 HTTPS 曲库」填写你有权使用的完整 JSON 目录地址，选择「测试并保存」。Windows 从设置的「常规」进入。只需已有的托管目录，无需自己运行解析程序。接口使用 GET，音乐匹配在本机完成，不向目录发送搜索词。支持符合下列结构的静态文件或返回相同结构的接口，不能直接填写音乐平台网页、LX 脚本或任意解析接口。

```json
{"tracks":[{"title":"示例录音","artist":"录音者","album":"示例专辑","duration":180,"license":"cc0","url":"audio/sample.flac"}]}
```

- 示例仅展示格式。目录上限 1 MiB、5000 项。时长为整数秒，专辑可省略。音频地址相对于目录文件解析，必须使用同一 HTTPS 域名和端口，不跟随重定向。
- 公开目录仅接受 `cc0` 和 `pdm`。自己有权访问的私有录音可标记 `personal`，并在单独的访问令牌框填写有效的 Bearer 令牌值。不填写 `Bearer ` 前缀。只向配置的同源目录和音频发送该令牌。不要将凭据写入 URL。
- 保存后可在「音源管理」中调整顺序或单独停用。更换地址后请重新输入令牌。未配置时自动跳过，不影响其他渠道。旧版本已设置的顺序、开关和单曲选择会保留。

### 播放顺序与隐私

自动模式会优先复用通过校验的本机缓存。若有匹配的已导入音乐或其他音质缓存，优先用它们接替失败的首选，不再查询更多服务。直接打开本地文件不经过在线调度。手动指定音源后会优先尝试该来源，未成功时允许其他可用副本接替。切换仅作用于播放，不改变下载、导出和搜索。

首选请求失败时立即尝试下一项。自动模式等待 1.5 秒仍未开始音频传输时，会并行查询第二个来源，手动首选的等待时间为 8 秒。每个播放请求最多并行查询两个来源，同时只传输一份音频。请求总时限为 55 秒，包含音频传输。切歌时旧请求失效。应用核对曲名、歌手、时长和可用的专辑信息，并解码检查文件。

- **默认在线解析**　沿用播放器已有的解析线路及其权限、频率限制和故障处理机制，作为一组管理。
- **公开目录**　[Internet Archive](https://archive.org/advancedsearch.php)、[Wikimedia Commons](https://commons.wikimedia.org/) 和 [Openverse](https://openverse.org/) 默认开启，兼容 v0.5.7 中的开关设置。无需账号或自建服务器。查询会发送歌名，部分目录还会收到歌手。只接受标记为公有领域或 CC0 的匹配录音。商业歌曲覆盖有限，聚合目录的结果可能重复。
- **个人曲库**　可以使用自己获准访问的 Navidrome 或 Jellyfin 服务。配置后可独立调整开关和顺序，未配置的服务会自动跳过。

顺序、开关、单曲选择和最近成功的来源保存在本机 `sources.json` 中。不会在其中保存播放链接、脚本或访问密钥。

### 连接个人曲库（可选）

在「音源管理」下方找到「曲库连接」。输入服务器的 HTTPS 根地址，例如 `https://music.example.com`，使用子路径部署时保留子路径。避免使用会跳转的地址。不要把密钥写进地址栏。

| 服务 | 凭据 | 连接测试 |
| --- | --- | --- |
| [Navidrome](https://www.navidrome.org/docs/developers/subsonic-api/) | 支持 [OpenSubsonic API Key](https://opensubsonic.github.io/docs/extensions/apikeyauth/) 的个人密钥 | 调用 ping 检查接口 |
| [Jellyfin](https://github.com/jellyfin/jellyfin) | 可读取本人曲库的用户访问令牌（Access Token） | 查询当前用户 /Users/Me |

选择「测试并保存」。连接测试通过表示服务响应正常，仍需确认曲库里有对应版本的歌曲。手机在外出时也要能访问该服务器。地址和密钥只在本机保存，Windows 使用 DPAPI，Android 使用 Android Keystore 保护的密钥，Apple 使用钥匙串。每台设备需要分别配置。

使用个人曲库时，播放器会向相应服务器发送歌名进行匹配。Navidrome 的 API Key 随 HTTPS 查询参数发送，服务器或代理日志可能记录参数。请勿分享访问日志、密钥或数据目录。选择「断开」可以移除连接，已用于播放的临时音频可通过「清理缓存」删除。

## 播放与更新说明

- **更准确地匹配版本**　跨平台查找歌曲时核对曲名、歌手、专辑和时长，减少把原唱换成翻唱、伴奏或现场版的情况。无法确认版本时可能找不到可播放结果。
- **播放失败自动重试**　遇到临时网络故障会重试。链接失效或音频校验失败时，继续尝试其他匹配的来源。播放权限受限时会提示原因。
- **缓存校验与版本记忆**　首次缓存前会解码检查音频并核对时长。后续按所选音质分别缓存，读取时检查文件指纹，优先使用上次通过校验的版本。首次播放可能需要多等几秒。
- **Windows 自动检查更新**　默认启动约 6 秒后检查 GitHub 正式版，持续运行时每 24 小时检查一次。发现新版会显示应用内提示，并尝试发送 Windows 托盘通知。同一版本的系统通知只发送一次，可能受系统通知设置影响。点击「查看更新」后可选择「一键更新」，不会自动安装。可在「设置 → 常规」关闭自动检查，手动检查仍可用。
- **Windows 本地播放**　在「播放队列」选择「打开本地音乐」，按 Ctrl + O，或将文件拖入窗口。支持多选 MP3、FLAC、WAV、M4A 和 OGG。播放器在托盘运行时也能接收新文件。

要在资源管理器的「打开方式」中看到 Rust Music，请从托盘退出后运行一次 **Setup**，选择原安装目录。安装程序会保留原有歌单、设置和默认播放器。便携版和应用内一键更新只提供程序本身，不会新增文件关联。

## 检查更新

- **Android**　从 Beta 4 起，进入「设置 → 关于 Rust Music → 检查更新」。发现新版时可下载当前架构的 APK，由系统提示安装。旧版及本地早期 Beta 4 用户请先从上表下载并覆盖安装一次。
- **macOS 与 iOS**　在「设置 → 关于 Rust Music」查看构建号并检查更新。Mac 也可从应用菜单打开。更新内容为 Xcode 工程，需在 Mac 上重新构建。iPhone 还需要使用原有的账户与标识符签名。
- **Windows**　进入「设置 → 常规 → 检查更新」。Windows 跟随正式版，Android 和 Apple 分别按 [更新清单](updates.json) 中的构建号检查，不受 Windows 版本号影响。

## Android

首次安装时，按系统提示允许安装该 APK。旧内测用户使用同一签名的版本覆盖安装即可，建议先备份重要歌单。

- 在「音乐库」中导入本地音频或在线歌单。在「搜索」中直接输入歌曲或歌手名。
- 点歌曲旁的 **⋯** 或长按歌曲，选择下载。「设置 → 歌曲下载」可选择 MP3 或原生 FLAC。MP3 支持 128、192、256、320 kbps，默认 320 kbps。没有 FLAC 原文件时会提示更换格式。
- Android 10 及以上默认保存到「下载 / Rust Music」，也可切换到「音乐 / Rust Music」或选择自定义文件夹。旧版系统首次保存时需选择文件夹。请保持应用运行直至保存完成。
- 通知栏和锁屏支持暂停、切歌及进度控制。若看不到播放器，请检查系统的通知、锁屏显示及后台播放权限。

## Windows

运行安装包可选择安装盘、安装目录和是否创建桌面快捷方式。便携版解压后运行 `rust-music.exe`。默认关闭窗口后仍在托盘运行，完全退出请使用托盘菜单。

- **右键菜单**　右击在线歌曲可播放、收藏、下载或打开下载目录。选择「下载歌曲」才会加入队列。「设置 → 常规 → 歌曲下载」可调整音质和目录，默认保存到系统音乐文件夹的 Rust Music 子目录。清理播放缓存不会删除下载的歌曲。
- **播放与歌单**　搜索歌曲、歌手或专辑，收藏歌曲，按网易云歌单链接或 ID 导入。在「我的歌单」中点击「收藏歌单」保存独立副本，随后可在「我的收藏」切换收藏单曲和收藏歌单。删除原歌单不会移除副本。第三方接口可用性、账号权限和地区可能影响结果。
- **桌面歌词**　点击底部的「桌」打开悬浮窗。鼠标移到歌词上可切歌、暂停、调字号和换色。没有平台译文时会显示下一句。
- **均衡器**　可用七组预设，或拖动 31 Hz 到 16 kHz 的十个频段。双击控制点归零。出现失真时请降低前置增益。
- **缓存**　可按整数 GB 限制容量，默认不限。超出限制时优先清理旧文件，保留当前曲目。
- **设置 → 常规**　管理桌面歌词、全局快捷键、托盘和 Windows 登录启动项。点击「检查更新」查询 GitHub 稳定版。出现「一键更新」后点击即可下载、验证签名并重启，当前播放会中断。
- **设置 → 外观**　切换主题、背景、强调色、字体和动画。实时模糊效果依赖 Windows 桌面合成环境。

### Windows 安装和更新

- 从 v0.4.0 升级时请先从托盘退出，运行一次新版安装包。可在「安装选项」选择旧版的 `data` 文件夹，导入 `state.json`。使用项目源码构建的旧版本通常把它保存在项目根目录下的 `data` 中。
- 安装目录已有 `data/state.json` 时原数据优先，不会覆盖。跨目录导入不会搬移缓存。卸载时保留用户数据。
- 从 v0.5.0 起，程序内更新只替换当前 EXE，不要求管理员权限。新版本必须由同一发布密钥签名。文件校验失败时不替换，启动失败或启动后 10 秒内异常退出时尝试恢复旧版，原程序备份为同目录下的 `.bak` 文件。
- 应用内签名校验和 Windows Authenticode 是不同的机制。请从本仓库下载首次安装包并核对发布页的 SHA256SUMS.txt。

### Windows 快捷键

| 组合键 | 操作 |
| --- | --- |
| Ctrl + O | 打开本地音乐（支持多选） |
| Ctrl + Alt + P | 播放或暂停 |
| Ctrl + Alt + ← / → | 上一首或下一首 |
| Ctrl + Alt + ↑ / ↓ | 调节音量 |
| Ctrl + Alt + L | 显示或隐藏桌面歌词 |

## 数据和隐私

Windows 版会把本地设置、收藏、历史和歌单写入 `data/state.json`。如登录账号，该文件还会包含**明文登录 Cookie**。不要上传或分享此文件、整个数据目录或包含登录信息的日志。无需登录也可使用部分功能。

本地歌曲的文件路径可能出现在收藏和历史中。通过校验的来源信息保存在 `data/verified`，不包含临时播放链接。便携版通常在程序旁创建 `data`。从 `target/release` 或 `target/debug` 运行时，数据目录位于项目根目录。音频和封面分别存放在 `data/cache`、`data/covers`，清空缓存不会注销账号。

首次解析时会在本机生成随机安装标识，发送给解析服务用于获取临时凭据。该标识不使用硬件序列号或账号信息。搜索、播放解析、歌词和歌单功能会访问第三方服务，部分接口使用 HTTP。壁纸取色和模糊在本机进行。项目不附带歌曲、账号或登录凭据，请仅使用有权访问的内容。

## 从源码构建

### Windows x64

在 Windows x64 上准备 Rust stable、GNU 工具链和 MinGW-w64。确认 `gcc`、`windres` 在 PATH 中，然后在项目根目录运行以下命令。

```powershell
rustup toolchain install stable-x86_64-pc-windows-gnu
cargo +stable-x86_64-pc-windows-gnu test --locked
cargo +stable-x86_64-pc-windows-gnu build --release --locked
```

产物位于 `target/release/rust-music.exe`。图标由 `build.rs` 从 `assets/R.ico` 嵌入。发布新版本时，保持 Cargo 版本与 GitHub Release 标签一致，例如 `0.4.0` 对应 `v0.4.0`。

### Android

在 Windows 上安装 PowerShell 7、JDK 17、Rust、Android SDK 35、Build Tools 35.0.0 和 NDK r27d。设置 JAVA_HOME，在项目根目录执行以下命令，并将 SDK、NDK 路径替换为本机位置。

```powershell
rustup target add aarch64-linux-android armv7-linux-androideabi x86_64-linux-android
./android/build-android.ps1 -Sdk D:\Android\Sdk -Ndk D:\Android\android-ndk-r27d -Abi arm64-v8a
```

可选 ABI 为 `arm64-v8a`、`armeabi-v7a` 和 `x86_64`，APK 输出到 `android/build/`。首次构建会创建本地测试签名。自行编译的应用与发布版签名不同，请妥善备份自己的签名文件，勿提交到仓库。

### macOS 和 iOS

请按 [Apple 构建和安装说明](apple/README.md) 准备 Xcode 与 Rust。打开 `apple/RustMusic.xcodeproj` 选择本机、模拟器或 iPhone。真机安装需要配置 Apple 账户及签名。

## Windows 打包与发布

使用 PowerShell 7、Node.js 18+ 和 NSIS 3.12 Unicode。准备一个 dist 目录，将编译好的程序和第三方许可汇总放入其中。在项目目录执行以下命令，版本号应与 Cargo.toml 一致。

```powershell
$dist = (Resolve-Path dist).Path
.\tools\sign-update.ps1 -Exe "$dist\rust-music.exe" -Tag v0.5.11
makensis /INPUTCHARSET UTF8 /DVERSION=0.5.11 "/DDIST=$dist" packaging\windows.nsi
```

打包时需要 `dist/THIRD-PARTY-NOTICES.txt`。GitHub Release 须附同名的 `rust-music.exe`、`rust-music.exe.sig` 和对应源码，标签格式为 `v主版本.次版本.补丁`。正式签名私钥仅保存在发布者电脑的 `.signing` 目录，由 Windows 当前用户保护，请勿上传。

独立分支需更改 Cargo.toml 中的仓库地址，移除分支内的上游公钥，使用 `tools/sign-update.ps1 -Initialize` 生成自己的密钥对，再构建首版。只提交公钥 `assets/update-key.bin`。不同密钥签名的版本无法互相自动更新。

## 许可证

Copyright © 2026 Mr-Yao1

Rust Music 由 [GNU GPL 第 3 版](LICENSE)（仅第 3 版，GPL-3.0-only）授权，按现状提供，不作担保。分发受许可约束的改版时，请保留版权与许可声明、标注修改，并按 GPL 第 3 版向接收者提供对应源码。

第三方依赖和字体保留各自的许可。发布包附有第三方声明。可在 [Releases](https://github.com/Mr-Yao1/rust-music/releases) 页面按版本获取项目源码及 Windows、Android 构建所用的依赖源码归档。音乐、歌词、封面和第三方服务的权利不在此授权范围内。
