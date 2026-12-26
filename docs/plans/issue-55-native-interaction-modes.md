# Issue #55 原生处理器会话与流式结果

关联 [#55](https://github.com/CurioForges/Kernel/issues/55)、[草稿 PR #59](https://github.com/CurioForges/Kernel/pull/59) 和 [#56](https://github.com/CurioForges/Kernel/issues/56)。本次归约基于 GitHub 与正式 Gitea 共同主干 `5147d6cc3e0f6b5327d07bd1cb5c170b69815c3b`，保留 #35 的原子发布、#57 的公共 Outbox 和 #65 的响应帧故障语义。会话事件继续使用 #60 提供的端点。#56 的跨生产者验收继续独立跟踪。

## 当前施工边界

以[会话订阅和代际决策](https://github.com/CurioForges/Kernel/issues/55#issuecomment-8091849137)、[普通流取消与 HTTP 决策](https://github.com/CurioForges/Kernel/issues/55#issuecomment-8094512774)、[正交属性决策](https://github.com/CurioForges/Kernel/issues/55#issuecomment-8094736029)和[统一帧修正](https://github.com/CurioForges/Kernel/pull/59#issuecomment-8095003308)为准。

| 责任 | 实施路径 |
| --- | --- |
| 注册和正交属性 | [契约编译](../../src/handler_contracts.rs)从实际命中的已发布代际给出交互和结果模式。调用端提供已有消费者的能力声明。默认仍为普通、单次。 |
| 消息和会话 | [协议](../../src/core/protocol.rs)使用一个 `Send` 和一个 `Deliver`。会话操作随信封表达，成功开通后使用内核分配的运行期 ID。纯关闭由 [Router](../../src/router.rs)结算，保持现有鉴权、幂等与四阶段回执。 |
| 提交与交付 | Router 使用现有业务准入，根据已选契约在投递上写入流式标记和经确认的会话上下文。[Ledger](../../src/services/ledger.rs)和 [Outbox](../../src/services/outbox.rs)按原消息 ID、实际代际、投递策略、信用与唯一终态结算。 |
| 会话事件与切换 | 双方先订阅，活动或待开启会话保留订阅。TX-06 成功时与路由发布一起封住受影响会话，终结待写、执行中和流式消息。候选失败保留旧会话。普通消息沿原排空规则。`SessionCreated`、`SessionDestroyed` 和会话消息的 `MessageCancelled` 沿 `kernel.events` 原代际定向。 |
| 流取消 | 调用端按来源代际与序号请求取消。Ledger 提交权威失败后，经目标代际现有 Outbox 发出同一消息的原生控制。SDK 从控制信号解除信用等待或让处理器合作退出。不可达旧代无补投，业务资源和副作用由执行域管理。 |
| 三端 SDK 与前端 | 三端以 `request` 的可选会话与消费者参数调用。CLI 以 `--stream` 获取原生增量和终态。HTTP 使用共同基线的普通 JSON 调用接口，#74 单独跟踪后续工作。 |

## 验收矩阵

| 场景 | 失效边界与预期 |
| --- | --- |
| S01、S02 | 调用方滚动成功后，用旧 ID 执行或关闭。新代不能使用旧会话。旧代关闭与新代新建不影响后者。检查真实绑定 ID、单一销毁和新代隔离。 |
| S03、S04 | 开启等待资源期间切换调用方或处理器代际，或者让一侧清理滞后到新会话创建。旧开启不能成功发布。完成与销毁基于不可复用的 ID。 |
| S05、S06 | 处理器切换后继续执行旧会话。分别制造待写、已投递、执行中和流被背压状态。同一消息明确失败，旧会话不会转为普通调用。旧进程仍按基线排空普通请求和回收。 |
| S07、S08 | 同会话两次执行与关闭交错、重复关闭、多个同路由会话以及关闭后重开。内核允许并发，关闭仅影响指定会话，旧引用不可命中新会话。 |
| 代际异常 | 候选注册/就绪失败保持旧会话。双侧同时更新与异常退出只产生一次权威销毁。按原绑定代际检查通知、不可达证据及迟到回执吸收。 |
| 流式与相邻路径 | 检查慢消费者阻塞下一次发送、接收顺序、零增量终态、失败和终态竞争、超大结果以及同代其他独立调用能完成。覆盖普通消息四阶段及非会话排空、三 SDK 和同一 CLI/HTTP 调用路径。 |

故障通过隔离的合法 SDK 调用和确定性业务门闩触发。Windows 与原生 Debian 各自用独立测试根。Debian 的 `TMPDIR` 设在 `/home`。引擎域实际迁移另立工单，其资源回收不计入本 PR 的已验收范围。

## 上一阶段普通流式检查点与本地证据

实测代码提交 `d3bd6497d6f6079de93052a114a9757407ac18d2`。普通流式声明、发现、按消息增量、消费额度及终态沿用既有 Router、Ledger 和代际 Outbox。Python、Node.js 和 Rust SDK 各自使用真实子进程接入测试内核，回调内发起普通请求，验证生产者等待额度时同域仍可处理其他消息。

| 验证命令 | Windows x64 | 原生 Debian x64 |
| --- | --- | --- |
| `cargo build --offline --manifest-path sdk/rust/Cargo.toml --example domain` | 通过 | 通过 |
| `cargo test --offline --locked --test rust_sdk_e2e strict_contracts::stream_increments_are_consumed_before_the_durable_terminal_receipt -- --exact` | 1 项通过 | 1 项通过 |
| `cargo test --offline --locked --test rust_sdk_e2e strict_contracts::sdk_stream_consumption_and_terminal_results -- --ignored --exact` | 三套 SDK 通过 | 三套 SDK 通过 |
| `cargo test --offline --locked --test lifecycle invocation::local_call_and_http_route_builtins_and_legacy_targets -- --exact` | 1 项通过 | 1 项通过 |
| `cargo build --offline --locked --release` | 通过 | 通过 |
| `python scripts/check_docs.py`（Debian 用 `python3`） | 通过 | 通过 |

两台机器都使用 Rust 1.97.1。Windows 的 Python 为 3.11.15，Node.js 为 24.13.0。Debian 的 Python 为 3.11.2，Node.js 为 22.22.1。Debian 以 `cargo +1.97.1` 运行表中命令，其默认 1.92.0 低于锁文件依赖的最低要求。本轮 Windows 还执行了 Python、Node.js 和 Rust SDK 单测，分别通过 31、35、13 项。既有三端严格契约真实子进程回归通过。共同基线与当前提交的 `cargo fmt --check` 均返回 1，基线能复现 `src/core/mod.rs` 的格式差异，`git diff --check` 通过。

定向证据覆盖顺序、慢消费、零增量、普通调用并发、部分结果后的业务失败、单帧超限后原域继续服务、来源代际故障时的账本失败，以及迟到成功回执被吸收。CLI/HTTP 用例只验证现有普通调用。SDK 主动放弃、执行域协作取消、CLI/HTTP 流式断开、会话和 TX-06 切换，以及 S01–S08 的会话验收仍待完成。已等待消费额度的处理器需要 #56 通知才能在另一侧失效后及时离开等待。完整验收依赖已批准的统一事件端点及本页所列决策。普通流式阶段未运行完整内核测试矩阵。

## 历史会话与取消阶段验收

下述记录留作归约前历史取证。该阶段的运行时代码固定于 `b9cd25ebdacc2bf1fbff60ec298bad802f9718a4`。三端 SDK 均接入会话开启、单次调用、流式调用和关闭。CLI 与 HTTP 通过同一宿主调用入口提供普通单次和流式结果。会话开启和销毁事件与消息取消事件共用 `kernel.events`，仍由执行域协作停止和释放资源。引擎域迁移、#56 跨生产者整体验收、生产环境、发版与部署均在本阶段范围外。

| 取证入口 | 用例检查的权威结果 |
| --- | --- |
| `native_sessions_require_both_subscriptions_and_cancel_only_the_closed_session` | 分别缺失调用方和执行方订阅时拒绝开启。活动参与方无法退订。同一路由上的会话具有不同 ID。关闭后另一个会话继续工作。双侧发布由同一个门闩触发，关闭旧代会话并失败正在开启及仍排队的消息。新代收到自己的订阅快照，其他订阅者收不到定向事件。旧代晚到关闭和成功回执发生后，新会话仍可执行。覆盖 S02、S03、S04、S07 和 S08 的内核路径。 |
| `session_cutover_seals_old_work_and_preserves_ordinary_drain` | 托管 Python 候选注册失败时保留会话和在途流。候选就绪成功后旧会话不可用，背压中的会话流失败，执行域协作退出，已经开始的普通消息成功排空。调用方更换后旧 ID 无法使用，隔离执行进程异常退出后仍可达的一方收到明确终态和销毁原因。覆盖 S01、S05 和 S06 的内核路径。 |
| `session_caller_process_exit_fails_stream_and_releases_remote_resource` | 两个托管 Python 进程以不同身份建立会话。调用进程收到第一条增量并经过测试门闩后异常退出。执行进程收到销毁及取消通知，释放测试资源。检查账本中的会话流只有一个明确失败终态。 |
| `sdk_sessions_cancel_running_stream_and_release_resources` | 真实 Python、Node.js、Rust 子进程各自完成会话创建、顺序增量与单次结果、关闭、资源释放和重复关闭。主动放弃分别使用 Python 任务取消、Node.js `AbortSignal`、Rust future 丢弃，最终同会话可继续使用。 |
| `stream_increments_are_consumed_before_the_durable_terminal_receipt` 与 `sdk_stream_consumption_and_terminal_results` | 验证增量顺序、消费背压、终态屏障、空流成功、部分输出后失败、超大结果处理、迟到结果和其他普通调用继续工作。 |
| `streaming_frontends_flush_results_and_cancel_disconnected_calls` | 从真实 CLI 进程与 HTTP 套接字读取两条增量和最终回执。CLI 在执行方暂停时关闭连接。HTTP 客户端复位连接后由下一次响应写入发现中断。两者均验证执行域收到定向取消并释放测试资源。 |

全套运行时验证冻结在 `b9cd25e`。随后 `7fbad4f001a75b917be9c5b8dacf810ad1afebc8` 扩充了双边订阅、待写撤销与旧代关闭用例，`f8562fd99c89b65b158541980a0e9915a74ab6f2` 增加了调用进程异常退出用例。两次补充均只修改现有的 Rust 集成测试文件，同一运行时和 SDK 源码可用 `git diff --name-only b9cd25e..f8562fd` 核对。

Windows 使用原生 x64、Rust 1.97.1、Python 3.11.15 和 Node.js 24.13.0。Debian 使用原生 x64、Rust 1.97.1、Python 3.11.2 和 Node.js 22.22.1。Debian 通过公开草稿分支匿名取得固定提交，命令使用 `cargo +1.97.1`、`python3` 和隔离在 `/home` 的 `TMPDIR`。

初次 Windows 扩展套件运行误用了旧 Rust SDK 示例。固定同一提交并先重建示例后重跑扩展套件。新增的调用方退出用例首跑在进程就绪前提交调用，修正为等待 Router 的实际活动状态后重跑。Debian 扩展套件首跑复用了另一检出的测试二进制，找不到其检出目录中的 Rust SDK 示例，改用独立构建目录并先重建示例。上述首跑均不计入验收。

| 实跑命令 | Windows x64 | 原生 Debian x64 |
| --- | --- | --- |
| `cargo test --offline --locked -- --test-threads=1 --skip adversarial --skip stress` | 260 项通过 | 275 项通过 |
| `cargo test --offline --locked --test rust_sdk_e2e -- --test-threads=1 --skip adversarial --skip stress` | 最终版本 6 项通过 | 最终版本 6 项通过 |
| `cargo build --offline --manifest-path sdk/rust/Cargo.toml --example domain`，随后 `cargo test --offline --locked --test rust_sdk_e2e -- --ignored --test-threads=1 --skip adversarial --skip stress` | 10 组通过 | 10 组通过 |
| `cargo test --offline --locked --test lifecycle invocation::streaming_frontends_flush_results_and_cancel_disconnected_calls -- --exact` | 适用内核套件中的前端用例通过 | 单独重跑 1 项通过 |
| `cargo test --offline --manifest-path sdk/rust/Cargo.toml --all-targets -- --skip many_concurrent_large_frames_keep_correlation` | 12 项通过 | 12 项通过 |
| 设置 `PYTHONPATH=sdk/python` 后执行 `python -m unittest discover -s sdk/python/tests -q` | 31 项通过 | 31 项通过 |
| `node --test sdk/nodejs/tests/domain.test.mjs` | 35 项通过 | 35 项通过 |
| `cargo build --offline --locked --release`，随后用生成的二进制执行 `call --help` | 构建通过，帮助显示 `--stream` | 构建通过，帮助显示 `--stream` |
| `python scripts/check_docs.py` | 通过 | 通过 |

Windows 批量日志位于 `target/issue55-b9cd25e-*.log`，最终会话套件为 `target/issue55-f8562fd-session-suite.log`。Debian 内核批量日志位于 `/home/kernel-issue55-public.KK3dlb/kernel-full.log`，最终会话套件及独立构建后的三端扩展套件日志位于 `/home/kernel-issue55-caller-exit.AXuo10/`。

两端测试使用隔离的本地内核与受控进程故障，跳过命令所列的 adversarial、stress 和 Rust SDK 大帧并发项目。GitHub 的 `Kernel PR tests` 在 `f8562fd` 草稿上显示跳过。完整六平台发行矩阵、引擎域实际迁移和生产环境未运行。Windows 的 `cargo fmt --check` 在当前分支和共同基线 `5147d6c` 都返回 1，两者均有 `src/core/mod.rs` 等格式差异。本阶段保留格式检查日志，提交前的 `git diff --check` 通过。

本阶段曾记录普通流取消依赖订阅、HTTP 流式断开的两个缺口。两者已由 21:45 和 22:11 正式决策覆盖，新实现以本页当前施工边界为准。

## 统一业务帧验收

统一原生帧检查点为 `532bebddc4faf97e4ae15d7a88cd872ffe0f1989`。运行时源码以 `62d0c8a8aaab4f1d33d75e588632c607faddc4db` 为准，该提交统一了会话请求超时后的 SDK 取消行为。随后 `2cf7283167eaadb14308585149e66da64ecfd54f` 修订抓帧断言，`21f7c69e85230f5e04bcc282af407464bb2f6403` 更新 Rust SDK 单测夹具。可用 `git diff --name-only 62d0c8a..21f7c69` 核对这两个测试提交的范围。

真实 Python、Node.js、Rust 子进程经隔离的测试转发器与内核通信。转发器记录并原样转发物理端点上的 JSON-Lines。用例用回执关联实际业务投递，检查普通单次、普通流式、会话单次及会话流式都使用同型的发送和交付帧，并检查增量能力、会话上下文和内核发布的流式标记。未订阅的普通流式执行方收到原生取消控制，释放等待，调用方随后仍可发起独立请求。会话事件、两边异常退出、TX-06 成功与候选失败、在途并发、迟到终态和队列撤销沿原有用例覆盖。CLI 断开用例在执行方尚未输出增量时停止发起进程，通过协作信号验证执行方释放。既有 HTTP JSON 用例随生命周期套件回归。

Windows HUR 使用 x64 Windows 10.0.26300、Rust 1.97.1、Python 3.11.15、Node.js 24.13.0。原生 Debian 使用 x64 Linux 6.1.0-28-amd64、Rust 1.97.1、Python 3.11.2、Node.js 22.22.1，经 SSH 运行，用 `cargo +1.97.1` 和 `python3`，源码与 `TMPDIR` 均置于隔离的 `/home` 目录。两端都验证固定源码，先构建配套 Rust SDK 示例。

首次 Windows 批量运行中，既有进程树与状态观察用例有四项因调用 Windows 进程查询或终止接口的权限报错。切回原生用户环境后，Windows 的 63 项生命周期用例全部通过。首次 Debian 扩展套件的一条抓帧断言按共享消息 ID 取到了回执。修正后以业务信封的来源字段和同一 ID 区分投递与回执。Rust SDK 旧单测夹具曾使用无效的入站标签，更新为实际的 `deliver` 后两端单测均通过。首跑的失败结果保留在日志中。

| 实跑命令 | Windows HUR | 原生 Debian |
| --- | --- | --- |
| `cargo test --offline --locked -- --test-threads=1 --skip adversarial --skip stress` | `62d0c8a`，261 项通过 | `532bebd`，276 项通过 |
| `cargo test --offline --locked --test rust_sdk_e2e -- --test-threads=1 --skip adversarial --skip stress` | 完整套件内 6 项通过 | `62d0c8a`，单独重跑 6 项通过 |
| `cargo test --offline --locked --test lifecycle invocation:: -- --test-threads=1` | 完整套件内前端用例通过 | `62d0c8a`，9 项通过 |
| `cargo build --offline --manifest-path sdk/rust/Cargo.toml --example domain`，随后 `cargo test --offline --locked --test rust_sdk_e2e -- --ignored --test-threads=1 --skip adversarial --skip stress` | `62d0c8a`，10 组通过 | `2cf7283`，10 组通过 |
| 分别运行 `cargo test --offline --locked --test rust_sdk_e2e strict_contracts::<用例名> -- --ignored --exact`，用例为 `sdk_stream_consumption_and_terminal_results` 和 `sdk_sessions_cancel_running_stream_and_release_resources` | `2cf7283`，2 组通过 | 两组均在 `2cf7283` 扩展套件通过 |
| `cargo test --offline --manifest-path sdk/rust/Cargo.toml --all-targets -- --skip many_concurrent_large_frames_keep_correlation` | 12 项通过 | `21f7c69`，12 项通过 |
| 设置 `PYTHONPATH=sdk/python` 后执行 `python -m unittest discover -s sdk/python/tests -q` | 32 项通过 | `21f7c69`，32 项通过 |
| `node --test sdk/nodejs/tests/domain.test.mjs` | 35 项通过 | `21f7c69`，35 项通过 |
| `cargo build --offline --locked --release`，随后用生成的二进制执行 `call --help` | `62d0c8a`，构建通过，帮助显示 `--stream` | `2cf7283`，构建通过，帮助显示 `--stream` |
| `python scripts/check_docs.py` | 通过 | `21f7c69`，通过 |

Windows 的原生完整套件日志位于 `target/issue55-unified-62d0c8a-win/`，抓帧复验日志为 `target/issue55-unified-2cf7283-win-wire.log`，最终 SDK 单测日志位于 `target/issue55-unified-sdk-final/`。Debian 的内核全量日志位于 `/home/kernel-issue55-unified.ZQ0zu3/kernel.log`，SDK 超时修正后的定向日志位于 `/home/kernel-issue55-final.y400qn/`，修正抓帧后的扩展套件日志位于 `/home/kernel-issue55-unified.ZQ0zu3/acceptance-2cf7283/`，最终 SDK 单测日志位于 `/home/kernel-issue55-final.y400qn/sdk-unit-21f7c69/`。

静态搜索核对了生产代码、SDK、当前文档和测试中的旧业务入口、旧调用组合方法及 HTTP 流式媒体类型，`git diff --check` 通过。当前分支和共同主干的 `cargo fmt --check` 均返回 1，包含 `src/core/mod.rs` 的已有差异。两端按命令跳过攻击、压力和 Rust SDK 大帧并发用例。完整六平台发行矩阵、生产环境和引擎域迁移未执行。草稿保留给 Dot 独立复审。

## Durable 回执启动恢复复审修正

实测修复提交为 `99411ba65ae9c319e0e26da42192535e3c87a4ce`。归约遗漏了共同主干已经接受的持久回执记录形态。正常 Outbox 可以将 Durable `Receipt` 写入持久队列，记录为 `priority = 0`、`delivery_id IS NULL`。账本现在按共同主干的规则接受该形态。既有业务投递校验、损坏拒绝和启动清理规则仍适用。

新用例由真实域调用产生一条成功的 Durable 回执，经现有 `insert_frame` 写入隔离库。Windows 修复前复现了 `CorruptLedgerRecord("outbox:2")`。修复后，两端均成功重开账本，并核对回执记录的优先级、空关联 ID 和完整序列化内容。

| 实跑命令 | 原生 Windows HUR | 原生 Debian |
| --- | --- | --- |
| `cargo test --offline --locked --lib services::outbox::tests::startup_accepts_persisted_durable_receipt -- --exact` | 通过 | 通过 |
| `cargo test --offline --locked --test reliability ledger::corrupt_persisted_transport_is_rejected_before_startup_cleanup -- --exact` | 通过 | 通过 |
| `cargo test --offline --locked --test reliability ledger::process_recovery_closes_every_old_nonterminal_and_clears_old_terminal_rows -- --exact` | 通过 | 通过 |
| `cargo test --offline --locked --test lifecycle invocation::all_entry_points_return_the_same_kernel_receipts -- --exact` | 通过 | 通过 |

两端均使用 Rust 1.97.1。Debian 通过 `ssh debian` 运行 `cargo +1.97.1`，临时目录位于 `/home`。Windows 修复前日志为 `target/issue55-durable-receipt-before.log`，修复后日志位于 `target/issue55-durable-receipt-win/`。Debian 日志位于 `/home/kernel-issue55-final.y400qn/durable-receipt-99411ba/`。本次复审修正采用定向复验，未重复运行全量套件、SDK 全套或发布配置构建。
