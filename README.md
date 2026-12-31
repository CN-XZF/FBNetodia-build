# Feng Bro Music

**面向 Windows x64 的原生桌面音乐播放器**，由 Feng Bro 基于 [FBNetodia](https://github.com/CN-XZF/FBNetodia-build) 与 [Netodia](https://github.com/HELPMEEADICE/Netodia) 改版。使用 Rust 和 Slint 构建，提供网易云音乐、本地曲库、歌词、播放队列与音质管理。

**[下载 Windows x64 便携版](https://github.com/CN-XZF/FBNetodia-build/releases/download/v0.1.11-fb3/FengBroMusic-Windows-x64.zip)** · [v0.1.11-fb3 完整特性与校验值](docs/feng-bro-music/v0.1.11-fb3.md) · [平台能力](docs/feng-bro-music/platforms.md) · [源码与构建](#源码和构建)

**普通听歌不需要 UsbDk。** Windows 共享、WASAPI 独占、ASIO 和 DAC 硬件直通都能独立使用。ASIO 需要设备对应的 64 位 ASIO 驱动。仅 SPACE PRO AT 实验性 Native USB 模式及其 Native DSD、DoP 路径需要 UsbDk。

## 界面预览

![Feng Bro Music 首页、侧边栏与底部播放栏](docs/feng-bro-music/screenshots/fb3/home.jpg)

| 启动与播放设置 | 主题与强调色 |
| --- | --- |
| ![播放设置](docs/feng-bro-music/screenshots/fb3/playback.jpg) | ![界面主题](docs/feng-bro-music/screenshots/fb3/theme.jpg) |
| **五种输出模式** | **96 kHz / 24 位信号路径** |
| ![输出模式](docs/feng-bro-music/screenshots/fb3/output.jpg) | ![信号路径](docs/feng-bro-music/screenshots/fb3/signal.jpg) |

截图使用 Catppuccin Mocha 主题，当前输出为 DAC 硬件直通（WASAPI 独占）。

## 桌面与播放体验

首页展示本地最近播放和常用歌单。进入「设置 → 播放」选择启动页和自动续播，默认恢复位置后暂停。直接打开文件优先。

搜索「全部」显示可聚合的本地结果。切换到网易云音乐可沿用关键词单独搜索。点击搜索曲目临时点播，结束后接回原队列。选择「播放本组」使用当前来源已加载的结果，最多 300 首。播放页可切换轻量模式，在歌词和接下来播放之间切换。

Windows x64 已通过[构建、测试与便携包检查](https://github.com/CN-XZF/FBNetodia-build/actions/runs/52937711996)。历史验收范围见[联调复测表](docs/feng-bro-music/flagship/integration-07.md)。

## Native USB 直连实验版（Windows x64）

在「设置 → 播放 → 输出模式」选择 **Native USB**。仅针对实机读取的 TANCHJIM SPACE PRO AT 高速 USB 配置（3302:4307），一次只连接一台。每次启动均需确认，切换会停止当前播放。实机确认 24 位 96 kHz 和 192 kHz 的 PCM 建流与切换，未回退。热插拔、长时间稳定性及 USB 总线逐样本比对仍待验证。

- 需要另行安装 [UsbDk x64](https://github.com/daynix/UsbDk/releases) 内核驱动和运行库，默认路径为 C:\Program Files\UsbDk Runtime Library\UsbDkHelper.dll。播放器不安装或打包驱动。缺少运行库时保持原模式。检测到 DLL 也不保证驱动能加载或设备能被接管。
- **请先摘下耳机并调低耳放音量。** USB 重定向会接管整台设备，其 Windows 音频与按键可能暂时不可用。起播时要求左右声道硬件增益均不高于 −40 dB，原本更低的保持原值，无法读回确认即拒绝播放。保留软件音量和静音，不自动调满。停止或退出时释放设备，切回常规输出后请重新检查音量。
- 文件由应用解码为双声道 16/24 位无损整数 PCM，按原采样率设置并回读时钟。应用经 UsbDk 向 UAC2 等时端点 0x07 写入音频，根据 0x83 的时钟反馈调整每包帧数，不经 WASAPI、ASIO 或 Windows 音频类驱动。PCM 路径暂不接收 32 位、浮点、有损或多声道。DSD 文件使用下方独立通道。格式不兼容、时钟异常或传输失败时停播，禁止共享回退。
- 验收请使用自有测试 PCM，在 44.1、48、96、192 kHz 间切换，核对真实输出、信号路径和设备指示，再测停止释放、拔线及重新连接。使用 USB 分析仪对齐起播静音后比对左右声道样本。软件衰减或静音会改变 PCM，音量未确认安全前不要为测试而调满。信号路径只能描述应用可观察的处理，不能证明 DAC 内部没有处理。

### 原生 DSD 与 DoP（实验性，默认关闭）

在 Native USB 下选择 **Native DSD** 或 **DoP**，确认后从本地音乐库播放双声道 DSF 或未压缩 DFF。支持 DSD64、128、256 的 44.1 kHz 家族，暂不支持 DST 压缩、SACD ISO、DSD512 和实时 PCM 转 DSD。可暂停、定位、静音和停止。重新启动后需要再次选择。两条路都直接读取原始位流，跳过 PCM 解码、采样率转换、增益、DSP 和交叉淡化，失败不相互切换。

| 方式 | USB 接口 2 | DSD64 / 128 / 256 对应的 USB 帧率 |
| --- | --- | --- |
| Native DSD | Alt 4，RAW_DATA，每声道 32 位，按 U32_BE 打包 | 88.2 / 176.4 / 352.8 kHz |
| DoP | Alt 2，每声道 16 位 DSD 数据加 8 位交替标记 0x05、0xFA | 176.4 / 352.8 / 705.6 kHz |

**硬件尚未验证。首次测试必须拔下耳机并断开功放。** 驱动读回时钟和接口成功也不能保证设备的位序正确或支持 DoP 自动识别。DSD 可能绕过硬件衰减，软件音量只有静音生效，识别失败可能产生大音量噪声。请用自有信号和分析仪确认 DAC 进入 DSD、左右声道及数字位流正确后再连接耳机。信号路径的 Bit-perfect 仅说明应用的提交边界。

[厂商说明书](https://coshk.tanchjim.com/download/user_manual/TANCHJIM_SPACE_PRO_User_Manual.pdf)标注原生 DSD256。设备实读描述符标明 Alt 4 为 RAW_DATA，但未声明位序。U32_BE 参考 [Linux 对同厂商 ID、另一设备的处理](https://linux.googlesource.com/linux/kernel/git/torvalds/linux/%2B/d2636407bf8c056619e0d975f49bd27778e0dca6)，仍需针对 3302:4307 验证。封装依据 [DoP 开放标准](https://dsd-guide.com/dop-open-standard)。

## DAC 硬件直通与桌面界面

在 Windows 的「设置 → 播放 → 输出模式」选择 **DAC 硬件直通**。先调低耳放音量，确认后播放会停止，请重新选曲。首次只连接一台 TANCHJIM SPACE PRO AT 时自动选择它，多台时手动指定。播放器记住 Windows 端点 ID，设备离线时不会换用扬声器。Windows 端点名称需要包含完整型号。

- 播放器将 FLAC 等无损文件解码为 PCM，使用事件驱动的 WASAPI 独占输出。SPACE PRO AT 负责数字到模拟转换。支持双声道、最高 24 位的无损整数 PCM。设备可使用更宽的容器保存相同有效位。此 WASAPI 模式不支持原生 DSD、DoP、浮点源和有损源。这些曲目可切回普通输出播放。
- 保留原采样率，旁路 EQ、ReplayGain、变速和淡化。端点被占用、格式不匹配、断开连接时停止，不自动改用共享模式或上一个输出。
- 优先请求硬件音量。设备不提供硬件控制时保留软件衰减，保护听力。检查「信号路径」的实际音量、格式、采样率和 Bit-perfect 标识。只有在先调低外部音量后再考虑将软件音量调到 100%。状态只反映播放器到驱动的链路。
- 首页显示当前曲目、封面和播放详情入口。桌面共用新的列表、侧栏、搜索框、菜单和播放栏样式。新安装默认使用跟随系统的 macOS 主题和粉色强调色。已有配置保留原主题，可在界面设置中切换。

## 功能

- 打开播放详情，点击右上角的对角箭头或按 F11 进入全屏。左侧显示专辑封面、剩余时间和播放控制，右侧显示同步歌词。点击歌词可跳转，歌词按钮可切换到播放队列。Esc 返回播放详情，右上角的 × 返回曲库。窄竖屏采用上下布局。
- Windows 支持 ASIO 输出。在「设置 → 播放 → 输出模式」选择 ASIO，再选已安装的 64 位驱动。按每首歌曲的原始采样率请求切换，保留驱动缓冲设置，最多使用前两个输出声道。驱动不支持时按实际采样率重采样。驱动不可用时尝试系统默认输出。若默认设备也被占用，播放器会尝试恢复上一条可用线路。播放栏会标明实际输出。
- 信号路径会显示源采样率与驱动实际采样率。ASIO 的 Bit-perfect 表示播放器到驱动之间的无损整数 PCM 样本可原样传递，要求有效位深不超过 24 位、驱动精度足够、采样率和声道匹配、音量 100%、原速且没有音效或淡化。驱动内部、系统桥接层或 DAC 的后续处理无法验证。**使用一键恢复前请先降低功放或耳放音量**，确认后软件音量会调满并取消静音。

- 增加 Hi-Res、高清臻音、超清母带和沉浸环绕声的音质请求选项。
- 支持原生播放优先和最高音源优先两种选源策略。
- 在歌曲或账号权限不支持目标音质时尝试可用档位，并提示实际结果。
- 分别查看音源和设备输出规格。原生 5.1 输出需要兼容的设备与声道布局。
- 保留 Netodia 的在线曲库、播放队列、歌词和本地音乐功能。

音质取决于曲目、会员权限和服务端返回结果。高清臻音与 Hi-Res 是独立档位。真实会员播放和多声道硬件效果需要在本机验证。

## 歌单和平台入口

资料库区分本地与网易云音乐歌单。网易云歌单的曲目只读。符合条件的歌单可请求收藏或取消收藏，真实账号回读仍待验证。本地歌单目前仅接受本机曲目。Windows 版可从侧边栏「QQ音乐」进入[官网扫码和原生只读歌单页](docs/feng-bro-music/providers/qqmusic.md)，尚待真实账号验证。酷狗音乐、Spotify 和汽水音乐仍只打开官网。详见[平台能力和验证记录](docs/feng-bro-music/platforms.md)。

## Windows 使用

从 [最新发行版](https://github.com/CN-XZF/FBNetodia-build/releases/latest) 下载 **FengBroMusic-Windows-x64.zip**。完整解压后运行 `FengBroMusic.exe`。在播放器中登录自己的网易云音乐账号，在音质菜单选择档位，在设置的播放和输出页面检查实际规格。

首次启动会检查同一环境的旧版 FBNetodia 或 Netodia 曲库。你可以全新开始，也可以导入本地音乐记录、歌单和部分设置。音乐文件留在原处。新版使用独立的网易云音乐会话，需要重新登录。如果导入时有曲目找不到文件，可以尝试重新定位音乐文件夹。

Windows 正式版默认使用 `%APPDATA%\FengBroMusic`，开发版使用 `%APPDATA%\FengBroMusic-dev`。可用 `FENGBROMUSIC_DATA_DIR` 指定独立资料目录。

GitHub Actions 构建产物有保留期限。正式版本发布后，请优先从 [Releases](../../releases) 下载。请勿上传账号密码或 Cookie。

## 源码和构建

`source-part-00.bin`、`source-part-01.bin`、`source-part-02.bin` 是保留的原始归档分片，不再作为 CI 的构建输入。工作流直接检出 `src-build/FBNetodia`，并在 Windows x64 MSVC runner 上执行锁定的 workspace metadata、格式、Clippy、测试和 Release 构建步骤。

在 [Windows x64 工作流](https://github.com/CN-XZF/FBNetodia-build/actions/workflows/windows-x64.yml) 选择 **Run workflow**，再选择含改版代码的分支。需要仓库的 Actions 权限。先核对摘要中的检出 SHA。构建成功后可从 Artifacts 下载 `FengBroMusic-Windows-x64`，保留 7 天。解压后比对 EXE 的 SHA-256，压缩包摘要另列。

[Windows 验收记录与复测方法](docs/feng-bro-music/windows-validation.md)包含基线核对、性能采集命令、万首合成曲库、音频与便携版检查表。[项目进度](docs/feng-bro-music/progress.md)记录各阶段的已测范围及限制。

`src-build/FBNetodia` 是开发源码工作区，包含 `Cargo.lock`、`vendor/`、`winit/`、隐藏配置、资产和许可文件。Windows x64 的格式检查、测试、编译与便携打包统一由仓库的手动 GitHub Actions 工作流执行；请勿用本地编译结果代替该工作流产物。

## 来源与许可

FBNetodia 基于 [Netodia](https://github.com/HELPMEEADICE/Netodia) 的提交 `673f61d`，上游源自 [Melodia / Tunebirch](https://github.com/KenanSalar/Tunebirch)。感谢原作者及贡献者。

项目遵循 [AGPL-3.0-or-later](LICENSE)，第三方组件许可见 [licenses](licenses/)。FBNetodia 与网易云音乐及其关联公司无隶属或官方授权关系。请遵守服务条款及相关版权规定。

