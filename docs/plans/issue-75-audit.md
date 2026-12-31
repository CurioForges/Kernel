# Issue #75 · 内核机制与架构一致性审计

审计基准为 `391839d915eee36d089f6301d57e33d54f6b1d7d`。开工时 GitHub 草稿 PR #81 为 `8dba10233fc5746d98578e6ef80087c4bdc5192e`，树为 `dd13b8c2612ba9fb567d6ec30c19a7c7606e968a`，相对基准只有原 12 行计划。正式 Gitea 主干 SHA 沿用交接已核实值。本阶段以 [Issue #75](https://github.com/CurioForges/Kernel/issues/75) 原文及四条业主评论、[原计划](issue-75-construction.md)、现行宪法 C1–C4 / M1–M7 / B1–B6、公开契约与实际调用链为准。下文源码行号对应上述基准。

| 发现 | 影响 | 处理状态 |
| --- | --- | --- |
| F01 Node 快照 | 部分可序列化输入的提交值发生偏移 | 已有双原生证据。建议发布前裁决语义和修复范围。 |
| F02 故障排空 | 在特定排空条件下阻断可完整读取的终态 | 已定案删除。建议发布前处理。 |
| F03 持久记录结构 | 损坏记录延迟到消费边界才报错 | 已定案对齐。建议发布前处理。 |
| F04 Control Pipe | 固定管理请求限制，客户端和服务端度量有差别 | 静态确认。保留或调整待业主裁决。 |
| F05 Rust 旧 JSON 适配入口 | 维护额外的公开库入口与错误路径 | 静态确认。外部使用情况和去留待裁决。 |
| F06 内置发现数量 | 宪法一处正文与现行目录不符 | 已确认。非阻塞文档差异。 |
| F07 事件交接 | 出口前的驻留范围未由代际出口窗口计量 | 静态确认。实际影响未覆盖。 |

## 优先复核

### F01 · Node 普通提交的业务值可能跨越调用边界变化（A04/A05/A08）

**确认回归，整改仍待授权。** `sdk/nodejs/index.js:204–242` 的 `send` 与普通 `request` 共用 `_submit`。`_encodeFiles`（751–759）递归新建普通对象/数组并转换 C4 引用，其他可 JSON 序列化对象可能仍由调用者持有。`_write`（938–970）在已有写入时把 tracked Send 的框架放进 `_pending`，取得写入权时才编码。同步回执、日志和 handler 结果走提前编码路径。对照 `6b8ca00` 到基准的文件差异，此控制流仍在，已有同步快照测试（`sdk/nodejs/tests/domain.test.mjs:512`）不能覆盖它。

工单记录直接解码普通出站帧，Windows x64 Node 24.13.0、原生 Debian x64 Node 22.22.1 双端一致。背压下每端 24 项比较有 20 项变化，4 项普通 JSON 未变。旧基准 `8be8776` 以及新版无背压时均保持调用值。Date、Buffer、类实例、无原型对象及依赖外部状态的 `toJSON` 已见差异。双端脚本、输出哈希以及测试路径见[业主原始记录](https://github.com/CurioForges/Kernel/issues/75#issuecomment-8167831640)。这是历史动态证据，本轮对当前基准做源码核对。

调用者传入的 JSON 业务值与写入背压是不同职责。现行 SDK 契约描述消息和本地提交/等待语义，未明确承诺任意用户 `toJSON` 的运行时点。建议在稳定契约前裁定受支持 JSON 转换的拥有权和快照时点，再在现有提交路径收敛。验收应保留未提交对象的释放、真实写入背压、同步路径和 C4 行为。建议列为 0.1.0 审查门槛，待业主裁定支持语义与实施授权。

### F02 · Supervisor 故障排空固定 16 MiB（A05/A08）

**确认偏离，业主已定案删除。** `src/supervisor/transport.rs:130–190` 中 `DomainReader` 只在 drain 标志有效时累计实际读字节，累计超过 `16 * 1024 * 1024` 返回 `IPC failure drain exceeds limit`。这是进入排空后跨读取累计量。`pump_frames` 收齐帧才交给解析/入站，正常读取无该计数门槛。TX 故障与进程监控可触发 drain（`src/supervisor/transport.rs:293–341`、`src/supervisor/mod.rs:430–474`），RX 结束记录读取结果（`src/supervisor/transport.rs:363–405`）。C3 仍写有内部总量限制，整改须同批更新。

业主原记录的隔离受控完整合法回执中，15 MiB 从帧起开始排空成功，17 MiB 从帧起失败，已读 2 MiB 后进入排空的 17 MiB 成功，普通读取亦成功。双原生另有真实 Python SDK 写完 15/17/32 MiB 回执后立即退出的六次检查，四阶段、完整数据与回收均正常。夹具证明固定条件的差异，真实退出数据未证明自然丢失。日志 `draining:false` 仅为故障分类。哈希和授权见[业主定案](https://github.com/CurioForges/Kernel/issues/75#issuecomment-8168052364)。

影响是符合契约的完整终态可能在排空处未被解析，从而按既有未知结果收敛。建议 0.1.0 前完成业主指定整改，保留 EOF、当前无数据、明确停止/重启、真实 I/O 失败和已有终态。验收依赖合法大回执、真实截断、已提交终态、代际清理与停止行为。此阶段仅审计。

### F03 · 出队与启动的记录结构边界不一致（A03/A04/A08）

**确认偏离，业主已定案对齐结构。** `src/core/packet.rs:140–192` 的 `split` 分离信封与原文载荷并解析信封。`restore` 保留原文，缺少帧类型对应的必需/禁止载荷检查。Outbox 的 `StoredPacket` 统一调用它（`src/services/outbox.rs:277–305`），正常持久回执和投递分别从相应 priority 取行（同文件 550–579、608–656），临时队列按 lane 取行。`recovery_frame` 另解码适用载荷，在 `src/services/ledger.rs:293–318` 启动清理前检查 Deliver 及其 ID/priority、Receipt 的空 delivery_id/priority，其他类型返回 `CorruptLedgerRecord`。旧记录形态只用于启动读取和校验，现行出队未另开旧协议发送路径。

历史双原生受控 SQLite 记录中合法 Deliver/Receipt 和无可选载荷的 Sent 得以接受，缺载荷 Deliver 及损坏 JSON 普通 `restore` 接受、启动拒绝，控制帧可经两种 Packet 解析进入，但由账本启动白名单拒绝。真实启动拒绝后原行未改动。证据限于离线坏记录，未发现正常生产写入坏记录，也未向业务域传送真实坏帧。见[业主定案及原始输出指纹](https://github.com/CurioForges/Kernel/issues/75#issuecomment-8168134912)及已有断言 `tests/cases/transport/payload.rs:260–316`。

建议 0.1.0 前由记录解析/队列权威共用已有结构机制，按持久及临时各自允许的帧类型、存在性、身份和优先级处理，错误在内核边界报告。启动保留既有完整性与不盲重放；JSON 语法需相应解析，结构对齐不要求热路径重读完整业务 JSON 或重复 Schema 验证。整改验收依赖两类队列的合法结构、实际错误归属与既有正常出队性能。

### F04 · 控制面现行固定大小限制（A01/A03/A05/A08）

**静态确认限制，是否调整待裁定。** [控制面公开契约](../current/operations/control-plane.md#2-帧格式)描述 JSON 行式管理协议。`src/main.rs:298–310` 独立启动本机调用端点和可选 Control Pipe。控制命令终止于 `src/frontend/control.rs:322–439` 的 `hello/ping/attach/detach/update/list/snapshot/handlers`。管理请求没有通用业务 `params/data` 调用入口。生命周期复用 Supervisor，`handlers` 直接复用 Router 投影，不建立平行目录。对照 SDK 和 `call kernel.registry` 的路径，后者由 `kernel` 域处理器经消息机制获取同一个投影。两类入口各需自己的身份和回执语义。

| 层级 | 方向与实际行为 | 结论 |
| --- | --- | --- |
| `src/control_cli.rs:133–143` | `control attach/update --spec` 原始文件超过 4,194,304 字节即本地拒绝（`spec file exceeds 4 MiB`），计入格式化空白，早于 JSON 解析和封装。 | 本地文件读取预算，与线上 JSON 请求度量不同。是否保留需随入口契约裁定。 |
| `src/frontend/control/client.rs:17–35,67–78` | `hello` 和操作分别经 `encode`，完整 JSON 字节数（换行前）超过 4,194,304 报 `InvalidInput`，在连接前。包括 `id/op` 及 token、spec 或过滤字段。 | 固定管理请求信封限制。 |
| `src/frontend/control.rs:29–31,197–214,246–277` | 接收端在未得到换行时发现累计缓冲超过同一常量，回 `invalid_frame`、`id:null` 后关闭。先判断换行再判断未结束缓冲，因此不能把当前实现描述为对所有已完整分隔行施加严格相同的字节判定。 | 管理端点未完成信封的累积边界；与 CLI 严格编码检查语义有差别。 |
| `src/frontend/control.rs:292–297`、`src/frontend/control/client.rs:80–99` | 响应端序列化 JSON 加换行并写出；客户端读至换行并检查关联 id/ok。这里没有对应的 4 MiB 响应常量。 | 响应受各管理操作的返回契约、实际序列化和 I/O 约束。 |
| `src/router.rs:1002–1009`、`src/handler_discovery.rs:10,242–320` | `handlers` 与 `kernel.registry/QueryHandlers` 共用 3 MiB 投影预算，超出显式失败。该预算针对目录/完整详情的输出。 | 公共发现机制自身的预算；不等同于控制帧或注册 1 MiB 预算。 |
| `src/frontend/invocation.rs:244–294,314–343`、`sdk/rust/src/wire.rs:6–28,108–143` | 本机 `call` 与域端使用 AK02 分离元数据和载荷，两个 u64 长度、平台 `usize` 表示及实际分配/I/O 失败。`call` 外层还接收本地进程参数。没有复用 Control Pipe 的 4 MiB，也没有这一层的固定 16 MiB。 | 协议表示、主机参数限制与真实资源条件各自独立。 |

`call` 的实际请求路径为 CLI → 本机 Invocation → `DomainPipeClient::submit_packet` → Router/Ledger → 目标 Outbox → 普通域或进程内 `kernel` → 业务回执。Invocation 把选定调用的终态或流增量写回给 CLI。域端则由 Supervisor 专用端点进同一消息路径。管理端可独立握手、调用 Supervisor 和读取共享发现投影。没有可用的 Control Pipe 通用业务入口可做同一业务操作的大载荷横向对照。旧的 16 MiB 排空常量属 F02，观察历史和子进程诊断的 16 MiB 属各自资源边界。

建议先裁定管理协议是否仍需固定请求预算及两端一致度量、CLI 文件预算的契约，以及发现预算是否有独立变更需求。当前证据不支持将该限制认定为全局业务帧上限，亦不足以将其列为发布阻塞。若另获普通验收授权，可用公开 `control` 的合法管理操作核对响应和显式错误，以 `call` 与普通域 SDK 调用比较同一已注册操作的正常结果。本轮只读源码与文档，现有 `tests/cases/lifecycle/invocation.rs:244,417`、`tests/cases/lifecycle/control_detach.rs:627,933` 用于核对入口和投影，不作为大小的实测证据。

## 其他结论

### F05 · JSON 本地适配器仍是 Rust 库公开入口（A01/A03/A07）

**静态确认保留；公开 API 去留待裁定，未发现生产端点旁路。** `src/router.rs:1020–1118` 的两个 `handle_raw_pipe_line*` 接受内存字符串，持来源闸、核对代际，再调用同一个 `handle_frame_inner`。解析失败分支单独生成诊断因果事实、观察记录和本地适配器错误回执。按 Git 所跟踪源码查找两个公开入口的调用者，除函数内部外只见 `tests/cases/lifecycle/{control_detach,diagnostics,integration}.rs` 和 `tests/cases/logging/causal.rs`。Supervisor 原生 RX 通过 `packet::inbound` → `handle_packet_for_instance`，本机 `call` 也走该入口（`src/supervisor/mod.rs:476–509`、`src/frontend/invocation.rs:253–258`、`src/supervisor/client.rs:112–118`）。[AK02 契约](../current/capabilities/transport.md#帧格式)明确旧换行协议不参与端点协商。

仓库内的作用是 Rust 本地适配与现有测试。公开 Rust 库的外部调用者未调查。建议先定 API 支持范围。若确认仅需在测试使用，才考虑迁移相应用例和收敛公开入口，保留真实 IPC 传输故障的原职责。不作为已证实的发布阻塞。

### F06 · 宪法的内置发现数量与目录不符（A08）

**确认非阻塞文档差异。** `docs/current/architecture/CONSTITUTION.md:128` 写八项，宪法 32–40、`src/handler_discovery/builtin.rs:10–72` 与 `src/kernel_domain/mod.rs:41–61` 均列九项，包含 `kernel.events`。目录生成本身由同一声明驱动，业务 handler 声明也由其派生。影响是发现范围的正文描述，运行时无第二套数量开关。后续契约校对可单独更正，不需要产品机制改动。

### F07 · 异步发布到代际 Outbox 之前的驻留窗口（A05/A09）

**静态确认边界，运行时影响未覆盖。** `src/router/subscriptions.rs:163–254` 的观察/系统事件 worker 从 `std::sync::mpsc::channel` 接收系统帧，再写目标出口。`src/services/events.rs:127–149,188–225` 和 `src/router.rs:862–864` 在掌握权威发布顺序时交接，避免持事实生产者的锁等待出口 I/O。观察与日志另有各自的进程内交接（`src/services/observer.rs:196–205,268–278`、`src/services/logs/logging.rs:897–899,978–985`）。[出口窗口](../current/capabilities/outbox-overflow.md)的 256 KiB/1024 条计量发生在 `src/services/outbox.rs:395–465` 的代际出口。它不能描述上游 `mpsc` 中等待的字节。Observer 自用状态变化通知则明确合并为单槽（`src/services/observer.rs:103–107,145–172`）。

异步交接负责释放生产路径，Outbox 负责代际传输、顺序和临时溢出，职责可区分。没有观测到当前交接在普通实际工作负载下的驻留量、拥塞耦合或丢失。先厘清对外承诺及真实负载证据，保留定向权威事件的顺序和状态镜像的合并语义。暂无依据设新限制或据此阻塞发布。

## 逐模块覆盖与权威归属

下表覆盖基准的生产模块及外部入口。**已追踪**指阅读入口及关键数据流转，**索引**指定位子实现、职责和相邻用例，完整内部路径尚未覆盖。表中的用例均为现有源码断言或已归档证据。文中未标注为历史实测的结论均为本轮静态结果。

| 模块与源码 | 权威事实及正常调用 | 契约、证据和覆盖 |
| --- | --- | --- |
| 宿主装配及关闭 `src/lib.rs:81–237`、`src/main.rs:298–328`、`src/shutdown.rs:18–95` | `run_host` 打开宿主，装配 kernel、Invocation 及可选管理端点，从已提交的装配恢复子进程。宿主发出关闭信号，Supervisor 和 KernelDomain 各回收所拥有资源。 | C1/C3、[进程回收](../current/capabilities/process-reaping.md)，`tests/cases/lifecycle/{shutdown,parent_death,integration}.rs`。已追踪正常装配与关闭入口。OS 信号及清场分支索引。 |
| 端点与实际传输 `src/edge/endpoint.rs`、`src/supervisor/transport.rs:47–190,233–405` | Windows 管道及 Unix socket 承载同一协议职责，物理代际选择由 Supervisor 完成。RX 在完整 AK02 帧后交给宿主。TX 出队、实际写完、确认删除。stdout/stderr 单独采为诊断。 | C1/M2/M5、[transport](../current/capabilities/transport.md)，`tests/cases/transport/{endpoint,payload,large_response}.rs`。已追踪正常路径及 F02，OS 错误和回收时序未穷尽。 |
| 信封和有效载荷 `src/core/{protocol,packet}.rs`、`sdk/rust/src/wire.rs:6–177` | AK02 wire 管边界、表示和编码，Packet 管路由编解码及原样业务载荷。`packet::inbound` 解出契约需要的内容，普通扇出共享不可变编码载荷，处理器真正消费时由相应 SDK/进程内客户端物化。Rust 同步/异步读分别服务宿主和 SDK，复用长度解释和缓冲增长逻辑。 | C2、[transport](../current/capabilities/transport.md)，`tests/cases/transport/payload.rs`。已追踪普通调用及 F03。版本迁移、各平台资源失败索引。 |
| 入口、路由与协议推进 `src/router.rs:890–1010,1020–1161,1216–1758,2322–2410` | Router 按有效来源代际门控，选用目标代际及绑定契约，调用 Ledger/Outbox 完成接纳及发布。成功结果依照该次交付绑定的契约。空/无效目标每个子身份各自结算。 | C1–C3/B1；`tests/cases/{sdk/strict_contracts,unit/identity,unit/ordering,reliability/receipt_generation}.rs`。已追踪普通入口及 F05，所有拒绝组合未穷尽。 |
| 身份、终态与因果 `src/core/nucleus.rs:81–246,252–538`、`src/services/ledger.rs:293–325,443–553,776–1091,1134–1150,1333–1361`、`src/services/ledger/causal.rs:54–238` | Nucleus 管活状态和提交子集，Ledger 管来源代际去重、被绑定的目的与阶段推进。完成后非纯 Ephemeral 的身份写入代际临时 SQLite，Durable 执行结果归正式 audit。因果边由实际执行作用域核验，并作为日志事实消费。 | [消息身份](../current/protocol/MESSAGE_IDENTITY.md)、C3，`tests/cases/{reliability/ledger,reliability/receipt_generation,sdk/causal}.rs`。已追踪正常与退役归属。旧代结果不改投同名新代，`4343c8a` / PR #99 已合并，源码 `router.rs:2391–2408`。 |
| 出口与背压 `src/services/outbox.rs:20–51,218–305,334–465,514–737` | 业务接纳、回执控制、系统推送各有窗口和顺序。Durable 的投递信封与账本活行共事务，临时队列溢出复用现有代际 SQLite，观察镜像可合并。租约/写完确认管理传输所有权，Ledger 终态决定清理 Durable 业务信封。 | C3、[出口溢出](../current/capabilities/outbox-overflow.md)，`tests/cases/transport/{outbox,large_response,payload}.rs`。已追踪持久和临时路径及 F03。内存、磁盘、断线实际负载未实测。 |
| 正交会话和流 `src/core/protocol.rs`、`src/router.rs:1852–2077`、`src/router/sessions.rs`、`src/services/ledger.rs:560–685` | 业务 `send/deliver` 携可选会话和流能力，类型选择、会话参与者与流信用由现行协议各自管理。单消息一个未消费增量，使用原代际 Outbox。已受理的显式会话 close 在内核终结，`emit_internal_stages` 仅用于这一操作，使用同一 Ledger 回执推进。 | [流与会话](../current/protocol/SDK_CONTRACT.md#streaming-results-development)、[统一业务帧既有验收](issue-55-native-interaction-modes.md#统一业务帧验收)，`tests/cases/sdk/strict_contracts.rs`。已追踪一般调用和 close。各取消竞争与平台实测索引。 |
| 进程内内核域 `src/kernel_domain/mod.rs:41–170`、`execution.rs:16–112`，子设施见下 | 宿主挂接 kernel 代际、通过普通编译登记和目标 Outbox 收件。`receive` 报 Received，独立任务报 Started，交服务处理，再由共同账本提交结果。`ResourceOrder` 仅为同来源同类资源排先后，进程生命周期操作由 Supervisor 按目标域串行。 | C2/C3、[统一内核域实施记录](issue-85-implementation.md)，`tests/cases/logging/native_dispatch.rs`、`tests/cases/lifecycle/invocation.rs:417`。已追踪，共享执行机制。线程资源与停止时序未实测。 |
| 注册、发现和离线帮助 `src/kernel_domain/registry.rs`、`src/handler_contracts.rs:120–219`、`src/handler_discovery.rs:220–320`、`builtin.rs:10–87`、`src/discovery_cli.rs:96` | 生产者声明定义，注册编译器掌握批次结构，Router 持当前/候选目录。内置共享目录派生注册定义，控制/SDK 和离线 CLI 复用筛选投影。注册批次、代际累计登记、发现投影约束的是不同对象。 | [处理器契约与发现](../current/protocol/SDK_CONTRACT.md#business-handler-contracts)，`tests/cases/lifecycle/{registration,control_detach}.rs`。已追踪及 F06。编译器全部 Schema 分支未覆盖。 |
| SQLite 所有权与库内事务 `src/services/database.rs:18–72`、`src/transactions.rs:45–55,207–335`、`src/transactions/{windows_mapping,linux_mapping}.rs` | 实例数据库物理所有者与写权协调共享，服务保留各自连接与事务。SQLite 是持久决策权威。事务发布槽供路由及 relay 读取一次有效版本，平台映射提供相同发布边界。临时 Outbox、代际判重库和日志缓冲拥有各自的生命周期。 | C3/M7、[已批准 TX 边界](issue-85-implementation.md#tx-01-至-tx-22)，`tests/cases/lifecycle/{atomic_transactions,transaction_cutover}.rs`。已追踪持久提交与发布的分工。平台映射全部路径及已知故障矩阵索引。 |
| Storage 与索引 `src/kernel_domain/storage.rs:20`、`src/services/storage.rs:261–371,373–704,755–892,934`、`storage/{pagination,indexes}.rs` | 内核设施把消息交 DomainStorageEngine。写权随来源，跨域只读。分页、精确聚合和旧返回路径复用精确 JSON 匹配，索引提供候选与顺序并由原记录维护。游标由 Storage 验证和解释，SDK 透传。 | M3/M7、[查询](../current/capabilities/storage-query-pagination.md)、[索引](../current/capabilities/storage-indexes.md)，`tests/cases/reliability/{storage_indexes,regressions}.rs`。已追踪 CRUD、查询分支、共用过滤。SQL 计划性能和所有游标条件未覆盖。 |
| 关联 `src/services/storage/associations.rs:415–479,1020–1200,1253–1327,1406–1478`、`src/router.rs:422–587,800–860` | Ready 传生产域声明，Router/Supervisor 处理代际，Storage 在同一事务提交源记录、权威字段、派生副本和 revision。事件只发布已提交状态。合法旧代的值写入走当前已生效关系，关系变更仍由代际提交机制负责。 | M3、[原子关联](../current/capabilities/atomic-data-associations.md)，`tests/cases/{lifecycle/association_publication,lifecycle/storage_association_recovery,sdk/storage_associations}.rs`。已追踪授权与发布边界。#84 已决部分见原[整改范围](issue-84-confirmed-findings.md)。 |
| C4 对象 `src/kernel_domain/storage.rs`、`src/services/objects.rs:270–477` | StorageObject 操作委托 ObjectHub 管索引和宿主物理文件。put 先索引后 rename，get 刷新元数据，SDK 发逻辑引用并负责文件句柄。显式错误包含索引/物理阶段。 | C4、[文件对象](../current/protocol/SDK_CONTRACT.md#c4-file-objects-vfs)，`tests/cases/c4/{objects,file_object,multi_process,storage_file_object}.rs`。已追踪正常动作。#84 错误处理已合并，跨介质崩溃窗口存在于既定设计，未复跑。 |
| Logger 与因果查询 `src/kernel_domain/logging.rs`、`src/services/logs/{mod,logging,log_spool,causal,memory}.rs` | 域 log 和进程诊断汇入 KernelLogHub。独立 WAL 提交是持久接收边界，日志表与导入游标同事务，成功后清独立缓冲。因果记录非等待交接、故障/遗漏计数、实时订阅与已导入历史分工明确。进度以 Logger 持有的真实状态为准。 | C1/C3、[日志游标和因果观察](../current/capabilities/log-query-pagination.md)、[进度](../current/capabilities/progress.md)，`tests/cases/logging/{backlog,causal,memory,native_dispatch,pagination}.rs`。已追踪接收与历史边界。OS 资源估计与恢复细枝索引。 |
| 观察、运行状态、系统信号 `src/kernel_domain/{runtime,observation,signals}.rs`、`src/services/observer.rs:43–105,113–202,208–295`、`src/router/subscriptions.rs:73–254,268–353` | 运行态查询读取 Router/Supervisor 的原事实，诊断计数为投影。Observer 历史有容量，最新状态可合并，遥测和通知的系统 Deliver 经订阅代际出口。订阅队列不是业务终态，日志/观察与系统事件各自确定采集事实。 | [观察与订阅](../current/capabilities/observation.md)、[域状态观察](../current/capabilities/domain-state-observation.md)，`tests/cases/{lifecycle/state_observation,unit/observer_memory,logging/native_dispatch}.rs`。已追踪订阅及 F07，慢观察效果未实测。#86 的 `web_ui` 特殊地址已移除。 |
| 定向事件 `src/kernel_domain/events.rs`、`src/services/events.rs:31–225`、`src/router.rs:813–865,1926–2014` | 关联、会话、端口等生产者决定已提交事实和参与代际。Events 保管订阅和单订阅序号，按权威锁提供快照及增量、候选安装后激活，经原 Outbox 投递。 | [定向域事件](../current/capabilities/domain-events.md)，`tests/cases/{sdk/domain_events,lifecycle/association_publication}.rs`。已追踪与观察分工、同一传输，事件次序争用未实测。 |
| 生命周期和装配 `src/kernel_domain/processes.rs`、`src/supervisor/{mod,config,assembly,process,client}.rs` | 本机控制与 kernel.supervisor 使用 Supervisor 的实际生命周期函数。配置校验、候选就绪、进程/worker 和回收由宿主持有。装配规格持久化后才发布路由。`probe_handler` 是公开声明的已知 no-op 兼容参数。 | M6、[控制通道](../current/operations/control-plane.md)、[启动握手](../current/protocol/SDK_CONTRACT.md#application-startup-handshake)，`tests/cases/lifecycle/{integration,registration,control_detach,transaction_cutover}.rs`。已追踪正常入口，与 [#73 已合并分拆](issue-73-implementation.md) 交叉核对，未提出重复拆分。 |
| 平台进程树、进程诊断与端口 `src/supervisor/{job,linux_launcher,linux_guard}.rs`、`src/diag/process_diagnostics.rs:36–265`、`src/services/{ports.rs,ports/relay_control.rs}` | Windows Job 及 Linux guard/process-group 是 OS 生命周期责任。`ManagedProcess` 保管 PID 与回收，诊断引用同一操作和代际。TCP relay 按已发布端口/后端版本纯转字节，应用协议保留在域。 | C1/B4、[回收](../current/capabilities/process-reaping.md)、[端口](../current/capabilities/port-bindings.md)、[诊断](../current/capabilities/process-diagnostics.md)。已追踪生产入口与真实权威。OS 失败、relay 重建和继承句柄的特殊分支索引。 |
| 本地 CLI 与管理 `src/main.rs:331–378`、`src/{control_cli,discovery_cli}.rs`、`src/frontend/{control.rs,control/client.rs,invocation.rs,interactive.rs}` | `call` 用 Invocation 桥接到普通消息路径。控制只处理宿主管理和投影。`--cli`/`--auto` 的演示用本地绑定的客户端发普通消息。本机接口由不同宿主角色持有，按各自真实回包消费。 | [CLI](../current/operations/cli.md)、[控制](../current/operations/control-plane.md)，`tests/cases/lifecycle/{control_detach,invocation}.rs`。已追踪公开路径及 F04。#74 已去除 Kernel HTTP，公开端口 relay 和工具分发仍各有独立职责。 |
| 静态检查与预检 `src/diag/{discipline,js_discipline,python_discipline,rust_discipline}.rs`、`src/preflight/{mod,platform,services,sqlite}.rs` | `--check` 汇总配置、源文件模式、现有 DB 结构，平台预检由 CLI 宿主在装配前执行其既有能力检查。生产事实仍归运行模块。扫描和诊断没有替代运行时身份认证、业务状态或 SQLite 提交。 | M1–M7、[CLI](../current/operations/cli.md)、[预检](../current/operations/preflight.md)，`tests/cases/{unit/discipline,lifecycle/preflight}.rs`、`tests/rust_discipline.rs`。已定位入口和结果边界，所有语言扫描模式、平台探针及文件系统分支只做索引。 |
| SDK 开发工具 `src/sdk_cli.rs:99–185`、`src/sdk_cli/{distribution,install,process,project,toolchain}.rs`、`{python_probe.py,node_probe.js,distribution.json}`，SDK `describe`/Rust `build.rs` | `sdk` 管安装、工具链、项目探查及清单。项目探针与运行态处理器目录分职，网络是显式 SDK 获取/工具链操作。相关子进程输出容量是工具结果采集。工具模块不在业务路由/回执链中。 | [CLI SDK](../current/operations/cli.md)、`tests/cases/sdk/sdk_cli.rs`。已定位开发入口、下载与运行的边界。工具供应、安装和跨平台行为索引。 |
| Python SDK `sdk/python/atelier_sdk/{__init__,_ipc,_describe}.py` | `send/request` 共用 `_submit`（214–275、287–345），端点写入和读循环同属客户侧传输（1103–1170）；`wait_result`/`forget_result` 操作本地结果，内核回执为权威。C4 拦截、句柄及缓存服务于显式索引/对象调用。 | [Python SDK](https://github.com/CurioForges/Kernel/blob/250a32191d7c80f58f71e9b5af730c67af8915a4/docs/current/sdk/python.md)、`sdk/python/tests/test_domain.py`、`tests/cases/sdk/python.rs`。已追踪提交/读写及结果入口。启动、文件变体和清理的全部边界部分覆盖。 |
| Node SDK `sdk/nodejs/{index.js,index.d.ts,vfs-loader.mjs,vfs-hooks.mjs,vfs-shim.mjs,describe.js}` | `send/request` 共用 `_submit` 和写入背压。Decoder、分发、回执关联位于 `index.js`。VFS 适配保留语言自身文件语义，SDK 不决定对象持久结果。 | [Node SDK](https://github.com/CurioForges/Kernel/blob/250a32191d7c80f58f71e9b5af730c67af8915a4/docs/current/sdk/nodejs.md)、`sdk/nodejs/tests/domain.test.mjs`、`tests/cases/sdk/node.rs`，已追踪 F01 及普通读写、结果入口。TS 类型消费者、加载器和非普通生命周期的完整覆盖仍需补足。 |
| Rust SDK `sdk/rust/src/{lib,wire,facilities,causal,describe}.rs` | `send/send_many/request` 共用 owned `Value` 提交（`lib.rs:371–465,505–556`）；异步读写和结果等待独立于权威消息状态。设施转发、作用域与显式 VFS 服从同一契约。 | [Rust SDK](https://github.com/CurioForges/Kernel/blob/250a32191d7c80f58f71e9b5af730c67af8915a4/docs/current/sdk/rust.md)、`sdk/rust/src/tests.rs`、`tests/rust_sdk_e2e.rs`。已追踪普通路径。完整语言/OS 组合和运行态测试只索引。 |

## A01–A09 判定与后续依赖

| 检查项 | 本轮结论 |
| --- | --- |
| A01 同一职责的多实现 | 已核对生产 IPC、`call` 与进程内 kernel 的同一 Router/Ledger/Outbox。Control Pipe 的管理/握手职责独立，发现仍共用投影。F04 为固定管理请求规则，F05 为公开库适配器残留。 |
| A02 正交属性被拆成基础机制 | #55 / PR #59 的统一业务帧已进入基准，普通/会话与单次/流式使用原 `send/deliver`；逐消息信用、会话代际状态和多消息出口分职。已追踪模式组合的共同入口，未重验全部组合。 |
| A03 公共设施旁路 | F03 确认出队结构校验缺口。进程内 kernel、CLI 及域继续使用普通消息入口。会话 close 由内核结算并复用 Ledger，单向诊断/系统事件和独立管理具有公开契约。 |
| A04 权威与一致性 | F01 确认提交值所有权风险，F03 确认持久记录结构边界差异。#69 提交身份、#94 回执归属、#84 校正及装配持久决定有现行实现/既有证据。关联副本是同一事务受控派生；观察、事件和回执发送不构成第二份业务权威。 |
| A05 局部限制、丢失与背压 | F02 为明确整改。F01 为写入背压下可见语义，F04 区分管理请求、发现预算和编码限度。F07 说明上游交接未计入代际出口窗口。单消息信用、队列窗口、分页、日志导入与历史保留各有独立责任。 |
| A06 内核与业务域边界 | #74 的 HTTP 入口及 #86 的废弃地址路径已移除。实际宿主 TCP 功能为配置管理的薄 relay，SDK 下载为开发工具。业务仍走本机认证端点，未发现把业务网络通信移回内核。 |
| A07 外观统一掩盖旧路径 | F05 记录保留的本地 JSON 适配入口与调用者限制。`probe_handler` 是明示兼容字段，不执行探针。#88 AK02 不回退域端旧协议，旧持久信封解析服务于启动校验与收敛。 |
| A08 代码、契约和测试一致性 | F01–F04 各以适用证据定位，F06 确认为小型文档差异。原 #84 的 upsert、批量结果和 C4 行为已进入基准。测试源码覆盖明确行为，未把历史通过外推为当前实测。 |
| A09 模块边界和依赖方向 | #73 的私有分拆仍按原进程、发送、订阅职责工作。日志实时/持久、Observer/定向事件、装配持久决策/运行版本及 OS 适配均有独立职责。F07 留实际负载问题，现有证据不支持再分拆或合并。 |

- **建议发布前处理**。F02 与 F03 已有正式业主结论。F02 依赖现有真实读取终止条件和 C3 同步更新。F03 依赖 Packet/Outbox/Ledger 共用对应结构并保留启动完整性。F01 先裁定公开提交语义，再决定是否实施及验收。以上均指后续工作，本阶段未改生产行为。
- **其余建议非阻塞**。F04 控制信封是否允许调整、文件/线上规则如何对齐需要业主决定。F05 取决于 Rust 库 API 的承诺及用户。F06 是精确文档校对。F07 只有静态边界描述，尚无真实资源影响证据。已合并 #55/PR #59、#73、#74、#84、#85、#86、#88、#94 的专项不重复施工。#52、#96、#97、#98、#71 及最终 6.3 复审不在本阶段。

## 核查方法、实际结果与未覆盖范围

- 在 Windows 工作区读取 GitHub #75 全文、四条业主评论和 PR #81 正文、讨论及补丁。核对本地 `git status --short --branch`、`git rev-parse HEAD 'HEAD^{tree}'`、`git diff --stat 391839d HEAD` 和关键历史差异。PR 为 open draft，head、base 和本地 12 行计划相符。开工即有未跟踪 `.serena/`，不属于审计交付。
- 以 `rg --files`、`rg -n`、`git grep -n` 及定向阅读源码/当前正文追踪入口、出队、持久事务、回执和三 SDK。用历史 `6b8ca00..391839d` 文件差异及现行函数对比前三个优先项。对现有好路径用例和已登记证据只做源码/记录核对。
- 用只读 PowerShell 检查此报告的 38 个本地链接、8 个标题锚点及行尾空白，均通过。`git diff --exit-code` 确认既有跟踪文件无改动。
- 文档检查器 `python scripts/check_docs.py` 未启动。当前 `python.exe` 指向 WindowsApps 别名，系统无法访问。仓库阶段提交在 `git add` 时因工作树的 Git 索引锁目录不可写停止。此报告仅保存在当前工作区，未提交或推送。
- 本轮未运行 Kernel 构建、Rust 测试、Python/Node/Rust SDK 测试、真实内核/CLI 验收、预检或矩阵 CI，未复跑前三项的历史验证。没有执行故障注入、错误帧、资源压力、容量极限或触达 Gitea。运行时覆盖仍包括各平台生命周期/回收、候选切换与并发、三 SDK 全语义组合、合法控制面流量/资源条件、所有索引查询计划，以及表中标明的仅索引内部路径。最终复审需按届时主干做增量对照。
