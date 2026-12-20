# Feng Bro Music 旗舰版 A 交接

## 阶段 01：锁定起点并复现现状

- 复核日期：2026-12-20（UTC）
- 工作分支：`codex/flagship-core`
- 远端 `main`：`963d0757520d3e8c1f4e2288aea2a01f46f0f31c`
- 集成提交：`063a24894314a41430a4ed2ac43311b427fbee72`（远端 `codex/fbm-integration`）
- 阶段 02 开始时复核并纠正了阶段 01 的历史判断。`git merge-base origin/main 063a248` 返回 `963d075`，`git rev-list --left-right --count origin/main...063a248` 返回 `0 4`。集成提交已包含 `633e163` 与 `963d075`，另有 `34f46a9`、`df4df18`、`4b1c5c5`、`063a248`。这四个提交覆盖 19 个文件，包括统一服务表、服务入口与歌单界面、旧扫码请求隔离和四家平台的核查记录。
- 阶段 01 从 `origin/main` 创建独立分支。阶段 02 将该分支快进至 `063a248`，以该 SHA 作为 A、B 的共同源码基线。B 需要回传其基线与接入提交。

## 现状证据

- **平台与服务边界**：`src-build/FBNetodia/crates/netodia-app/src/platforms.rs` 定义 Local、NetEase、QQ Music、Kugou、Spotify、Qishui 及操作许可。后四家仅允许 `Website`；网易云保留登录、搜索、歌词、播放及受账号/资源条件限制的库操作。`TrackKey` 保存来源和原始字符串编号；`PlaylistKey` 保存来源、账号和编号。实现有单元测试源码，但本阶段未运行测试。
- **网易云账号恢复**：`netodia-app/src/cloud.rs` 包含 keyring 会话读取、待恢复会话和 `restore_session`，以会话代次隔离请求；`cloud_playback.rs` 有恢复云队列的入口。属于源码存在，尚未进行实际账号验证。
- **基础队列**：`netodia-app/src/library/queue.rs` 提供本地导入队列、添加/插入/移动/删除、持久化播放队列恢复等入口。云端播放另在 `cloud_playback.rs`。目前没有跨平台统一队列契约或临时点播返回原队列能力的阶段 02 交付证据。
- **旧库导入**：`netodia/src/boot/legacy_import.rs` 调用 `netodia-store/src/database/legacy_import.rs`，启动入口为 `netodia/src/main.rs`。本阶段只确认调用链和文件存在，未执行导入模拟。
- **四家授权核查登记**：以下平台的应用内登录、搜索、歌单读取、收藏、增删、排序、歌词、试听、整曲播放和会员音质保持关闭。

| 平台 | 当前状态 | 仓库证据与缺口 |
| --- | --- | --- |
| QQ 音乐 | 仅官网 | [核查记录](../providers/qqmusic.md)。Windows 点播授权、用户流程与配额待确认。 |
| 酷狗音乐 | 仅官网 | [核查记录](../providers/kugou.md)。背景音乐 SDK 的适用范围与 Windows 点播授权需分别确认。 |
| Spotify | 仅官网 | [核查记录](../providers/spotify.md)。聚合场景许可、用户范围及客户端播放权限待确认。 |
| 汽水音乐 | 仅官网 | [核查记录](../providers/qishui.md)。抖音身份、汽水曲库和播放权益需分别确认。 |

## 文件归属与依赖

- A：`netodia-app`、`netodia-engine`、`netodia-store`、账号/播放服务、`netodia/src/boot`、公共契约、依赖清单、迁移及本文件。
- B：桌面 UI、动效、性能验收文件；本阶段没有改动 B 的文件。
- 阶段 02 开始时，用户已明确确认 GPT-6.2 Sol · High。

## 检查、限制与回退

- 阶段 01 完成远端读取、差异与源码入口核查。账号、播放、导入仅有源码证据。

## 阶段 02：确定共享接口与最小播放流程

- 共用基线为 `063a24894314a41430a4ed2ac43311b427fbee72`。A 交付 [契约 v1](contract-v1.md) 与 [合成样例](fixture-v1.json)。同号曲目、加载、空结果、过期会话、只读和播放失败均可用样例核对。
- A 源码改动在 `netodia-app/src/flagship.rs`、`flagship_tests.rs`、`lib.rs` 和 `library/playback.rs`。本地单曲入口复用现有音频准备、播放请求代次与底栏发布通道，提供实际播放状态和本地队列快照。存储结构、依赖和迁移无变更。
- 通过界面静态检查（253 个 Slint 文件、714 条文案键、16 个语言目录）、18 项 Python 离线检查及 JSON 样例一致性校验。Rust 测试源码覆盖本地输入发布到现有底栏通道、同号分流、过期请求和解码准备失败。待运行 Rust 测试，并在 Windows 验证选中本地歌曲后打开网易云歌单，核对底栏曲目、队列、进度和音频连续性。
- A 提交以本节所在提交及会话中的完整 SHA 为准。GitHub HTTPS 推送预检缺少凭据，交接使用基于 `063a248` 的 Git 补丁。B 在同一源码基线上应用补丁后核对字段，并回传接入 SHA 与验收结果。
- 回退可在独立分支撤销阶段 02 的交付提交。后续依赖 B 核对契约与完成最小路径联调，再进入阶段 03。
