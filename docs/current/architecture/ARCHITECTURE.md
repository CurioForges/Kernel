# Atelier Kernel：Rust 单机多域微内核设计方案

**适用范围：** 当前主干（AK02、C ABI 2.0、C4 原生挂载、日级持久化）；这些机制已包含于正式 v0.1.0，v0.1.1 纳入后续 CLI 与示例改进，v0.1.2 增加兼容的未分组日志查询与可选 Windows 挂载注册，详见[版本说明](../release/README.md)。
**实现语言：** Rust（内核宿主与基础设施） / 语言无感（各业务域）
**系统定位：** 单机多域可组合系统内核基础设施（非分布式、域间零网络通信），负责接管域生命周期、生成全局消息 ID、保障逐目标幂等投递、跨域自动路由、四阶段状态回执、全局消息实时观察、按域数据存储以及原生基础设施方法提供。

---

## 一、内核核心准则（11 条基线铁律）

1. **非分布式、域间零网络通信**：系统为纯单机微内核架构，域间协议不使用网络；对外 TCP 端口可通过域装配规格 `ports` 声明，由内核独立薄转发进程托管。内核与各域之间仅通过操作系统内核态的**专用命名端点（`ATELIER_IPC_OUT` 域→内核、`ATELIER_IPC_IN` 内核→域；Windows 命名管道 / Unix domain socket，与 `stdout/stderr` 诊断物理分离）**按[长度前缀](../capabilities/transport.md#帧格式)传输独立编码的信封与载荷。
2. **域（Domain）为最小组装单元，生命周期由内核全权接管**：内核是系统的唯一启动入口与宿主，负责拉起（Spawn）、监控、重启和销毁各域子进程。任何语言编写的业务进程通过统一 Rust 客户端的 C ABI 注册处理器及启动，专用端点只由客户端持有。
3. **身份由端点决定，不依赖 JSON 声明**：内核在拉起某域子进程前，为该代际创建一对私有端点并与该域身份（`domain_id`）绑定。从这条端点发出的任何消息或回执，其所属域身份由内核根据"消息到达哪条端点"直接判定并注入，不信任消息中自行声明的来源；这不是操作系统安全沙箱。
4. **消息 ID 由内核统一生成**：发送域在提交消息时无需自己生成全局消息 ID；消息进入内核的第一时间，由内核统一分配全局唯一的逻辑 ID（`logical_id`），再为每个目标拆分消息分配独立 `message_id`，并通过回执告知发送端。
5. **来源代际内的提交判重与逐目标回执由内核保证**：内核维护权威的投递状态与幂等账本，从**发送端提交去重（`(source_domain, 进程代际, seq)`）**、**逐目标 `message_id` 状态机防重投**、**重复回执吸收**以及**存储主键防重**维护消息身份和单调终态。这不是跨进程或跨重启的业务恰好一次保证。
6. **处理器契约与 `域.消息处理器` 自动路由**。域启动时提交一批显式处理器契约。内核统一编译校验，并原子发布 `<domain>.<handler>` 路由和对应代际的契约。
7. **无效目标前置拦截（零盲发）**：内核仅向就绪且处理器契约合法的目标投递。目标已装配但尚未上线时，来源代际可以暂存持久消息。离线目标的临时消息、未装配的目标和在线但不存在的处理器立即返回 `TargetInvalid`。详见[业务消息投递](../protocol/SDK_CONTRACT.md#business-message-delivery)。
8. **两层消息结构，隔离业务演进**：
   - **上层为内核契约元数据**：包含内核生成的 `message_id`、端点绑定的 `source_domain`、目标位置列表（`targets`）、消息类型（`message_type`）与参数列表（`params`），用于内核路由、幂等账本、回执关联和按域建表。
   - **内层为实际数据包（`data`）**：标准 JSON 格式。域内部独立演进业务字段，内核消息契约与存储表列结构保持一致。这是逻辑结构；AK02 线上把 params 与 data 同放于独立载荷，内核按声明校验而不解释业务语义。存储服务按 [存储索引维护流程](../capabilities/storage-indexes.md) 管理派生索引。
9. **四阶段标准回执、实时观察与“存储即消息”**：
   - 业务投递的阶段和异常终态以[宪法 C3](CONSTITUTION.md#c3--四阶段回执与零盲发契约)为准。`Sent` 是目标出口接受消息，不是管道已经写完；`Completed` 权威确认公开契约定义的操作已完成，调用方直接使用其 `data`。
    - 内核以“域”为单位利用上层契约元数据自动建表，内层存标准 JSON 数据包；存储操作以 `message_type` 表示，**增、删、改、查（CRUD）完全等同于向内核发送一条标准消息**。域提交的写入严格绑定端点所属域，内核依照已生效的原子关联派生等值同步写入。读取操作支持通过 `params.domain` 跨表只读查询。
10. **内核基础设施方法 vs 严格禁止域间发布订阅**：
    - 内核提供系统级基础设施目标（`kernel.*`），由内核分发并通过[统一客户端](../protocol/CLIENT_ABI.md)使用。
    - 业务路由列表（`available_handlers`）严格**排除**所有 `kernel.*` 处理器。
    - **域间通信严格禁止 Pub-Sub 强绑定**，只允许点对点精确路由；内核提供日志、遥测、告警与观察流，以及定向域事件；它们经统一客户端显式订阅。系统推送采用 `DeliveryPolicy::Ephemeral` 瞬态推流，不占用账本、零收据产生，域断开连接时内核自动清理订阅。
11. **候选隔离就绪、路由切换与失败回滚**：
    - 针对运行中域的更新，内核支持两阶段平滑滚动：拉起携带独立 `instance_id` 的候选版本进程，接入隔离端点并不承接任何业务流量。
    - 候选完成处理器注册及原生客户端应用启动握手后才可切换路由；`probe_handler` 仅为兼容保留。
    - 候选就绪：原子切换路由，旧实例进入 `Draining`；有限宽限后明确失败收敛剩余在途消息并回收旧进程。不保证业务请求全部无损完成。
    - 候选未就绪或连接失败：销毁候选实例并回收资源，原版本实例持续不受影响地对外服务，自动回滚。

---

信息正确性的责任与消费边界遵循宪法的[信息权威归属](CONSTITUTION.md#producer-authority)。域间共享契约，不另立同一业务事实的第二来源。

![内核整体架构：业务域、原生客户端、AK02、运行时、基础设施及其存储边界。](../figures/overview-zh.svg)

图例：实线双箭头表示运行时交互；此图为逻辑视图，并非模块导入图。

## 二、模块划分与源码映射

![实际源码模块：AtelierKernel 装配、传输入口、Supervisor、Router、内建域及服务的职责。](../figures/modules-zh.svg)

图例：箭头表示主要运行时调用或装配关系，同排卡片表示并列职责；下表是详细源码映射。图示入口为 [src/lib.rs](../../../src/lib.rs)、[Router](../../../src/router.rs)、[Supervisor](../../../src/supervisor/mod.rs)、[内建域](../../../src/kernel_domain/mod.rs) 与 [Nucleus](../../../src/core/nucleus.rs)。

| 模块 | 源码文件 | 核心职责 |
| :--- | :--- | :--- |
| **命名端点传输** | `src/edge/endpoint.rs` | 每代际一对端点（Windows 命名管道 / Unix domain socket），`EndpointListener` 负责 accept，`EndpointStream` 拆成阻塞写与轮询读两半。 |
| **核心协议与两层契约** | `src/core/protocol.rs` | 定义帧、消息、回执、观察事件与内置目标。 |
| **消息状态机（核）** | `src/core/nucleus.rs` | 持有活跃消息状态和登记中、在途的提交；四阶段单调推进，消息终态结算所属提交。 |
| **账本门面与历史权威** | `src/services/ledger.rs` | 生成带内核实例 UUID 的唯一 ID，按来源代际维护提交去重与高水位。含非瞬态子消息的终态提交身份转入代际临时 SQLite。Durable 终态结果按需从日级 `audit` 表读取。 |
| **回执持久化** | `src/services/ledger/persistence.rs` | 用一条写入路径合并回执事务。Durable 接纳和终态在外层事务提交后才能发布。Received 和 Started 先由内存账本承接，每秒合并更新在途行。 |
| **出口持久化与有界队列** | `src/services/outbox.rs` | `kernel_outbox` 持久 spool、三通道优先级、内存上界与临时磁盘溢出、「实际写完才清除」。 |
| **全局消息观察组件** | `src/services/observer.rs` | 独立旁路观察器 `KernelObserver`，多订阅者实时流式观测与历史快照检索，不阻塞主投递链路。 |
| **定向域事件** | `src/services/events.rs` | 绑定订阅与接收代际，排序快照和已提交事实，经公共 Outbox 发送。 |
| **按域存储引擎** | `src/services/storage.rs`、`src/services/storage/lifecycle.rs` | 按域建表、写隔离和跨域读取；正式库与 UTC 日级 TMP 库；持有存储与关联事务的提交权威。 |
| **C4 文件对象** | `src/services/objects.rs`、`src/services/objects/native/` | 创建域及逻辑路径索引、显式提交、真实挂载及 TMP 回收。业务进程使用标准文件 API。 |
| **结构化日志与游标查询** | `src/services/logs/` | 同步 WAL 缓冲 + 批量导入 UTC 日级 `hub_logs`、游标分页、实时订阅；实际输出时固定因果父分组。 |
| **因果上下文** | `src/services/ledger/causal.rs`、`src/services/logs/causal.rs`、`client/src/causal.rs` | 客户端传播活作用域；账本验证调用边；日志负责实际日志的分组，不产生日志以外的事实。 |
| **对外端口托管** | `src/services/ports.rs` | 独立薄 TCP 转发进程、代际后端切换、连接排空与故障恢复。 |
| **契约校验与自动路由器** | `src/router.rs`、`src/router/waiting.rs` | 认证来源代际，维护 `<domain>.<handler>` 路由表，校验契约并提交到目标 Outbox。来源代际的附属容器保存等待目标就绪的信封和载荷，生命周期仍由 Ledger 管理。处理系统流交付、候选路由交接和回执发布。 |
| **进程内 kernel 域** | `src/kernel_domain/` | 首先由宿主装配。经 `DomainPipeClient` 接收内置处理器调用，由独立任务执行并报告回执。调用权威服务完成具体操作。 |
| **处理器契约发现** | `src/handler_discovery.rs`、`src/handler_discovery/builtin.rs` | 对已发布业务契约与编译进内核的内置描述执行同一筛选、排序和有界投影。域 IPC、控制面和离线 CLI 共享描述，CLI 渲染文本。 |
| **域宿主与代际生命周期** | `src/supervisor/mod.rs` | 创建端点并拉起子进程、物理绑定 `domain_id` 身份、代际隔离、崩溃自动恢复，以及候选注册就绪、路由切换与失败回滚。 |
| **域的进程回收边界** | `src/supervisor/job.rs` · `src/supervisor/linux_guard.rs` | Windows 用 Job Object（`KILL_ON_JOB_CLOSE`，挂接失败或域指定 `windows_job: false` 时退回快照遍历），Unix 按代际建立和清理进程组。Linux 另有同会话、独立进程组的守护进程处理内核意外退出。详见 [进程回收](../capabilities/process-reaping.md)。 |
| **控制通道（运行期装配）** | `src/frontend/control.rs` | 命名管道上的行分隔 JSON 控制平面：`hello` / `attach` / `detach` / `update` / `list` / `snapshot` / `handlers` / `ping`。不属于域、不进账本、不产生回执；让内核能以**零域**启动并在运行期接入业务域。见 [control-plane.md](../operations/control-plane.md)。 |
| **消息调用入口** | `src/frontend/invocation.rs` | 本机 CLI 经命名端点和内核常规路由访问业务及内置处理器，消费流式增量并接收终态回执。见 [调用业务处理器](../operations/VARIANT_GUIDE.md#调用业务处理器)。 |
| **持久宿主启动预检** | `src/preflight/` | 在打开正式入口和启动业务域前检查实际路径、平台能力和独立持久服务。报告期限、启动结果与清理状态。见[启动预检](../operations/preflight.md)。 |
| **机器宪法与契约检查器** | `src/diag/discipline.rs` | 实现机器宪法的静态检查子集 M1、M4–M7（`atelier-kernel --check`），校验规格、表结构、行级损坏及多语言域源码；M2、M3 由内核运行时执行。 |

---

## 三、内核内置基础设施规范

内置目标属于宿主装配的进程内 `kernel` 域。它和外部域共用身份、契约校验、Outbox 和 Ledger。来源的帧入口锁在投递边界释放，内置处理器在独立任务中执行。`Received` 由该域实际接收后报告，`Started` 由执行任务报告。

宿主先装配 `kernel`，关闭时先停止接收新提交，再排空已接纳的内置任务并释放资源。业务域无法挂载、替换、卸载、停止、重启或滚动更新 `kernel`。运行时查询可以查看其实际代际和路由，默认的应用路由目录沿用既有查询范围。

### 1. `kernel.registry`（服务注册与元数据发现）
- **说明**。域启动时通过 `atelier_handler` 登记、`atelier_run` 提交[处理器契约](../protocol/SDK_CONTRACT.md#business-handler-contracts)。调用 `QueryHandlers` 可查询当前路由及其运行代际的契约。
- **发现范围**。默认返回完整应用契约，显式使用 `scope=builtin` 或 `scope=all` 可查看内置描述。在线注册与离线帮助共享内置声明。完整协议见[发现接口](../protocol/SDK_CONTRACT.md#handler-discovery)。

### 2. `kernel.storage`（按域隔离存储即消息）
- **说明**：按域自动建立 `store_<domain_id>` SQLite 数据表。域提交本域写入，内核按[原子数据关联](../capabilities/atomic-data-associations.md)在同一事务内同步获授权的字段。读取类操作通过 `params.domain` 支持跨域只读查询。

### 3. `kernel.logger`（统一结构化日志与任务进度）
- **说明**：各域通过专用 log 帧向内核输出日志，杜绝标准输出污染；支持分级过滤（`level`）与来源过滤（`source_domain`）；实时日志和活动进度；仅实际日志带内核验证的因果分组。回执和观察事件不自动生成日志；历史查询不提供另一个因果树入口。

### 4. `kernel.telemetry`（高频遥测指标与传感器流）
- **说明**：面向传感器数据、UI 刷新高频状态与系统性能指标，经内置处理器完成上报；推送给已订阅的域时不产生业务回执。

### 5. `kernel.notify`（系统告警通知与事件广播）
- **说明**：支持各域广播通知或触发严重告警（`severity`：info / warning / error / critical），推送到所有已订阅观察者。

### 6. `kernel.runtime`（域运行态拓扑与装配查询）
- **说明**：提供当前内核所有受托管域的活跃状态、当前代际 `instance_id`、已就绪的路由列表、OS 进程信息（PID、启动命令、工作目录、重启策略与已重启计数）。

### 7. `kernel.observer`（全局消息生命周期观察与快照）
- **说明**：允许审计与监控域检索内核全局消息最近的处理快照（支持按 `message_id`, `target`, `source_domain` 过滤）；支持实时流式监听全局消息状态变更事件，且在域异常断开时内核自动注销清理。

### 8. `kernel.supervisor`（域生命周期管理与平滑更新）
- **说明**：提供对指定域的显式拉起、受控停止（显式停止不触发崩溃自动重启）和重启；实例 SQLite 保存成功装配的进程规格。无显式 spec 时复用已提交规格。候选注册及应用启动握手后，内核持久提交，再切换路由和已有端口后端。

### 9. `kernel.events`（权威运行时事件）

域通过一次订阅接收其相关对象的快照与增量。生产者提供已提交事实及确切参与代际，事件模块通过公共 Outbox 定向发送。[域事件协议](../capabilities/domain-events.md)

---

## 四、消息身份、日志与契约规范索引

- **日志来源契约**：详见 [CONSTITUTION.md](CONSTITUTION.md) 的 `C1`（命名空间强绑定）与 `M2`。所有日志记录强制注入内核认证的 `source_domain`，禁止伪造。
- **消息身份契约**：详见 [MESSAGE_IDENTITY.md](../protocol/MESSAGE_IDENTITY.md)。每次提交共享 `logical_id`，每个目标拥有独立 `message_id`。
- **统一 Rust 客户端责任边界**：详见[域客户端与消息契约](../protocol/SDK_CONTRACT.md)。统一 Rust 原生客户端负责协议适配与基础设施客户端封装，不包含业务验证或私有准入队列。


## 核心可靠性实现基线

持久接收/恢复、每代际传输窗口、进程资源所有权及尽力观察的当前状态转换见归档 [核心可靠性验收记录](../../archive/CORE_RELIABILITY_ACCEPTANCE.md)。接口与职责维持上述边界；Durable 真相在 SQLite，正常历史结果不驻留 Rust 内存账本。具体可靠性契约以 [CONSTITUTION.md](CONSTITUTION.md) 为准。

## 能力文档

- [命名端点传输](../capabilities/transport.md)：端点命名、读写语义、平台差异与安全边界。
- [端口绑定](../capabilities/port-bindings.md)：外部入口与域代际分离，跨域消息仍走 IPC。
- [域状态观察](../capabilities/domain-state-observation.md)：真实状态写入驱动，订阅初始镜像及最新状态合并，无轮询。
- [观察能力使用说明](../capabilities/observation.md)：生命周期、进度、遥测、通知及其丢失边界。
- [日志游标分页](../capabilities/log-query-pagination.md)：`before_id` 游标、页预算与继续游标。
- [进度状态](../capabilities/progress.md)：显式 `running` / `completed` / `failed` / `cancelled`。
- [出口溢出](../capabilities/outbox-overflow.md)：超过内存窗口时临时磁盘暂存及其边界。
- [进程诊断](../capabilities/process-diagnostics.md) / [进程回收](../capabilities/process-reaping.md)：代际故障诊断与回收可见性。
