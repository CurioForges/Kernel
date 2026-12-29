# Issue #85 实现与验收边界

施工基线是 GitHub 和 Gitea 当时一致的 `a1a7a316a7dcf7e74eae382ae789d3fea383cdc7`。实现范围以 [D01–D07 最终任务书](https://github.com/CurioForges/Kernel/issues/85#issuecomment-8134484873)为准。交付的提交、源码树和分平台实测记录见[草稿 PR #87](https://github.com/CurioForges/Kernel/pull/87)。

## 路由和执行

宿主在装配外部域之前用普通域代际、Outbox 和处理器目录装配 `kernel`。`Router` 认证来源，分配逻辑和逐目标消息身份，选择目标代际及固定或通用契约，再由目标 Outbox 接纳。`DomainPipeClient` 实际接收到投递后，内核域报告 `Received`，执行任务开始时报告 `Started`。终态沿同一回执入口交给 Ledger，成功结果使用接纳时绑定的契约校验。

每条调用由独立任务执行。需要保护同一来源的同类资源效果时，任务等待该资源的前序任务，接收器仍继续收取和创建其他任务。此依赖只保存前序任务的完成信号。进程生命周期操作继续由 Supervisor 的目标域操作边界串行化。关闭先停止新提交，处理已接纳工作的普通回执，再释放内核域及日志资源。内核域出口故障使用原有代际撤销和 Ledger 在途故障收敛。内核自身的诊断日志照常写入 Logger，消息子调用使用现有处理器上下文。

## 九类入口和职责

迁移前，九类调用的业务分派及结果构造集中在 `src/router.rs` 的 `dispatch_kernel_*`。迁移后共有一套执行边界，Router 保留路由目录、代际、协议准入、接纳与生命周期发布。下表列出保留的公开设施与各自的实现落点。

| 目标 | 操作 | 执行与权威 |
| --- | --- | --- |
| `kernel.registry` | `RegisterHandlers`、`UnregisterHandlers`、`QueryHandlers` | `kernel_domain/registry.rs` 编排注册与查询。编译器负责验证整批定义，Router 目录负责登记与撤销，`handler_discovery` 负责投影。 |
| `kernel.storage` | `StorageInsert`、`StorageQuery`、`StorageUpdate`、`StorageDelete`、`StorageAssociationQuery`、`StorageObjectPut/Get/Delete/List` | `kernel_domain/storage.rs` 编排并构造结果。`services/storage.rs` 及关联模块持有记录事务，`services/objects.rs` 持有 C4 对象的索引和物理文件。 |
| `kernel.logger` | `QueryLogs`、`QueryProgress`、`SubscribeLogs`、`UnsubscribeLogs` | `kernel_domain/logging.rs` 使用 `KernelLogHub` 的日志、因果查询和进度事实。原生 `log` 帧和 `LogEvent` 保留单向协议。 |
| `kernel.telemetry` | `SubscribeTelemetry`、`UnsubscribeTelemetry`、调用方自定义类型发布 | `kernel_domain/signals.rs` 编排发布及广播。保留 `web_ui.metric_tick` 和已有按消息类型选择遥测的兼容地址。 |
| `kernel.notify` | `SubscribeNotify`、`UnsubscribeNotify`、调用方自定义类型发布 | `kernel_domain/signals.rs` 编排通知和日志。保留 `web_ui`、`web_ui.push_alert` 及 `web_ui.*` 的既有兼容路由。 |
| `kernel.runtime` | `QueryRuntime`、`QueryDomainAssembly` | `kernel_domain/runtime.rs` 读取 Router 目录和 Supervisor 进程状态，组合运行态视图。 |
| `kernel.events` | `SubscribeDomainEvents`、`UnsubscribeDomainEvents` | `kernel_domain/events.rs` 编排订阅。`services/events.rs` 持有代际订阅与快照增量顺序，Router 协调地址、会话与各生产者已提交状态。 |
| `kernel.observer` | `QueryObserver`、`SubscribeObserver`、`UnsubscribeObserver`、原有查询回退类型 | `kernel_domain/observation.rs` 查询 `KernelObserver` 并处理订阅。完整查询结果交付调用方，生命周期观察仍保留精简数据。 |
| `kernel.supervisor` | `StartDomain`、`StopDomain`、`RestartDomain`、`UpdateDomain` | `kernel_domain/processes.rs` 解释参数并返回诊断与结果。`DomainSupervisor` 持有进程、装配、更新与回收权威。宿主保留 `kernel` 管理权限。 |

`handler_discovery/builtin.rs` 的声明同时用于内核域启动注册和帮助。单向系统事件、帧及现有控制面协议仍走各自既有入口。兼容地址保留原请求及回执 `target`，通过共享别名解析确定目标代际。普通域的 `ContractInvalid` 准入和结果校验语义沿用原协议。宿主处理器原先在执行时报告的 `ContractInvalid` 通过同一通道与代际校验后交给 Ledger。

## 同一数据库文件的写入

[补充定案](https://github.com/CurioForges/Kernel/pull/87#issuecomment-8141645086)适用于宿主已独占的物理 SQLite 文件。`services/database.rs` 在现有文件所有权上按等待顺序发放写权。Ledger 和 Outbox 共用原连接，C4 索引沿用该连接，Storage、日志导入和装配各自保留连接及现有事务。只有对应 SQL 写入和事务提交或回滚持有写权；日志先写独立 WAL 缓冲，成功导入后在缓冲库中回收。临时传输和提交身份数据库各自独立。已有 Storage 记录表经只读连接检查和查询，表缺失或待修复及登记索引时才进入写入路径。关联查询使用原授权连接读取该连接的实时授权，不申请数据库写权。

Storage 在既有代际边界内完成关联写入，提交后先释放数据库写权，再沿用关联发布的顺序边界交付事件。装配在事务内复核候选代资格，提交或回滚后记录由复核取得的进程诊断。Outbox 关闭及错误状态可独立读取，装配复核不等待可能正排队写数据库的队列锁。SQLite 的锁等待配置、失败回执及故障处理沿用原契约。

## TX-01 至 TX-22

| 项 | 复用或扩展的边界 |
| --- | --- |
| TX-01 | 保留数据库 owner 和恢复顺序。内核域在业务域恢复或接入前注册并启动接收。 |
| TX-02 | Supervisor 关闭提交入口。原帧栅栏排空正在准入的提交，内核域排空目标 Outbox 并等待执行终态，然后释放日志。 |
| TX-03 | 首启继续使用注册和 Ready 两个真实事实。候选注册和 Ready 任一后到均可启动已有装配提交。 |
| TX-04 | 普通托管域停止和进程回收复用 Supervisor。 |
| TX-05 | 重启继续使用同一目标域操作边界。 |
| TX-06 | 复用共享版本发布、候选路由替换、端口转发、排空及会话失效。候选注册提交与持久装配决策共享该域的注册发布边界。内核域离开来源入口锁后，关联写入和订阅安装与切换共享该域的关联代际边界。 |
| TX-07 | 保留候选回滚和路由撤销。候选清理与关联代际边界协同。 |
| TX-08 | 保留动态接入、卸载和持久装配。宿主保留 `kernel`，拒绝普通生命周期入口替换其代际。 |
| TX-09 | 复用代际出口失败、撤销及在途消息故障收敛。 |
| TX-10 | 普通编译器检查整批定义，目录在一次发布中安装同一代际的契约和路由。过期注册无法激活新代。 |
| TX-11 | 在目录提交边界按来源代际移除路由。迟到请求不能注销替代代际的路由。 |
| TX-12 | `PipeSender::accept` 和 Ledger 在同一 SQLite 事务接纳 Durable 活行与完整信封。进程内消费共享此路径，文件库写入使用同一数据库的写权。 |
| TX-13 | 普通接收回执调用原有 Ledger 终态事务，回收活行和 Outbox，发布权威终态。SQLite 提交先于回执发布。 |
| TX-14 | 扇出仍按目标分别接纳和结算。慢内核目标的执行与另一目标的投递独立。 |
| TX-15 | 原新增和 upsert 的 SQLite 提交继续涵盖记录、关联与索引发现。写入期间固定来源关联代际。 |
| TX-16 | 原更新提交及关联条件验证沿用同一边界。 |
| TX-17 | 原删除检查和 SQLite 提交沿用同一边界。 |
| TX-18 | 原事务负责记录、派生副本和 revision。提交后释放数据库写权，在既有发布边界内交付权威事件。 |
| TX-19 | `ObjectHub` 继续负责 C4 物理文件与索引提交。 |
| TX-20 | `ObjectHub` 继续负责 C4 删除及原幂等结果。 |
| TX-21 | TCP relay 恢复继续消费已发布的后端代际。 |
| TX-22 | 复用按代际的订阅清理、定向事件排序和关联快照发布。安装和候选切换共享该域的关联代际边界，其他系统流仍用原有出口和订阅规则。 |
