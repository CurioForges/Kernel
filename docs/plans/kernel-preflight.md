# 独立内核初始化自检模块：运行环境准入、持久化与平台能力验证

关联 Issue #28

## 背景与正式方向
MiniMax B 组 v0.0.9 实验中 RegisterHandlers 收到 sent/received/started 后长期无终态；将 NAS 挂载上的 SQLite 账本迁到本地盘后约 15ms 完成注册（模型实验报告，尚未独立复现 NAS 根因）。[执行链](https://docs.google.com/document/d/1eAbYcZO5OzBesrc2v5CCzp7U231Tw92T/edit)。当前 router 已在 ensure_domain_table 返回 Err 时发送 domain_storage_unavailable + reason，不能将环境阻塞误判为缺少错误回执。优先建立启动环境准入，不在业务路径增加重复防御，不改变消息终态语义；与 #27 SDK 非法载荷问题独立。

## 当前 master 源码依据（实施前重新对齐最新主分支）
- [lib.rs 81–145](https://github.com/CurioForges/Kernel/blob/master/src/lib.rs#L81-L145)：open_with_optional_root 依次打开 ledger、storage、logger、ObjectHub，随后 from_components 创建 router/supervisor。统一入口适合接入初始化编排；不能只在 CLI 增加检查。
- [main.rs 335–385](https://github.com/CurioForges/Kernel/blob/master/src/main.rs#L335-L385)：零域 control host 先 open，再 InvocationHost::start、boot_from_config、control spawn。普通 config 启动、smoke、auto、cli 同样使用持久化 open；零域 boot 仍须保留 files_root 初始化。
- [ledger.rs 225–307](https://github.com/CurioForges/Kernel/blob/master/src/services/ledger.rs#L225-L307)：数据库所有权、WAL、FULL、busy_timeout=5000；初始化本身可能阻塞。
- [storage.rs 184–236](https://github.com/CurioForges/Kernel/blob/master/src/services/storage.rs#L184-L236)：独立连接、WAL、NORMAL、busy_timeout、同步 mutex、DDL、schema 校验。
- [router.rs 1209–1237](https://github.com/CurioForges/Kernel/blob/master/src/router.rs#L1209-L1237)：三阶段回执后建域表，返回错误时已有明确失败回执。
- [endpoint.rs](https://github.com/CurioForges/Kernel/blob/master/src/edge/endpoint.rs)：Unix socket 0600、Windows named pipe、本地连接限制。
- [objects.rs](https://github.com/CurioForges/Kernel/blob/master/src/services/objects.rs)：project root/.staging、对象元数据及实际文件。
- [supervisor/mod.rs](https://github.com/CurioForges/Kernel/blob/master/src/supervisor/mod.rs)：进程代际、端点、监督与回收；复用现有平台实现，实施前核查 Linux guard/launcher、Windows Job Object 及其他受支持平台实际能力。

## 模块边界
新增独立 src/preflight/（建议命名，最终按仓库惯例），负责探针编排、期限、诊断、清理和准入结果；不是业务域，不增加公开消息处理器，不重写 SQLite/IPC/监督器。复用实际服务和协议，必要时提取无副作用的初始化原语。区分生产持久化入口、显式内存测试入口、只读客户端、静态 --check、维护命令；不得每次 call/control 客户端都重跑自检。

## 检查清单
- [ ] E01 实际配置路径解析、DB/对象根/端点目录可访问。
- [ ] E02 文件创建、读写、删除及所需权限。
- [ ] E03 跨进程文件锁竞争、释放与重新获取。
- [ ] E04 数据库单所有者语义，不能误夺现有生产锁。
- [ ] E05 SQLite 打开、DDL、索引、schema 验证。
- [ ] E06 实际 WAL 模式、所需同步设置及 checkpoint。
- [ ] E07 事务提交/回滚、关闭重开读取。
- [ ] E08 多连接读写竞争、提交可见性、释放后恢复。
- [ ] E09 跨进程 SQLite 锁竞争、有界等待与恢复；覆盖 NAS 类问题，不以文件系统名称替代行为验证。
- [ ] E10 复用真实 durable 消息路径，sent/received/started/terminal、持久化、重新读取与唯一终态；不只做 SQL INSERT。
- [ ] E11 真实 outbox 入队、读取、确认、清理。
- [ ] E12 真实 RegisterHandlers/ensure_domain_table 路径及域存储 CRUD。
- [ ] E13 ObjectHub staging/put/get/delete、字节一致、元数据重开读取。
- [ ] E14 日志写入与读取。
- [ ] E15 实际平台 IPC bind/connect/双向帧/关闭。
- [ ] E16 IPC 本地权限及端点所有权。
- [ ] E17 子进程创建、必要环境注入。
- [ ] E18 退出检测、终止、回收。
- [ ] E19 实际平台进程树保护（Linux guard、Windows Job Object 等按支持矩阵）；不强行要求平台不存在的能力。
- [ ] E20 探针进程、端点、临时 DB/WAL/SHM、对象和日志清理。

## 初始化改造（正式决策）
1. 每次内核启动执行，不缓存历史结果。解析配置和实际路径，尚不开放业务流量。
2. 第一阶段检查必要运行条件；使用实际路径上的独占探针资源，复用现有服务原语，不污染正式账本。仅确认必要条件不满足且内核无法正常运行时拒绝启动；未知原因或单纯性能不足不得直接判定为环境不可运行。
3. 初始化真实内核核心服务，保留所有权、schema、恢复、files_root 初始化及有界诊断；暂不开放正式 invocation/control 或启动业务域。
4. 第二阶段使用已初始化的真实内核服务检查运行能力及性能指标；测试消息、域、对象等使用隔离命名和明确清理边界，不污染业务数据。性能不足及非必要能力失败只告警；若确认核心必要能力不可用则拒绝继续启动。
5. 保留已定超时策略：每项及整体期限、当前阶段定位、可能阻塞操作的受监督隔离及有界诊断；不得仅凭超时断言环境不可运行，不虚报清理成功。具体期限由实施者实测确定。
6. 打印完整结构化及人类可读自检报告（check_id、阶段、状态、实际路径、耗时、性能指标、错误码、原因、建议，不泄露 token）；之后继续正常启动流程。拒绝启动时也须打印诊断。

## 准入与验收
仅确认必要运行条件不满足、内核无法正常运行时拒绝启动；超时本身不是拒绝启动的充分依据；非必要风险和性能不足告警、允许启动；不适用项明确标记。具体期限与警告分级由实施方案说明并测试，不把 5s busy_timeout 当整体 I/O 期限。探针通过仅证明当前覆盖条件，不能保证未来无故障；区分环境不满足、实际数据库损坏/占用、内核探针实现错误、原因未确定，不能把所有超时归因环境。
- [ ] Linux/Windows 及现有支持平台正常启动，config/零域/库入口覆盖；静态检查和客户端无副作用。
- [ ] 故障注入：权限、锁竞争、WAL 不可用、DDL 阻塞、探针卡死、IPC 失败、子进程失败；每项有界诊断；确认必要能力不可用时无业务域启动。
- [ ] 有条件时真实 NAS/网络挂载复现；无法获得环境则标记未验证，不能用模拟代替真实结论。
- [ ] 正常竞争释放后成功、失败后重新启动、现有 DB 数据不变、并发启动所有权、无残留资源；检查启动耗时。
- [ ] 保持现有消息契约、持久化语义、滚动更新及 SDK 行为；复用现有可靠性测试。
- [ ] 同步当前版本架构/启动/诊断文档，不修改冻结历史版本。
本 Issue 为设计与实施计划，尚未修改源码或运行故障注入。

施工要求：从最新 master 复核源码与现有 PR，按上述验收项实施；若文档体系 PR 尚未合并，协调合并顺序并避免修改冻结历史。当前提交仅为施工计划。
