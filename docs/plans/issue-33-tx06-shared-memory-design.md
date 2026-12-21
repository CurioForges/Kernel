# TX-06 · 滚动接任的共享内存设计与验收

配套文档为 [TX-01 至 TX-22 源证据](issue-33-kernel-atomic-transactions.md)。下文保留 TX-06 的基线、实施前设计、原型和独立模块证据。当前实现使用既有临界区内 CAS 与目录物化，relay 直接按共享字读取。实际接线、全量测试与最终帧门故障注入见 [施工与证据](issue-33-kernel-atomic-transactions.md#tx-0122-施工与证据) 和 [架构复审修订](issue-33-kernel-atomic-transactions.md#架构复审修订)。发布前已收到所有 Prepare ACK；发布及本地装配无需等待控制面应答、持久确认或观察 History。接任观察延迟时，旧通知失效由 Router 当前条目决定。

当前模块的接口和布局见 [transactions.rs](../../src/transactions.rs)。实现采用锁定的 `shared_memory 0.12.4`，ABI v1 在带会话 UUID 的名称下映射一个 offset 0、自然对齐的本机 `AtomicU64`。POSIX 名称以 URL-safe Base64 保留完整 UUID，含前导斜线仍短于 Darwin 的 31 字节限制。Windows 后备文件名使用小写 UUID 十六进制，避免大小写折叠造成别名。下文的 128 字节/offset 64 属于早期原型示例。 [Darwin XNU 定义](https://github.com/apple-oss-distributions/xnu/blob/main/bsd/sys/posix_shm.h#L52)

阶段由提交调用持有，读者只在逻辑读取开始时 `pin` 一次，随后用返回版本消费参与者拥有的候选数据。正常 owner Drop 发布关闭哨兵，强制退出场景通过上层控制连接判断会话生存。模块不会接管该控制连接，也无法在 owner 被强制结束时替它清空映射。验收用例直接使用模块的发布与读取接口，使用模拟参与者和实际 OS 子进程。当前模块已在 HUR 和原生 Debian 各通过 8 个用例，见 [模块验收](issue-33-kernel-atomic-transactions.md#模块验收)。

**Windows 实测边界。** `shared_memory` 0.12.4 的 Windows 创建路径实际在系统临时目录的 `shared_memory-rs` 下创建文件并映射，创建与打开依赖该目录。发布段只做原子 CAS，没有显式磁盘写入、刷盘或持久化确认。强制终止发布者后实测旧名称仍可打开，打开成功因此不能作为发布者存活证据。新会话从不重新采用该映射，旧 epoch 与新会话身份不匹配。原型以前关于 Windows 默认使用页文件的描述据此更正。接入前建议 Dot 确认部署进程沿用双方可访问的临时目录及既有控制路径，并单独决定强制退出后备文件回收的责任归属。若将来要求 Windows 完全没有文件后备，需由业主复审库版本或能力，因为 0.12.4 的原始对象开关只用于打开已有映射。 [0.12.4 Windows 映射源码](https://docs.rs/crate/shared_memory/0.12.4/source/src/windows.rs)

## 1. 基线与反例

- **Supervisor** 的 operation 锁串行同域的 update/stop/restart/detach 和 monitor 的恢复分支。`launch` 重用既有公开监听器，为候选分配不同的内部端点，等待候选注册和应用 Ready；兼容性判断拒绝改变在用域的公开端口配置。接任先发 N 个同步 relay switch，再让 Router 接任，最后安装 Supervisor 的 process/spec。旧进程清理由 Supervisor 持有，入站更新回复在现有 #25 确认之后。[`src/supervisor/mod.rs:592–685`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/supervisor/mod.rs#L592-L685) [`src/supervisor/mod.rs:951–1021`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/supervisor/mod.rs#L951-L1021) [`src/supervisor/mod.rs:1415–1613`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/supervisor/mod.rs#L1415-L1613)
- **Forwarder** 子进程独立运行。活监听循环为每个 accept 后的连接在 Routes 锁下选后端、增加计数并捕获地址，转发线程用这个地址直到连接结束。控制线程先写 Routes，再回 ACK。父侧控制锁只串行该 relay 的请求，响应等待为单次 2 秒，另有写入、flush、锁等待和回滚。回复没有事务、代际和请求关联字段。仅看父侧 `backend` 的更新时刻无法确定子进程实际生效。[`src/services/ports.rs:51–123`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/services/ports.rs#L51-L123) [`src/services/ports.rs:132–211`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/services/ports.rs#L132-L211)
- **Router** 在 domain gate 和两个写锁中接任 pipe/handler/route，把旧 pipe 放到 draining；普通目标分发在相同两把读锁下取 pipe+contract。Supervisor 状态和各 relay 不在该局部临界区。运行查询先复制路由、契约和代际，再分别查规格、PID、有效端口；控制面 `snapshot` 甚至另读一次全局 routes。当前端口投影按 Supervisor 已安装实例匹配并查询父侧转发配置。[`src/router.rs:594–650`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/router.rs#L594-L650) [`src/router.rs:2524–2559`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/router.rs#L2524-L2559) [`src/router.rs:1957–2035`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/router.rs#L1957-L2035) [`src/supervisor/mod.rs:1209–1240`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/supervisor/mod.rs#L1209-L1240) [`src/frontend/control.rs:548–604`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/frontend/control.rs#L548-L604)

**可证伪反例。** 两端口域 A→B。让第一个 relay 安装 B 且响应，暂停更新线程在第二个 relay 命令以前。先从第一个入口获得 B 的响应，响应返回后才发起消息路由调用，此时仍可拿到 A 的响应，第二个端口也仍可选 A。整个区间内 update 未结束，仍无法把两次按实时时序排列的成功选择归到一个共同提交点。源顺序证明这个执行允许发生，实际频率与真实故障率未测。另在 Router 接任后、Supervisor 安装前暂停，单条 runtime 查询可以得到 B 的处理器与 A 的 PID/规格，混合代际是额外的读路径问题。

## 2. 单次读取的范围

TX-06 只给同一域的一次滚动接任定义发布点。一次逻辑读取对该域只选一次代，随后用固定的目录项或连接参数完成。独立 TCP 连接、独立 IPC 目标投递和独立查询可以分别落在发布点两侧。多域响应逐域读取，一个 Send 的子目标仍独立投递。TCP 选择发生在 accept 之后的本地登记点，现有长连接上的后续 HTTP 请求继续用该连接原后端。

| 入口 | 单次 pin 覆盖的字段及现有边界 |
| --- | --- |
| TCP | 绑定名对应的后端地址、连接所属旧/新代及其计数。转发线程沿用捕获的地址完成转发和计数递减，整个连接不再选代。 |
| 业务目标选择、处理器发现 | Router 的在役状态、instance ID、同代 pipe、handler 集合及契约，包括新增、删除、重名的 handler。业务投递在释放目录锁后沿原路径校验、接受入队、推进回执。已选 pipe/contract 和 Ledger 通道绑定继续解释该投递。 |
| QueryRuntime / QueryDomainAssembly | 同一行的 instance ID、status、routes、handlers，连同 process 中的 PID、command、args、working_dir、配置 ports、active_managed_ports、windows_job、自动重启配置及 restart_count、is_stopped。端口条目仍是已选代的内核转发目标，不表示探测到可达。ledger、observations、logging 等诊断在锁外按原语义采集。 |
| 控制 list / snapshot | 同一已知域的 domain_id、PID、status、restarts 及 snapshot 的域 routes。snapshot 顶层 routes 仍以 Router 的路由成员为准。与已知域行重叠的部分复用同一次 pin，仅有 Router 登记的路由也继续公开。各入口按原成员来源枚举，未注册字段、全局计数和 uptime 沿用原语义。 |
| 观察与更新响应 | Observer 由 Router 在接任后报告原有状态转换，继续按既有规则产生镜像和通知；观察流不参与选代。Update 的旧/新 PID、instance、结果和 association_warnings 来自该次更新，按原流程返回。公开响应不增加 epoch、session 或事务状态字段。 |

Router 拥有管道和契约，Supervisor 拥有进程、规格和端口分配，relay 拥有本地后端项和连接计数。选代字只记录生效版本。候选的启动、Ready 后端口要求、业务初始化的外部副作用、日志及诊断均沿既有契约。这里的准备不可见特指候选尚未成为对外有效服务代际。

## 3. 发布与本地锁不变量

### 独立模块的最小内部契约

首期唯一调用点是 `DomainSupervisor::update_process_domain` 的**已有进程滚动替换分支**。控制管道和内置 `UpdateDomain` 维持现有入口，汇入同一调用点。Supervisor 持现有每域 operation 锁并提交一份有序 Prepare 清单。独立事务模块按序推进并收集已经准备的资源句柄，在最后的 Router 本机临界区执行唯一 CAS，失败时按逆序调用参与者的本地取消/释放。这个模块只管理本次调用的阶段、准备顺序、取消顺序和发布字封装。它不持有进程、路由、连接计数或数据绑定的业务含义；首期同步执行清单即可，无新增调度、事务日志或长期结果缓存。

| 调用内阶段 | 转换与对读者的含义 |
| --- | --- |
| Preparing | 清单提交后进入。只装入待发布内容，查询仍从生效字选原 epoch；参与者的 Prepare ACK 只说明其本地候选已装好。 |
| Committed | 所有步骤完成，模块在 Router 提供的锁保护范围内以原 epoch 为 expected 执行 CAS。只有 CAS 成功进入 Committed。读者直接读取生效字，阶段枚举无需共享。发布后只做既有确认、观察和资源退役，后续失败不调用取消。 |
| Aborted | 任一 Prepare 或 CAS 失败，在本次尚未写过生效字的前提下进入 Aborted；已准备项反序释放。失败步骤负责自己已创建但还未交给模块的资源。旧代继续依既有事实服务。未确认的远端候选若未能立即清理，仍不可选，其短生命周期由现有控制连接、下一次准备或既有进程回收收尾。 |

参与者保留各自的资源权威。Supervisor 提供 launch/Ready、规格、进程和绑定端点及原有生命周期清理。Router 提供注册候选、管道与契约、封存和候选移除，最后提供域帧门/目录写锁包围的短发布区。每个 relay 在自己的 Routes 锁内保存绑定项和连接计数，以现有私有通道接收 Prepare。模块不代理这些调用路径，也不接管参与者的 I/O。首次接入时建立的 A 会话可以由原生命周期所有者保留供后续尝试，候选 B 的释放不会解除正在服务 A 的映射。

**实际顺序与清理矩阵。** 校验规格、公开端口固定与无旧进程时的直接启动仍在既有入口完成。已有进程才执行以下清单。

| 顺序 | 所有者与准备动作 | 当步失败或随后取消 |
| --- | --- | --- |
| 1 | Supervisor launch 候选，Router 隔离登记候选管道和契约，等待现有注册及应用 Ready。 | 沿用 Router abort_candidate、Supervisor 候选进程/pipe 清理及进度清理。A 的进程和路由保持在役。 |
| 2 | 模块分配会话/下一个 epoch。Supervisor 按原绑定记下 B 的候选进程规格和端点。若有 relay，先把运行中的每个 relay 按第 5 节接入同一 A 会话。 | 释放 B 的 Supervisor 项，尚无人借用的映射随 owner 释放。已接入 A 的 relay 继续通过唯一选择服务原后端，映射由生命周期所有者保留，失败后仍收回步骤 1 的候选。 |
| 3 | 仍用原端口顺序逐个给 relay 装 B 的候选地址，确认会话、epoch 和该进程实例的准备应答。零端口跳过。 | 已装入的 B 项逆序取消，未确认项也不参与路由；迟到的 B ACK 只能归给原尝试。然后释放步骤 2、1 的 B 项。当前后端从未指向 B，无需切回。 |
| 4 | Router 取得既有域帧门和目录写锁，依现有 Ready/代际判据封存 B，保留可由旧读者持有的 A 项。此处是最后一个本机 Prepare。 | 放弃未发布的 B 项并回到前三步的取消，旧声明、旧目录和旧连接不受影响。 |
| 5 | 模块在同一锁段用预期的原 epoch 做一次 CAS，Router 执行已有 #25 本机交接后解锁。 | CAS 失败走 Aborted。成功后由已有路径处理旧代排空及 #25 确认。已提交结果和已经接受的 B 请求不能撤回。 |

**零托管端口。** 基线在 `candidate.bindings` 为空时跳过 relay switch，但 Router 接任与 Supervisor 装配仍分开，复合查询仍需同一代。没有跨进程读者时，事务模块用宿主内的同一个 `AtomicU64` 即可，省略 OS 映射、映射头/打开权限、relay Prepare/ACK、控制通道与计数检查。候选的注册及应用 Ready、独立模块的 Prepare/Committed/Aborted、单次 CAS、Router/Supervisor 的单次 pin、旧通道及现有约 600 ms 宽限、#25 交接与后续确认均仍适用。零端口不可在滚动更新中切成有端口，仍沿现有公开绑定变更拒绝。 [`src/supervisor/mod.rs:1454–1478`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/supervisor/mod.rs#L1454-L1478) [`src/supervisor/mod.rs:1531–1541`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/supervisor/mod.rs#L1531-L1541) [`src/supervisor/mod.rs:1557–1613`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/supervisor/mod.rs#L1557-L1613) [`src/router.rs:1957–2017`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/router.rs#L1957-L2017)

### 发布所需状态

每个有 relay 的滚动接任会话用一个共享映射，由 Supervisor 通过 #33 事务模块的共享字封装持有。域间各用各的生效字。拟定固定头为 magic、ABI、长度和会话 ID，初始化后不可变；示例在 128 字节映射的 offset 64 放对齐的 `AtomicU64` 作为 `active_epoch`。进程代际 instance ID 与提交序号各有职责，目录项按该会话和 epoch 取出实际 instance。`0` 留作未建立/结束，正常版本单调非零，已分配的失败版本也不复用，禁止回绕或由旧会话解释。重启由新会话重新建基线。准备与结果由既有 update 调用持有，无新的调度层、结果缓存、全局版本或公开事务接口。

首启监控在基线先经 Supervisor state 激活 ingress，再进入需要 operation 锁的分支。步骤 2 接入 A 与该激活共用原有 state/relay 边界排序。步骤 4 在全部远端 ACK 完成后才取原 Router 帧门与目录写锁。取帧门仍可能等待已经在这把锁内执行的旧帧，例如旧帧正在访问 Storage。这个等待属于 Prepare。进入发布锁段后不再取 Supervisor state、outbox、Ledger、Storage、观察或 relay 控制锁。 [`src/supervisor/mod.rs:980–1021`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/supervisor/mod.rs#L980-L1021) [`src/router.rs:594–650`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/router.rs#L594-L650) [`src/router.rs:880–967`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/router.rs#L880-L967)

模块在步骤 5 执行 `compare_exchange(expected_epoch, next_epoch, AcqRel, Acquire)`。远端 accept 和本地查询均使用已准备的 B。路由索引只定位域或在同一读锁内投影，新增和撤下的 handler 都由已选代的集合解释。CAS 后无需再发 switch 或等候缓存/观察刷新。旧 pipe 和进程按第 5 节移交清理，更新回复仍走旧有控制与确认时序。

### 同一个临界区内，先选代再登记

- **Kernel。** 目标路由在现有 `Router.domains.read` 内 Acquire 一次，若需 routes 索引按既有顺序取得 `routes.read`。同一次锁持有期间查出该代目录项并取得已有 pipe/schema 的拥有型引用。处理器发现同样在目录读锁内取所需快照/引用。复合查询在 `DomainControl.state` 和 Router 目录读锁均持有时只 Acquire 一次，在解锁前用该 epoch 固定 Supervisor 字段与 Router 字段。可以用拥有型引用和标量快照，格式化及回执在解锁后完成。读取端不按 epoch 再查第二次可变目录。目录写者用原写锁删除目录强引用，已经 pin 的元数据仍可读。旧 pipe 的对象引用也在锁内取得，随后的队列受理仍遵从现有关闭时限和失败结果。pin 不延长业务进程的存活时间，已有任务还可能在原排空截止或真实故障后失败。
- **TCP。** 同一 relay 的 accept 和 drain 查询共用已有 `Routes` 锁。accept 持锁执行 Acquire → 按该代查后端 → 按捕获的 `SocketAddr` 增加原表计数 → 取出地址 → 解锁；连接结束后在同一锁下按原地址减计数。首次接入前建立的连接沿用该表，见第 5 节。若此时停用或没有后端，按原语义关闭新连接。
- **TCP 退役证明。** 提交后，reaper 查询旧代时，relay 在 `Routes` 锁内确认看到的共享 epoch 已越过被查旧代，再读旧代计数。若 accept 已读 A、尚未登记，它仍持锁，退役查询必须等登记完成；若退役查询先持锁并读到 B，后取得这把锁的 accept 经互斥锁建立的 happens-before 与同一原子字的一致性，不能重新选 A。故只有已越过 A 且 A 计数为零才可提前回收，查询失败沿用原重试/截止分支。独立 relay 都须满足该条件或已确认退出。强制清理在原截止触发，可按原语义中断已经登记的连接；仍须经本地锁排序，不能提前释放读者还在登记的目录内存。Router 的对应证明由读锁内完成引用登记与写锁内摘除提供，和真实进程的退出时点分别验证。

### 锁序与禁止的反向边

| 路径 | 同时持有时的顺序 |
| --- | --- |
| 普通目标选择 | 已有 source frame gate → message gate → Router domains.read → routes.read（用到索引时）。放开目录锁才校验、入队、接触账本或发送回执。目标查找不取目标 frame gate、Supervisor state 或 operation。 |
| 复合查询 | Router 内置查询可已持来源的 frame gate，控制查询没有该门。先按入口的原成员来源取域名与 DomainControl 引用，释放注册表读锁，再取该域 state → Router domains.read → routes.read（若需）。只 pin 一域，释放目录锁及 state 后做投影和回执。查询不取 operation、任何目标 frame gate、relay 控制锁或数据库锁。 |
| 滚动发布 | operation → 既有目标域 frame gate → Router domains.write → routes.write（仅在确需维护同临界区的现有索引时）。Supervisor 的 B 项在先前准备步骤已经在 state 下装好，并已释放 state。持 Router 锁期间不得回读 Supervisor 或等待 relay。 |
| monitor 与 reaper | 现有首启激活和退出检测已有 state → Router domains.read。reaper 原路径仅在 state 锁内取出或归还退休列表，释放 state 后才查询 relay、取 Router gate/写锁关闭旧通道、停止进程。relay 的控制与 accept 只分享自己的 Routes 锁，读取共享字；临界区内不写管道。 |

这张表与现有 monitor 的 state → domains 同向。唯一发布路径从 operation 到 frame gate、从 gate 到目录，没有返回 state 或 operation 的边。源门可进入复合查询，因 state/目录持有者不去取任何 frame gate，不形成反边；同一查询也不会等待同名或另一域的 operation。清理阶段 detach、旧 pipe close 和 POSIX/Windows 等待仍在相应锁外。禁止把现有 `Router.all_domains` 的读锁延长到再调 Supervisor getter，或在目录锁内调用会获取目录锁的回执发送。这是待实施接线要满足的锁图，须用实际代码复审与挂起屏障验证。 [`src/router.rs:880–1020`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/router.rs#L880-L1020) [`src/router.rs:1207–1245`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/router.rs#L1207-L1245) [`src/router.rs:1957–2035`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/router.rs#L1957-L2035) [`src/router.rs:2524–2559`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/router.rs#L2524-L2559) [`src/supervisor/mod.rs:927–950`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/supervisor/mod.rs#L927-L950) [`src/supervisor/mod.rs:980–1038`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/supervisor/mod.rs#L980-L1038)

### #25 接口边界

基线源码对照很窄。候选声明由 Router 携带 `Arc<PreparedAssociationDeclaration>`。`supersede` 只做 `AtomicU8::swap` 并返回旧状态是否为 PREPARED，`serialize_with_predecessor` 只做 `AtomicBool::store`；声明持有普通内存数据和原子字段，无 SQLite 连接，移动/释放句柄也没有存储动作。这两个操作在 CAS 成功后、Router 帧门和目录锁释放前沿原次序运行。缺失声明所需的既有占位对象可以在 Prepare 建好，CAS 前保持旧声明有效。新的 Router 写请求读取 B 时也获得 B 的待确认声明及既有前序标记。SQLite 读/写锁只在后续 `confirm_association_declaration → confirm_associations` 中取得，使用原有前序检查、现行写保护、失败告警和返回次序。已有旧确认 worker 依旧由 #25 的 pending 与存储事务判断处理，发布段不等待其完成。旧已提交绑定继续作为确认前的存储权威。该结论来自源码，T10 在真实链路验证交接与 DB 锁等待的隔离。 [`src/router.rs:625–685`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/router.rs#L625-L685) [`src/router.rs:1573–1591`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/router.rs#L1573-L1591) [`src/services/storage/associations.rs:238–297`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/services/storage/associations.rs#L238-L297) [`src/services/storage/associations.rs:390–425`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/services/storage/associations.rs#L390-L425) [`src/supervisor/mod.rs:1605–1613`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/supervisor/mod.rs#L1605-L1613)

## 4. 平台、内存序与访问边界

- **权限依据。** 当前 [端口绑定契约](../current/capabilities/port-bindings.md) 把 relay 定义为内核启动的同一可执行文件私有子进程。它经现有私有控制管道受控，基线以 `current_exe → Command` 启动，没有切换服务身份。宪法的专用端点规则和 [Transport 权限](../current/capabilities/transport.md) 约束 Kernel 与业务域的端点，未要求 Kernel 与受控 relay 的映射具备 OS 只读访问。`shared_memory` 0.12.4 的 Unix API 使用读写 `MAP_SHARED`，Windows 用临时文件支撑映射，打开和映射请求读写能力。首期在已有服务身份范围内使用该库，模块只向 relay 暴露读接口，只给 Kernel 所有者发布能力。映射标识沿私有管道传递，业务端点与 SDK 不接触。沿用平台的对象创建权限及 Windows 默认 DACL，验收记录实际权限；当前契约没有同身份对抗隔离或强制 OS 只读的额外门槛。 [`src/services/ports.rs:51–60`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/services/ports.rs#L51-L60) [shared_memory 0.12.4](https://crates.io/crates/shared_memory/0.12.4) · [Linux mmap](https://man7.org/linux/man-pages/man2/mmap.2.html) · [Windows 映射权限](https://learn.microsoft.com/en-us/windows/win32/memory/file-mapping-security-and-access-rights)
- **初始化及身份。** 由 Kernel 以会话唯一名独占创建，不用 flock 文件或跨重启复用；只通过已经存在的私有启动控制管道把 mapping id、域、ABI 和会话交给该域的参与者，不进业务 SDK/环境变量或公共诊断。先在独占映射中初始化固定头和对齐的原子对象，再通知子进程打开、校验布局/会话/长度/进程 incarnation。头写完后以 Release 初始化选择，子进程用 Acquire 读选择后读 immutable 头语义；在确认最小映射大小与原子地址有效前不得构造该原子引用。验收核对 Linux/macOS 创建权限及 umask、Windows 默认 DACL 与实际服务身份，并核对映射标识和句柄只经指定 relay 的引导路径。以实际 OS 权限记录受控进程的使用范围。[`shm_open`/unlink](https://man7.org/linux/man-pages/man3/shm_open.3.html) · [Windows 映射创建与默认 DACL](https://learn.microsoft.com/en-us/windows/win32/api/memoryapi/nf-memoryapi-createfilemappingw)
- **ABI 与原子证明义务。** 每个目标要求 `cfg(target_has_atomic = "64")`，`size_of`/ `align_of` 与实际地址断言，映射两端用相同 ABI 与本机字节序，禁止 packed、未对齐访问、混合宽度或原子与非原子并用。关闭不先 unmap 有引用的视图。Release CAS 与 Acquire 选择用于同一共享页的发布，不依赖普通变量、进程本地锁或 `volatile` 表达跨进程顺序。每个 relay 的候选值在其本地锁下安装并 ACK，读同一个锁，Kernel 内目录也用各自同步机制。管道负责控制消息到达因果和成员就绪，不能作为共享内存内容的 Rust 语言同步证明。核查目标上 Rust 64 位原子编译为地址无关的硬件指令，缓存一致、真实共享页、无隐含进程私有锁；在 ARM64 上覆盖弱序读，Windows ARM 的实际读写映射和原子读也实测。Rust 文档的原子与对齐条件本身不足以证明每个跨进程组合。 [Rust AtomicU64](https://doc.rust-lang.org/std/sync/atomic/struct.AtomicU64.html) · [Rust atomic 模块](https://doc.rust-lang.org/std/sync/atomic/index.html)
- **映射所有权。** `Shmem` 的 public API 暴露 raw pointer。实现前用锁定依赖版本编译检查 `Send/Sync`，未经证明按不可跨线程所有权处理，不能直接 `Arc<Shmem>` 加 blanket unsafe impl。可用私有映射所有者及最窄的原子读视图，只有原子字并发使用；借用/退役所有权证明须覆盖控制线程、accept 线程、跨线程 shutdown 和最终 unmap。若需要局部 `unsafe Send/Sync`，仅针对这个有生命周期的原子视图并列出 safety invariant、编译与 native 验证。0.12.4 的跨目标项目可编译性与最终锁文件尚未验证。

## 5. 复用生命周期与映射所有权

### 活进程、替代进程与旧连接

| 基线机制 | TX-06 的接线 |
| --- | --- |
| Supervisor 排空与 Router 清理 | 直接复用 `reap_retiring` 的期限及后台检查、`cleanup_draining_instance` 的旧通道关闭/在途收敛、`ManagedProcess::terminate` 的终止和回收。无端口约 600 ms，带端口依连接归零或原 30 s 截止。计数查询按原进程/代际解释并遵守第 3 节锁规则。端口轮询、IPC 完成情况和现有更新响应时序保留。已选旧 TCP 保留原地址，旧投递按原 pipe/schema 处理，截止或进程实际退出时允许现有失败。 [`src/supervisor/mod.rs:324–379`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/supervisor/mod.rs#L324-L379) [`src/supervisor/mod.rs:927–950`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/supervisor/mod.rs#L927-L950) [`src/supervisor/mod.rs:1582–1613`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/supervisor/mod.rs#L1582-L1613) [`src/router.rs:717–753`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/router.rs#L717-L753) |
| 候选失败与进程退出 | CAS 前观察到准备失败或相关退出时，沿 `abort_candidate`、终止候选和现有错误回执收敛，旧代继续服务。ACK 与物理退出有竞态；若 CAS 完成时退出尚未被观察到，已发布代依然有效，死组件短时不可用。CAS 后用现有 monitor 的 OS 退出/IPC 故障判定和相同的 fault、清理、自动重启规则收敛；未退出的参与者不退回旧代。没有新健康探测或等待窗口。 [`src/supervisor/mod.rs:951–1090`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/supervisor/mod.rs#L951-L1090) [`src/supervisor/mod.rs:1473–1571`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/supervisor/mod.rs#L1473-L1571) [`src/router.rs:688–715`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/router.rs#L688-L715) |
| relay 死亡与接替 | 复用 monitor 的域 operation 所有权及 `ensure_alive` 的 try_wait、spawn/bind、新控制句柄接替和下一轮重试。接替选择和现有生命周期管理读取都按当前共享字解释事先准备好的进程项；后台重新整理拥有关系可以晚于 CAS。原进程退出后原 TCP 连接已断开。替代者用同一会话的非拥有映射打开，并从 Supervisor 已选代的绑定记录装入后端项，沿 relay 的共享字选择恢复转发。启动期间现有无后端行为允许关闭新连接。只有已确认退出的旧 relay，其连接计数才随进程消失；新 relay 的计数与迟到 ACK 不代表旧进程。 [`src/supervisor/mod.rs:1000–1021`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/supervisor/mod.rs#L1000-L1021) [`src/services/ports.rs:51–130`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/services/ports.rs#L51-L130) |
| 首启、停用、重启、detach | 仍由原生命周期入口及现有启动/撤入口/终止语义处理。无旧进程的启动分支沿用 spawn、注册和 Ready；显式停止保留公开监听并撤下后端；重启保留原先停后启。处于共享模式的域只读取同一个选代字，停用当前代后端不转向另一代，服务退出后可重新建立会话基线。清理的 OS 进程所有权归 Supervisor。 [`src/supervisor/mod.rs:896–925`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/supervisor/mod.rs#L896-L925) [`src/supervisor/mod.rs:980–998`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/supervisor/mod.rs#L980-L998) [`src/supervisor/mod.rs:1250–1380`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/supervisor/mod.rs#L1250-L1380) [`src/supervisor/mod.rs:1454–1473`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/supervisor/mod.rs#L1454-L1473) |

**父侧 backend 的使用边界。** 基线的 `Forwarder.backend` 缓存最后确认的命令，`ensure_alive` 用其恢复，`active_managed_ports` 经 `forwards_to` 查它。未参与滚动接任的旧路径仍用现有逻辑。共享模式下，复合查询从同一 epoch 的 Supervisor 绑定记录投影，relay 接替以共享字选中的记录作输入，子进程数据面在 Routes 锁内直接读共享字。`backend` 和 `forwards_to` 在三个位置都不参与选择，即使遗留值未刷新也不影响已选代。没有成功 CAS 后的 `switch(B)`，也没有从父侧 backend 或旧代退回的路径。 [`src/services/ports.rs:92–123`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/services/ports.rs#L92-L123) [`src/supervisor/mod.rs:1212–1239`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/supervisor/mod.rs#L1212-L1239)

### 首次接入时沿用 SocketAddr 计数

基线 `Routes.connections` 的键为 `SocketAddr`。accept 在锁内按捕获的地址递增，转发结束的原线程只持该地址，并按该地址递减。首次接入时在**同一个 Routes 锁**内，把“旧选择”改为“读 A 的 epoch 项”，仅改变后端选择表示。保留原 `connections` 表与全部计数；已启和后启的转发线程继续使用地址计数，无需给已启动线程补 epoch，也不复制、清空或迁移计数。每个 relay 的选择在临界区内只有一个生效模式。A 曾无后端时仍无后端。所有参与 relay 完成接入，B 才可能发布。 [`src/services/ports.rs:132–177`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/services/ports.rs#L132-L177) [`src/services/ports.rs:183–209`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/services/ports.rs#L183-L209)

退休记录已有该代绑定地址。正常接任时，退役查询请求携带会话、被查代及该旧地址，在**同一个子进程 Routes 锁**内先确认共享字已越过该旧代，再读这张表的旧地址计数。原先已经登记的连接和发布前选 A 后刚完成登记的连接都计入；原线程退出减一，全部结束才可提前归零。若地址被复用，沿用基线按地址聚合的含义，无法归属的计数只会保守地延后提前回收，原截止不变。relay 接替时，旧进程须已由现有 `try_wait` 确认退出，其全部连接已随进程关闭，旧进程的连接计数方可视为归零。替代者用新进程身份和自己的单表计数服务当前代，新表的零或迟到的旧计数应答不能证明存活的旧进程已排空。 [`src/services/ports.rs:105–123`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/services/ports.rs#L105-L123) [`src/supervisor/mod.rs:927–950`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/supervisor/mod.rs#L927-L950) [`src/supervisor/mod.rs:1009–1021`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/supervisor/mod.rs#L1009-L1021)

### 谁持有映射，何时最后释放

- **唯一拥有者。** 共享对象由 Kernel 侧该域的 Supervisor 生命周期对象独占创建和保存，封装私有可写视图。现有 operation 持有者执行发布。Router 用随生命周期受控的同一对象的读视图，relay 分别使用 `owner=false` 的映射，仅在原私有控制通道引导时开放对象 ID。替代 relay 也从该所有者取得当前会话。读视图不会接管发布、命名对象的释放或将旧映射登记成新映射的责任。
- **正常最后释放点。** 同一生命周期所有者在会话结束后先停止新选择，在 Router 和 Supervisor 目录解除该会话入口，再由现有 shutdown/detach 路径关停对应 relay 控制、释放子进程并完成回收。进程内读视图必须随最后一个持有者释放，完成后才能让唯一 owner 落 Drop。relay 的 accept 线程可能随进程 EOF 退出，OS 解除其映射；不假定子进程 `process::exit` 跑 Rust 析构。停一个业务进程可以保留 relay 与会话，不能在原 drain 尚需映射时释放。[`src/supervisor/mod.rs:1136–1153`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/supervisor/mod.rs#L1136-L1153) [`src/supervisor/mod.rs:1359–1380`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/supervisor/mod.rs#L1359-L1380) [`src/services/ports.rs:125–131`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/services/ports.rs#L125-L131) [`src/services/ports.rs:183–213`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/services/ports.rs#L183-L213)
- **强制中止后的边界。** 旧 relay 依已有控制端 EOF 退出，EOF 到达前旧视图仍可能可读。同步证据是旧控制端退出、OS 监听释放与新会话引导，不是旧内存字突然清零。新宿主总创建新对象，旧进程尚占端口时沿已有 bind 失败路径处理。Windows 最后句柄和视图释放内核映射，但库的临时后备文件在强制退出后可能保留并允许旧名重新打开。POSIX 正常 owner Drop 负责 unlink，强制退出也可能遗留命名对象。接入方以控制连接与新会话 ID 拒绝旧会话，原生 Debian x64 的隔离夹具在发布者于 Prepare 中或提交后强制退出后，均仍可按旧名打开对象；新会话未采用旧状态。测试由夹具清理遗留对象。生产侧异常回收和其他平台的复查见 [#54](https://github.com/CurioForges/Kernel/issues/54)，不在 #35 当前范围内。映射名、生命周期身份及不回绕的 epoch 防止迟到 ACK 或物理槽位复用产生 ABA；不通过重复执行旧更新恢复丢失的应答。

共享字给出运行时接任顺序。消息已执行效果、进程实际存活、持久记录和恢复仍由各自权威模块解释。普通持久投递沿 #50 的账本恢复，#25 沿已有 SQLite 确认。TX-06 的发布段没有 SQLite 提交状态表，也没有磁盘或控制管道 I/O。

## 6. 可执行验收

### 6.1 夹具与统一判定

1. **隔离层 A**。独立临时目录，Rust 测试夹具锁定 `shared_memory` 候选版本，运行协调者与两个真正子进程扮演 relay。每个子进程映射同一页，只存映射选择所需元数据，候选后端用本地 token。控制管道通过带标签的 `prepared / before_cas / after_cas / selected / finished` 事件运行障碍。Rust `cargo test --locked` 可直接从该夹具根运行，先把 `rustc -vV`、目标、OS、crate lock 和目标原子指令证据保存到结果。测试至少包含同进程并发读取和跨进程读取。禁止用共享文件轮询或进程间 RPC 替代选择字。
2. **产品集成层 B**。实现获准后放入现有 [lifecycle 端口夹具](../../tests/cases/lifecycle/ports.rs)，沿真实主机控制、真实两个公开监听和消息/发现入口，采用两个用相同协议的最小域产物。A/B 标识分别出现在 TCP banner、handler schema/结果与 process spec/PID，另各有专属 handler。保留一条 A 长连接、一条等待终态的 A IPC 调用。只在测试构建接入确定性失败点。每例使用独立临时根、loopback 端口及独立控制管道，OS 进程退出确认后再清理资源。
3. **收集并判定**。每条选择记录 `session, tx, participant, incarnation, operation_id, selected_epoch, observed tuple, barrier_step`。用障碍事件而非跨进程时钟建立先后。任一成功的逻辑读取只允许全 A 或全 B，且所选代等于该次实际读到的 epoch。提交前新选择恒 A，唯一 CAS 后全新选择恒 B。跨 CAS 的独立请求可以 A 后 B；在没有随后事务时，已经完成 B 选择后才开始的新选择不得读 A。暂停的旧逻辑读可以在 CAS 后完成并保持全 A。故障是显式失败/不可用，禁止用静默回退掩盖错误。

### 6.2 用例表

表中 A 是隔离夹具方案，B 是实现后的真实 Router/Supervisor/TCP 链路验收。T01 特指带测试屏障的旧基线对照。表格是实施前验收设计，当前覆盖与未执行分支以施工记录为准。每行是独立可编排测试。候选准备处和 CAS 两侧的暂停是条件变量或管道障碍，不用固定 sleep 当作到达证据。超时仅作为测试失败边界。验证保留每个用例的结构化事件与进程日志。

| ID / 层 | 动作与可判定结果 |
| --- | --- |
| T01 / B 基线反例 | 用基线诊断构建暂停第一个 relay 确认后、第二个 switch 前，从已切入口取得 B 后再调 IPC，记录顺序 B→A。另暂停在 Router 接任后、Supervisor 装配前，一次 QueryRuntime 取 PID、契约和端口投影。两处都用测试屏障编排。此次保留源码反例，尚无真实链路复现。 |
| T02 / A+B 半准备 | 暂停在每一项 Prepare/任一 ACK 之后，遍历两端口、IPC、发现和组合查询，各自连续获得全 A。存在 B 独有地址时仍查不到。准备完成后暂停在 CAS 前重复一次。 |
| T03 / A+B 单次发布 | 所有 Prepare ACK 结束后停住各 relay 控制读取及后续清理，放行唯一 CAS。用新连接分别进两个公开监听、作目标调用与 handler discovery，并从独立 IPC/控制会话作两类复合查询，均选 B。B 专属 handler 可用、A 专属 handler 消失。恢复收尾后核对整次接任只有一次发布，并保留控制响应原字段与告警。 |
| T04 / A+B 读中途跨提交 | 复合查询在已经 pin A 并放开锁、尚未组装结果时暂停。发布 B 后恢复，核对此条 QueryRuntime 或 QueryDomainAssembly、控制 list/snapshot（含顶层 routes）仍全部用 A；重发独立查询才得到 B。另两次分别暂停 Router 和 TCP 在读 A 后、登记前，保持各自读锁/Routes 锁并让真实清理路径尝试进入。Router 清理写锁不能先于引用登记，已 pin 条目在摘除后仍可读；TCP 允许 CAS 先完成，但断言 drain 查询不能提前回零，解除屏障后必须见旧连接，关闭才可归零。正反两个顺序均跑，强制截止仍走原边界。 |
| T04a / A+B 接入前已有长连接 | 在 A 的公开端口保持一条接入共享会话以前建立的连接，接入后再登记一条 A，然后发布 B。检查 reaper 的同一地址计数为 2；结束前一个原线程后为 1，结束后一条才为 0。真实链路再校验有持续新 B 流量时旧 A 的排空与原截止，及 relay 意外退出已确认后的接替不把新进程计数当作旧进程证据。 |
| T05 / A+B 准备失败矩阵 | 依次注入候选 launch、注册、Ready 超时/明确错误、Router 封存、Supervisor 准备和两个 relay 各自的安装失败、ACK 超时及迟到 ACK；控制 pipe 中断再进下一笔。本次没有成功 CAS，任何新选择保持旧代。候选进程/pipe/后端登记按所有权回收，下一笔顺利切换。 |
| T06 / A+B 参与者死亡 | 注入 relay 物理退出，分别让既有控制路径在 Prepare 时看到失败，或让更新在联合就绪后才得知失联。前者保留 A，后者发布即仍选 B，坏端口按原恢复路径暂时不可用。替换后首条可转发连接必须 B。保留父侧旧 backend 值作为哨兵，复合查询和接替都不得用它。核对现有 relay 的旧长连接、退出 relay 的断开、迟到旧回执和新 incarnation。 |
| T07 / A+B 宿主退出与旧视图 | 在明确 before_cas/after_cas 两点由夹具终止 Kernel，再分别跑正常关闭；记录旧子进程 EOF/退出及端口释放，保存一份仅用于检查寿命的隔离旧视图。重启即使为同域同数字 epoch，也必须使用新会话，拒绝引用旧会话或布局。旧 relay 未退出占端口时检查明确冲突，再释放后允许启动。单独检查 POSIX 名称残留、Windows handle/view 生存与释放。 |
| T08 / A+B 冲突与 ABA | 两个同域 update 仍按原 operation 锁排序，不同域可并行。重放内部旧 ACK/过期 expected CAS 不增加发布次数，普通控制调用重发沿原语义。跨多次换代保留旧引用、复用已释放的物理槽，核对旧引用保持原值或按原边界过期。重建同名域时用新会话，旧句柄不能命中新代。 |
| T09 / B 排空 | 用两个真实公开端口留 A 长连接和一条已选 A 的 IPC 请求，并在 A 的旧 HTTP 连接上触发更新。验证该连接可读原控制响应、旧 TCP 后端/IPC 契约不漂移、全新的工作选 B。跑自然归零、端口 30 s 截止和无端口约 600 ms 三种情况。零端口断言 Router/Supervisor 共用一次本机发布，实例未创建 OS 共享映射或 relay；检查 OS 进程退出及旧通道终态，不把观察事件当回执。 |
| T10 / A+B 发布不依赖数据库与控制管道 | A 夹具链接及运行不含 SQLite。B 在 relay ACK 完成、最后本机 Prepare 已拿到既有 Router 帧门并封存候选后暂停，另持有 SQLite 写锁并阻塞 relay 控制读取；释放 CAS 屏障仍须完成发布，解除短目录写锁后用真实 TCP 响应及 Router 的内部选代点确认 B。普通 Durable 受理、#25 确认及 Update 回执可按原契约等待 DB，释放写锁后核对原结果和告警。另停在本机 Prepare 之前制造旧帧持门，再确认解锁后正常接任；测试记录明确区分两个阶段。 |
| T11 / A 平台内存与权限 | 二进制断言实际映射长度/原子 offset/对齐，拒绝错 session/ABI/长度，父子写读测试不同虚拟地址映射的同一物理对象。运行至少 100,000 次 Release/Acquire 发布与读取，使用高低 32 位均变化、可校验单字完整性的代号，跨进程观察标记及局部准备目录；覆盖多读者、多次复用，核对目标原子指令。权限测试用隔离映射和受控进程，记录真实 token/umask 及有效访问权限。 |
| T12 / B 锁序与行为回归 | 并发执行监控状态检查、复合查询、目标投递、同域生命周期操作与退役；分别在 state → domains、source gate → state 和退休取出列表的边界加屏障，核对释放后全部收尾，并检查冻结数据库/relay 时发布无附带等待。运行现有注册、零/单/多端口、普通投递和 #50 重启回收回归。比较同机吞吐、尾延迟和 DB/控制管道调用量。普通路径保留原契约与时限，TCP 每连接与已参与目标每次选择各一次读共享字。 |

待实现时先跑 A，再用相同判据跑 B。Windows x86_64、Windows ARM64、Linux x86_64、Linux ARM64、macOS x86_64、macOS ARM64 六个目标均需**原生**证据，交叉编译、模拟和上游声称支持只作预检。验收归档至少列出每个目标的 A/B、冷启动/替换/崩溃、权限、竞态、回归和性能结果，以及实际缺失项。

### 6.3 上一轮共享字验证

Windows x86_64 MSVC、Rust 1.97.1。临时 Rust 项目只依赖锁定的 `shared_memory = 0.12.4`，以 `cargo run --release --locked` 启动同一测试二进制的两个独立子进程。父进程创建 128 字节映射，在 offset 64 放对齐原子字。两个子进程打开同一命名对象，分别固定旧代，再在首次 CAS 后读取新代，保留旧读结果。过期 expected CAS 被拒。随后在两个读者运行时成功发布 100,000 次，两个子进程分别通过 1,166,663 和 1,108,923 次单调性及完整字检查。标记编码为高 32 位序号、低 32 位序号取反，可检查撕裂读；夹具只包含共享字和测试控制管道。辅助编译探针分别得到 `Shmem` 缺少 `Send` 与 `Sync` 的 E0277，Windows x86_64 的包装设计据此不能直接传递 `Shmem`。初次链接遇到长临时路径，改用短路径后通过。

这是上一轮在原基线完成的隔离模型证据，本次保留。它覆盖 T04/T08/T11 的共享字、旧读固定、过期 CAS、全宽度读写和 Windows trait 子项。隔离夹具固定的是已取得的 epoch 值，尚未跑本地锁内选代与登记、真实复合查询或 reaper 竞争。此轮旧夹具未覆盖映射权限、退出/接班、并发回收和真实共同发布，HUR 本轮补测范围见下节。Windows ARM64、Linux 两架构和 macOS 两架构未运行；Windows x86_64 未执行产品集成。全部文档检查和逐项固定源码链接检查独立于这次运行。

### 6.4 HUR 本轮补测

原生 Windows x86_64 MSVC，Rust 1.97.1，临时 Rust 项目锁定 `shared_memory = 0.12.4`。用 20 轮显式 shutdown 和 20 轮 EOF，每轮新建一个 OS 映射和一个真正子进程。两种退出方式均通过。

- **选代、登记和退役。** 夹具先以地址登记一条共享模式接入前的旧连接，再保留原表接入 A。另一条连接在持 Routes 锁、已读 A、尚未登记时暂停。父进程发布 B 后，子进程内的退役线程尝试取得同一把锁，观测到 WouldBlock 且没有产生计数结果。放行登记后计数为 2，放行原线程按地址释放后为 1，再结束另一条为 0。退役查询先看到 B 再放行后续选择，新连接得到 B，旧计数仍为 0。此变体直接覆盖 T04a 的隔离计数部分和 T04 的 TCP 锁顺序。
- **正常控制结束。** 显式 shutdown 分支主动 drop 子进程的非 owner 视图。EOF 分支关闭父进程的控制写端，子进程采用与生产 relay 一致的 `process::exit(0)` 退出方式。父进程在两种分支均观察到子进程退出且状态为 0。子进程退出后、父 owner 仍在时，独立视图能再次打开并读到 B。关闭测试视图并 drop 唯一 owner 后，同一名称无法重新打开。此变体覆盖 T07 的正常退出和 EOF 生命周期子项。

在 HUR 临时目录可复跑。源文件、Cargo.toml 和 Cargo.lock 位于同目录的 `tx06-order-eof-source.zip`，可原样带到原生 Debian 环境复跑。

```powershell
Set-Location -LiteralPath (Join-Path $env:TEMP 'tx06-order-eof-5ee27678')
cargo run --release --locked -- --rounds 20
```

本轮夹具的连接和退役行为用本地表与同步事件模拟，映射、父子进程和控制管道是真实 OS 对象。未运行真实 TCP 套接字、Router/Supervisor 产品链路、候选进程回收、强制中止、relay 接替或生产权限验证。此前这组 TX-06 接入模型仅运行在 HUR。原生 Debian 已验证独立模块的正常关闭、强制退出和新会话，未运行 TX-06 的实际 reaper 协作。

## 7. 复审决定点

1. 复审每域读粒度和复合查询字段清单，确认源码中的锁嵌套与第 3 节锁图一致。实现后用 T04 和 T12 核对入口及回收顺序。
2. 确认各目标的 `shared_memory` 编译能力与正常释放，以及 POSIX 宿主强制退出后的残留对象归属。映射访问沿现有协作进程信任边界。进程死亡与 CAS 间不能封闭的竞态、系统实际 EOF 清理时限和重启绑定等待均需实证。
3. 复审已准备项与本地 pin 的拥有关系、保留的排空窗口、#25 声明交接，以及最终发布段独立于 SQLite 和 relay 控制管道的边界。Windows 隔离结果覆盖共享原语、锁内登记与正常退出子项。六目标的真实产品链路、回收和接替仍待实施后实证。
