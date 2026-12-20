# Windows x64 验收记录

阶段 07 已完成源码和离线检查。**待用户在 GitHub Actions 编译**。尚无对应的 Windows 成功运行、便携包、EXE 哈希、Windows 设备数据或授权平台实测。验收表中的空缺不能按零或合格处理。

## 版本和证据

| 检查对象 | 结果 | 边界 |
| --- | --- | --- |
| 阶段 01 源码导入 | 原始分片 SHA-256 与原工作流相符。归档中 1,657 个文件共 36,614,258 字节，逐项匹配导入提交 | 验证内容和路径，不证明能构建 |
| 阶段 06 交接 | `60e073bea7c66fa40fb8d5307c0bece97f8ef801` 属于当前分支 | 包含此前五阶段 |
| 界面和文案 | 253 个 Slint 文件、714 个文案键、16 种语言通过检查 | 未编译 Slint，未检查真实布局 |
| 离线测试 | Python 共 17 项通过。覆盖 SQLite 约束、界面调用限制、性能计算、工作流次序、PE 头及意外文件拒绝 | 使用合成输入，未生成可执行文件 |
| 格式与流程 | 939 个工作区 Rust 文件通过独立 rustfmt。actionlint 1.7.12 和 PowerShell 7.7.1 语法解析通过 | GitHub 托管 Windows runner 尚未运行 |
| 数据与采集 | 10,000 个不同的 WAV 通过格式及内容唯一性检查，共 160,440,000 字节。模拟计数器检查通过 | 未在播放器载入、滚动或计时 |
| 网络服务 | 详见[平台能力表](platforms.md) | 真实账号登录、订阅、权限撤回、音质和跨设备刷新待验证。四个新增平台仅跳转 |

使用完整 Git 历史运行以下离线检查。第一条读取历史中的三段归档和原始导入树，不解压或改写工作区。浅克隆缺少历史时，跳过第一条并注明原因。

```sh
python -B scripts/check_import.py
python -B scripts/check_interface.py
python -B -m unittest discover -s scripts -p 'test*.py' -v
git diff --check
```

## Windows 构建与便携包

1. 在 GitHub 核对 `codex/feng-bro-music-phase-01` 已可见，且最后提交与交接 SHA 一致。打开 [Windows x64 工作流](https://github.com/CN-XZF/FBNetodia-build/actions/workflows/windows-x64.yml)，选择 **Run workflow** 和该分支。若无按钮，检查仓库写权限、Actions 设置，以及默认分支是否含同路径的手动工作流。
2. 核对运行摘要中的检出 SHA。工作流只在手动触发的 Windows MSVC 作业中执行编译。先检查 MSVC、SDK、Python 及锁定的 Rust 工具链，再依次执行锁定元数据检查、格式检查、Clippy、完整工作区测试和 x64 Release 构建。准确命令见[工作流](../../.github/workflows/windows-x64.yml)。无声卡扫描测试使用测试混音器、隔离目录和取消联网的会话，覆盖原扫描断言。宿主声卡初始化另行实测。
3. 构建阶段检查 `src-build/FBNetodia/target/x86_64-pc-windows-msvc/release/FengBroMusic.exe` 的 DOS 签名、PE 偏移、AMD64、PE32+、可执行标志及节表范围。只接受 EXE、`LICENSE`、`licenses/` 下六个许可和署名文件、`使用说明.txt`、`SHA256.txt`。字体、托盘图标、程序图标及翻译随程序编入，解压后仍要在无源码目录的机器验证资源。私有配置、缓存、令牌、测试曲库及日志不进入便携目录。
4. 工作流在新目录中对暂存 EXE 执行 `--version` 和 `--logs`，检查版本、隔离日志目录和文件清单。校验失败即停止。成功后由 upload-artifact 对目录压缩一次，保留 7 天。运行页面 **Artifacts** 下选择 **FengBroMusic-Windows-x64** 下载。下载名为 `FengBroMusic-Windows-x64.zip`。工作流摘要分别记录 EXE 和 ZIP 的摘要。
5. 在新的可写目录完整解压。对 EXE 运行以下校验，并与该提交的工作流摘要交叉核对。不要将 ZIP 摘要用于 EXE。

```powershell
$actual = (Get-FileHash .\FengBroMusic.exe -Algorithm SHA256).Hash
if ((Get-Content .\SHA256.txt) -ne "$actual  FengBroMusic.exe") { throw 'EXE 校验失败' }
```

| 干净 Windows 用户的功能复测 | 预期 | 本次 |
| --- | --- | --- |
| 无开发工具的环境启动，查看关于、托盘和许可 | 品牌、字体、图标、署名与许可证完整 | 待测 |
| 分别从空目录和合成旧库启动 | 可全新开始或导入，原目录和音乐文件不变，缺失文件有提示 | 待测 |
| 单击播放、快切、暂停、拖动、返回、切源失败 | 不重复触发，保留正确队列，媒体键与音频连续 | 待测 |
| 逐字、逐行、纯文本和无歌词 | 展开收起无错图，轻量模式重启后保留，暂停和拖动准确 | 待测 |
| 音质菜单与输出 | 对比请求档位、返回音源与设备输出，另测双声道和 5.1 | 待测 |
| 最小化、托盘、迷你播放器、桌面歌词与退出 | 可见区域正常更新，隐藏时停止多余绘制，退出后进程结束 | 待测 |
| 云歌单与独立官网入口 | 按[权限复测步骤](platforms.md)执行，未授权时不写真实账号 | 待测 |

出现失败时保留运行 URL、检出 SHA、首个失败步骤、工具版本和脱敏错误。相同 runner 上旧版也有的错误先按基线问题排查。只有新版出现的错误按改动定位。工具链下载、Git 依赖访问、磁盘和设备缺失单列环境问题。修复后由用户对新 SHA 重新触发。

## 性能对照

阶段 01 基线为 `91db42eeb05f91ec0d8009fd041cd98bd218b431` 的 FBNetodia Release。使用实际 GitHub Actions 生成的原版与改版，分别登记完整 SHA。基线缺失时保留待测状态。每个设备、分辨率、缩放、刷新率、电源、曲库、音频输出和渲染后端组合各自比较，新旧各至少三轮。预先固定测试顺序与预热时长，单独记录首次设置或迁移。除冷启动外，先完成导入和扫描，稳定 60 秒后采样。

| 主流 1080p、60 Hz 指标 | 参考值 | 阶段 01 | 阶段 07 |
| --- | --- | --- | --- |
| 冷启动至可交互 | ≤2,000 ms | 待测 | 待测 |
| 暂停、常规播放、沉浸播放的稳定工作集 | 分别 ≤120、200、300 MB | 待测 | 待测 |
| 后台播放、暂停闲置五分钟平均 CPU | 分别 ≤2%、0.5% | 待测 | 待测 |
| 活跃滚动帧率和帧间隔 P95 | 目标 60 FPS，P95 ≤20 ms | 待测 | 待测 |
| 输入到可见反馈 P95 | ≤100 ms | 待测 | 待测 |
| 私有提交、GPU、工作集峰值、长时增量 | 报告原始数值和曲线 | 待测 | 待测 |
| 声音中断次数 | 独立记录，不以卡顿或缺测推断 | 待测 | 待测 |

### 建立可复核的输入

使用独立的 Windows 测试用户，避免系统凭据库与日常账号共用。基线使用 `NETODIA_DATA_DIR`，改版使用 `FENGBROMUSIC_DATA_DIR`，分别指向不同的新绝对目录。以同一测试源加载两个版本。以下命令在仓库根目录使用 Python 3.11 以上版本与 PowerShell 7 执行，只涉及测试数据或测量。

```powershell
python scripts/windows_bench.py --fixture D:\FBM-Lab\tracks
Get-Process -Name FengBroMusic
pwsh -File scripts/measure_windows.ps1 -ProcessId 1234 -Seconds 300 -OutputCsv .\candidate-1.csv
python scripts/windows_bench.py --compare .\runs.json > comparison.json
```

- 将 1234 替换为当前播放器 PID。创建曲库的命令只需执行一次，目标目录必须不存在。生成 10,000 个每首 1 秒的低幅单声道 8 kHz PCM 文件，供滚动、快切和回收压力测试。常规播放及音质验证另用同一组较长且获授权的音频与封面。
- 每个场景单独记录。采集器约每秒写入一次，拒绝覆盖已有 CSV。CPU 由进程 CPU 秒差除以实测墙钟间隔与整机逻辑处理器数。工作集和私有字节分别来自进程计数器，MB 按 1,000,000 字节换算。GPU 为该 PID 最忙引擎的利用率，无法取得时留空。五分钟后台测试至少采样 300 秒，稳定工作集至少 60 秒。采样间隙大于 3 秒或密度不足时重新采集。保留原始 CSV 观察曲线。
- `startup` 以冷启动进程创建到主窗口首次可响应且反馈可见为区间，使用 ETW 或同步录像。每轮填写 `startup_ms`。单独发起的版本查询无法测量界面启动。
- `scroll` 用 PresentMon 留下同一 PID、同一交换链的单段活跃滚动，去掉采集起点跨段间隔，保留至少 60 个正值。每轮用 `frames` 指定包含 `MsBetweenPresents` 的 CSV。输入场景 `input` 另用高速录像或同一时钟的输入和呈现标记，每轮用 `events` 指定带 `feedback_ms` 列的 CSV，至少 20 个独立事件。P95 使用最近秩。
- 资源场景为 `idle`、`playing`、`immersive`、`hidden-playing`、`hidden-paused`、`mini`、`desktop-lyrics` 和 `stress`，每轮用 `samples` 指定 CSV。通过独立录音或设备中断事件核对后才可填写 `audio_interruptions`。没有计数时省略该字段。
- 长测先载入万首歌单并滚动预热，持续至少 1,800 秒。每分钟重复滚动列表、快切、打开关闭歌词、展开收起，保持新旧版动作顺序一致。记录首尾各 30 秒资源中位数差、峰值、峰值时刻、离开页面后的回落和音频中断。退出账号前后检查封面与队列清理。
- 低配核显观察自动降档、恢复及手动轻量优先。主流笔记本分别接电和用电池。高刷电脑在原生刷新率和 60 Hz 各测一组，避免把 60 Hz 目标直接用于高刷结论。

### 比较文件

将下列结构保存为 `runs.json`。替换尖括号里的环境信息和提交，文件名相对于该 JSON。示例只展示字段，不包含实测值。每次只填一种场景和一种设备条件。

```json
{
  "scenario": "hidden-playing",
  "profile": {
    "system": "<Windows 版本及设备>", "cpu": "<型号>", "gpu": "<型号和驱动>",
    "ram": "<内存容量>", "resolution": "1920x1080", "scale": "<缩放>",
    "hz": 60, "power": "<电源模式>", "dataset": "<曲库及数量>",
    "audio_format": "<格式及采样率>", "output": "<设备和输出模式>", "renderer": "<渲染后端>"
  },
  "baseline": {
    "commit": "91db42eeb05f91ec0d8009fd041cd98bd218b431",
    "runs": [{"samples":"base-1.csv"}, {"samples":"base-2.csv"}, {"samples":"base-3.csv"}]
  },
  "candidate": {
    "commit": "<本次 Actions 检出 SHA>",
    "runs": [{"samples":"candidate-1.csv"}, {"samples":"candidate-2.csv"}, {"samples":"candidate-3.csv"}]
  }
}
```

报告保留逐轮值、中位数、峰值、超标轮次和中位数差。缺测项保留 null。稳定工作集比较各轮中位数，另报峰值。只有参考分辨率与刷新率启用目标判断。若有异常，附可复现操作、时间戳和证据，区分观测与原因推断。工作集持续上升时检查封面及详情缓存回收，隐藏 CPU 偏高时检查时钟和重绘，帧间隔异常时对照事件循环、解码任务和 GPU 数据。音频中断优先核查设备变化和缓冲事件。实际超标项和根因均待实测。
