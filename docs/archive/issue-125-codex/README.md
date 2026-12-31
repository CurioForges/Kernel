# 工单 #125 独立实现与本地验收

[工单正式契约](https://github.com/CurioForges/Kernel/issues/125) · [草稿 PR #127](https://github.com/CurioForges/Kernel/pull/127)

- 主干基线 `c166b5e6dc2cc4c881fdd085ec47f4684ce40e72`，草稿起点 `0bda183c546104ea1c84b240f2b8704b798dabce`。
- 实现提交 `f35eb2842e92802ebdf55542105fc3449f24ae0b`。`9700e2c42e551883759a5c7dac224c74992b9be6` 将既有夹具迁到显式投递契约。`7b67a6607f768d83e1ef63ae1d967ad71d82514a` 修正 WAL 夹具的探针域释放时机，只修改一行测试。Debian 校验并解包 `9700e2c` 归档（SHA-256 `da7530eb9405fb247f2f72525529f96b1bf17ce71aaa04506ba7fbbd7fcdb9af`），再用只含该文件的 `7b67a66` 归档（SHA-256 `3797f0df71617e1417b81b38c222e84bbaff1a32897cfd87ccfe573d4a521f52`）复验 reliability。

## 实现与架构检查

- 域发信和统一 ABI 的 JSON 请求体接受 `delivery`，默认 `durable`，可选 `volatile`。两者继续使用来源代际和提交序号去重。处理器的 `message_type` 与投递策略独立。内置设施保留自己的三种内部策略。C 头文件、静态 ABI 元数据与运行时 `atelier_describe` 共用业务枚举。Python、Node.js、Go、Rust 生成绑定使用现有 JSON 参数。
- [Router](../../../src/router.rs) 在常规路由判定中仅为已装配、尚未发布就绪路由的目标暂存 Durable。装配事实继续来自既有装配提交和恢复，运行态标志置于同一域条目。目标在线时缺少处理器会立即失败。处理器的消息类型、输入和交互契约在正常投递路径上检查。
- [等待容器](../../../src/router/waiting.rs) 由来源当前代际或候选代际拥有，按目标逻辑域索引，保存信封、交互元数据与共享载荷。来源进入排空或退出时取走该代际整个容器。候选发布时继续使用候选自己拥有的容器。目标解除装配只取各容器内对应目标的数据。就绪发布后在既有来源入口锁下取出对应条目，并交给原投递入口。目录锁在账本写入前释放。
- [Ledger](../../../src/services/ledger.rs) 记录待投递状态，暂存阶段无 `Sent`。目标现有入口在一次 Ledger 接纳事务内把该记录推进到 `Sent` 并写入目标 Outbox，沿用原 ID、发送时间和因果边。终结、去重、审计和启动恢复走既有路径。按消息的发布锁排序接纳、投递和终结。容器自身没有独立状态、工作线程或调度逻辑。

## 验收场景

[专项用例](../../../tests/cases/lifecycle/message_waiting.rs)使用真实托管 Python 域和同一内核的进程内探针。

| 用例 | 实际断言 |
| --- | --- |
| 两种意图 × 三种目标状态 | 在线两种均产生四阶段回执，只有 Durable 写持久投递账本。已装配离线只暂存 Durable。未装配两种均立即失败。 |
| 真实上线、身份、因果和契约 | 已注册但未发 Ready 时待投递记录保持、无 `Sent`。Ready 后实际执行。检查同一 `message_id`、`logical_id`、创建时间、完整回执及实际落库日志中的父消息。复投相同序号复用 ID。延迟校验能拒绝无效数据和不存在的处理器。 |
| 来源隔离、滚动、异常退出 | 两来源等待同一目标。旧代际在切换时终结，新代际独立入池。已送达另一目标的旧代际消息可以完成。新代际通过真实进程退出被清理，另一个来源仍能正常送达。 |
| 目标解除装配 | 对停止的已装配目标暂存后执行卸载，等待消息终结，后续请求立即失败。 |
| 强制结束内核并重开同库 | 子进程提交待投递 Durable 记录后由父进程强制结束。重开后该消息以原 ID 写入失败审计，恢复域完成新请求，旧负载未执行。 |
| 对外 ABI 和原生绑定 | 两值和默认一致，业务端显式 Volatile 实际不写持久账本。已有协议及会话、流式、生命周期回归一并运行。 |

## 环境与命令

Windows 使用 x64 Windows NT 10.0.26300、MSVC Rust 1.97.1、WinFsp、Python 3.11.15、Node 24.13.0、Koffi 2.16.4。完整原生构建使用工作区内的 libclang 18.1.1，Go 1.27.5、MinGW GCC 16.2.0 和本机已有的 libffi。内核专项与全量测试在可访问 WinFsp 的 Windows 进程中执行。

Debian 使用独立原生 x86_64 Debian 12.8，Linux 6.1.0-28-amd64、GNU Rust 1.97.1、Python 3.11.2、Node 22.22.1、Koffi 2.16.4、Go 1.19.8、GCC 12.2.0。C4 使用 `ATELIER_C4_MODE=ordinary`。运行目录只含本次提交的源码归档和验收产物。两端均使用匹配的 `target/debug` 动态库运行调试版域，包验收改用实际解包的库。

```sh
python scripts/check_docs.py
python tests/bindings/generation.py
cargo fmt --check
cargo build --locked --offline -p atelier-client
cargo build --locked --offline -p atelier-client --example domain
cargo test --locked --offline -p atelier-client
cargo test --locked --offline --test lifecycle issue125_ -- --nocapture --test-threads=1
cargo test --locked --offline --no-fail-fast -- --test-threads=4
cargo test --locked --offline --test reliability -- --test-threads=4
cargo build --locked --offline --release --workspace
python ci/github_distribution.py bundle <windows-x86_64|linux-x86_64>
python tests/ffi/distribution.py <windows-x86_64|linux-x86_64>
git diff --check
```

Debian 用 `python3`、`RUSTUP_TOOLCHAIN=1.97.1` 和四个 Cargo 构建任务。Windows release 构建也使用 `-j4`。包验收脚本核对发行档案、头文件与生成元数据、启动探针、ABI 所有权和五语言域进程，并分别执行 `sdk_e2e --include-ignored` 与 `rust_sdk_e2e --ignored`。

## 实测耗时

| 专项 | Windows x64 | 原生 Debian x64 |
| --- | ---: | ---: |
| 两策略 × 三状态、Ready、身份与因果 | 0.89 秒 | 2.23 秒 |
| Ready 放行至等待组的终态被观察 | 168 毫秒 | 860 毫秒 |
| 滚动切换、来源进程退出与目标卸载 | 1.76 秒 | 3.92 秒 |
| 强制结束内核后的审计与不重放 | 2.23 秒 | 8.03 秒 |

以上是单次实测，全部按业务结果判定，表中的耗时仅作记录。专项以初次通过的实现提交执行，两次夹具补丁均不改变这三个用例或内核运行语义。

## 交付接手与回归复验（2026-12-31）

Codex 的周用量到达上限时，产品实现和迁移夹具已经本地提交。Dot 接手仅收尾验收、修正真实失败的测试及补齐报告，不改动 Codex 的产品源码。自 `7b67a66` 起新增两项独立测试提交：

- `97415db10e071927e1288be49b67820f594248a3`：原生 Debian 最后一轮完整回归中，`dropped_host_cancels_long_update_and_closes_retained_supervisor` 的两段 Python 夹具均出现 `NameError: name 'time' is not defined`，真实域提前退出，随后旧的固定 3 秒断言触发。补齐导入，候选正常退出标记不得出现，继续保留进程释放、关闭后禁止新启动、Router 弱引用释放断言；实际关闭耗时仅展示。Windows 专项 1/1（28.5039 ms，测试 0.19 s），Debian 专项 1/1（94.422159 ms，测试 0.25 s）。Windows 完整 reliability 45/45、7 ignored（32.76 s），Debian 51/51、7 ignored（159.44 s）；两端独立嵌套 owner fixture 也通过。
- `49d3476ba4a15ce35af1e26595cc93bb2e84d920`：原生 Debian `unread_real_process_spools_durable_work_without_blocking_other_domains` 原实际已完成 512 个持久投递的积压、其他域响应、停止后旧消息终态和空 outbox 检查（实际积压 33,752,978 bytes，提交耗时 40.893 s）。最后一条新发向已停止但仍装配的域的 Durable 消息按新契约进入暂存，旧夹具仍要求 `TargetInvalid`，因此失败。改为显式 Volatile 并匹配实际消息 ID，保留原有全部积压/隔离/终态断言。Windows transport 6/6、2 ignored（1.63 s）；Debian 同套件 8/8、2 ignored（128.45 s），退出码 0。

源码核验：Debian 先后核验两份 Codex 归档、上述两份独立测试补丁（SHA-256 `c512cd8a03f16f224d822d50aecd850dd030fad44f22bbce7a607614c7a88a89`、`ad4fd6adcea29922c7243c278373877c0d79fd59bde78dd40d14d1c8e46dbe56`），并将原生目录全部 540 个 Git 跟踪文件与 `49d3476` Git blob 比较；6 个字节完全一致，540 个按 LF 归一后一致（Windows Git archive 输出包含 CRLF），无缺失或其他内容差异。产品路径 `src/`、`client/` 和现行契约自 Codex 产品交付后均未被 Dot 修改。

局部复验复用相同产品编译产物及不受补丁影响的完整套件结果，两个受影响的 reliability/transport 套件单独完整重跑，不将早期失败记录隐藏或重复累计通过数。

### 完整回归与原始失败记录

| 验收 | Windows x64 | Debian x64 |
| --- | ---: | ---: |
| #125 专项 | 3/3，7.17 s | 3/3，22.67 s |
| 默认 workspace 独立顶层（最终同产品，不受影响原套件 + 修正后 reliability / transport） | 346 通过，0 失败，29 ignored | 363 通过，0 失败，30 ignored |
| 独立嵌套 owner fixture | 1/1 | 1/1 |
| `cargo build --locked --offline --release --workspace` | 159 s，成功 | 281 s，成功 |
| 文档检查 | 113 文件，通过 | 113 文件，通过 |
| ABI 生成一致性 | 38 × 4，通过 | 38 × 4，通过 |
| 发行包（实际解包执行 ABI 所有权、C4、启动、语言进程） | 通过；SDK 4/4（80.93 s），完整契约 12/12（136.62 s） | 通过；SDK 4/4（389.98 s），完整契约 12/12（443.92 s） |

Windows `f35eb28` 首轮失败 9 项（`payload_tests::shared_payload`、`services::outbox::tests::{business_candidate_fault_disconnects_without_selecting_or_acknowledging,business_fifo_merges_memory_temporary_and_persistent_candidates}`、`integration::host_shutdown_drains_admitted_native_work_after_closing_admission`、`wal_checkpoint::{kernel_daily_storage_and_ledger_roundtrip_while_running,kernel_daily_storage_preserves_windows_long_path}`、`outbox::transient_backlog_preserves_delivery_without_persistent_ledger_upgrade`、`identity::{issue69_completed_ephemeral_resubmission_allocates_a_fresh_identity,issue69_active_and_completed_identities_outlive_the_old_boundary}`）。`9700e2c` 的重新验收仅剩两个 WAL 夹具，`7b67a66` 释放探针域后完整通过。Debian 首轮记录失败 6 项（前述 payload、两个 outbox 内置单元、host shutdown、以及 `preflight::{live_sqlite_contention_reports_pending_initialization_and_recovers,persistent_zero_domain_boot_checks_paths_and_services_before_readiness}`），`7b67a66` 后续对应套件均通过；最后出现的两个旧判据失败及其修正见上一节，不将其原始日志改称通过。预检两项未改断言，未将早期失败无依据归咎于具体源码或环境。

Windows 原 `cargo fmt --check` 未通过：对照原 master 检查同样存在 94 个文件格式差异，初始实现涉及 95 个文件；未进行全仓无关格式重写，故格式检查不计通过。`git diff --check` 及接口/文档检查通过。尚未执行 macOS、ARM、长跑及正式发布部署；本工单按双原生平台及 PR 快检验收。

发行包指纹：Windows `6946c0c731858da8a16509acdad7f28750dfc58f494ca537a0cf2d4b9b6cc693`，Debian `f4e325474966daae9534ca8cbf5af4872aa98a4e71305628304c3536f7176330`。两端原始记录保留；本次仅独立 PR，未合并、发布、部署或迁移业务域。

## PR 快检后测试夹具补正

- 原同头 Linux x64 快检 [52938787055](https://github.com/CurioForges/Kernel/actions/runs/52938787055) 唯一失败 `ledger::completed_durable_history_keeps_results_on_disk_without_live_identity_growth`，`ledger.rs:252`，实际 `child_links=0`，基线 `1`。主干与旧 PR 测试文件 blob 同为 `7459257ef61a9186ddf81e4ccedb86a9b67c669c`；Router 先发布终态回执再回收活跃绑定，原夹具在注册回执收到后、绑定回收前采样可得到瞬时基线。此处是旧测试基线竞态，不是已验证的产品缺陷。
- 测试补丁 `c4678b60a53e70a8c70b00f8fd003dced3111601` 仅将 `retention_counts` 的基线采样移到处理器注册前，保留所有原断言，未修改产品源码、测试目标或正式契约。
- 业主于 2026-12-31 17:35（UTC+08:00）明确批准：既有同产品 Windows 与原生 Debian 全量及发行包验证结果有效，此纯测试补丁**不重复本地验收**，直接转待审运行新的单 Linux x64 快检。该补丁的双平台本地复验未执行，不计通过；以新快检实际结果另行记录。未授权合并任一方案。
