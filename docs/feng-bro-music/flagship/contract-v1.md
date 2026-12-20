# 旗舰版共享契约 v1

接口位于 `netodia_app::flagship`，常量为 `CONTRACT_VERSION = 1`。此版本供 A、B 核对 Rust 和 Slint 的字段及交互，合成 JSON 可直接用于界面样例。JSON 字段名和状态仅用于样例，Rust 类型为当前接口。阶段 03 至 04 为现有契约增加了实际调用入口。

| 数据 | 字段与约定 |
| --- | --- |
| 曲目 | 复用 `TrackKey { platform, original }`，保留字符串 ID。样例的两首曲目都叫「合成曲目」，原始 ID 都是 `"42"`，来源不同。Slint 回传完整键。 |
| 歌单 | 复用 `PlaylistKey { platform, account, original }`。账号采用提供方的原始字符串 ID，本地歌单在后续接入时用空字符串表示无账号。网易云歌单曲目只读，订阅权限单独判断。 |
| 来源 | `SourceScope::Local` 或 `NetEase { account, generation }`。网易云游客的 `account` 为空，仍带会话代次。四家官网服务继续走 `platforms::SERVICES`。 |
| 搜索 | `SearchRequest { id, keyword, sources }`。更换关键词或筛选范围时分配新 ID。每组使用 `request_id` 和 `source` 回填，并用 `belongs_to` 同时复核当前请求与实时账号作用域。重复查询同一关键词也使用新 ID。 |
| 组状态 | `Loading`、`Ready { tracks, next_page }`、`Failed(reason)`。空列表是 `Ready`。`next_page` 是本次查询、本来源的可选不透明令牌，每组同时只申请一页。迟到或失效的响应丢弃，失败只重试对应组。 |
| 队列 | `QueueRef { source, revision }` 和 `QueueSnapshot { queue, playlist, entries, current_occurrence }`。每个条目包含 `occurrence` 和 `TrackKey`。出现编号只在该队列版本下有效，按播放顺序排列，与搜索列表行号无关。 |
| 播放状态 | `PlaybackSnapshot` 提供实际曲目、活动队列引用、位置与时长（毫秒）、音量（0–100）、静音、重复和随机模式，以及可选返回点。底栏沿用现有 `PlayerSinks.view_model` 与位置事件。完整本地队列用 `local_queue_snapshot` 按需读取；旧云队列没有经验证的账号归属，当前适配器只公布其实际曲目。 |
| 请求结果 | 按请求显示 `Preparing`、`Started`、`Superseded` 或 `Failed(reason)`。请求失败与已有曲目的播放状态可以同时显示。过期结果不能以失败或成功覆盖更新的请求。 |

权限先用 `Platform::allows` 检查，再由服务复核账号与资源。官网跳转不建立应用会话。Rust 和 Slint 之间传递可能超出 32 位的原始 ID、请求号或代次时，用字符串表示，避免窄化或按标题合并。UI 保留用户选中的筛选范围，与播放器实际来源分别取值。

## 播放入口与命令

- `StartLocal` 调用 `start_local_track(&state.playback_ctx(), &track)`。Rust 事件回调先调用，再启动返回的 future，保证在异步查库前预订播放请求。只接受合法的本地键。单曲成功准备后替换为一首歌的队列，并发布到现有播放器。缺曲、无法解码或请求失效时保留原队列。
- `Resume`、`Pause`、`Previous`、`Next`、`Seek` 继续走现有底栏传输入口。对网易云恢复与拖动保留现有回调里的专用处理。
- `library::search::search_group(&state, &request, &source, next_page, &cancellation)` 返回分组状态及可选的单来源详情行。「全部」保留完整来源范围，服务仅对允许 AggregateSearch 的来源发起查询，当前只有本地。网易云可单独搜索，暂不参与联合查询。保留完整 sources，禁止把联合请求拆成单来源绕过检查。各组检查 `belongs_to` 后回填。一次查询的各组共用取消令牌，换词、换筛选、离开页面时取消。在请求生命周期结束后丢弃 `SearchFailure::Cancelled`，无需提示重试。网易云组超时 12 秒。单组重试沿用当前查询，分页令牌只回传给生成它的组。
- `PlayOnce` 调用 `play_once`，点播结束或按下一首推进原队列一次。准备失败保留原曲，再次点播沿用原返回点。若原条目已移除且无法确认后继，会停止。恢复时先载入原队列，再载入可确认的临时曲目。涉及网易云的临时资料按账号保存，验证该账号后才恢复。
- `PlayGroup` 调用 `play_search_group`，播放已加载的该组结果，并保留其它来源的上次队列。B 调用时传入当前请求和该组快照；若已加载多页，传入合并后的可见结果。
- `ContinueSource` 调用 `continue_source`，从备份在该来源和账号下的队列继续。来路和去路的准备与提交均由 A 处理。已有暂停、拖动、取消云加载等走原有底栏入口，通用 `Cancel` 的请求映射仍待 B 与 A 对接。

## B 核对路径

1. 加载 [合成样例](fixture-v1.json)，同时展示本地和网易云两组。核对加载、空结果、过期会话和只读歌单状态。切换来源时保留关键词。
2. 在可运行版本中导入本地测试音频，向适配器传入实际分配的本地键。观察底栏收到同一曲目后切到已加载的网易云歌单，确认队列、实际来源和音频不受浏览动作影响。JSON 中的合成 ID 不用于真实联网请求。
3. 向本地入口传入网易云的同号键，预期为 `Denied`。覆盖本地文件缺失和后一次选择超越旧请求，预期原队列保持可用。
4. 回传 B 的基线与提交、已接字段、缺少的字段、对应调用点和实际结果。Rust 测试覆盖 A 的底栏状态通道，Slint 导航与音频连续性需要联调验证。
