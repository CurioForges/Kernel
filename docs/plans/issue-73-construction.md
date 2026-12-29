# Issue #73 · Router、Supervisor、Ledger 职责审计与拆分方案

**阶段一已完成静态审计，候选方案待 Dot 独立架构复核及业主确认。** 建议先拆 Router 的系统流订阅协调和 Supervisor 的进程及工作线程实现。保留 Ledger 的事务主线。代际切换、回执发布和故障收敛是跨模块不变量最密集的地方，第一批按现有边界保留。

## 基线与审查范围

- GitHub `CurioForges/Kernel:master` 与 Gitea `Atelier/core-kernel:master` 实查均为 `2d94c9007a58795d39d2c6f70621dcee15b08676`。GitHub 草稿 [PR #80](https://github.com/CurioForges/Kernel/pull/80) 的原分支 `audit/issue-73-router-supervisor-boundaries` 为 `61bcc61bd9208864649fcec637b89ffe41b41360`，tree `7e0be9a381413003b110d475e3ddb554cbd41d5b`，merge-base 为上述 master。隔离检出中，原草稿与主干仅差本计划文件，审计引用的源码属于同一基线。
- 按 [#73 工单](https://github.com/CurioForges/Kernel/issues/73) 全文审查。三份旧目录参考分别为 [Router](https://github.com/CurioForges/Kernel/issues/73#issuecomment-8145061330)、[Supervisor](https://github.com/CurioForges/Kernel/issues/73#issuecomment-8145166301)、[Ledger](https://github.com/CurioForges/Kernel/issues/73#issuecomment-8145302988)。下文依据当前函数体、直接调用者和状态字段复核，包括 #85 后内置域及 #88 后信封和载荷的职责分配。
- 依据 [宪法 C1–C4、B1–B6 和信息权威](../current/architecture/CONSTITUTION.md)、[架构映射](../current/architecture/ARCHITECTURE.md)、[SDK 契约](../current/protocol/SDK_CONTRACT.md)、[消息身份](../current/protocol/MESSAGE_IDENTITY.md)、[控制面](../current/operations/control-plane.md)、[定向事件](../current/capabilities/domain-events.md)及[原子数据关联](../current/capabilities/atomic-data-associations.md)。覆盖三模块及直接传输、运行时、控制、存储和事件协作边界。跨平台实际调度、动态负载及全内核机制归约属于后续验收或 #75 范围。

| 主文件 | 当前行数 | 运行区段（含声明与散在的测试钩子） | 文件尾部测试区段 | 旧参考 |
| --- | ---: | --- | --- | ---: |
| [Router](../../src/router.rs) | 2984 | 1–2736 | 2737–2984，248 行，含外部测试模块声明 | 3005 |
| [Supervisor](../../src/supervisor/mod.rs) | 2831 | 1–2304 | 2305–2831，527 行，另外在头部引用 cutover 夹具 | 2803 |
| [Ledger](../../src/services/ledger.rs) | 2208 | 1–1589 | 1590–2208，619 行 | 2173 |

区段统计含注释及空白，用于定位阅读负担。直接子模块及测试入口见[基线函数与类型索引](issue-73-source-index.md)。拆分判断依据依赖及状态耦合。

## 职责矩阵

| 范围 | 真实入口与结果 | 状态权威及复用 | 建议 |
| --- | --- | --- | --- |
| Router / 来源绑定、入站分流 | `attach_domain_pipe_inner`、`attach_candidate_pipe` 分配路由代际。`handle_packet_for_instance` 与本地适配器在来源闸内校验后进 `handle_frame_inner`。 | Router `DomainGates.ingress`、`DomainEntry` 与端点传入身份。`core::packet::inbound` 解码，Supervisor 接 Ready，认证后的日志送 Ledger 因果关联再进日志体系。 | 保留入口薄层与生命周期闸。 |
| Router / 注册、发现、代际目录 | `kernel_domain/registry.rs::registry` 编译批次后调用 `register_handlers_for_generation`。`handler_snapshot`、`query_handlers` 给发现服务已发布视图。`commit_candidate_locked` 切换该代际的出口及契约。 | `domains` 的 Active/Candidate/Draining 与 `handlers` 为 Router 权威，`routes` 是同一锁序更新的派生索引。`handler_contracts` 和 `handler_discovery` 负责规则与投影。 | 保留代际目录、注册发布及撤销的共同边界。 |
| Router / 提交、可靠配送、回执 | `handle_outbound_message_inner` 去重目标、分配/重放，`dispatch_domain_target` 使用绑定 Schema；`handle_inbound_receipt_inner` 认证目标出口，`publish_inbound_receipt_locked` 推进并发布。 | Ledger 判重、提交、推进和保存结果；目标 `PipeSender::accept` 管出口准入及排序。Router 负责选择目标和原来源代际、发送回包、发布观察数据。 | 保留提交与接纳主线。回执发布保留消息闸和现有调用次序。 |
| Router / 交互、事件、故障 | `session_fence`、`close_session`、`handle_stream_chunk`、`handle_stream_credit`、`subscribe_domain_events_for_generation`、`mark_domain_disconnected_locked`。 | Router `sessions` 保存参与代际与会话状态；Ledger `Binding` 保存消息级信用和会话绑定；`DomainEvents` 保存订阅及序号，Observer 保存观察镜像。故障先撤代际路由，再由 Ledger 收敛消息。 | 只提取系统流订阅协调；会话及定向快照保留跨锁边界，后续可扩展已有 `sessions.rs`。 |
| Supervisor / 控制与进程 | 本地 `frontend/control.rs` 与 `kernel.supervisor` 处理器调用 `start_operation`、`update_operation`、`stop_operation`、`detach_process_domain_result`。同域操作经过 `lock_operation`；`ManagedProcess` 持有 Child、进程树、工作线程及端口绑定。 | `DomainControl.state` 保存当前进程、清理 PID、显式停止、重启计数和退役队列；平台实现复用 `job`、`linux_guard` 和 `linux_launcher`。 | 拆独立进程所有权实现及传输工作线程边界；操作、状态和清理协调保留。 |
| Supervisor / 装配、滚动、监控 | `recover_assembly`、`finish_pending_assembly`、`commit_candidate`、`monitor`、`stop_owned`、`reap_retiring`。 | `AssemblyStore` 权威保存已提交规格；`DomainState` 是运行态；`Transactions::Publisher` 的已发布版本约束 Ports 后端；Router 独立权威提供路由代际。 | 保留持久决策、原子切换及现有监控职责。 |
| Ledger / 身份、账本推进与恢复 | `try_allocate_submission`、`finish_submission_child`、`record_delivery`、`advance_status_locked`、`commit_advance`、`open_with_db`。 | `LedgerState.nucleus` 管活消息、提交登记、单调推进和高水位；`submission_history` 保存已结算身份；正式 SQLite `messages/audit` 保存 Durable 记录。 | 保留同一门面及事务，共同写入并不表示职责重叠。 |
| Ledger / 绑定、日志和查询 | `accept_stream_chunk_locked`、`release_stream_credit_locked`、`cancel_interaction_locked`、`fail_live`、`receipts_for_replay`、`causal_log`。 | `Binding` 保存来源、目标出口/代际、契约、信用、持久化失败和终态标记；`causal::HandlerScope` 及 Node 记录执行因果资格，并将事实交给 KernelLogHub。已提交的业务事实仍从回执或账本取得。 | 因果继续沿用 `causal.rs`。保留共享状态下的绑定与推进。 |

## 当前结构与调用方向

```text
域 SDK ──边缘命名端点── Supervisor 子进程收发线程 ── wire / core::packet
  │                                          ├─ Ready / 装配调度 → Supervisor
  │                                          └─ 经认证业务帧 → Router
本机 call → InvocationHost ───────┐
进程内 kernel 域 ↔ DomainPipeClient ─┴─→ Router ──→ handler_contracts / handler_discovery
控制面 attach/update/detach ──→ Supervisor ──────→ Router 代际目录
                                │                  │
                                ├─ AssemblyStore   ├─ Ledger → Nucleus / 正式及代际 SQLite
                                └─ Transactions    ├─ Outbox → 目标代际出口 → 子进程或进程内域
                                   与 Ports        ├─ Observer / Logs → 系统流
                                                   └─ DomainEvents → 同一代际 Outbox
Storage 关联提交 ──弱引用回调──→ Router ──→ 选已生效代际和定向事件
Router 定向订阅快照 ──弱引用──→ Supervisor::inspect_domain / Storage 的快照入口
```

项目当前已有两种反向调用。Supervisor 拥有 Router 强引用，Router 只保留弱引用及关闭信号；Storage 经弱引用确认当前声明和发布已提交事实。另有一条有意的事务反向边，Router 调用 Outbox 接纳，Outbox 持目标队列状态调用 Ledger，Ledger 在本方事务中调用 Outbox SQL 写入函数。退出这些栈后才进入传输工作线程。结构迁移应保存这些方向和强弱所有权。

1. **入口和派发。** [Supervisor 收帧与 Ready](../../src/supervisor/mod.rs#L1014)、[DomainPipeClient::submit_packet](../../src/supervisor/client.rs#L116)、[InvocationHost](../../src/frontend/invocation.rs#L182) 对接同一 [Router 入站](../../src/router.rs#L1421)。控制面挂载或更新走 Supervisor，业务 `call` 和内置基础设施则经普通准入。内置执行位于 [KernelDomain](../../src/kernel_domain/mod.rs#L113)，其注册处理复用 [registry](../../src/kernel_domain/registry.rs#L7)。`emit_internal_stages` 的唯一调用者是 Router 的 `close_session`，属于内核自身会话关闭的结算；不应演化成第二条内置业务执行路径。
2. **身份、准入与正常回执。** [Router 提交](../../src/router.rs#L1513) 以认证来源+代际的键做判重，先完整登记再分发，单次载荷供多目标共享。重复提交持单消息闸，按已知身份／保留策略重放并显式发送至提交代际；未开始分派的子 ID 不伪造过期结果。Durable 历史来自账本，瞬态重放可使用现有的观察终态缓存，过期显式返回 `kernel_result_expired`。普通回执走 [Router 目标出口认证](../../src/router.rs#L2031) → [Ledger 终态接纳](../../src/services/ledger.rs#L971) → [Router 发布](../../src/router.rs#L2093)。请求 Schema 约束入站，结果 Schema 约束终态，增量 Schema 约束该消息的流；均使用绑定到实际投递的契约。目标端点身份与消息记录的目标是一前一后的两项约束，功能不同。
3. **装配及代际。** [Supervisor 启动](../../src/supervisor/mod.rs#L799) 配好端点、进程、Outbox、收发及日志工作线程。持久首装配由注册及 Ready 两个信号触发同一 [finish_pending_assembly](../../src/supervisor/mod.rs#L1616)，更新路径等待两项满足再进入同一 [commit_candidate](../../src/supervisor/mod.rs#L2089)。候选注册暂存在该代际，旧实例和契约继续提供服务，候选订阅 pending。成功发布后旧代际进入 draining，非端口旧代走现有 600 ms 宽限，端口旧代由 `reap_retiring` 检查连接流失或 30 s 期限。持久决策不明或已提交未发布时走恢复隔离。真正的冷启动规格来源是 [AssemblyStore](../../src/supervisor/assembly.rs#L22)，运行态与持久规格有明确更新顺序。
4. **事件与交互。** [系统流订阅与扇出](../../src/router.rs#L1054) 按代际保存日志过滤及订阅，观察为旁路投影。定向事件由 [DomainEvents](../../src/services/events.rs#L72) 保存快照/增量次序和订阅号，接受生产者提供的确切参与代际。Router 会话存活状态与 Ledger 单条消息生命周期分别有明确定义；`sessions::snapshot/publish` 读取 Router 会话，`accept_stream_chunk_locked/release_stream_credit_locked` 保持原消息的零基序号及单信用。不存在另一条业务投递通道。切换时撤销旧会话，失败候选不撤销；普通在途消息由旧代际排空。
5. **故障。** 原生 RX 在故障排空后报告代际失效；进程退出、写失败或出口出错先触发 `ManagedProcess::apply_exit` 的 drain。没有子进程 RX 的出口由 Supervisor 监控收敛。`mark_domain_disconnected_locked` 依代际撤销对应入口/出口，发布会话销毁及失败并清身份；`fail_live` 区分失去流消费者与失去目标，未知结果仍明确标记。显式停止允许立即撤销，异常退出的 RX 仍应处理可读完整回执。日志与诊断各自记录进程事实/业务生命周期，既有阶段和排序不可因抽取函数改变。

## 关键锁、事务与发布

这里的箭头描述具体调用链上的获取顺序。一条路径结束前释放的锁有单独写明。表中未推断全程序不存在死锁。

| 边界 | 实际顺序与释放点 | 施工约束 |
| --- | --- | --- |
| 普通配送 | 来源 `DomainGates.ingress` → 会话调用时取 Router `sessions` → Ledger 每消息 `message_gate`。选路读取 `domains`/契约和出口，释放目录读锁再等待目标 `Outbox.state`、Ledger SQLite 连接、`DatabaseOwner` 写许可及 IMMEDIATE 事务。`PipeSender::accept` 拿到 `channel_seq`，`record_delivery` 原子提交 `messages` 与完整 `kernel_outbox` 后才发布 `Sent`；轻策略使用原代际出口。 | 消息门持到观察/回执发布，目标 OS 写不在其中。保持出错时的失败回执及代际隔离。[派发](../../src/router.rs#L1803)、[出口](../../src/services/outbox.rs#L334)、[账本接纳](../../src/services/ledger.rs#L872)。 |
| 终态及出口回收 | 回执来自认证代际，先核对 Ledger 目标 channel；会话时先 `sessions`，后 `message_gate`。Durable 终态在一个事务删除活行与对应业务信封并插入 `audit`。成功后推进 Nucleus、结算提交身份、标记绑定终态，Router 随即发布。`PipeReceiver::acknowledge` 处理实际写完的租约，Durable 业务信封由终态事务删除。 | 回执不能从管道写完成推导。持久失败保留可信绑定可重放失败。通用故障路径由 Ledger 逐消息结算后交还通知，另见下文独立风险。[推进](../../src/services/ledger.rs#L1051)、[落盘](../../src/services/ledger.rs#L1339)、[出口确认](../../src/services/outbox.rs#L689)。 |
| 身份与恢复 | `LedgerState` 同一锁内串行 Nucleus 活身份、代际临时 SQLite、缺失后高水位判定以及结算迁移。临时写失败保留活身份，退役清对应代际。启动先取得数据库所有权并检查结构和在途行，单个 IMMEDIATE 事务将旧活行归档并清旧业务出口；历史审计按需查，完整行校验由 `--check` 使用。 | `Binding` 保存内部传输和发布上下文，Nucleus 保存生命周期，临时历史只保存提交身份，`audit` 保留业务终态。保持字段、落盘时机、无盲重放和既有失败语义。[身份](../../src/services/ledger.rs#L455)、[迁移](../../src/services/ledger.rs#L501)、[恢复](../../src/services/ledger.rs#L271)、[所有权](../../src/services/database.rs#L10)。 |
| 持久装配决策 | `DomainControl.operation` 串行并验证注册表当前 `Arc`，准备端口参与者和 Publisher。持目标 Router `ingress` → `registration_publication` 作 AssemblyStore 决策。`AssemblyStore::change` 持连接和 writer，事务内 `eligible` 再看候选状态；在事务释放后记录 exit/诊断。无 spec 写的路径复用同一 liveness 判据。 | 准备失败可放弃候选，持久决策和运行时公开不可互换。保留不确定性错误、回滚失败以及恢复隔离。[所有权](../../src/supervisor/mod.rs#L661)、[协调](../../src/supervisor/mod.rs#L2089)、[事务](../../src/supervisor/assembly.rs#L59)。 |
| Ready 与注册的分离闸 | RX 的 Ready 先进入 `stage_association_declaration`，只拿 association generation 和 `domains.write`。注册/拒绝使用 `registration_publication`，成功回调在其与目录锁释放后触发。`schedule_assembly` 等两项到齐，用原子标志只调度一次。 | 老代可能持 ingress 等存储，不能将候选 Ready 改到同一 ingress 闸下。保留声明确认与原代际 `ReadyResult` 的出口。[分闸](../../src/router.rs#L834)、[注册](../../src/router.rs#L1179)、[调度](../../src/supervisor/mod.rs#L968)。 |
| 运行时切换与快照 | 沿用上述目标帧/注册锁，再取 association generation；有 pending 订阅时 Storage 先取读连接再取 `association_publication`，读完释放连接，交接仍在 publication guard 内。随后取 Supervisor `state` → Router `sessions` → `domains.write` → `routes.write`；`prepared.publish()` 在该边界推进端口版本，随后更新目录和 Supervisor 所有权。代际快照绑定安装结果，`CutoverSessions` 跨到失效会话的逐消息结算；外层帧/注册闸释放后处理旧进程及代际观察。 | Snapshot 订阅采用 association generation → Storage publication → Supervisor 状态 → Router sessions → 目录。关联写通过同一发布闸，提交前核验当前声明，提交后释放 writer 再发布事实。保持旧观察的弱令牌抑制过期发布，观察延迟不可延长帧/目录锁。[Router 切换](../../src/router.rs#L715)、[订阅](../../src/router.rs#L1113)、[安装](../../src/supervisor/mod.rs#L2193)、[Storage](../../src/services/storage/associations.rs#L1413)。 |
| 停止、故障、重启 | Router 撤销复用来源 `ingress`，完整断开再取 association generation、sessions、目录；释放目录后才做会话消息取消和 Ledger 收敛。出队失败存入该代际出口，避免在来源锁内递归故障化其他域。Supervisor 由 `operation` 串行，`state` 只交接进程及可见 PID，杀进程、等待和 join 置于状态/目录锁外。 | 保留 `stop_owned` 的清理失败持有者、`reap_retiring` 的重试所有权、Monitor 的 `try_lock` 及 `is_current`，保留同域隔离及清理完成才重启。[断开](../../src/router.rs#L2501)、[回收](../../src/supervisor/mod.rs#L1173)、[监控](../../src/supervisor/mod.rs#L1289)。 |

## 对三份目录参考的逐项判断

| 参考候选 | 源码证据和拆分理由 | 决策及依赖风险 |
| --- | --- | --- |
| Router `subscriptions` | `LogSubscriptionFilter`、构造函数中日志/观察 fanout、`change_stream_subscription`、`stream_subscribers`、`remove_subscriptions` 可单独说明输入（代际键和系统流类别）、输出（同一出口的 Ephemeral 事件）、退出（关闭并 join 原有泵）。 | **首批提取**系统流实现，保留现有入口及 re-export，字段和 worker 仍由 Router 所有；定向 `subscribe/activate` 紧连三类权威快照，留在协调层，由现有 `DomainEvents` 持订阅。 |
| Router `generations`、`registry` | attach/commit/abort、注册/注销、发现和撤销多处同时改 `DomainEntry` 与 `routes`；现有 discovery/compiler 已可单独理解。 | **首批保留**目录、路由索引及注册发布闸的单一所有者。若后续仍有审阅负担，只考虑一起移动目录读写代码，保留 `commit_candidate_locked` 调用和锁区；不另建注册表。 |
| Router `ingress` | `handle_frame_inner` 是一个分发表，命名端点帧经共享 wire 和 Packet，本地 JSON 适配器先读来源并按既有 malformed 响应规则处理。 | **保留**。拆薄包装收益有限；兼容入口有直接调用者，按原公开入口、认证范围和错误差异保存。 |
| Router `delivery`、`receipts` | `dispatch_domain_target` 同时使用代际路由、会话及消息闸并调用 Ledger/Outbox；`publish_inbound_receipt_locked` 跨状态提交、会话结算与回执发送。 | **保留首批协调主线**。若独立问题厘清后还需缩小审阅范围，只考虑将提交、派发和回执协调按现有闸完整移动到 Router 私有子模块，不拆出第二套生命周期或跨子模块回调链。 |
| Router `sessions`、`streams` | `sessions.rs` 已包含 `Session`、参与者、快照和事实；流式序号、契约及信用已在 Ledger。两类交互共用取消，而普通 stream 无需会话。 | **可选第二批**把只操作会话状态/生产会话事实的代码归已有 `sessions.rs`，保留会话闸的持有期；`streams` 首批不另建。保留一套信用和一次真实取消。 |
| Router `faults` | `mark_domain_disconnected_locked`、`cleanup_draining_instance`、`abort_candidate` 的撤销对象和既有通知条件不同，但都依赖代际表/同一套 Ledger。 | **保留**与代际协调同屏。错误形状及关闭差异有实际责任边界，若计划归并故障发布需先处理独立风险，不能在搬移中统一各分支语义。 |
| Supervisor `process` | `ManagedProcess`、`ExitObservation`、`terminate_for`、`join_worker_bounded` 与 Drop 有相同不变量：进程和 worker 只有一个持有者，结束观察不等于排空完成。 | **首批提取**为私有 `process.rs`。父模块保留安装/移交控制。复用 `job` 和 Linux 适配，移动平台 cancel 与 join 时保持 worker 退出、超时和 PID 可见性。 |
| Supervisor `transport`、`launch` | `bind_process_endpoint/accept_*`、`DomainReader/pump_frames`、`write_frame/write_section` 和 stdout/stderr 泵是端点及 worker I/O；`launch_process` 还承接关联声明调度与进程安装。CLI 已调用同一个 `pump_frames`。 | **首批提取**传输 I/O 和工作线程的编排细节，用现有参数和窄回调。保留 `pump_frames` 原入口路径及 wire/Packet 编码职责。Ready、注册回调、故障报告次序和启动失败回收仍由同一 launch 协调；先拆 I/O，只有 launch 在提取后仍难审阅才考虑独立文件。 |
| Supervisor `registry`、`lifecycle`、`monitor` | `ensure_control`、`lock_operation`、`stop_owned`、`reap_retiring`、`monitor` 共享当前注册指针、operation、state 和 Publisher。Monitor 取进程拥有权、完成清理后才排新重启。 | **首批保留**共同协调层；Monitor 若移文件也保留原方法、循环和状态，不新增管理线程或策略。避免把注册表身份检查搬到调用者重复实现。 |
| Supervisor `cutover` 及既有子模块 | `commit_candidate` 协调 `AssemblyStore::change`、`PrepareRelay`、`Transaction::publish`、Router 快照及旧进程退役。现有 client/config/assembly/job/Linux 模块各自有独立职责。 | **保留**原子事务/发布工作簇及已有子模块。后续确需单独阅读时再整体移动 cutover 方法及夹具，禁止拆成可以分别提交的步骤。 |
| Ledger `submission`、`lifecycle`、`faults` | `try_allocate_submission`、`finish_submission_child`、`commit_advance`、`fail_live` 共享唯一 Nucleus、临时历史和终态递减。 | **保留**。独立文件会增加判断与事务的跳转；保留一套活状态及故障结算。 |
| Ledger `interaction`、`causal` | 交互字段位于 `Binding`，状态在 `advance_status_locked` 使用。`causal.rs` 已分离 `HandlerScope`、父子与阶段事实。 | **保留**状态和推进逻辑，复用已有因果文件；禁止 Router 建信用副本或记录平行因果生命周期。 |
| Ledger `persistence`、`query`、`tests` | SQL 编解码可独立阅读，但 `record_delivery`、恢复、终态提交、重放和查询共享表及一组错误语义。尾部已有近 619 行 `cfg(test)` 的专用用例。 | **无需拆分 Ledger**。如后续有独立需求，可审议只提取私有 row codec/DDL 和完整性查询，调用者继续拥有事务。查询和测试当前就近保留。 |

## 拟议结构与实施条件

```text
Router（原有入口、状态、代际与注册、配送、回执和故障）
  ├─ subscriptions.rs  系统流类型、订阅和 fanout worker，使用原出口
  └─ sessions.rs       现有类型、快照及事实，第二批可归并纯会话操作
Supervisor（原有入口、DomainControl、launch 协调、monitor、cutover）
  ├─ process.rs       ManagedProcess / ExitObservation / 终止与 join
  ├─ transport.rs     端点工作线程和 IO API，继续调用 wire/Packet 与同一 Outbox
  ├─ client.rs / config.rs / assembly.rs
  └─ job.rs / linux_guard.rs / linux_launcher.rs
Ledger（原有状态、消息闸、身份、生命周期、SQL、恢复、查询）
  └─ causal.rs        原因果资格、日志及阶段事实
```

向外部设施的箭头沿用现状图。推荐增加三个私有文件，减少三个主文件中机械处理的阅读范围，实际行数在施工后统计。预计增加的内部依赖为根模块调用私有子模块、子模块复用原类型或回调，保持发布、持久化及平台资源所有权。测试仍沿相应入口组织，现有 `#[path]` 导入随文件位置按需调整。

1. Dot 先独立核对职责矩阵、锁图及下述回执代际风险。请业主选择首批范围（建议 Supervisor 私有进程及传输、Router 系统流订阅），以及是否另立工单验证并修复回执代际风险。若确认实施排期，跟进同基线后的相关改动，尤其 #75 已记录的项。
2. 先迁 Supervisor 的进程对象和回收实现，再迁端点工作线程。每步先编译受影响入口，保留生命周期的所有锁和 Drop 顺序，核对 CLI 与进程内域仍经原入口。工作线程拆分优先级低于保住 Ready、注册和收尾的可追踪性。
3. 再迁 Router 系统流。保持 subscription key、观察/日志扇出、关闭信号以及系统流与定向事件的既有配送边界。若要继续归并会话辅助逻辑，先以原会话测试证明更新成功/失败、断连和信用语义，保留会话锁覆盖范围。
4. 只有第一批完成后仍存在明确维护困难，才请业主选择后续的目录、投递或 cutover 文件调整。Ledger 当前无需独立施工。

## 独立发现与已登记事项

**73-A · 回执发布与旧来源绑定清理有竞态，静态路径成立，尚未做运行复现。** 触发条件为原调用方代际正在退役，另一个目标域同时提交一条由旧调用方发起的普通消息终态，且清理恰好位于终态标记与 Router 选回执出口之间。

- 目标侧持自己的来源闸和消息闸。`commit_advance` 提交并 `mark_binding_terminal` 后才回到 Router，后者先发观察、后由 `send_domain_payload` 查询 `source_instance`。[终态标记](../../src/services/ledger.rs#L1051) · [回执发布](../../src/router.rs#L2137) · [来源选择](../../src/router.rs#L2705)
- 源侧旧代际退役走不同的来源闸。`cleanup_draining_instance`、`mark_domain_disconnected_locked` 调用 `clear_session_dedup_for_domain`，该函数可直接删除已标终态的 origin binding，删除没有经消息发布闸。同一来源域的新代已上线时，若恰在该窗口删掉旧 binding，`source_instance` 得到 None，`send_to_instance_inner` 会选择当前出口。此静态路径的后果是不同代际可能收到旧请求的终态帧，Durable 已提交结果继续在 `audit`，没有证据表明 SDK 会将帧解释为新请求成功。[退役](../../src/router.rs#L934) · [绑定清理](../../src/services/ledger.rs#L707) · [出口选择](../../src/router.rs#L2678)
- 责任在 Router 的回执发布边界和 Ledger 的绑定退役契约。若后续授权验证，建议在原消息的终态接纳与发布间设置测试同步点，通过真实切换/退役确认新代无旧回执、原 ID 的已提交终态仍可查。任何修正应沿现有绑定传递明确 origin 或在同一边界完成消费，保留当前锁序；禁止把它藏入模块搬移。当前未测窗口生产频率或三端 SDK 实际处理。

**需要保持的已有差异。** Ready 走 Supervisor，其他业务帧走 Router；候选与已生效的注册形状分别适配隔离与增量登记；进程内和真实 IPC 按各自实际完成点确认出口；故障回执、持久化失败及不确定装配结果沿用现有错误类别。对整个内核的竞争调度、SQLite 故障和 Windows/Linux 下的实际过程，本轮只做路径检查，无法据此宣布无竞态或性能等价。

**#75 已记录的三项。** Node 普通异步请求背压时序与 JS 快照属于 SDK；Supervisor 故障排空固定 16 MiB 上限仍见 `DomainReader`；Ledger 启动 `Packet::recovery_frame` 与 Outbox 正常 `Packet::restore` 的结构检查差异仍有两个入口。既有复现及业主决策以 #75 的记录为准，本轮只核对归属及源码位置。[Node 快照](https://github.com/CurioForges/Kernel/issues/75#issuecomment-8167831640) · [排空上限](https://github.com/CurioForges/Kernel/issues/75#issuecomment-8168052364) · [持久化结构](https://github.com/CurioForges/Kernel/issues/75#issuecomment-8168134912)

## 验证记录与后续验收

本阶段只变更 `docs/plans/`。已在独立检出通过 `git ls-remote <GitHub> refs/heads/master refs/heads/audit/issue-73-router-supervisor-boundaries`、Gitea `GET /api/v1/repos/Atelier/core-kernel/branches/master`、`git rev-parse HEAD HEAD^{tree}`、`git merge-base HEAD 2d94c900` 和 `git diff --name-status 2d94c900 HEAD` 核对双远端源码基线、原草稿头、树与差异。通过 `rg -n`、`Get-Content` 追踪定义及调用，并以 `git rev-parse HEAD:<path>` 记录源码 blob。文档检验与最终提交证据记在 PR 评论。未编译、未运行 Kernel 测试或原生 IPC/SQLite 故障夹具，也未执行 Windows/Linux 行为验收。

仅获批实施后，在新的同一基线及实际提交上执行以下验收。

| 对外路径或不变量 | 两种原生平台须核对的证据及现有入口 |
| --- | --- |
| 原生安装和基础 | Windows 与原生 Linux 各跑 `cargo fmt --check`、`cargo test --locked`、`cargo build --locked --release`；按工作流核对已纳入套件的子模块及 ignored 夹具。 |
| SDK、CLI 与控制面 | 跑 `--test lifecycle` 的 `integration`、`invocation`、`control_detach`、`ports` 和状态观察。由真实 SDK submit/request 与 CLI call 核对四阶段、契约拒绝、同域重启/更新、旧代际完成及新旧隔离。Python/Node 用 `--test sdk_e2e`，Rust 独立跑 `cargo test --locked --test rust_sdk_e2e -- --ignored --test-threads=1`。 |
| 数据平面与退出 | `--test reliability` 的 ledger/adversarial/regressions，`--test transport` 的 endpoint/outbox/large_response，以及已有 `payload`、`exit_drain_regression`、平台进程树用例。覆盖同 seq、多目标完整身份、高水位、终态不可覆盖、未知结果、完整帧的退出排空、损坏数据故障隔离、writer 竞争下的无关域进展。 |
| 会话、流和事件 | 运行 `strict_contracts`、`domain_events`、`association_publication_tests`，覆盖零/多增量、单信用、取消与终态竞态、双端订阅、失败候选保住旧会话、成功切换先快照后增量、观察与权威的区别。 |
| 持久决策及发布边界 | 运行已有 `transaction_cutover`、生命周期 ports / environment / association recovery 和发布夹具，用失败准备、候选死亡、提交失败或提交结果不明、慢观察、旧代排空的证据核对实际选中的规格/路由/端口。 |
| 回归判定 | 补测仅针对现有断言缺口并沿既有 `tests/cases`。73-A 的受控时序和修正由单独获批的行为任务处理。若实现偏移协议、CLI、SDK 或锁序，暂停该步并交业主定界。 |

以原草稿的报告交付和复核为本阶段完成条件。0.1.0 最终审查与发布保留原审批流程。
