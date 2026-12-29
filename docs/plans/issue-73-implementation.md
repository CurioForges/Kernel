# Issue #73 · 三处私有模块拆分与双原生验收

[业主授权](https://github.com/CurioForges/Kernel/issues/73#issuecomment-8170903961)限定三处源码组织变更。本报告对应 [PR #80](https://github.com/CurioForges/Kernel/pull/80)，供 Dot 独立复核。

- GitHub、Gitea master 均实查为 `2d94c9007a58795d39d2c6f70621dcee15b08676`，也是 PR 分支的 merge-base。
- 原审计头 `82af4cbdeffbf1838e5e8c53011b38ab8af0d3cc`，tree `7864b5cb488797ac262701e6434b5886fe08cc54`，保留为此次代码提交的直接父提交。[基线审计](https://github.com/CurioForges/Kernel/blob/82af4cbdeffbf1838e5e8c53011b38ab8af0d3cc/docs/plans/issue-73-construction.md) · [基线索引](https://github.com/CurioForges/Kernel/blob/82af4cbdeffbf1838e5e8c53011b38ab8af0d3cc/docs/plans/issue-73-source-index.md)
- 受测代码提交 `3a58a3a4a534f9d433c43d8b18acdba4dad49a43`，tree `121d6f232216fb025b5ad1cbe0e2d1c8150ca4c8`。Windows 使用该提交的隔离检出，Debian 使用同一提交的 Git 归档。SHA-256 `b355b90070188406c9231bcb55ce502df0fbd2ea6e6305ffab5ebe7aa3fa28e5` 在两端核对一致。
- 73-A 已由 Dot 在独立 Windows 夹具上证实，修复进入 [#94](https://github.com/CurioForges/Kernel/issues/94)。本分支保留原回执路径，产物和代码均不含独立夹具。[#75](https://github.com/CurioForges/Kernel/issues/75) 的行为项沿原排期。

## 文件规模与实际职责

| 职责 | 之前 | 本次提交 | 权威与依赖 |
| --- | --- | --- | --- |
| Router 系统流 | `src/router.rs` 同时实现代际选择、订阅、日志过滤、扇出 | [subscriptions.rs](../../src/router/subscriptions.rs) 负责日志过滤方法、四类流订阅及日志/观察扇出。公开过滤器类型定义、四张订阅表、已有系统通道和后台句柄留在 Router | 子模块直接使用 Router 的代际表和原 Outbox；系统流关停仍由 Router Drop 执行。定向 `DomainEvents` 订阅和快照仍由原协调者处理 |
| Supervisor 进程 | `src/supervisor/mod.rs` 同时协调启停、持有和回收子进程 | [process.rs](../../src/supervisor/process.rs) 定义原 `ManagedProcess`、退出观察、Windows worker 取消、终止等待和 join；原 Supervisor 决定安装、移交和回收 | 每代只有一个 `ManagedProcess` 持有 Child、DomainTree、工作线程句柄。现有 `job` 与 Linux 子模块继续管理 OS 资源 |
| Supervisor 传输 | `launch_process` 定义 TX、RX、stdout/stderr worker 并启动 | [transport.rs](../../src/supervisor/transport.rs) 实现现有端点 accept、帧读写、排空及四个工作线程角色。Supervisor 为 RX 提供原读取后的帧处理入口 | worker 持原 stop、drain、诊断等引用，Router 仍为弱引用。沿共享 wire/Packet 及已有 Outbox 工作；本机 CLI 的 `supervisor::pump_frames` 路径仍可调用同一函数 |
| Ledger | `src/services/ledger.rs` 及 `causal.rs` | 保持原源码和连接/事务边界 | Nucleus 管活状态，SQLite 管 Durable 和代际历史，Ledger 管身份及回执推进。生产者的成功结果继续由原回执承载 |

| 文件 | 基线行数 | 实际行数 |
| --- | ---: | ---: |
| `src/router.rs` | 2984 | 2691 |
| `src/router/subscriptions.rs` | 0 | 353 |
| `src/supervisor/mod.rs` | 2831 | 2184 |
| `src/supervisor/process.rs` | 0 | 303 |
| `src/supervisor/transport.rs` | 0 | 480 |
| `src/services/ledger.rs` | 2208 | 2208 |

两份主文件合计少 940 行。三个私有文件共 1136 行，五个文件净增 196 行，来自导入、显式参数与工作线程入口、以及对搬移代码的格式化。变更按处理边界分组。已有测试只有 `exit_drain_regression` 的夹具构造改用同一 `ManagedProcess::new`，保留原 stop 标志、脱离的进程树、两条线程、同步点和断言。

## 前后结构

```text
原生 SDK / CLI → 命名端点 → Supervisor 内的传输及子进程实现 → Router
Supervisor → Ready / 注册调度 / 装配与代际切换 → Router 代际目录
Router → 原 Outbox 及 Ledger → Nucleus / SQLite
Router ├─ 日志、遥测、通知、观察订阅与扇出
       └─ DomainEvents 定向快照和增量
```

```text
原生 SDK / CLI → 命名端点 → Supervisor::transport → Router
Supervisor ├─ process（同一代际唯一的 Child、进程树与线程句柄）
           └─ Ready / 注册调度 / 装配与代际切换 → Router 代际目录
Router ├─ subscriptions（借用现有代际表、订阅表、观察和日志）
       ├─ DomainEvents 定向快照和增量
       └─ 原 Outbox 及 Ledger → Nucleus / SQLite
```

新增的依赖是私有子模块对原类型的引用。Supervisor 调用 `ManagedProcess` 上的三个工作线程入口；传输只消费该对象已持有的信号、诊断和出口引用，并把线程句柄放回原有的两个容器。`process.rs` 自行处理 Windows 取消和退出回收。原有 Router ↔ Supervisor 的强弱依赖及 Storage 的代际发布回调均沿现有接口。无新增服务、持久化、队列或重复状态。

## 行为边界与风险

| 核对点 | 实际变化与证据 |
| --- | --- |
| 注册、Ready 与 cutover | `launch_process` 按原顺序启动 TX、设置注册回调、启动 RX、启动 stdout/stderr。原 Ready 分流、声明阶段、原子调度标志和认证转交在同一 RX 线程同步执行。退出时机及故障通知留在 RX 实现。原 `stop_owned` 至 cutover/Drop 的区段逐字节相同，包含原装配决策、关联代际闸、注册闸、端口 Publisher 与路由安装顺序 |
| 端点读写与进程回收 | 保留 Windows 同步 I/O 取消、Unix poll、原 stop/drain 标志、诊断日志的独立 stop、出队写完后的确认。终止仍按观察退出 → stop 和关闭出口 → 取消阻塞 → 回收进程树和 Child → join 传输，再 join 诊断线程。保留原有故障排空限制及结束条件 |
| 订阅、定向事件与账本 | 订阅仍在原代际检查和原锁内更新；定向退订后仍按原顺序删四类系统订阅。日志过滤、事件 ID、观察计数、系统流退出与队列调用保持原实现。Router 从定向退订入口到故障处理、以及后续的管道选择和终态发布段逐字节相同 |
| 对外入口 | Rust 仍从 `router::LogSubscriptionFilter` 取得同一个公开类型定义，CLI 仍经原 `pump_frames` 入口。代码差异限于上表五个 Router/Supervisor 文件。SDK、协议、契约、CLI、Ledger、Outbox、Storage、Ports、端口适配及事务模块在同一 Git 树中无源码差异 |

原始的行为证据分为两类。静态对照逐字节检查了协调区段，对搬移的 worker、IO、终止路径和系统流检查了 Rust 文本标记，忽略格式、私有可见性声明和无意义的尾逗号，对 callback 所需的借用签名变化逐项列明。运行证据见下节。

## 实际验证

Windows x64 为 10.0.26300，MSVC linker 14.40.33821，Python 3.13.14，Node.js 24.13.0。Debian x64 为 12.8，内核 6.1.0-28-amd64，Python 3.11.2，Node.js 22.22.1。两端均使用 Rust/Cargo 1.97.1。Debian 通过原生主机验证，使用原生 GNU 工具链；复用已缓存的 Cargo 依赖和任务自己的构建目录。测试为临时数据库和本机命名端点，无发布或部署。

编译预检先后发现了诊断线程的域名从借用转为拥有值时需要显式转换，以及原退出排空夹具不能直接构造已移入私有模块的字段。两端都重跑了修正后的生产源码提交。夹具复用原构造值，原断言保留。早期编译错误日志与最终运行日志均留在隔离环境。

全量命令为 `cargo test --locked --offline --no-fail-fast -- --test-threads=1`。Debian 使用 `cargo +1.97.1`。采用两端的顶层测试结果汇总，子进程夹具结果不重复计数。

| 套件 | Windows 通过 / 忽略 | Debian 通过 / 忽略 |
| --- | ---: | ---: |
| 库内单元及白盒夹具 | 112 / 1 | 117 / 1 |
| C4、lifecycle、logging、reliability | 139 / 8 | 149 / 8 |
| runtime_trust_help、rust_discipline | 8 / 0 | 8 / 0 |
| rust_sdk_e2e 缺省、sdk_e2e | 20 / 12 | 20 / 12 |
| transport、unit | 36 / 2 | 38 / 2 |
| **合计** | **315 / 23** | **332 / 23** |

两端全量命令退出码均为 0、失败均为 0。`main.rs` 与文档测试无测试用例。额外的跨三 SDK 测试用专用命令运行，余下忽略项由父测试启动或属于手动压测，保留现有运行条件。

| 受影响行为 | 实际覆盖的既有用例 |
| --- | --- |
| 公开消息与 CLI | `test_four_stage_receipts_and_kernel_idempotency`、`cli_and_domain_ipc_return_the_same_kernel_receipt_fields`、`native_cli_flushes_stream_results_and_cancels_disconnected_calls`。核对身份、回执及同一 CLI/IPC 路径 |
| 并发、Ready、代际 | `fast_concurrent_replies_preserve_caller_and_observer_order`、`ready_declarations_stage_while_the_frame_gate_is_held`、`runtime_queries_finish_while_handler_registration_writes_the_domain_table`。核对回执发布顺序、注册与 Ready 分闸、无关查询进度 |
| 滚动更新、端口和事务 | `test_kernel_runtime_observer_supervisor_smooth_update_and_rollback`、`tx06_fault_matrix_restores_only_the_published_generation`、`issue72_crash_restores_only_the_durable_decision`、`tx06_final_publish_does_not_wait_for_sqlite_or_observer_history`。核对成功切换、坏候选、回滚、SQLite 决策与慢观察 |
| 异常终止和排空 | `exited_child_must_not_cancel_its_buffered_receipts`、`automatic_restart_waits_for_cleanup`、`business_read_fault_ends_only_the_affected_real_transport`、`session_cutover_seals_old_work_and_preserves_ordinary_drain`。核对已写回执、回收后重启、实际传输故障隔离及普通旧代排空 |
| 订阅及事件配送 | `test_kernel_processor_event_subscriptions_and_auto_cleanup`、`association_snapshot_and_commit_take_both_orders_without_global_locks`，附跨三 SDK 的定向事件快照与系统事件命名用例。核对同一代际的订阅、清理及已提交事实次序 |

两端日志均定位到表中 16 个既有用例，核对到 13 个顶层测试结果全部成功。未为相同断言重复执行有关的全量子套件。

全仓 `cargo fmt --check` 在原审计头即返回 1。Windows 同一工具链对照的格式差异从 1003 段变为 991 段。`rustfmt --edition 2024 --check src/router/subscriptions.rs src/supervisor/process.rs src/supervisor/transport.rs` 退出码为 0，未改动无关文件格式。静态对照、`git diff --check` 及 `python -X utf8 scripts/check_docs.py` 通过。

- 两端均运行 `cargo build --offline --manifest-path sdk/rust/Cargo.toml --example domain`，将生成示例放到现有端到端夹具查找的隔离路径。两端 `cargo test --locked --offline --test rust_sdk_e2e -- --ignored --test-threads=1` 各通过 12 项、失败 0 项，命令退出码均为 0。用例通过真实内核和 Python、Node.js、Rust 子进程覆盖定向事件及普通系统流、注册与 Ready、流式取消、断连重启、普通及大帧回执。
- Windows 首次 SDK 补充套件已打印 12 项通过，PowerShell 外层未自行退出。结束该外层后，以独立进程和文件重定向单跑定向事件用例（1 项通过，退出码 0），再运行同一 SDK 套件，取得上述完整退出码。已确认第一次命令停在外层，等待原因未定。独立重跑通过，当前没有将此归为内核缺陷的证据。

- 两端 `cargo build --locked --offline --release` 退出码均为 0，直接启动生成的 CLI 运行 `--version`，两端均返回 `atelier-kernel 0.0.10`。Windows 优化构建用时 1 分 33 秒，Debian 为 4 分 17 秒。测试和构建共用任务内的独立输出目录；常规测试关闭增量和调试符号，以减少 Debian 磁盘占用。
- 本轮覆盖 Windows x64 和原生 Debian x64。其他目标平台、手动压力基准、生产服务和 #94 的并发复现不在本轮验收内。PR 保持草稿，进入 Dot 独立复核。

保留的日志指纹以 SHA-256 记录，原始文件留在隔离验收环境。

| 日志 | Windows | Debian |
| --- | --- | --- |
| 全量测试 | `775bec977052185d52873d94ee20d5bcee8bcf24fcd7883d1df967383dd6b7ec` | `3d4cc804b2f5bce1d65ac1087d7b009f67dfa995f5cfe4e46e50567699b2f345` |
| SDK 补充测试 | `bde04f656749ef7cbd254aa4bb5a21426b3d0fe2d5d462060c7cb393bc2cd6f7`（stdout） | `6e72ac5a4eda426b840b5e905a78e2fd7d988556bee5745261601950615188f4` |
| 优化构建 | `9cd19a781ad2d2ab49b63372c2c79f411476611a38091fecc50fbb255d979fd9` | `66998ae4db09b0c136cbf6cfd4177a8995abc701726b23563069d96a773cb11c` |
