# 内核原子事务模块 · 实施前审计

供 Dot 架构复审。需求与依赖选型见 [Issue #33](https://github.com/CurioForges/Kernel/issues/33)，关联入口为 [草稿 PR #35](https://github.com/CurioForges/Kernel/pull/35)。已核对两处原文及 PR 的唯一文件变更，草稿头为 `bf68dd10b5084a27882b68e1eac9889bcf7ded4b`。本次按交接提供的 GitHub 与正式 Gitea 一致基线 `ea5e9b34344f89426702ae88d29c31930da76730` 增量复审，并复核了本地 HEAD 与 GitHub `master`。基线包含 #25、[#50](https://github.com/CurioForges/Kernel/pull/50) 与 [#51](https://github.com/CurioForges/Kernel/pull/51)。#50 只改变 Ledger 的启动恢复。#51 澄清回执权威及成功结果的消费契约。下文源码链接固定到新主干，保留原有 22 项审计和隔离证据。

## 审计结论

- **TX-06 接入统一发布。** 基线上的独立 TCP 转发进程、Router 和 Supervisor 在同一代接任中分别切换。现有实现让它们遵循同一个共享提交点。基线读路径、设计和前期原型保留在 [TX-06 共享内存设计](issue-33-tx06-shared-memory-design.md)。
- **保留既有契约。** TX-01–05、TX-08–18、TX-21–22 各自沿用启动/停止阶段、代际清理、消息交付、SQLite 事务或有界观察的边界。TX-07 是 TX-06 的发布前取消路径，TX-21 沿用既有恢复入口并使用已发布代际。
- **另行评估 TX-19/20。** 源码给出了文件与索引失配的故障路径。C4 的恢复责任在 ObjectHub，跨持久资源的崩溃恢复需另定契约。

判断口径为同一个契约事实是否必须一起生效、是否已有单一发布点，以及失败后哪一组件能恢复事实。逐项判据说明基线上的可执行验收，真实运行结果以施工表及两轮验收记录为准。

## #35 独立模块实现

本地实现提交为 `1a52301a5a2c0769f93afc3c888d51b3e43d9261`。实现见 [transactions.rs](../../src/transactions.rs)，直接调用模块的验收见 [atomic_transactions.rs](../../tests/cases/lifecycle/atomic_transactions.rs)。模块只管理有序 Prepare、反序取消、会话和版本发布；候选资源与生命周期归参与者。进程内阶段为 `Preparing`、`Committed`、`Aborted`，其他进程只读取一个对齐的共享 `AtomicU64`。正常关闭写零，强制退出由使用方通过已有所有者控制连接判定旧会话失效，重启创建新会话。两条边界均属于运行态。

### 模块验收

| 原生环境 | 命令与范围 | 结果 |
| --- | --- | --- |
| HUR Windows x86_64 MSVC，Rust 1.97.1 | 在本工作区执行 `cargo test --locked --lib transactions::tests` | 8 个用例通过，包含独立子进程、4 个并发读者、准备顺序和失败回收、重复及过期提交、epoch 耗尽、正常关闭、参与者强制退出和替换、发布者在 Prepare 中及 CAS 后分别强制退出并建立新会话。 |
| 原生 Debian 12 x86_64，Rust 1.92.0 | 在 `/var/tmp/atelier-pr35-aLay00` 运行 `cargo test --locked --offline --lib transactions::tests`。夹具只编译同一模块和同一份测试，经源文件校验确认一致，依赖版本来自仓库锁。 | 同一组 8 个用例全部通过，记录在夹具内的 `native-final.log`。该主机的 Rust 1.92.0 低于当前 Kernel 其他依赖的工具链要求，本轮取得的是原生独立模块证据。 |

HUR 另执行了仓库 `cargo test --locked`，240 项通过、14 项按套件标记忽略，退出码为 0。`cargo build --locked --release` 通过。新文件的 `rustfmt --edition 2024 --check src/transactions.rs` 通过。全仓 `cargo fmt --check` 仍报告 `src/core` 的基线格式差异，本次未改动这些文件。HUR 日志位于 `%TEMP%\kernel-pr35-final-1a9ae501`。

正常关闭后仍持有的视图可见零值，因而不能选出版本。强制退出前后的测试分别观察到 A 与已提交的 B 遗留在旧视图中，新会话均拒绝旧版本，并从自己的基线发布。测试使用已确认退出的自有子进程和精确的会话 ID 清理夹具遗留对象；这没有增加生产侧的孤儿扫描。其余四个目标为 Linux ARM64、Windows ARM64、macOS x86_64 与 macOS ARM64，均未运行。下面记录随后的 TX-06 产品接入和验收。

## TX-01～22 施工与证据

本轮在双端同步主干上保留 `1a52301`，将独立模块接入 TX-06 的在役域更新。LAN 内核公共协议、SDK、账本、SQLite 和 C4 接口沿用原契约。下列测试都在授权隔离资源上执行或列作对应验收，不用 TX-10 试接代替滚动更新证据。

| 条目 | 施工边界 | 对照证据 |
| --- | --- | --- |
| TX-01 启动 | 沿用宿主预检和服务就绪顺序 | `lifecycle::preflight` 的零域启动、不可用路径与恢复 |
| TX-02 停机 | 沿用资源所有者的退出顺序 | `control_host_stop_closes_sessions_and_reaps_attached_domain` |
| TX-03 域启动 | 沿用端点、注册、应用 Ready 和初始 ingress | Python/Node 端口生命周期套件和注册套件 |
| TX-04 域停止 | 沿用标记、撤入口、进程等待及停止状态 | `test_explicit_stop_does_not_auto_restart`、双端口停止 |
| TX-05 域重启 | 沿用原进程回收后再启动 | `boot_manual_restart_and_saved_spec_preserve_environment_without_parent_mutation` |
| TX-06 滚动接任 | 接入单域共享发布，候选到齐才执行 CAS | `supervisor::transaction_cutover` 真实双端口、SDK、控制查询、最终帧门和观察延迟 |
| TX-07 候选取消 | TX-06 的同一 Prepare 取消路径 | 坏注册、启动错误、Ready 超时、夹具拒绝会话准备、各 relay ACK 失败和发布前退出 |
| TX-08 动态接入 | 保留独立控制操作和现有有界容量 | `control_detach` 的 attach/detach 与会话释放 |
| TX-09 运行域故障 | 保持旧进程、路由和在途清理边界 | `test_stale_instance_fault_does_not_revoke_new_domain_instance`、自动重启与退出测试 |
| TX-10 处理器注册 | 继续在 Router 内批量验证与登记 | 全量严格契约套件，含 `registration_byte_budget_is_inclusive_and_atomic`。Dot 的原生双平台试接各 1 项仅作独立参考 |
| TX-11 路由撤销 | 保持 Router 的目录撤销和代际保护 | `test_stale_instance_fault_does_not_revoke_new_domain_instance` 和旧管道退役检查 |
| TX-12 持久投递 | 保留 Ledger/Outbox 同事务与启动清理 | `outbox_and_ledger_admission_are_one_transaction_and_failure_replay_does_not_execute` 与 `actual_host_restart_preserves_failure_record_without_replaying_old_generation` |
| TX-13 终态回执 | 保留消息级串行推进与回执权威 | `i2_stage_monotonic_single_terminal` 和终态历史/重放回归 |
| TX-14 多目标投递 | 各目标分别投递与推进回执 | `fanout_has_distinct_ids_shared_logical_identity_and_ordered_replay` |
| TX-15 数据插入 | 继续由 Storage 的局部 SQLite 事务负责 | Storage 可靠性、索引与关联写入回归 |
| TX-16 数据更新 | 同一事务更新源数据、派生关联及索引 | Storage 可靠性、条件更新和索引回归 |
| TX-17 数据删除 | 保持 Storage 的保护和持久写入 | Storage 可靠性、删除和受保护数据回归 |
| TX-18 原子数据关联 | 保持 #25 的运行代际交接、接任后确认与告警 | SDK 的 `storage_associations`、`boot_associations_recover_across_native_process_exit` 和真实 SQLite 写锁下的 TX-06 交接 |
| TX-19 文件对象提交 | 维持文件及索引由 ObjectHub 管理 | C4 实际对象/索引往返和重启加载，见下方恢复决策 |
| TX-20 文件对象删除 | 保持原 unlink 与索引删除顺序 | C4 删除和缺文件幂等回归，见下方恢复决策 |
| TX-21 relay 恢复 | 保留 monitor 原恢复入口，恢复后端从当前权威接任取得 | relay 在 Prepare ACK 前退出恢复旧代，在全部 ACK 后或已发布时退出恢复新代 |
| TX-22 订阅与注销 | 保持快照、订阅及有界分发的现有契约 | Python/Node 域状态丢失及重订阅测试，延迟的 `Active` 不覆盖已记录的同代 `Faulted` |

**C4 决策留待业主。** 当前 Hub 的锁覆盖同一进程的目录操作。现有测试验证文件/索引正常往返、缺失文件处理和重启加载。跨 OS 文件操作与 SQLite 持久提交仍存在故障窗口。需要明确新索引只有在文件就位后可见，还是允许恢复缺失文件/索引。在删除方向，也需要决定 unlink 成功后 SQLite 删除失败时，重启应清理旧索引还是报告待恢复对象。两个问题由 ObjectHub/C4 负责，属于持久恢复契约。TX-06 的运行时提交字无法缩小这些崩溃窗口，本轮没有改动 ObjectHub。

### 滚动接任接线

Supervisor 使用既有每域 operation 锁持有发布者。实际 relay 首次 Prepare 在原 Routes 锁内把现行地址切入当前版本槽，保持旧 SocketAddr 计数。每个 relay 准备自己的候选地址，ACK 和取消经既有私有管道按请求关联。控制命令迟到时，其 ACK 不会满足下一次准备。映射开关只在准备或恢复时读取 OS 对象；新连接在原 Routes 锁内读取一次权威 epoch、固定地址和增加计数。

所有 relay 就绪后，Supervisor 按既有帧门 → 该域 state → Router 目录原写锁的顺序进入短临界区。在 Router 持有既有目录锁、且候选仍有效时调用 CAS；本地进程、契约、路由和旧管道归属在这些锁保护下物化同一发布，释放锁后才做 #25 SQLite 确认及旧代清理。Router 普通投递仍在同一次目录读中取 pipe/contract。运行与控制查询逐域以 Supervisor state 锁内的一次 Router 目录快照取得同代结果；没有跨域全局快照保证。零端口以本进程原子字执行同样的发布，已有连接和旧 IPC 路径继续按旧代排空。

恢复时原操作所有者读取发布者的 epoch，结合既有当前进程的绑定安装新 relay；父进程旧 `backend` 配置仍用于普通未激活端口，已发布的滚动接任以后端的现行进程绑定为准。旧 TCP 连接计数继续使用原地址。准备错误和发布前候选退出不执行 CAS；发布后发现进程或 relay 已退出时，按已发布代进入既有故障或恢复流程。
### 首次接线验收记录

双端 master 均核对为 `ea5e9b34344f89426702ae88d29c31930da76730`，堆叠本地 `1a52301`。最终 Windows 和 Debian 测试的实现及故障夹具文件摘要相符。Debian 第一轮原生全量通过，磁盘上的日志压力用例用时约 229 秒。最终复跑将隔离 checkout 的 `source/tmp` 链到新建的 `/dev/shm/atelier-tx06-data-2Xkguv`，没有改变产品代码或自动化时限。

| 原生目标 | 实际命令 | 通过 / 失败 / 默认忽略 |
| --- | --- | --- |
| HUR Windows x64，Rust 1.97.1 | `cargo test --locked --lib supervisor::transaction_cutover:: -- --test-threads=1` | 2 / 0 / 0 |
| HUR Windows x64，Rust 1.97.1 | `cargo test --locked -- --test-threads=2` | 242 / 0 / 14 |
| HUR Windows x64，Rust 1.97.1 | `cargo build --locked --release` | 退出码 0 |
| 原生 Debian 12 x64，Rust 1.97.1 | `cargo +1.97.1 test --locked --lib supervisor::transaction_cutover:: -- --test-threads=1` | 2 / 0 / 0 |
| 原生 Debian 12 x64，Rust 1.97.1 | `cargo +1.97.1 test --locked -- --test-threads=2` | 258 / 0 / 14 |
| Windows x64 和 Debian 12 x64 | 分别构建 `cargo build --manifest-path sdk/rust/Cargo.toml --example domain`，再跑 `cargo test --locked --test rust_sdk_e2e -- --ignored --test-threads=1`。Debian 显式用 `cargo +1.97.1`。 | 两端各 5 / 0 / 0 |

全量统计按顶层测试二进制计算，不重复计算由恢复用例调用的子进程夹具。默认忽略的 14 项包含后来单独执行的 5 项 Rust SDK 端到端用例，含 Rust 托管端口切换。并行及故障注入单列。测试全部使用隔离资源。最早 HUR 故障矩阵尝试把关闭客户端立即视作 relay 已经收完双向复制，会在 Windows 等不到排空。最终夹具用应用确认的关闭帧与显式 ACK 校验连接正常结束后回收旧代，同时验证切换前接收的旧 IPC 在接任后仍由其旧处理器完成。Windows 另一次并行运行两个故障夹具时发生候选端点接受超时，最终将这两个夹具按 host setup 串行，保留用例内部的并行更新与查询。

证据目录为 HUR 的 `%TEMP%\kernel-pr35-tx06-hur-final-89cdd69d`（`fault-final.log`、`full.log`、`release-build.log`、`rust-sdk-e2e.log`）及 Debian 的 `/var/tmp/atelier-tx06-QbXIYO`（`fault-final.log`、`full-final.log`、`rust-sdk-e2e.log`）。静态检查 `scripts/check_docs.py` 和 `git diff --check` 通过；全仓 `cargo fmt --check` 仍报告既有 `src/core` 格式差异。

未运行 Windows ARM64、Linux ARM64、macOS x64/ARM64 或长期运行检查。故障矩阵只使用正常业务入口和对自有测试进程的控制。C4 跨持久资源的崩溃未注入。

### 架构复审修订

复核双端 `master` 仍为 `ea5e9b34344f89426702ae88d29c31930da76730`。本轮以本地 `bb6ead10d212a75d403dbb96cbe3ebae694aa7ba` 为接线基线，逐项复核上表。统一发布仍只接入 TX-06，TX-07 走同一取消路径。TX-18、TX-21 与 TX-22 是此次回归的相邻边界，各自的事实与恢复仍由原模块负责。TX-19/20 的跨持久资源判据留待业主决定。

最终帧门内先完成候选存活检查，随后 Router 写锁内执行 CAS、物化目录、移动旧 pipe 和交接 #25 内存声明句柄。`supersede` 与前序标记只做原子内存访问。Supervisor 在释放 state 与帧门前安装新进程。TCP 按共享字选代，IPC 在目录释放后可固定已就绪的 pipe 与契约，候选的入站帧仍经过原帧门。控制和装配查询用 state → Router 锁序，等 Supervisor 安装完成才取得同一域的目录与进程。旧 TCP 连接与已投递 IPC 沿旧代完成。`#25` 仍在接任后确认 SQLite，确认失败走现有警告并保留已提交的保护关系。 [Router](../../src/router.rs#L618) · [Supervisor](../../src/supervisor/mod.rs#L1615) · [关联声明](../../src/services/storage/associations.rs#L265) · [SQLite 确认](../../src/services/storage/associations.rs#L390)

接任观察在帧门、state、Router 目录写锁释放后才进入 History。Router 条目持有当前观察标记，状态变更、卸载或下一次发布使旧标记失效。Observer 在自己的锁内判断标记是否仍有效，直接复用已有镜像修订号和事件投递。镜像可晚于进程、端口与路由，仍保持最新真实状态。每域 operation 锁继续串行同域生命周期操作，`UpdateDomain` 的回复在 #25 确认后返回。普通 IPC 与观察历史的现有调用关系沿用原契约。 [Router 观察入口](../../src/router.rs#L632) · [Observer](../../src/services/observer.rs#L76)

| 隔离验证 | 判据与观察 |
| --- | --- |
| 最后 Prepare → 帧门 | 夹具在全部 relay ACK 后、最终帧门及 state 锁内暂停，两个端口仍读旧。此处终止候选时，最终存活检查拒绝发布，旧 TCP、IPC、装配保持不变。会话准备拒绝由夹具触发，OS 创建映射失败沿现有错误返回，未注入 OS 映射调用故障。 |
| relay 控制不可用 | 各 relay 在 ACK 前退出时 Prepare 失败并按旧代恢复。全部 ACK 后、CAS 前，夹具在最终帧门终止一个 relay；其余条件满足，事务仍成功发布，替代 relay 才按已提交版本进入新代。成功返回后再退出一次 relay，接替仍读新代。另一端口上的旧连接和已启动 IPC 继续归旧代并正常排空。 |
| 同时更新两个域 | 有端口的域在 Prepare 完成后暂停，TCP、SDK 装配与控制查询仍见旧代；同一内核另一个零端口域完成更新且处理器已可调用。放行后首域切换，原 TCP 连接仍走旧代。未覆盖两个带端口域同时切换。 |
| SQLite 持写锁、History 延迟 | 候选已准备后，用独立 SQLite 连接持有 `BEGIN IMMEDIATE`，同时锁住真正的 Observer History。两个 TCP 端口和真实控制快照已读到新代 PID/路由。在 SQLite 确认报出既有警告后，旧持久保护仍在；解锁再正常接任，声明确认解除旧保护。 |
| 延迟观察与候选退出 | 用一次性屏障延迟接任通知，TCP、真实 SDK IPC 与 QueryDomainAssembly 已返回新代。在屏障内终止已接任进程，从原生 IPC EOF 观察到该代 `Faulted`；放行迟到的 `Active` 后，镜像及修订仍为 `Faulted`。 |

故障用例和帧门屏障见 [transaction_cutover.rs](../../tests/cases/lifecycle/transaction_cutover.rs#L190)。四项共同覆盖真实双端口、Windows 命名管道、Debian Unix 域套接字、Python SDK 进程和独立 relay 子进程。History 锁的用例验证已发布 TCP/控制查询可用。业务 IPC 回执以仅延迟接任通知的用例为证据，业务帧继续沿原观察路径。

| 原生目标 | 架构复审后的实跑命令 | 通过 / 失败 / 默认忽略 |
| --- | --- | --- |
| HUR Windows x64，Rust 1.97.1 MSVC | `cargo test --locked -- --test-threads=2` | 244 / 0 / 14 |
| HUR Windows x64，Rust 1.97.1 MSVC | `cargo test --locked --lib supervisor::transaction_cutover:: -- --test-threads=1` | 4 / 0 / 0 |
| Debian 12 x64，Linux 6.1.0-28-amd64，Rust 1.97.1 | `cargo +1.97.1 test --locked -- --test-threads=2` | 260 / 0 / 14 |
| Debian 12 x64，Linux 6.1.0-28-amd64，Rust 1.97.1 | `cargo +1.97.1 test --locked --lib supervisor::transaction_cutover:: -- --test-threads=1` | 4 / 0 / 0 |
| Windows x64 和 Debian 12 x64 | `cargo build --manifest-path sdk/rust/Cargo.toml --example domain` 和 `cargo test --locked --test rust_sdk_e2e -- --ignored --test-threads=1`。Debian 加 `+1.97.1` 并将 SDK 示例构建到 `sdk/rust/target`。 | 两端各 5 / 0 / 0 |
| Windows x64 和 Debian 12 x64 | `cargo build --locked --release`。Debian 加 `+1.97.1`。 | 两端退出码均为 0 |

全量计数按顶层结果计算。14 个默认忽略项里，5 个 Rust SDK 用例单独执行，5 个子进程夹具由父回归调用，4 个手动 StorageQuery 基准仍按默认忽略。Windows ARM64、Linux ARM64、macOS x64/ARM64、72 小时/30 天长跑和 TX-19/20 的跨持久资源故障均未运行。

四份变更源码在两端测试时的 SHA-256 一致。Windows 日志在 `%TEMP%\kernel-pr35-review-e613631c`（`full.log`、`fault.log`、`release-build.log`、`rust-sdk-e2e.log`）。Debian 日志在 `/var/tmp/atelier-tx06-QbXIYO`（`review-source.sha256`、`review-full.log`、`review-fault.log`、`review-rust-sdk-e2e-local.log`、`review-release-build.log`）。`git diff --check`、`rustfmt --edition 2024 --check tests/cases/lifecycle/transaction_cutover.rs` 和 `scripts/check_docs.py` 通过。全仓 `cargo fmt --check` 报告既有格式差异。

### 局部事务协调接入

接线基线为 `22c6041b7902dff454214f685c0b0f10cddb6f00`，GitHub 和正式 Gitea `master` 均为 `ea5e9b34344f89426702ae88d29c31930da76730`。按 TX-15、16、18、17、10、11、12、13 的顺序核对现有编排。

Storage 移除了新增、upsert、更新中的三份收尾顺序。源记录、关联派生写和版本处理仍在原 `BEGIN IMMEDIATE` 内，由 Storage 和关联代码执行。`commit_record_write` 提供索引发现和关联初始化这两项有序操作，`commit_after` 在原事务上依次执行，全部成功后只调用一次 SQLite COMMIT。任一步或 COMMIT 失败，SQLite 事务回滚。命中已有记录的幂等重放、非 upsert 重复拒绝、更新零行以及插入与更新各自的索引字段范围保持原语义。协调入口不持有业务数据、持久记录、版本字或锁。 [Storage](../../src/services/storage.rs#L759) · [协调入口](../../src/transactions.rs#L15)

| 顺序 | 接线或保留依据 | 真实入口和失败判据 |
| --- | --- | --- |
| TX-15 新增 / upsert | 同一次关联同步按是否存在旧记录取其旧值，保留各自的 INSERT / UPDATE 和回执。两分支共用收尾。 | `StorageInsert` 正常写入及 upsert 仍发现原字段。索引操作注错后新行不存在，已有行保留旧数据，事务内新增的索引发现也回滚。 |
| TX-16 更新 | 将同一收尾交给协调入口。保留 patch / 整体替换、条件版本检查及目标不存在时提前返回。已执行的 UPDATE 若影响零行，仍走原 COMMIT，并跳过索引发现与关联初始化。 | `StorageUpdate` 的索引失败、延迟外键在 COMMIT 拒绝和 SDK 关联写入失败，分别检查源记录、索引发现和派生记录。去掉故障后正常调用成功。 |
| TX-18 关联写入 | `synchronize` 在同一 SQLite 事务内写派生记录与关联 revision，初始化收尾仍取得同一个事务。#25 的启动声明由原 `apply_difference` 确认。 | 真实 Rust、Python、Node SDK 链路中，初始化的最后一项失败后新源记录、索引项均不可见，关联状态和 revision 保留。活动关联的源索引失败后所有副本和 revision 保留。原声明失败与重新确认回归继续运行。 |
| TX-17 删除 | `reject_delete`、按记录或类别删除和 COMMIT 构成一个独有操作，无重复收尾可删，生产逻辑保留。 | `StorageDelete` 在存在受保护成员时拒绝按 ID、按类别删除；快照仍见原关联值。普通删除仍返回原已删除行数。 |
| TX-10 注册 | 编译整批契约后，Router 以目录锁下的单次登记更新处理器与路由。候选仅登记到候选项，代际检查在原有位置。生产逻辑保留。 | 正常 `RegisterHandlers` 整批可用，超限或无效批次维持原路由与契约；跨 SDK 注册和发现走原入口。 |
| TX-11 撤销 | Router 在原 domains → routes 写锁下按来源代际清除契约和路由。生产逻辑保留。 | 当前代通过 `UnregisterHandlers` 一次撤销两个路由，随后目录及普通投递均不可用。既有旧代注销回归验证它不会撤销当前代。 |
| TX-12 账本准入 | `record_delivery` 已将 Durable 活行与完整信封写于同一事务，COMMIT 才允许正常投递。这里没有可删除的重复编排。 | 信封插入失败时没有提交活行且接收方未执行，失败回执按原身份复用。已提交信封的重启行为由原恢复测试验收。 |
| TX-13 账本终态 | `persist_advance` 已在单次 COMMIT 内移除活行和信封、写审计。`commit_advance` 此后推进内存态。保留原消息锁及终态编排。 | 乱序/重复终态不覆盖已提交结果。强制 audit 写入失败时，存储仍读到原活行，未观察到 `Completed`，本次失败保留可重放身份。 |

源码入口见 [关联写入](../../src/services/storage/associations.rs#L983)、[删除保护](../../src/services/storage.rs#L779)、[Router 注册与撤销](../../src/router.rs#L1347)、[Ledger 准入](../../src/services/ledger.rs#L698) 和 [Ledger 终态](../../src/services/ledger.rs#L1060)。新增 SQLite 故障由测试夹具的独立连接注入，业务请求按原入口提交。TX-06 继续使用其原共享发布机制。 [索引与 COMMIT 故障](../../tests/cases/reliability/storage_indexes.rs#L202) · [跨 SDK 关联故障](../../tests/cases/sdk/storage_associations.rs#L120) · [真实撤销入口](../../tests/cases/lifecycle/integration.rs#L541)

| 实际命令 | HUR Windows x64 通过 / 失败 / 忽略 | 原生 Debian 12 x64 通过 / 失败 / 忽略 |
| --- | --- | --- |
| `cargo test --locked --test reliability storage_index_discovery -- --test-threads=1` | 2 / 0 / 0 | 2 / 0 / 0 |
| `cargo test --locked --test rust_sdk_e2e registration_byte_budget_is_inclusive_and_atomic -- --test-threads=1` | 1 / 0 / 0 | 1 / 0 / 0 |
| `cargo test --locked --test lifecycle unregister_handlers_withdraws -- --test-threads=1` | 1 / 0 / 0 | 1 / 0 / 0 |
| `cargo test --locked --test reliability ledger:: -- --test-threads=1` | 7 / 0 / 1 | 10 / 0 / 1 |
| `cargo test --locked --lib receipt_publication_failure_tests -- --test-threads=1` | 1 / 0 / 0 | 1 / 0 / 0 |
| `cargo test --locked --test rust_sdk_e2e -- --ignored --test-threads=1` | 5 / 0 / 0 | 5 / 0 / 0 |
| `cargo test --locked -- --test-threads=2` | 245 / 0 / 14 | 261 / 0 / 14 |
| `cargo build --locked --release` | 退出码 0 | 退出码 0 |

Debian 命令以 `cargo +1.97.1` 执行。两端以 `cargo build --manifest-path sdk/rust/Cargo.toml --example domain` 构建 SDK 示例，Debian 把 SDK 示例构建到隔离工作区的 `sdk/rust/target`。全量只计顶层测试，14 项默认忽略中有 5 项单独跑过的 Rust SDK 用例、5 个由父回归触发的子进程夹具和 4 项手动 StorageQuery 基准。ARM64、macOS、手动基准和长期运行检查未执行。

两端六份代码与测试文件 SHA-256 一致。HUR 日志在 `%TEMP%\kernel-pr35-local-transactions-20d0b744`，最终日志名为 `final-*.log`。Debian 日志位于 `/var/tmp/atelier-tx06-QbXIYO/local-transactions-final-*.log`，源码摘要为同目录的 `local-transactions-final-source.sha256`。文档检查、新增 Rust 代码格式与 `git diff --check` 通过。全仓 `cargo fmt --check` 仍有既有格式差异。

## 组件依赖与事实归属

| 事实生产者 | 权威状态、依赖与消费者 |
| --- | --- |
| 主机入口 / AtelierKernel | 主机对外监听、服务组装、关闭顺序。Ledger 取得数据库所有权，Storage、Logger、ObjectHub 复用所有权，ObjectHub 还持有 Ledger 的连接。Router 依赖各服务，Supervisor 依赖 Router，Router 仅弱引用 Supervisor。控制面、Invocation IPC/HTTP 和内部调用各有入口。[`src/lib.rs:122–194`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/lib.rs#L122-L194) [`src/main.rs:337–379`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/main.rs#L337-L379) [`src/main.rs:567–585`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/main.rs#L567-L585) |
| Supervisor / OS | 域规格、进程和清理所有权、就绪信号、保留的公开监听器、各代的后端地址、重启和排空。OS 持有进程及监听资源。每域 lifecycle operation 锁管控制操作，state 锁管进程元数据。Router 和控制面查询这些事实。[`src/supervisor/mod.rs:401–469`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/supervisor/mod.rs#L401-L469) [`src/supervisor/mod.rs:592–685`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/supervisor/mod.rs#L592-L685) [`src/supervisor/mod.rs:1209–1248`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/supervisor/mod.rs#L1209-L1248) |
| TCP Forwarder 子进程 | 每公开端口的真正后端选择和连接计数。父进程的 `Forwarder.backend` 是最近有响应的配置及恢复输入。控制/数据线程通过子进程局部锁交接。[`src/services/ports.rs:51–123`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/services/ports.rs#L51-L123) [`src/services/ports.rs:132–211`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/services/ports.rs#L132-L211) |
| Router / 端点 | 按可信端点绑定域和代际，持有有效路由、契约、管道及候选/排空槽。Handler discovery 消费 Router。应用是否 Ready 来自域及其启动握手，进程 PID 来自 Supervisor。[`src/router.rs:475–568`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/router.rs#L475-L568) [`src/router.rs:755–865`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/router.rs#L755-L865) [`src/supervisor/mod.rs:748–808`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/supervisor/mod.rs#L748-L808) |
| Ledger / Outbox | Ledger 持有消息身份、代际/通道绑定和回执状态。Outbox 管通道队列、lease、写确认和故障。Durable admission 在同一 SQLite 事务写账本与信封。IPC 写出和业务执行各有独立结果。[`src/services/ledger.rs:450–537`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/services/ledger.rs#L450-L537) [`src/services/ledger.rs:698–763`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/services/ledger.rs#L698-L763) [`src/services/outbox.rs:246–274`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/services/outbox.rs#L246-L274) [`src/services/outbox.rs:549–599`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/services/outbox.rs#L549-L599) |
| Storage / #25 | 持久记录、索引字段、组授权、保护与关系版本属于 Storage 的 SQLite；域生产本域声明及数据。Router 交给 Storage 代际和待确认声明，Storage 负责授权与派生写。[`src/router.rs:1573–1591`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/router.rs#L1573-L1591) [`src/services/storage.rs:268–299`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/services/storage.rs#L268-L299) [`src/services/storage/associations.rs:390–437`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/services/storage/associations.rs#L390-L437) |
| ObjectHub / 文件系统 | ObjectHub 管 owner 与虚拟路径索引和已归档对象定位，文件系统管字节及原生句柄。在生产路径 Router 持 ObjectHub 互斥访问。重启由行重建内存索引。[`src/router.rs:1432–1571`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/router.rs#L1432-L1571) [`src/services/objects.rs:173–242`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/services/objects.rs#L173-L242) |
| Observer / Logger / Router 订阅表 | Observer 维护状态镜像及有界观察历史。Logger 持已接收日志及自己的缓冲和主库导入进度。Router 按代际持订阅成员并投递系统流。观察副本与生产事实的恢复责任分开。[`src/services/observer.rs:61–209`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/services/observer.rs#L61-L209) [`src/services/logs/logging.rs:190–287`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/services/logs/logging.rs#L190-L287) [`src/router.rs:236–366`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/router.rs#L236-L366) |

## TX-01 至 TX-22

### TX-01 内核初始化

**入口与事实**　`open_cli_host → open_persistent → open_file_components → from_components`。先检查前提，Ledger 取得 DB owner，随后构造 Storage/Logger/ObjectHub，组装 Router/Supervisor，插入弱引用。Invocation IPC/HTTP 在服务装配后启动，可在配置域启动前接入。控制宿主在设定根目录后开放控制管道；配置宿主逐域启动，打印宿主活跃时各域未必 Ready。[`src/lib.rs:106–194`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/lib.rs#L106-L194) [`src/main.rs:337–379`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/main.rs#L337-L379) [`src/main.rs:567–585`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/main.rs#L567-L585) [`src/frontend/invocation.rs:155–219`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/frontend/invocation.rs#L155-L219) [`src/supervisor/mod.rs:1177–1192`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/supervisor/mod.rs#L1177-L1192)

**边界、失败与判据**　DB owner 约束同库并发宿主，各服务保留自己的初始化与恢复，构造失败返回错误，已提交的 schema/恢复动作可能留存；某域失败不要求卸下其他域。#50 的在途账本收敛与 Durable 信封回收仍由 Ledger 的启动事务完成，见 TX-12。冲突为同库实例或地址已占用。**无需统一发布。** 以临时库和一个迟就绪域启动，断言先能看到主机、后能查调用该域；构造阶段失败时该主机未开放服务，修复后同库可重新启动；第二宿主的锁冲突应显式失败。

### TX-02 内核关闭

**入口与事实**　控制宿主收到停止信号后 `channel.stop → drop(kernel) → channel.close`；InvocationHost 另有停止标记和监听唤醒。Kernel Drop 通知 Supervisor 停止，等待 monitor，逐域使用 operation 锁停止/回收，释放 relay，再等待已进入 Router 的域帧及生命周期任务。Windows 配置宿主正常退出走 Drop，Unix 配置宿主此入口为常驻循环。[`src/main.rs:374–379`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/main.rs#L374-L379) [`src/main.rs:567–585`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/main.rs#L567-L585) [`src/frontend/control.rs:55–90`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/frontend/control.rs#L55-L90) [`src/frontend/invocation.rs:223–234`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/frontend/invocation.rs#L223-L234) [`src/lib.rs:235–241`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/lib.rs#L235-L241) [`src/supervisor/mod.rs:1130–1159`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/supervisor/mod.rs#L1130-L1159) [`src/router.rs:399–409`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/router.rs#L399-L409)

**边界、失败与判据**　控制接入停止、已受理调用收尾、各域撤入口与进程回收对外分阶段。关闭与生命周期操作有锁/关闭标记协调，持久恢复由 Ledger/Logger 各自处理。进程终止、监听释放和强制退出不可回退。**无需统一发布。** 控制宿主受控退出时断言新控制请求停止受理，已发操作按原边界收尾，端口/DB owner 可重新由新宿主持有；强制退出后单独检查 Ledger 恢复及 OS 进程树，不以日志或 shutdown 结果代替实际回收。

### TX-03 域启动

**入口与事实**　`spawn_process_domain → with_spawn_operation → spawn_locked → launch`。分配公开转发器、环回候选端点、命名管道和 Router 代际，安装进程规格；注册处理器即公开 Router Active。应用 Ready 由帧设置，monitor 才在已装进程的 state 锁下逐端口安装后端。诊断 PID、Router 处理器、TCP 后端有不同就绪条件。[`src/supervisor/mod.rs:592–685`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/supervisor/mod.rs#L592-L685) [`src/supervisor/mod.rs:748–808`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/supervisor/mod.rs#L748-L808) [`src/supervisor/mod.rs:980–998`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/supervisor/mod.rs#L980-L998) [`src/supervisor/mod.rs:1250–1321`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/supervisor/mod.rs#L1250-L1321) [`src/router.rs:1321–1370`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/router.rs#L1321-L1370)

**边界、失败与判据**　同域操作串行，relay 仍各自加锁；端口部分切换失败时本轮停止于首个错误，后续 monitor 重试。进程 launch 失败记录 faulted，故障清理见 TX-09。**无需纳入。** 首启允许 `spawning`、已注册与 TCP 未就绪三个事实；目前没有首次启动跨端口与 Router 一次发布的契约。延迟或拒绝 Ready 应保持 TCP 不转发；有效 Ready 后各端口到新进程。注入一处端口切换失败并恢复，检查后续启动可收敛及诊断只列已生效端口。

### TX-04 域停止

**入口与事实**　`StopDomain → stop_process_domain → stop_locked → stop_owned`；状态标记 stopped、清除重启计划、移出进程，逐 relay 撤后端，再由 Router 按代撤业务路由、关闭 outbox、收敛该通道在途，最后终止/回收。公开监听保留，PID 可在物理回收期间可见。Detach 另释放监听与登记。[`src/router.rs:2240–2261`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/router.rs#L2240-L2261) [`src/supervisor/mod.rs:896–925`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/supervisor/mod.rs#L896-L925) [`src/supervisor/mod.rs:1322–1380`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/supervisor/mod.rs#L1322-L1380) [`src/router.rs:2831–2940`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/router.rs#L2831-L2940)

**边界、失败与判据**　同域操作锁串行，Router 局部撤路由；relay 停用错误目前被忽略，进程未回收时继续保有清理所有权。**无需纳入。** 当前语义为行政停止及可观察的清理，不需要跨进程同时宣布“已清理”。挂住清理的测试应区分 stopped、可见旧 PID、已释放进程；检查没有自动重启，新调用不再命中已撤的路由、停止的端口无可用后端、公开监听仍保留；detach 另验释放。

### TX-05 域重启

**入口与事实**　`RestartDomain → respawn_domain → spawn_locked` 使用当前规格，在同一域操作锁中先停止并回收旧进程，再启新代；Router 新端点用新代际，随后按 TX-03 注册与 Ready。自动重启由 monitor 另触发。[`src/router.rs:2262–2296`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/router.rs#L2262-L2296) [`src/supervisor/mod.rs:1194–1208`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/supervisor/mod.rs#L1194-L1208) [`src/supervisor/mod.rs:1282–1321`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/supervisor/mod.rs#L1282-L1321) [`src/router.rs:492–540`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/router.rs#L492-L540)

**边界、失败与判据**　旧进程终止与新启动之间允许空窗。旧代不能回收即返回失败，不启动同名新实例；新 spawn 失败后有显式 fault，而旧代已终止。**无需纳入。** 阻塞旧代清理并断言新代未启；释放后重启，核对实例 ID 变化、旧通道在途按现有规则结束、迟到旧帧无法撤掉新路由。

### TX-06 滚动更新

**入口与事实**　控制面 `update` 与内置 `UpdateDomain` 调用 Supervisor；候选 launch、注册和 Ready 后，串行切换 N 个 relay，Router 再在自己的锁内接任，Supervisor 最后安装进程与规格，共 N+2 个主要生效步骤。随后排空和确认 #25 声明。外部数据面可先在部分端口读到新代，而 Router 仍使用旧代。单次 `QueryRuntime` / `QueryDomainAssembly` 分别取 Router 与 Supervisor 状态，可拼出 Router 新代与旧 PID/规格，或旧路由与新 PID/规格。端口清单也可能因实例不匹配而缺失。[`src/frontend/control.rs:468–546`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/frontend/control.rs#L468-L546) [`src/router.rs:2297–2393`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/router.rs#L2297-L2393) [`src/supervisor/mod.rs:1415–1613`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/supervisor/mod.rs#L1415-L1613) [`src/router.rs:594–650`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/router.rs#L594-L650) [`src/router.rs:1957–2035`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/router.rs#L1957-L2035) [`src/services/ports.rs:154–209`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/services/ports.rs#L154-L209)

**边界、失败与判据**　现有同域操作锁不覆盖独立 TCP accept 与无该锁的观测；Router 局部提交不覆盖 relay。relay 已生效而回复迟到/缺失时，旧实现的还原只是尽力而为。**需统一发布。** 这比两个独立请求恰好落在提交两侧更强：可在暂停的同一个更新间隔，按实时时序先读到新端口、再读到旧 Router，无法给出一个同时解释两次选择的提交点。故障、读版本、恢复与完整判据见 [TX-06 设计](issue-33-tx06-shared-memory-design.md)。

**前期 TX-06 原型证据**　HUR 原生 Windows x86_64 用实际共享映射、受控子进程和控制管道通过 20 轮显式 shutdown 与 20 轮 EOF。合成退役查询在旧 accept 读 A 后、登记前被同一把锁挡住。接入前的旧线程按原地址释放，旧地址计数依次为 2、1、0。子进程退出后父 owner 尚在时映射可打开，父 owner 释放后旧名称不可再次打开。复跑在临时夹具目录 `%TEMP%\tx06-order-eof-5ee27678` 执行 `cargo run --release --locked -- --rounds 20`。该证据只覆盖计数模型与正常 OS 退出，不是产品链路、强制退出或 relay 接替的实证。这组 TX-06 原型只在 HUR 跑过。原生 Debian 上的新模块测试见上文。见 [隔离验收与复跑](issue-33-tx06-shared-memory-design.md#64-hur-本轮补测)。

### TX-07 域回滚

**入口与事实**　基线的回滚为 `update_process_domain` 的候选失败处理；没有已提交版本回退的独立入口。Ready/退出/关机失败时 Router 移除候选槽、取消对应订阅/在途并终止候选。relay 切换或 Router 接任失败时，代码先尽力恢复全部旧后端，再清理候选；旧规格在 Supervisor 接任前不替换。[`src/frontend/control.rs:328–387`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/frontend/control.rs#L328-L387) [`src/supervisor/mod.rs:1473–1571`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/supervisor/mod.rs#L1473-L1571) [`src/router.rs:688–715`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/router.rs#L688-L715)

**边界、失败与判据**　部分切换的补偿可被外部看见，补偿错误被丢弃，已接的 TCP 连接或应用初始化外部副作用无法撤回。**归入 TX-06 的 Prepare 取消，无独立事务。** 每个准备步骤注入失败，断言候选从未选中、旧 tuple 一致、迟到 ACK 无效、候选资源回收。已发布后以另一笔正向更新部署旧产物时仍分配新代；不把已发送的成功翻为 Aborted。

### TX-08 动态挂载

**入口与事实**　控制面 `attach` 解析规格，`attach_process_domain` 通过 `ensure` 原子取得同名 DomainControl，再用域操作锁检查既有 PID；活进程返回 `already_attached`，否则复用启动路径。Supervisor 登记可先于 Router 注册与应用 Ready。与 detach 并发时，锁后以当前登记的 Arc 身份识别旧句柄。[`src/frontend/control.rs:393–438`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/frontend/control.rs#L393-L438) [`src/frontend/control.rs:565–604`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/frontend/control.rs#L565-L604) [`src/supervisor/mod.rs:457–509`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/supervisor/mod.rs#L457-L509) [`src/supervisor/mod.rs:1250–1321`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/supervisor/mod.rs#L1250-L1321) [`src/supervisor/mod.rs:1359–1380`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/supervisor/mod.rs#L1359-L1380)

**边界、失败与判据**　挂载结果是进程启动/已挂载，快照允许已知但未注册；失败可能保留已知域或故障信息，detach 清理后才发布登记消失。**无需统一发布。** 并发两个同名 attach，断言不替换存活域且只有一个有效 PID；延迟注册时先见已知域后见可调用路由；验证已替换的登记句柄无法操作新域。

### TX-09 异常退出

**入口与事实**　接收 worker、输出失败和 OS 退出通知汇入 monitor；按代区分候选、在用、排空。Router 用域 gate 和 domains/routes 锁撤匹配代际，关闭对应 outbox、清除订阅/会话去重并用 Ledger 收敛在途。Supervisor 保有清理所有权，按策略安排重启。[`src/supervisor/mod.rs:809–837`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/supervisor/mod.rs#L809-L837) [`src/supervisor/mod.rs:951–1090`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/supervisor/mod.rs#L951-L1090) [`src/router.rs:2733–2742`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/router.rs#L2733-L2742) [`src/router.rs:2831–2940`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/router.rs#L2831-L2940) [`src/services/ledger.rs:946–1004`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/services/ledger.rs#L946-L1004)

**边界、失败与判据**　进程实际死亡先于检测。路由/端口撤销、在途逐笔终结及重启各自可见。**无需统一发布。** 原子发布不能改变实际死亡时刻或证明业务副作用的结果。用排空缓冲中仍带终态帧的退出和断管各一例，断言已读终态有效、未完成条目显式收敛、不自动重放，旧代迟到事件不污染新代；按策略验证重启/上限。

### TX-10 处理器注册

**入口与事实**　`RegisterHandlers` 先编译全批，再确保源域存储表可用；当前代在 domains/routes 同一临界区写入契约与路由，候选只写候选槽与 Ready；业务路由在同序锁下同时取得 pipe 与契约，目录由 Router 持同一 domains 读锁投影。[`src/router.rs:1282–1371`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/router.rs#L1282-L1371) [`src/router.rs:821–865`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/router.rs#L821-L865) [`src/router.rs:2524–2559`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/router.rs#L2524-L2559) [`src/services/storage.rs:233–259`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/services/storage.rs#L233-L259)

**边界、失败与判据**　发布点已在 Router；内部建表的持久化与外部注册成功是不同事实。坏批次、过期代和资源超限均可拒绝。**保留局部原子性。** 全有/全无地测试一个包含坏契约的批次，候选登记前后首次公开仍在接任处；并发调用的 pipe 和 schema 来自同一代。

### TX-11 处理器注销

**入口与事实**　`UnregisterHandlers` 校验来源代，持 domains/routes 写锁拿掉该域当前处理器与对应路由，再回执。已经拿到 pipe/contract 的调用可以继续按原代执行；状态仍可表达进程或端点存在。[`src/router.rs:1372–1399`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/router.rs#L1372-L1399) [`src/router.rs:839–865`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/router.rs#L839-L865) [`src/router.rs:2524–2559`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/router.rs#L2524-L2559)

**边界、失败与判据**　锁内定义了相对于新路由选择的顺序，迟到代不能清掉继任者。**保留局部原子性。** 在路由选择前后分别发起调用，验证旧的已选请求可按旧契约结束，新的未找到目标；目录与路由不会部分移除。

### TX-12 持久投递

**入口与事实**　`dispatch_domain_target → PipeSender::accept → Ledger::record_delivery`；消息 gate 管发布、outbox 状态锁管队列，Durable 的账本行与完整信封在同一 SQLite Immediate 事务提交后才允许接收入队，管道 worker 另执行写出与 ACK。[`src/router.rs:2524–2663`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/router.rs#L2524-L2663) [`src/services/outbox.rs:246–274`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/services/outbox.rs#L246-L274) [`src/services/ledger.rs:698–763`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/services/ledger.rs#L698-L763) [`src/supervisor/mod.rs:699–737`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/supervisor/mod.rs#L699-L737) [`src/services/outbox.rs:549–599`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/services/outbox.rs#L549-L599)

**边界、失败与判据**　投递受理、IPC 写出和对端执行分阶段。DB 错误不接受信封；失败通道收敛为终态；宿主重启时，#50 在同一个 Immediate 事务内将旧在途条目收敛到 audit，清除 live 行及所有带 `delivery_id` 的旧信封，包括历史孤儿。已有终态保留，非终态记执行结果未知，不向新代重发。**保留既有局部事务。** 判据分两处。投递受理时让任一写入失败，账本与信封同成败。恢复时使用现有回归，在删除信封处注错，核对 live/audit/outbox 一起回滚；解除故障后两次打开，观察旧信封归零、审计终态保留、新代只接新消息。此次只复核源码与测试断言。 [`src/services/ledger.rs:356–382`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/services/ledger.rs#L356-L382) [`tests/cases/transport/outbox.rs:255–370`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/tests/cases/transport/outbox.rs#L255-L370)

### TX-13 终态回执

**入口与事实**　`handle_inbound_receipt_inner` 检查代际通道及入站状态，由消息 gate 串行推进。Ledger 核验方向、进度与原契约。Durable 终态在同一事务移除 live 行及其信封并写 audit，随后内存推进，Router 再通知 Observer 和来源。[`src/router.rs:2669–2721`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/router.rs#L2669-L2721) [`src/services/ledger.rs:779–862`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/services/ledger.rs#L779-L862) [`src/services/ledger.rs:1060–1079`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/services/ledger.rs#L1060-L1079)

**边界、失败与判据**　原消息的内核终态回执是该投递的权威结果。按 #51，成功 `Completed.data` 直接按执行代际的生产者契约消费，观察副本可独立漏失。持久失败走明确的未持久化失败语义，重启读取已提交事实。**保留局部事务。** 注入重复、乱序和终态写失败，检查不会覆盖已提交终态或报告虚假持久成功；断开观察/调用方后，用 Durable audit 核对已提交终态；正常消费成功回执无需重复查询。 [Completed 与生产者权威](../current/protocol/SDK_CONTRACT.md#completed-and-producer-authority)

### TX-14 多目标投递

**入口与事实**　Router 去重目标并保留顺序，Ledger/Nucleus 在一个会话分配中给出逻辑 ID 与子 ID；然后逐目标校验及独立分发，各自持有消息 gate、回执与可能的 Durable admission。[`src/router.rs:1044–1070`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/router.rs#L1044-L1070) [`src/router.rs:1099–1268`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/router.rs#L1099-L1268) [`src/services/ledger.rs:462–497`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/services/ledger.rs#L462-L497) [`src/core/nucleus.rs:285–346`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/core/nucleus.rs#L285-L346)

**边界、失败与判据**　接收代际和终态按目标。一个目标的失败并不撤销其他已接收目标；同序重投以原消息身份处理，Ephemeral 按原语义。**不纳入。** 同一提交含有效、重复及不存在目标，断言一组逻辑 ID、去重后有序子 ID、各自独立终态且有效目标只执行一次；跨提交点的两个子投递可各自合法选代。

### TX-15 数据插入

**入口与事实**　`StorageInsert → handle_insert` 查重/幂等，按 insert 或 upsert 调用关联同步、写源行、记录索引发现与关联初始化，同一个 SQLite Immediate 事务提交，SQLite 自身维护已建索引。[`src/services/storage.rs:268–299`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/services/storage.rs#L268-L299) [`src/services/storage.rs:310–422`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/services/storage.rs#L310-L422) [`src/services/storage/indexes.rs:98–110`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/services/storage/indexes.rs#L98-L110)

**边界、失败与判据**　Storage 持写连接，记录、索引发现和派生写均由 SQLite 发布。事务内报错回滚；同 ID 与同消息 ID 重放按既有规则。**保留局部事务。** 给索引发现或关联写注错，独立读连接在回滚后不见新行或索引事实；再验证正常 insert、重复拒绝和 upsert。

### TX-16 数据更新

**入口与事实**　`StorageUpdate → handle_update` 在 Immediate 事务读旧数据，做 replace/patch、关联检查/同步，写数据及索引发现，再提交。条件版本冲突或不存在时沿已有结果。[`src/services/storage.rs:678–745`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/services/storage.rs#L678-L745) [`src/services/storage/indexes.rs:98–110`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/services/storage/indexes.rs#L98-L110) [`src/services/storage/associations.rs:983–1155`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/services/storage/associations.rs#L983-L1155)

**边界、失败与判据**　并发写在 SQLite 串行，派生行和索引不会各自提交。**保留局部事务。** 两个条件更新竞争，断言仅符合版本者成功；任何派生写失败后主行、关联值和索引可查事实保持旧值。

### TX-17 数据删除

**入口与事实**　`StorageDelete → handle_delete` 在 SQLite Immediate 内检查关联保护，然后按记录或类别删除并提交。已有行索引随删除更新；索引发现目录记录已见字段，不要求随最后一行消失。[`src/services/storage.rs:748–775`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/services/storage.rs#L748-L775) [`src/services/storage/associations.rs:916–978`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/services/storage/associations.rs#L916-L978) [`src/services/storage/indexes.rs:84–110`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/services/storage/indexes.rs#L84-L110)

**边界、失败与判据**　选择范围内受保护记录会拒绝该操作，未提交事务回滚。**保留局部事务。** 混合类别里任一行受保护，删除应整体拒绝；解除保护后的删除检查普通/索引查询均无行，重复删除结果符合既有计数。

### TX-18 跨域数据关联

**入口与事实**　#25 最终版从 Ready 收取完整声明。Router 存候选声明、在接任时交接声明句柄并保留前序协调；Storage 持权威的声明、保护、关联版本和数据。接任以后才确认，`apply_difference` 一笔事务处理声明差异、初始化/释放保护、对齐数据与索引；写流程在本次 Storage 事务内更新获授权的派生位置与版本。[`src/supervisor/mod.rs:748–801`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/supervisor/mod.rs#L748-L801) [`src/supervisor/mod.rs:1557–1613`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/supervisor/mod.rs#L1557-L1613) [`src/router.rs:625–685`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/router.rs#L625-L685) [`src/services/storage/associations.rs:390–437`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/services/storage/associations.rs#L390-L437) [`src/services/storage/associations.rs:492–622`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/services/storage/associations.rs#L492-L622) [`src/services/storage/associations.rs:864–915`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/services/storage/associations.rs#L864-L915) [`src/services/storage/associations.rs:983–1155`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/services/storage/associations.rs#L983-L1155)

**边界、失败与判据**　[已确认契约](../current/capabilities/atomic-data-associations.md) 规定运行接任至 SQLite 确认前以旧绑定为权威，待确认字段按现有规则保护；失败保留旧持久绑定并告警，重启由已提交行与正常声明恢复。声明提交与接任分别有意为不同边界。**保留 #25。** 候选失败不改绑定；暂停确认时新运行代与旧 SQLite 权威可共存；注入确认失败仍保留旧保护并返回现有告警，成功时授权与派生行同事务可见。按 #51，Storage 的成功回执确认它承诺的写入，可直接消费。

### TX-19 文件对象提交

**入口与事实**　C4 staging 由域先准备字节。`ObjectHub::put` 在 Hub 锁内为新建先登记内存和 SQLite 索引，再建目录/rename，最后刷新元数据；覆盖复用同一 object ID/物理路径。Router 成功回执返回公开对象视图。[`src/router.rs:1432–1474`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/router.rs#L1432-L1474) [`src/services/objects.rs:274–415`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/services/objects.rs#L274-L415) [`src/services/objects.rs:173–242`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/services/objects.rs#L173-L242)

**边界、失败与判据**　Hub 锁串行普通 get/list/put；已解析的原生打开句柄由 OS 管。新建 persist 或建目录失败后内存可能已出现条目，rename 失败尝试删行，索引成功与 rename 之间崩溃可留下指向缺失文件的行；重启按行载入，get 报缺失、list 不逐文件 stat。元数据写为尽力，get 可刷新。**另立 C4 恢复审计。** 用隔离临时根分别在 INSERT、建目录、rename 和刷新处注错/终止，重启后核对虚拟列表、get、staging 与字节版本。该判据验证失败路径和现有索引先行契约，未声称普遍损坏或已实测。

### TX-20 文件对象删除

**入口与事实**　`ObjectHub::delete` 在 Hub 锁内先 unlink（缺失文件视为可继续），然后移除内存索引和 DB 行；其他 unlink 错误保留登记并返回失败。行删除的 DB 结果当前丢弃。[`src/router.rs:1517–1551`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/router.rs#L1517-L1551) [`src/services/objects.rs:307–313`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/services/objects.rs#L307-L313) [`src/services/objects.rs:386–448`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/services/objects.rs#L386-L448)

**边界、失败与判据**　同进程目录读串行；unlink 与行删除之间退出或行删除失败，重启可重见缺文件的旧行。原生已打开句柄依平台语义，无法随索引变化回收所有句柄。**另立 C4 恢复审计。** 隔离夹具在 unlink 后注错/退出，核对重启的 get/list 与第二次 delete，分别验各平台占用句柄的 unlink 语义。共享内存提交无法恢复已删除字节或保证 SQLite 行更新。

### TX-21 TCP 转发恢复

**入口与事实**　monitor 取得同域操作锁后逐个 `ensure_alive`；relay 已退出时重启并重新 bind，在新控制通道设置父进程所记后端，再替换子进程句柄和控制通道。新 listener bind 到装后端前可接受后关闭连接；退出的 relay 不能保留原连接。[`src/supervisor/mod.rs:1000–1021`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/supervisor/mod.rs#L1000-L1021) [`src/services/ports.rs:51–123`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/services/ports.rs#L51-L123) [`src/services/ports.rs:154–211`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/services/ports.rs#L154-L211)

**边界、失败与判据**　恢复到当前后端且允许短暂不可用，失败记录并等待下一轮。**不另设统一提交。** 作为 TX-06 参与者替换，恢复只能接入当前已发布代际，不能用独立后端缓存覆盖选择。首次接入沿用 relay 的 SocketAddr 原计数表，原线程继续按地址递减。接替时经已有进程退出确认，旧计数方可视为归零，替代者使用当前生效代。分别在准备中、发布刚完成和稳定态退出一个 relay，核对未退出 relay 的代际、替代者首次可转发的目标及旧连接断开。见 TX-06 的 T04a/T06，当前接替结论仍待真实链路验证。

### TX-22 订阅与注销

**入口与事实**　Router 的日志、遥测、通知、观察订阅表以域+代际标识，分别用自身锁更新。worker 拷贝成员后以相同代际找 pipe。Observer 初始镜像先入队，再回订阅确认；撤销/退出清表，已经截获的成员或已入队事件可能走完。[`src/router.rs:140–165`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/router.rs#L140-L165) [`src/router.rs:236–366`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/router.rs#L236-L366) [`src/router.rs:1629–1664`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/router.rs#L1629-L1664) [`src/router.rs:1734–1811`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/router.rs#L1734-L1811) [`src/router.rs:1828–1915`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/router.rs#L1828-L1915) [`src/router.rs:2047–2100`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/router.rs#L2047-L2100) [`src/router.rs:2962–2993`](https://github.com/CurioForges/Kernel/blob/ea5e9b34344f89426702ae88d29c31930da76730/src/router.rs#L2962-L2993)

**边界、失败与判据**　当前契约允许有界、可丢的观察，镜像采用最新状态收敛，注销不定义全流屏障。**保留局部锁与代际隔离。** 接订阅前先设回调，检查初始镜像、饱和后最新状态及注销后新一轮分发；释放已截获分发时它不能送到同名的新代。无需把诊断推送作为业务接任条件。
