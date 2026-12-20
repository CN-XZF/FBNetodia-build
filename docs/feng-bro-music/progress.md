# Feng Bro Music development progress

## Stage 01 — reproducible source and Windows build

- Started from upstream task baseline `99f8524731730678ebbde7c96134485b2eabee3e` (`main`); working branch: `codex/feng-bro-music-phase-01`.
- The repository initially contained only three opaque source parts and a workflow that concatenated them, checked SHA-256, extracted the ZIP, then built the extracted tree. The archived source contains 1,657 entries (36,614,258 uncompressed bytes) under `FBNetodia/`.
- Concatenated archive SHA-256 verified as `1D51E273E969A982DE64B165C619D1CEC7E572A28C99FA27AF16BD8C21A7E128`, matching the trusted workflow. Archive paths were checked before extraction. No build output, local databases, credential files, or `.git` directory were present in the archive.
- Added the intact Cargo workspace at `src-build/FBNetodia/`, including `Cargo.lock`, `rust-toolchain.toml` (Rust 1.97.0), `.cargo/`, `vendor/`, `winit/`, assets, migrations, tests, and licenses. Existing top-level AGPL license is byte-identical to the imported workspace license. Original source parts remain available as archival inputs and are no longer used by normal CI builds.
- Updated `.github/workflows/windows-x64.yml` to build from the committed workspace, record `GITHUB_SHA`, install the pinned Rust toolchain, run locked metadata, formatting, Clippy and workspace tests, build the Windows x64 release executable, verify PE architecture, create the portable artifact, and record the executable SHA-256. Workflow remains manually triggered with read-only repository permissions and credential persistence disabled.
- Updated the root README with the source-of-truth path and workflow behavior.

### Baseline and verification status

- The prior workflow names the original executable `FBNetodia.exe` and validates the x64 PE machine type (`0x8664`); the executable itself has not been produced in this task. Confirm its actual name and architecture in the first successful Windows Actions run.
- No Windows performance baseline or post-change comparison is available yet. Do not infer timings or resource use from the source archive. On the same Windows x64 machine, use the original and updated Release artifacts with the same local library and display/audio settings. Run each scenario at least three times; record median, peak, and outliers for startup-to-interactive, working set, private bytes, normalized CPU, GPU, frame interval P95, and audio interruptions. Record device, resolution, scale, refresh rate, power mode, renderer, and audio output. Keep measurements local; use synthetic or authorized test data.
- Required GitHub Actions commands, run from `src-build/FBNetodia`:
  - `cargo metadata --locked --no-deps --format-version 1`
  - `cargo fmt --all -- --check`
  - `cargo clippy --all-targets --locked --workspace -- -D warnings`
  - `cargo test --locked --workspace`
  - `cargo build --release -p netodia --target x86_64-pc-windows-msvc --locked`
- These commands and a Windows build were not run from the Codex workspace. They remain pending a manual GitHub Actions run on the branch after it is published.

### Next

Review the stage 01 diff, publish the branch through the user's repository workflow, then manually run the Windows x64 workflow and confirm the checked-out SHA and artifact. Track the pending Windows evidence as development continues.


## 阶段 02　独立品牌与旧版导入

- 在同一分支继续。阶段 01 源码导入提交为 `91db42eeb05f91ec0d8009fd041cd98bd218b431`。
- Windows 产品和便携产物分别命名为 `FengBroMusic.exe` 和 `FengBroMusic-Windows-x64`。首屏欢迎卡沿用短入场动画并显示新标志。SVG 源文件位于 `assets/icons/feng-bro-music.svg`，同目录有标题栏 PNG 和托盘 PNG，多尺寸 ICO 位于 `assets/feng-bro-music.ico`。以上资源路径相对 Cargo 工作区。
- 正式版、开发版分别使用 `FengBroMusic`、`FengBroMusic-dev` 的资料目录与凭据服务名。单实例名由新版前缀和解析后的目录生成，覆盖变量为 `FENGBROMUSIC_DATA_DIR`。旧网易云凭据留在旧版，新版重登。
- 首次启动可选择导入旧版的本地音乐、歌单或全新开始。只读连接旧 SQLite，在同一快照内导入白名单字段，保留原文件路径和歌单次序。暂存完成、检查数据完整性后以目录重命名启用数据库和设置。确认保留缺失曲目时暂停自动文件夹监视，避免启动扫描删除歌单里的原引用。
- 验证包括 Rust 格式检查、工作流 YAML 和图标结构，以及使用合成库执行 SQLite 迁移和核心导入 SQL，核对 WAL 中已提交的曲目、歌单顺序、外键、缓存路径排除和旧库数据。合成 Rust 用例覆盖损坏库、占用后重试、暂存中断、跳过、已存在新版资料保护和重新定位。
- GitHub Actions 尚未运行。Windows EXE、首次启动界面、文件夹选择器、真实网易云账号在新旧两版之间的隔离，以及 Windows 性能仍待实测。同机开启新旧两版，用有两首本地音乐的测试库验证导入、缺失文件重定位和登录互不影响。

阶段 03 将从本分支的提交继续，任务是桌面布局和全局界面。请切换至 GPT-6.3 Astra · High 后继续。

## 阶段 03　桌面布局与全局界面

基于阶段 02 的本地提交 `6ab99c3b2748d615c7910c6bba6deab72e9cee9f`，继续使用 `codex/feng-bro-music-phase-01`。以下源码入口相对 `src-build/FBNetodia/crates/`。

- `netodia-ui/ui/app-window.slint` 挂载原生桌面工具栏。顶部前进和返回复用 `netodia-views/src/ui/nav_history.rs`。按 Ctrl+K 聚焦网易云歌曲搜索，按 Enter 立即搜索。账号按钮打开设置里的服务页。保留空格播放和暂停、Ctrl+, 打开设置、Ctrl+B 收起侧栏。
- 侧栏分组显示推荐、搜索、收藏、最近播放、歌曲、专辑、歌手、浏览文件夹和两种歌单。窗口宽度小于 880 个逻辑像素时自动收起侧栏，保留手动选择。常驻播放栏在 790 以下把音质、重复、收藏和置顶移到更多菜单，在 560 以下把进度条放在操作区上方。宽度小于 440 时曲目信息区只保留封面。
- `netodia-views/src/ui/playlists/` 以分类 4 读取本机 SQLite。分类 0 到 3 沿用网易云收藏、创建、推荐和漫游。歌单卡片与详情标明来源，网易云歌单只读。历史、详情请求和重启恢复区分来源，旧版无来源标记的详情编号仅可恢复到云端。本地歌单新增、编辑、播放及添加曲目使用既有本地逻辑。选择器按需查询本机歌单，移除重复的扁平列表。
- 沿用可见行缩略图、虚拟化列表和后台任务。查询失败可重试，云端收藏、最近播放和歌单的错误区提供登录入口。沿用服务层返回的错误信息，断网、账号和权限提示仍需按实际返回逐项复核。
- 设置 → 服务 → 音乐平台官网提供 QQ 音乐、酷狗音乐、Spotify、汽水音乐的固定官网入口。只有点击才交给默认浏览器打开。未申请新权限，未接入这四家的登录、搜索、同步或播放。阶段 06 仍需逐平台核查官方能力和授权范围。
- 新增 7 条翻译键，补齐 16 个语言目录，同时修复音频输出设置中 3 处旧品牌导致的翻译键不匹配。

### 验证与接续

- 在仓库根目录执行 `python3 scripts/check_interface.py` 通过。251 个 Slint 文件的 702 个文字键与模板、16 个语言目录一致，检查了本地导入路径、历史按钮、歌单来源及窄窗菜单规则。另检查了 25 个改动的 Slint 文件的括号配对。静态匹配不验证控件实际几何、类型或运行时行为。
- 对改动的 Rust 文件执行独立的 `rustfmt --edition 2024 --config skip_children=true --check` 通过，`git diff --check` 通过。新增同编号跨来源历史、退出账号后保留本地快照和侧栏路由的 Rust 回归用例。未编译或执行 Rust 测试。
- GitHub Actions 未运行。分支发布后手动触发 `.github/workflows/windows-x64.yml`，核对 SHA，查看格式、Clippy、工作区测试和 Windows x64 构建结果。前两阶段和本阶段的可执行文件均尚未在此任务验收。
- Windows 复测须在 1280×720 和 1920×1080 分别使用 100% 与 150% 缩放，检查长中英文标题、键盘焦点、窄窗折叠和进度条。用合成库和授权测试账号检查同名同编号歌单、前进后退、重启、快速切换类别、断网重试、未登录及受限内容。对比启动耗时、大列表滚动和内存占用，保留截图和测量结果。当前无 Windows 截图或实测性能数据。

阶段 04 为单击播放、导航与队列，按开发包要求切换到 GPT-6.2 Sol · High 后继续。先核对本地提交和工作区，避免从缺少阶段 03 的远程旧版本继续。

## 阶段 04　单击播放、导航与队列

从 `58d6dfbb670e57f79bdd3550b6c6b5cb9fdeedec` 继续，分支为 `codex/feng-bro-music-phase-01`。

- 共享曲目行默认单击播放本地或网易云歌曲。按固定版本 Slint 1.16.1 的事件顺序，在左键释放时统一判断，双击的第二次释放取消播放。修饰键、复选框、拖拽、右键、歌手与专辑链接及操作按钮分别走自己的处理路径。
- 鼠标悬停或行获得焦点时显示常用操作，窄列仍可使用菜单。按 Tab 到曲目行后，Enter 播放，Alt+N 插为下一首，Alt+Q 追加到队尾，Alt+F 收藏，Alt+P 打开本地歌单选择器。输入框优先处理文字和编辑键。
- 所有曲目行继续使用 Rust 的同一播放队列和传输状态。点击时分配播放请求编号，在 SQLite、网易云流解析和音频准备的返回路径检查。失败的本地文件可以继续跳过。在线队列编辑和封面回写检查请求版本，队列插入、追加、移动及删除沿用现有顺序和当前项规则。
- 现在播放、队列及网易云详情覆盖在背景页上，Esc 先关闭最上层。历史记住搜索词、展开状态、曲目焦点、滚动锚点以及歌单来源、收藏和最近播放等页签。普通曲目列表按页面和来源最多缓存 48 个滚动位置及焦点。歌曲资料库在切页时保留多选，其他会释放模型的详情页依照其原有选择生命周期。搜索只保留一组有界结果元数据供返回时复用，缩略图缓存仍可释放。详情与搜索结果的异步应用经过版本校验。
- 继续使用原有网易云会话和平台权限，未引入权限变更。列表仍沿用虚拟化行，保留当前背景页会使播放弹层打开时继续占用该页已经分配的模型内存。实际内存、延迟和帧率待 Windows 测量。

### 检查与 Windows 复测

- `python3 scripts/check_interface.py` 静态检查通过，覆盖共享曲目行的单击入口和双击、拖动、修饰键判定，覆盖 Esc 顺序与播放请求分配位置。核对 253 个 Slint 文件、702 条文案和 16 个语言目录。
- 改动的 Rust 文件通过 `rustfmt --edition 2024 --config skip_children=true --check`，暂存差异通过 `git diff --cached --check`。新增 Rust 用例覆盖本地和网易云迟到播放请求、队列编辑顺序、不同搜索历史条目的滚动和焦点，以及列表位置的缓存上限。Rust 用例、Clippy、Windows 编译和实际鼠标事件尚待 GitHub Actions 或对应实机环境验证。
- 发布任务分支后，手动运行 `.github/workflows/windows-x64.yml` 并核对构建 SHA。用合成文件和授权测试账号在产物上搜索，滚动到一个清楚的锚点，打开歌单并单击 A。从同一列表把 B 设为下一首，再追加 C。展开和收起播放详情中的歌词，打开队列后用 Esc 依次退出，沿历史回到搜索。核对 A 的进度连续、B 仍在下一首、C 位于队尾、搜索锚点和焦点恢复。
- 同一构建复测双击、Ctrl 和 Shift 多选、拖拽、右键、收藏与实体链接。模拟网络延迟后迅速切换两首歌和两次查询，核对旧请求没有覆盖最新曲目、队列、封面或结果。

阶段 05 为沉浸动效、歌词与自适应。切换到 GPT-6.3 Astra · Extra High 后续接。

## 阶段 05　沉浸动效、歌词与自适应

基于阶段 04 的 `ee949dae7103224e0ea418ce38aa8eb1f38484ad`，沿用 `codex/feng-bro-music-phase-01`。以下源文件相对 `src-build/FBNetodia/`，脚本和工作流相对仓库根目录。

### 行为与入口

- `crates/netodia-ui/ui/app-window.slint`、`layout/now-playing-bar.slint`、`views/now-playing-view.slint` 共用展开进度。正常转场 400 毫秒，按播放栏缩略图与详情占位的实际位置移动，关闭完成后卸载。宽窗左侧封面、右侧歌词或队列，暂停略微缩小封面。复用阶段 04 的播放引擎、队列和后方页面。
- 默认沉浸。播放详情的叶子按钮和设置中的外观页共用轻量开关。轻量模式停用流动、装饰性模糊和主要控件回弹，详情使用 150 毫秒淡入淡出。`crates/netodia-app/src/services/settings/interface.rs` 只保存用户选择的 `lightweight_motion`，自动降档不写回。旧版独立的背景样式开关仍需重启。若选择旧版模糊背景，轻量模式隐藏模糊层，后台仍可能生成该样式所需的缓存。
- `crates/netodia-app/src/library/lyrics/{lrc,netease}.rs` 保留增强 LRC 和已有网易云返回中的 YRC 逐字时间。无可靠逐字数据时使用原有逐行歌词，纯文本静态显示，空白、纯音乐及服务不可用保留各自状态。新安装及旧配置缺字段时默认展示歌词，保留已明确关闭的选择。本地曲目的在线歌词目录查询仍需主动开启，未增加平台接口、授权或账号操作。网易云实际能返回哪些歌词格式待授权环境确认。
- `crates/netodia-views/src/ui/now_playing/lyrics/` 按拖动预览、待确认跳转、引擎已听位置及播放快照的顺序定位，暂停后跟随已发布位置。`crates/netodia-engine/src/player/engine/backend/reads.rs` 增加非阻塞读取，锁忙或切换音轨时退回快照。未改音频实时回调。带时间的歌词可点击跳转，活动词使用下划线和加粗，邻近非当前行使用小幅水平偏移采样柔化。
- `crates/netodia-views/src/ui/now_playing/{source_change,motion}.rs` 对封面和歌词分别取消旧请求并检查代次，包含 A → B → A。大图在工作线程解码、缩放和取色，无图使用中性色。相同曲目更新图片时保留拖动状态。已启动的阻塞解码可在取消后收尾，返回值不得覆盖当前界面。
- `crates/netodia-views/src/ui/artwork_cache.rs` 将两个大图缓存各自的像素载荷限制为 3 MiB，并保留条目上限。大图与远程缩略图共享 128 MiB 在途解码估算额度，每源像素按 8 字节另加每项 2 MiB。单张超过预算时按缺图处理，部分 4096×4096 原图可能受影响。该额度不包括驱动、全部压缩数据或进程其他内存。隐藏后通过 `shell/tray_bridge.rs` 停止采样、流动、队列和歌词计时，撤销请求并在退场后清理大图和纹理。迷你播放器沿用原窗口和可见性判断。当前源码没有单独的桌面歌词窗口。
- `vendor/i-slint-renderer-femtovg/lib.rs` 在可见的沉浸详情播放中按需记录绘制至提交耗时。每 250 毫秒判断一次，连续 4 个超出屏幕预算的样本降一档，连续 16 个低于预算 60% 的样本恢复一档。无绘制样本不推断恢复。事件循环超过 300 毫秒也计作超负载，其他渲染器仅能按事件循环判断。低分辨率背景从 96×96、42 毫秒间隔依次降为 96×96、83 毫秒，48×48、166 毫秒，最后静止。歌词柔化随档位减弱，滚动按显示器刷新率调整。内部计时不覆盖完整 GPU 执行和呈现，不能用于断言实际帧间隔。

### 已完成的检查

- `python3 scripts/check_interface.py` 通过，核对 253 个 Slint 文件、705 个文案键、16 个语言目录、单一详情转场、可见性、时钟入口和异步请求保护。另检查 21 个修改过的 Slint 文件的括号和导入。源码检查不能验证控件几何、Slint 类型或真实交互。
- `python3 -B -m unittest discover -s scripts -p 'test_summarize_motion.py'` 的 3 个合成 CSV 用例通过，覆盖 P95、平均值、缺测和错误输入。对 33 个修改或新增的 Rust 文件执行独立的 `rustfmt --edition 2024 --config skip_children=true --check` 通过，暂存差异通过 `git diff --cached --check`。
- 已补充 Rust 用例，覆盖 UTF-8 歌词边界、损坏时间戳、回退与反向跳转、引擎锁忙、重复切歌、缺图、释放后迟到写入、解码预算和轻量配置恢复。`now_playing/tests/motion_tests.rs` 针对 60 Hz 输入连续 22 毫秒和 5 毫秒样本，另测零散尖峰、无样本、隐藏重置及 144/240 Hz 预算。这些用例尚未执行。仅允许由用户在 GitHub Actions 手动运行编译、Clippy 和 Rust 测试。

### Windows 复测与性能记录

分支发布后在 `.github/workflows/windows-x64.yml` 选择该分支并核对构建 SHA。使用同机、同数据集的原版和新版 Windows Release 各跑至少三轮，记录分辨率、缩放、刷新率、电源、CPU、GPU、内存、音频输出和渲染后端。低配核显、主流笔记本及高刷设备分开记录。

1. 使用合成或获授权曲目进行 A → B → A 快切，延迟 A 的首次返回。切换无图、损坏和超预算图片，连续反向展开收起，检查缩略图、背景、歌词及播放进度。测试同一首歌补图时的拖动预览。
2. 分别载入逐字、逐行、纯文本及无歌词样本。拖过首尾、暂停、反向拖动、点击定时行、滚动后再跳转。快速切换轻量模式并重启，再测最小化、托盘隐藏、迷你播放器和恢复。核查媒体键、队列和音频连续性。
3. 前台只取单进程、同一交换链、持续滚动或转场时段的 PresentMon `MsBetweenPresents`，剔除采集起点和跨时段间隔。后台播放与暂停各连续采样五分钟，按秒导出 `cpu_percent,gpu_percent` 两列，CPU 归一化到整机。通过独立音频录制或设备中断日志核对中断数。
4. 每轮可执行 `python3 scripts/summarize_motion.py --frames active.csv --background hidden.csv`，有独立证据后再传 `--audio-interruptions` 和实际次数。脚本只汇总预先筛选的数据。缺测项留空，未提供的中断次数保持 `null`。

| 指标 | 此次结果 |
| --- | --- |
| 1080p、60 Hz 活跃帧间隔 P95 | 未实测，目标 ≤20 毫秒 |
| 后台播放及暂停 CPU 五分钟均值 | 未实测，目标分别 ≤2% 和 ≤0.5% |
| 后台 GPU、工作集和私有提交 | 未实测 |
| 音频中断次数 | 未实测 |

下一阶段 06 为多平台登录、歌单与同步，继续使用 GPT-6.3 Astra · Extra High。先核对阶段 05 提交、工作区和授权边界。QQ 音乐、酷狗音乐、Spotify、汽水音乐目前仍只有官网跳转。

## 阶段 06　多平台登录、歌单与同步

基于本地任务分支 `codex/feng-bro-music-phase-01` 的阶段 05 提交 `74950ddd8acd0c6dc30ffe19bc1574fae3c3aaca`。阶段 06 的提交用 `git log -1 --format=%H -- docs/feng-bro-music/platforms.md` 核对。未推送，未触发 GitHub Actions。

[平台能力表、官方来源和复测步骤](platforms.md)按平台列出登录、搜索、歌单、收藏、增删歌曲、歌词、播放、混合与官网入口。QQ 音乐、酷狗音乐、Spotify、汽水音乐均未获授权，只有独立的官网入口。腾讯文档与汽水条款正文未核实。网易云沿用原接入，账号和资源的真实操作均未验证。没有跨在线平台联搜、混排、播放或同步。本地歌单当前只收录本机文件。

### 代码入口与决策

以下路径相对 `src-build/FBNetodia/crates/`。

- `netodia-app/src/platforms.rs` 声明产品能力上限，区分原始曲目编号和歌单的账号范围。`netodia-ui/ui/views/settings/pages/services-page.slint` 和 `netodia-views/src/ui/callbacks/mod.rs` 连接四个固定官网地址。
- `netodia-app/src/cloud.rs` 与 `netodia-views/src/ui/settings/netease_account.rs` 保留扫码、手机或邮箱加密码登录。隔离扫码轮询客户端，取消及过期后清空二维码，校验账号后才发布登录。系统凭据库使用本应用的账号选择项及按用户编号隔离的会话项。凭据写入失败时提示仅保留于内存。认证失效会取消账号任务，资源级拒绝不作为整个会话失效处理。
- `netodia-net/src/netease/client.rs` 读取歌单的所有者和明确的订阅状态。`netodia-app/src/cloud/membership.rs` 对收藏操作串行核验，写前读取，已达目标则跳过。单曲喜欢、专辑收藏和歌单订阅写入均只尝试一次，超时后依靠回读确认。回读不确定时报告失败。没有增加平台接口、代填开发者凭据或线上曲目增删权限。
- `netodia-views/src/ui/playlists/callbacks/sync.rs` 实现刷新和两次确认。歌单、账号、会话与所有者必须匹配。歌单曲目只读。手动刷新重读详情及单曲喜欢状态。本地编辑、拖入、排序、封面和智能规则由本地来源检查保护。文件可用性检查在后台执行。
- `netodia-app/src/cloud_playback.rs` 与 `netodia-app/src/library/playback.rs` 保护切源时的原队列。切到网易云时只尝试选中歌曲，切到本地时先在后台打开并预缓冲指定文件。退出账号时按来源移除云队列项，保留本地曲目和位置。同一来源的正常跳过、随机和循环规则沿用原引擎。

### 性能与权限影响

- 收藏和自建歌单从连续拉取全部页面改成每页 30 条原始记录，按需继续。重复页请求合并，过时页取消，失败后再次请求至少间隔 2 秒。刷新错误保留上次快照。已打开歌单仍按既有接口批量补齐全部歌曲，大歌单的首屏延迟和内存待测。
- `netodia-views/src/ui/remote_covers.rs` 为可见歌单卡片按会话建立缓存。并发上限 6，单次响应上限 1 MiB，失败缓存 30 秒。32 张 384 × 384 的 RGB 缩略图约占 13.5 MiB，这是像素上限估算，不包含下载、解码中间缓冲或渲染器占用。退出时取消该会话任务。
- 写入前验证账号及状态，写入后回读，会增加请求成本。专辑集合查找按页进行，超出扫描上限或分页异常时拒绝推断不存在。没有测量真实配额、延迟、帧间隔、内存峰值及音频中断。

### 检查与交接

- `python3 scripts/check_interface.py` 通过，覆盖 253 个 Slint 文件、714 个文案键和 16 种语言。另检查 4 个变更界面文件的括号、导入及文案一致性。
- `python3 -B -m unittest discover -s scripts -p 'test*.py'` 共 10 项通过。新增的 `scripts/test_platforms.py` 包含 5 项源码约束检查和 2 项使用实际迁移及合成数据的 SQLite 测试。原有 3 项为性能统计脚本用例。另通过合成 SQLite 旧库导入、WAL、完整性与外键复查。
- 独立运行 `rustfmt --edition 2024 --config skip_children=true --check`，36 个变更 Rust 文件通过。暂存差异使用 `git diff --cached --check` 核对。源码与格式检查无法验证编译、Slint 类型或运行时行为。
- 已补 Rust 测试覆盖同名与大编号、账号切换、旧二维码、缺失权限、确认丢失、重复写、分页取消、缺失文件切源和退出后保留本地队列。Rust 测试、Clippy、Windows 构建及设备测量尚未运行。使用授权测试账号及可丢弃歌单复测手机端刷新、权限撤回和写入回读。未使用任何真实账号。
- 阶段 06 到此暂停。下一步为阶段 07「性能验收与 Windows 便携包」，配置为 GPT-6.3 Astra · High。收到确认后核对分支和提交，再处理性能验收与工作流。保留 `.github/workflows/windows-x64.yml` 为用户手动触发。阶段 07 后由用户在 GitHub Actions 编译，核对提交、产物和 SHA-256。

## 阶段 07　性能验收与 Windows 便携包

接续 `codex/feng-bro-music-phase-01` 的 `60e073bea7c66fa40fb8d5307c0bece97f8ef801`，开始前工作区干净。用户已确认 GPT-6.3 Astra · High。阶段 07 的本地提交可用 `git log -1 --format=%H -- docs/feng-bro-music/windows-validation.md` 取得。**待用户在 GitHub Actions 编译**。

### 复核与改动

- 针对第一阶段源码导入的疑问，新增 `scripts/check_import.py`。从原提交直接读取三段源码，核对归档 SHA-256 与导入树中每个 Git 文件对象，1,657 个文件、36,614,258 字节全部一致。保留既有提交及后续各阶段修改。
- Windows 工作流保留手动触发和只读仓库权限。使用 Windows Server 2025，核对实际检出 SHA、干净工作区、MSVC、Windows SDK 和 Rust 主机。先跑离线检查，再跑锁定的元数据、格式、Clippy、完整工作区测试和 Release 编译。出错保留步骤日志，不上传不完整目录。
- 原 Windows 作业跳过的 `headless_scan_persists_track` 移至 `netodia-app/src/state/tests/headless.rs`，通过测试混音器和离线账号进入共享后端初始化，沿用实际扫描器和数据库断言。宿主输出设备和系统凭据库不在该测试覆盖内。正常启动继续使用真实设备与原有账号初始化。
- `scripts/windows_portable.py` 只允许在手动 Windows Actions 环境准备便携目录。校验 PE32+ AMD64、中文说明、对应提交的源码入口、第三方声明、文件清单及 EXE SHA-256。暂存副本通过隔离的版本和日志路径检查后，由 GitHub 上传单层 ZIP。摘要记录下载入口与两种摘要。没有新增自动发布。
- `scripts/measure_windows.ps1` 与 `scripts/windows_bench.py` 用于采集、生成万首合成曲库、逐场景比较三轮以上测试结果。采集器独立于播放器，未加入实时音频或 UI 路径。详见[Windows 验收记录](windows-validation.md)和[平台能力表](platforms.md)。

### 实际检查结果与限制

- `python3 -B scripts/check_import.py` 和 `python3 -B scripts/check_interface.py` 通过。`python3 -B -m unittest discover -s scripts -p 'test*.py' -v` 共 17 项通过。已生成并检查 10,000 个唯一的 1 秒合成 PCM WAV 文件，合计 160,440,000 字节，未纳入 Git 或便携包。
- 独立 rustfmt 1.97.0 对工作区 crates 下 939 个 Rust 文件运行 `--edition 2024 --config skip_children=true --check` 通过。actionlint 1.7.12 校验外层工作流，PowerShell 7.7.1 解析全部内联步骤和采集器，并用模拟计数器检查 CPU 归一化、进程筛选和 CSV 写出。以上检查未编译或打包。
- 工作区没有 Windows 桌面与真实音频设备。未执行 Cargo、Clippy、Rust 测试、真实 EXE 启动、授权账号读写或 30 分钟压力测试。当前没有原版和改版的性能数值、产物或 EXE 摘要。四个新增平台仍只跳转官网。
- 交接时 GitHub 的 `main` 为 `99f8524731730678ebbde7c96134485b2eabee3e`。远端尚无开发分支，HTTPS 推送预检缺少有效写入凭据。需将本地七阶段提交保留在同一分支并推送，核对远端 SHA 后，再由用户手动运行 [Windows x64 工作流](https://github.com/CN-XZF/FBNetodia-build/actions/workflows/windows-x64.yml)。成功后在该次运行的 Artifacts 下载 `FengBroMusic-Windows-x64`。失败则按运行链接、SHA 与首个错误复查，不在本地代跑编译。
