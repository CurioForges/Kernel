# Issue #57 实施审计

以 GitHub 与正式 Gitea 主干 `24f7104e6cb5936b6423c1841d6ad5d301939905` 为基线。工作分支从 `deb932206da60849a9b78bfefa64c35645960263` 开始。按 `git ls-files src 'sdk/*'` 枚举 90 个受版本管理的文件，逐路径搜索固定数字、容量与信道、并发准入、拒绝与淘汰、超时、分页与批次、回收，然后追踪候选的生产者、权威状态和消费者。测试、示例、许可证和包装元数据也列入扫描目录，运行时判定以下表所列入口为准。位置使用文件与符号，避免把基线行号当成当前行号。

## 工单实例与追加清理

| 项目 | 位置与触发 | 权威、下游与处理 | 回归证据 |
| --- | --- | --- | --- |
| A01 | `src/router.rs` `handle_outbound_message_inner`，去重前遇到 1024 以上原始目标 | 取消目标数拒绝。仍要求非空并按首见顺序去重，逐目标用原业务契约检查。完整列表随各子信封发送 | `unit::identity::fanout_passes_the_old_target_bound_and_preserves_first_seen_order` |
| A02 | `src/services/ledger.rs` `try_allocate_submission`，原单次 1024 子身份 | Ledger 分配所有子 ID 后 Router 才投递。去重只借用目标名，避免在检查集合中复制每个名字。子信封的完整列表和数据属于公开契约，物理编码仍按每个实际送达的信封计费 | 同 A01，外加 A03 的 Ledger 定向用例 |
| A03 | 同一入口，原 65536 活跃行在尝试重放前拒绝 | 移除数量准入。账本活行、发布绑定、终态审计与连接去重仍由原模块管理。`QueryRuntime.ledger.submission_capacity` 保留键并返回 `null`，示例同步更新 | `live_ledger_crosses_the_old_admission_limit_and_reclaims_terminal_rows` 在 65536 活跃行时新增并重放，之后收敛与退役 |
| B01、B02 | `src/services/observer.rs` `subscribe` / `emit`，原 64 条及 64 订阅者 | 非等待的异步交接继续由 Observer 排序、下游 Router 选择订阅代际。历史 256 KiB 单条门槛只决定是否保留历史 | `live_subscribers_keep_events_outside_the_history_window`，66 个订阅者、迟读 70 条、额外大事件 |
| B06、B07 | `src/services/logs/logging.rs` `subscribe` / `broadcast`，原 128 条、64 订阅者、64 KiB 实时预过滤 | 保留持久日志先入 WAL、实时分发、订阅过滤和断开清理。实时大小交给公共 IPC 边界 | `log_fanout_keeps_slow_and_additional_subscribers`、`queued_live_records_do_not_delay_persisted_history` |
| C01 | `src/router.rs` `control_inflight`，原第 33 个生命周期请求返回 `supervisor_busy` | 全局计数只供停机等候。请求仍在来源 gate 外执行，真实每域操作锁与线程创建失败路径仍由既有模块负责 | `lifecycle_workers_cross_old_admission_limit_and_wait_on_the_domain_lock`，35 个请求同时等待同一个受控域锁，释放后都终结 |
| C02 | `src/supervisor/mod.rs` `DomainSupervisorInner::ensure`，原第 1025 个新受管域失败 | 仅移除目录数量限制。规格有效性、同 ID 操作互斥、注册表所有权和进程回收仍由 Supervisor 保证 | `registry_accepts_more_than_1024_managed_specs_without_spawning`，通过现有登记入口、零域进程 |
| C03 | `src/frontend/control.rs` `accept_loop`、`src/edge/endpoint.rs` `ControlListener::bind` | 移除 16 会话等待以及 Windows 17 个命名管道实例参数，使用 Windows 原生 `PIPE_UNLIMITED_INSTANCES` 和 Unix 原生 listener。保留令牌、OS 连接语义、每会话线程、断开和停机 join | `control_serves_more_than_sixteen_concurrent_sessions_and_closes_them`，17 条活动会话先收到响应，然后验证关闭 |
| D01 | `src/services/outbox.rs` `enqueue_transient` / `take_event` / `acknowledge`，`src/router.rs` 异步扇出 | 256 KiB / 1024 条成为转入既有临时 SQLite 的阈值。SQLite 用同一代际连接和 `frames` 表；按 lane、seq、row ID 查询。普通观察帧先内存后临时行，新帧在该 lane 仍积压时继续入库。快照独立合并，回执与业务调度顺序保留。SQLite 上写失败进入既有代际故障收敛。遥测和通知先选中现有代际，再交异步扇出，源帧锁内不做观察溢出 I/O | `event_window_spills_in_order_and_resumes_in_memory`、`event_item_window_spills_and_generation_close_discards_its_temporary_rows`、`latest_domain_state_does_not_evict_observations`、`sustained_durable_backlog_does_not_starve_live_events`、三端系统事件测试 |
| D02 进度 | `src/services/logs/logging.rs` `reinject_from`，原 1024 活动键和 64 KiB 条目导致活动表提前漏项 | `QueryProgress` 从当前活动表读取，键应随终态及拥有代际退出回收。移除数量和条目大小预过滤。普通日志历史页保持原预算 | `progress_keeps_live_keys_past_the_old_count_and_size_limits` |
| D02 排序待办 | `src/services/storage/indexes.rs` `can_queue_order` / `queue_order`，原 64 个待发现排序请求 | SQLite 以唯一键持有索引维护请求。原先查询能返回，但超出 64 的待办从未登记。移除该待办容量，保留按键去重、字段发现、维护消费和查询结果契约 | `storage_order_registry_tracks_only_discovered_fields_and_sort_shapes`，第 65 项字段被发现后无需重发即可创建索引 |
| E01 | `sdk/python/atelier_sdk/__init__.py` `send` / `_remember_orphan` / `_receive_result` | 移除 4096 FIFO。按 seq、目标和真实回执认领，全部目标取得身份后移除 seq，释放无人等待的孤立终态结果，关闭时释放连接状态。未写入帧不登记为孤立提交 | `test_orphans_survive_old_limit_and_release_on_receipts_and_shutdown` 和晚到回执测试 |
| E02 | `sdk/nodejs/index.js` `send` / `_rememberOrphan` / `_receiveResult` | 同 E01。编码错误清除未提交条目，等待结束即取消本地计时器 | `orphans survive the old limit and release on receipts and shutdown`、编码失败用例 |
| E03 | `sdk/rust/src/lib.rs` `SubmissionGuard` / `receive_receipt` / `close_transport` | 同 E01。写入槽仍通过 Tokio 异步等候。提交 guard 区分已把 ID 交还调用方与仍孤立的关联，保留已经等待的真实结果 | `orphans_survive_old_limit_and_release_on_receipts_and_shutdown`、`blocked_writer_has_bounded_queue_and_shutdown_wakes_all` |

## 保留的边界与回收

| 所在路径 | 作用、触发和权威归属 | 去留依据 |
| --- | --- | --- |
| `src/core/protocol.rs` `MAX_IPC_FRAME`、`MessageReceipt::fit_ipc_frame`，`src/supervisor/mod.rs` `pump_lines` / `write_frame`，三端 SDK 终态编码器 | 16 MiB 单行；SDK 与内核检查各自实际生成的帧。业务响应超大时用相同身份发 `response_too_large`，写入前保留真实响应失败语义。入站读、原始子进程诊断和退出排空也使用真实行边界，退出排空另有总量边界 | #65/#68 已合并的线协议及既有关闭规则，独立于积压容量。验证见 `transport` 大响应、退出前排空与 SDK 端到端套件 |
| `src/services/outbox.rs` `MEMORY_BYTES` / `MEMORY_ITEMS` / `EVENT_BYTES` / `Lease` | 回执与非持久业务各用 2 MiB / 1024 内存窗口；Durable 业务经账本 DB，Durable 回执超窗口经持久待写表；观察使用 256 KiB / 1024。临时 DB 512 KiB SQLite page cache 配置，写确认删除，终态及关闭按原规则回收 | 介质选择、一条物理在途帧与故障路径，不是固定准入。业务、回执、快照各走原优先级 |
| `src/core/nucleus.rs` `REPLAY_WINDOW` / `replay` / `retire`，`src/services/ledger.rs` `message_gate` / `finish_publication` | 2048 序号窗口、高水位、过期拒绝和源代际退役负责重复提交。1024 项触发的弱引用表扫描只回收已无持有者的锁。账本 DB 的 5 秒 busy 等待、启动只查活行与 Outbox 完整性检查、详细失败原因截取各属于 DB 并发、恢复或诊断 | 保留原去重契约及互斥、终态和历史按需读取。活跃身份与重放窗口现有冲突另见下文 |
| `src/services/observer.rs` `record_domain_state` / `subscribe_domain_states` / `snapshot`，`src/router.rs` `QueryObserver` / `push_ui_inbox` | 容量 1 的状态通知只唤醒读取当前整图，状态原因截到 1024 字符。默认历史 10000 条、最小配置 64、16 MiB 历史总量、256 KiB 单历史记录；查询最多 1000。UI inbox 单条 256 KiB、500 条仅供本地交互展示 | 保留最新镜像合并、历史淘汰、诊断投影和查询边界。公开订阅交付改走 D01 |
| `src/services/logs/logging.rs` / `log_spool.rs` | 1 个 wakeup 供独立 WAL 导入；每批 200 条或约 2 MiB 后再循环，允许单条较大记录。200 ms 等待用于重试和发现，flush 按调用时限确认游标。`QueryLogs` 默认 200、最多 2000 / 2 MiB，独立的交互近期缓存为 500 条、单条 64 KiB。持久日志入缓冲失败才走显式故障 | 历史分页、缓存、导入批次和 WAL 事务各有独立职责。导入额度不拒收第 201 条待写日志 |
| `src/services/storage.rs`、`src/services/storage/pagination.rs` | 旧列表默认 500，先按精确条件匹配再应用 limit。分页最多 2000 行与 2 MiB 单页及可用游标；聚合无列表默认 limit，直接扫描本次读视图。SQL 参数和排序字段验证属于单次查询契约 | 保留历史查询取样、单响应结构及 SQLite 快照一致性。索引维护待办的 D02 修改单列 |
| `src/services/storage/associations.rs` `MAX_*` / `declare` / `record_members`，`src/supervisor/mod.rs` ready 分支 | 组 ID 128、路径 256 与 16 层、每组 2 到 8 成员、每记录 32 受保护路径、单库 1024 持久组、32 MiB 事务展开读取及写入、引导声明 32 组。`ready` 主路径 8192 字节，关联声明分支 256 KiB。声明权限、版本、冲突和收敛由 Storage 和启动事务负责 | 保留已公开的关联数据模型和事务工作单位。它们限制持久数据关系及原子展开，和消息等待队列独立 |
| `src/services/objects.rs` `put` / `get` / `list` / `delete`，三端 VFS 钩子 | 暂存文件通过 owner、虚拟路径及目标代际绑定后归档。一条对象记录随替换、删除或覆盖操作回收；`list` 无数量截断。SDK 的分配、句柄关闭和 staged file 传播受文件系统约束 | C4 所有权与路径校验保留，文件大小不经业务 IPC，索引列表的实际响应仍经传输协议 |
| `src/handler_contracts.rs`、`src/handler_discovery.rs`、`src/router.rs` 注册合并 | 注册合计 128 handler / 1 MiB，单 handler 至多 32 消息描述、单 schema 16 KiB、标识长度 128。注册限额属于公开契约，并且约束注册后的累计路由定义。发现结果 3 MiB 投影预算由发现端处理 | 保留注册批次契约、schema 校验及单查询返回契约 |
| `src/frontend/control.rs` / `control/client.rs`、`src/control_cli.rs`、`src/edge/endpoint.rs` | 控制 JSON 单行 4 MiB，8 KiB 块读取，CLI 规格读取跟随该上限；Windows 控制短连重试 500 ms、端点 I/O 50 ms 轮询观察关闭、清理后 join，accept 故障重试 10 ms。内核业务端点 Windows 64 KiB OS buffer 和 5 秒连接等待 | 保留独立 OS 传输协议和关闭机制。C03 仅移除应用层会话数量门槛 |
| `src/frontend/invocation.rs`、`src/frontend/interactive.rs`、`src/main.rs` | IPC/HTTP 请求沿同一 16 MiB 单消息边界，前端等待/收集用自身时限并注销等待者；交互显示取定长历史。启动自检和 CLI 本地请求的等待时限属于调用者体验 | 保留客户端等待与内核终态分离。诊断或展示时限不对业务设置额外准入 |
| `src/supervisor/mod.rs`、`config.rs`、`linux_launcher.rs`、`linux_guard.rs`、`job.rs` | 更新候选默认 5 秒等待可配置，旧进程 30 秒退役期限，300 ms 诊断收集、50 ms 自然退出观察、5 秒 join 等待；PID 等待确认与重启策略、Linux 单 launcher rendezvous 和单次响应、守卫启动 5 秒/描述符回收、Windows Job 句柄关闭 | 进程所有者和每域锁负责销毁/恢复。保留生命周期语义、连接取消、故障证据及有限关闭等待。监护轮询并非容量准入 |
| `src/services/ports.rs`、`src/services/ports/relay_control.rs`、`src/transactions.rs`、`src/transactions/*_mapping.rs` | 私有 relay 单包 1024 字节和至多一个 SCM 描述符、应答 5 秒、关闭 2 秒、TCP 后端连接 5 秒；relay 保留当前准备版本并淘汰退役后端。事务按持有者串行准备、原子发布，版本只用一个 `AtomicU64` 共享字，macOS 名称遵守 31 字节 | 端口协议、事务互斥和版本所有权。等待超时或准备失败拒绝的是单次事务，不是公共消息容量 |
| `src/preflight/{mod,platform,services,sqlite}.rs`、`src/sdk_cli/{distribution,process,toolchain,install,project}.rs`、`src/shutdown.rs` | 自检单项 2 秒、阶段 5 秒、SQLite 锁探针 60/100 ms、日志 flush 500 ms、显示标签 512 字符。SDK 检查子进程输出 16 MiB、执行 300 秒，安装下载使用连接时限及既有校验。停机 50 ms 等待轮询来源信号 | 保留命令进程、磁盘健康、安装和自检的单次作业边界。它们不接管运行期消息 |
| `sdk/{python,nodejs,rust}` 发送、读写、结果等待和 API 转发 | 指定超时只终止 SDK 等待；Rust 串行 writer 的 1 消息 async reserve、Node stream 的 OS 缓冲、Python 写互斥，关闭后拒绝未写入帧；未知状态与无归属回执只更新诊断。业务结果由 `wait` 消费或显式 forget，C4 转发文件引用，读取方法的默认历史页参数跟随内核 | 保留调用时限、写 I/O、真实 IPC 帧拒绝、用户主动释放和 wire 报告。E01–E03 只移除孤立身份 FIFO 和无人拥有的终态残留 |
| 其余模块入口和描述适配 | `src/lib.rs`、各个 `mod.rs`、`src/diag/*`、`src/handler_discovery/builtin.rs`、`src/discovery_cli.rs`、`src/sdk_cli` 探针、三端 `describe` / 包装及 VFS 适配。导出、诊断 AST 规则、元数据输出与筛选各由原入口掌握 | 未定位另外的运行时固定消息积压入口。修改处仅同步当前契约、Help 或示例会展示的行为 |

## 保留的独立问题

- `SubmissionCache::trim_window` 以最新序号剪裁缓存，当前实现可能先移除仍在途的纯 `Ephemeral` 提交。随后同 seq 查找不到活跃提交时会分配新身份。这与纯瞬态在途重放约定冲突，发生条件在原 65536 活跃消息限额以内。该路径与历史去重窗口共用实现，本工单按保留去重及过期重放的边界单独记录。历史去重行为由既有 `stale_submission_beyond_the_dedup_window_is_rejected_instead_of_reexecuted` 验证。
- 当前 Outbox 业务 lane 的 `peek_temp_seq` 将临时库窥探阶段的 SQL 错误当作未选中临时候选。观察 lane 直接调用 `take_temporary`，读取失败进入原关闭路径。业务 lane 的修复属于既有非观察 Outbox 策略。
- #55 会话交互模式需要在既有传输机制上设计流有序、取消和终态屏障。#56 域级事件需要以事实生产者的公开契约选择参与代际。两项本次只对齐公共传输依赖，#45 与 #48 保持单独实施。
