# #48 和 #56：本域字段关联及定向事件

本施工使用 [#48 的权威值规则](https://github.com/CurioForges/Kernel/issues/48#issuecomment-7899076866)、[五个空运行周期算法](https://github.com/CurioForges/Kernel/issues/48#issuecomment-7899143361)及 [#56 的统一域事件契约](https://github.com/CurioForges/Kernel/issues/56)。

- Ready 只声明认证域自己的 `group_id/record_id/path`，相同组自动聚合。本域字段必须已存在。绑定失败整体回滚，声明代通过原管道取得结构化 Ready 结果，域接任照常。 [D02](https://github.com/CurioForges/Kernel/pull/49#issuecomment-8116328332)
- Storage 的同一 SQLite 事务提交权威值、已绑定副本、索引和保护。绑定字段离线时继续同步，最后退出后保留权威值。持久宿主每次启动原子结算已结束周期，达到五个连续空周期删除组元数据。 [D01](https://github.com/CurioForges/Kernel/pull/49#issuecomment-8116262844)
- 六种关联事实经现有 `kernel.events` 交接。关联事务只在 COMMIT 到内存交接之间取 Storage 发布锁。订阅和候选激活在 Registry/Sessions/Supervisor 锁之前读已提交快照。候选首快照失败用原订阅的 `snapshot_failed` 结束。 [D03](https://github.com/CurioForges/Kernel/pull/49#issuecomment-8116396889) · [Dot 锁序复审](https://github.com/CurioForges/Kernel/pull/49#issuecomment-8116622647)
- 已获取数据库独占权后，复用结构检查，在 Ledger 建表和恢复前拒绝既有结构不符的库。空新库照常初始化，不迁移。去除各项关联固定数量边界，保留现有字节、路径和资源约束。 [最终 D04](https://github.com/CurioForges/Kernel/pull/49#issuecomment-8116442334) · [D05](https://github.com/CurioForges/Kernel/pull/49#issuecomment-8116428262)

验收范围为 Windows 和原生 Debian、三套 SDK、六种关联事实与四种既有事实、故障和快照竞态。当前契约见[原子数据关联](../current/capabilities/atomic-data-associations.md)与[域事件](../current/capabilities/domain-events.md)。

## 实施与验收记录

实现提交为 `8a52e018cbdbb78d895fb16847bba9e6862a2731`，基线为 `d2004839b41d4f4398a5b9643fc9b44ccbfc2d03`。补充的 `898bb0f985830f1308cf62729e9bb7e7c3a0a7fe` 只调整测试，生产源码与实现提交完全相同。Debian 从 GitHub 原草稿分支检出并校验这两份提交。

### 运行环境与结果

| 环境 | 系统 | 工具链 |
| --- | --- | --- |
| HUR 原生 Windows x64 | Windows NT 10.0.26300 | Rust 1.97.1、Python 3.11.15、Node.js 24.13.0、TypeScript 5.9.3 |
| 原生 Debian x64 | Debian 12.8、Linux 6.1.0-28-amd64 | Rust 1.97.1、Python 3.11.2、Node.js 22.22.1 |

| 实跑命令 | Windows | Debian |
| --- | --- | --- |
| `cargo test --offline --locked --no-fail-fast` | 291 通过、0 失败、20 默认忽略 | 308 通过、0 失败、20 默认忽略 |
| `cargo test --offline --locked --lib ready_result_stays_on_the_original_pipe` | 补充用例 1 通过 | 补充用例 1 通过 |
| `cargo build --offline --manifest-path sdk/rust/Cargo.toml --example domain` | 通过 | 通过 |
| `cargo test --offline --locked --test rust_sdk_e2e -- --ignored --test-threads=1` | 10 组通过，含三套真实 SDK 子进程 | 10 组通过，含三套真实 SDK 子进程 |
| `cargo test --offline --manifest-path sdk/rust/Cargo.toml --all-targets` | 13 通过 | 13 通过 |
| `PYTHONPATH=sdk/python python -m unittest discover -s sdk/python/tests` | 32 通过 | 32 通过 |
| `node --test sdk/nodejs/tests/domain.test.mjs` | 35 通过 | 35 通过 |
| `npm exec --yes --package typescript@5.9.3 -- tsc --noEmit --strict --target es2022 --module node16 sdk/nodejs/tests/types.consumer.ts` | 通过 | 未重复运行类型编译 |
| `cargo build --offline --locked --release` | 通过 | 通过 |
| `python scripts/check_docs.py` | 通过 | 通过 |
| `cargo fmt --check` | 返回 1，审计基线也返回 1 | 返回 1 |

Debian Cargo 使用 `+1.97.1`，格式检查使用 `+stable` 的 rustfmt，Python 入口使用 `python3`。测试数据库、管道和域进程均是隔离夹具。默认测试总数按套件统计，未将内部启动的子套件重复计数。Windows 发布配置二进制的 `handlers --builtin --target kernel.storage --json` 和 `--target kernel.events --json` 已核对，三语言 Ready 结果和现有 Storage 帮助通过 `association_help_exposes_ready_results_and_the_unbounded_member_schema` 验证。两端格式检查保留原输出，未作仓库级重排。提交差异检查通过。

### 关键证据

- `rust_python_node_roundtrip` 覆盖三种 Ready 声明和原代回送，三种 SDK 的缺字段错误均保留先前绑定并允许业务路由继续执行。不同域不同路径同步，已停止成员的持久副本继续同步，条件版本不符和副本触发器失败保留权威值、版本及源数据。达到一个 Ready 内 1,025 组、单组 9 个成员、单记录超过 32 路径和 33 项条件写，校验成员索引查询计划，并验证实际 32 MiB 展开预算明确失败。
- `association_snapshot_and_commit_take_both_orders_without_global_locks` 使用门闩分别让 SQLite COMMIT 和订阅快照先赢。读取的初始版本与提交次序一致，结束标记和增量相接，Registry 和会话锁在竞争期间可取得，退役代受保护写被拒绝。SDK 回归实际让候选快照读取失败，收到原订阅的 `snapshot_failed`，并证明普通首订阅失败回执和修复后重订阅。
- `ready_result_stays_on_the_original_pipe_after_a_committed_handoff_race` 在关联提交成功、回送尚未交接时更换代际，验证结果恰由旧代管道接收，新代收不到旧声明结果。 `concurrent_valid_declarations_choose_the_first_committed_value` 让不同初值并发入组，收到唯一 Created 的域决定最终权威。
- `incompatible_association_schema_rejects_before_recovery_or_ddl` 对隔离数据库预置在途消息、Outbox 和审计记录，破坏表结构并移除一个启动会创建的索引，验证失败启动前后的 SQLite 可见表结构和对应行一致。恢复当前结构后，同一数据按原 Ledger 路径收敛。 `boot_associations_recover_across_native_process_exit` 使用真实宿主强制退出，验证事务前后的恢复和单成员有效写入。
- `five_completed_empty_host_cycles_destroy_only_association_metadata` 使用真实的短寿命宿主验证第五个已结束空周期及清理中途失败的完整回滚。补充测试验证成功加入后立即退出仍会重置连续空周期。生产启动时没有订阅者，`deferred_commit_failure_has_no_fact_and_expiry_hands_off_a_real_destruction` 对同一销毁生产者另外验证事实、旧参与者与定向交接，并以延迟外键约束证明实际 SQLite COMMIT 失败不发 `AssociatedDataChanged`。

### 十种定向事实

| 事实 | 本轮证据 |
| --- | --- |
| `AssociationCreated` | 真实 SDK 建组和不同初值并发提交用例 |
| `AssociationChanged`、`AssociationSuspended`、`AssociationRestored` | 三端夹具检验原参与域收件、滚动退出、恢复原权威值与版本 |
| `AssociationDestroyed` | 原生五周期销毁及生产者定向夹具，重启后无历史投递 |
| `AssociatedDataChanged` | 三端同一 event_id、匹配 revision、失败 COMMIT 无事实与两种快照竞态 |
| `PortBindingChanged` | `domain_events_reach_the_owning_generation_in_all_sdks`，三种 SDK 和实际 relay |
| `SessionCreated`、`SessionDestroyed`、`MessageCancelled` | `native_sessions_require_both_subscriptions_and_cancel_only_the_closed_session`、换代/进程退出及真实 SDK 会话测试 |

Windows 原始日志在 `target/issue48-evidence/windows/`，Debian 原始日志已复制到 `target/issue48-evidence/debian/`。首次 Windows 端到端试跑因夹具在 Python 路由发布前调用而失败。夹具改为等待活动路由后，专项和最终三 SDK 扩展套件均通过。定向本地测试与 Debian 原生回归不替代 PR 转 Ready 后的线上 Linux 快检。六平台发布矩阵、发布和部署不在本轮验收范围内。
