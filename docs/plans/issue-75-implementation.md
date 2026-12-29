# Issue #75 · 整改与验收记录

主干基线为 `391839d915eee36d089f6301d57e33d54f6b1d7d`。施工从草稿 PR #81 的审计提交 `fdb77422a274df307f034ed12ba030838b1becce` 开始。整改代码提交为 `03b43f292ce6ad139218f9a63ad6388606ad3e25`，对应树 `e84f3873dc644a7e2b14f2a1eb559ab771451f21`。随本记录更正了引用旧 JSON 入口的源码注释，以及因果拒绝用例的序号分配。问题和既有证据见[原审计](issue-75-audit.md)，范围按 [F02 定案](https://github.com/CurioForges/Kernel/issues/75#issuecomment-8168052364)、[F03 定案](https://github.com/CurioForges/Kernel/issues/75#issuecomment-8168134912)和 [F04–F07 定案](https://github.com/CurioForges/Kernel/issues/75#issuecomment-8179004655)执行。F01 按业主决定随 #96 消除，本阶段未改语言 SDK。

## 改动与验证入口

| 项目 | 实现与职责 | 对应验证 |
| --- | --- | --- |
| F02 故障排空 | `supervisor/transport.rs` 移除排空累计字节判定。完整帧继续由原接收线程交给入站路径。EOF、当前无数据、真实 I/O 错误和明确停止仍由原读取机制处理。C3 与传输正文同步。 | `failure_drain_delivers_a_complete_large_receipt` 从排空开始读取完整 17 MiB 结果并比较两段字节。`exited_child_must_not_cancel_its_buffered_receipts` 核对实际子进程退出时的正常排空。 |
| F03 持久记录结构 | `Packet::split` 统一检查必需、可选和禁止载荷。启动与正式 Outbox 出队共用持久帧类型、优先级和 delivery ID 检查。临时队列按原 `classify` 的 lane 检查。正常出队仍保留载荷原文。启动仍校验适用 JSON 并在拒绝坏记录后保留原记录。 | `persistent_dequeue_rejects_mismatched_delivery_id` 在隔离 SQLite 验证正常出队拒绝身份冲突。`recovery_rejects_mismatched_pending_rows_before_cleanup` 覆盖缺失或不允许的载荷、类型与身份不符、JSON 损坏和恢复前保留。既有顺序与大结果用例检查正常存储和出队。 |
| F04 控制面请求 | CLI 读取完整规格文件。Control Pipe 客户端编码和服务端读取取消固定大小判定，服务端用缓冲行读取处理实际收到的字节。认证、相关 ID、管理操作及非法 JSON 回包维持原规则。`call` 的 AK02 路径和共享发现投影预算保持原职责。 | `control_accepts_a_large_valid_hello_through_the_local_client` 用超过旧上限的合法握手调用 ping。`control_cli_translates_authenticated_domain_lifecycle` 通过真实二进制读超过旧上限的格式化规格，验证 attach、状态、发现、滚动更新与停止。 |
| F05 Rust 旧 JSON 入口 | 删除 `KernelRouter::handle_raw_pipe_line*` 及独立的解析失败回执。原生 IPC 仍由传输和 `packet::inbound` 解码，Rust 嵌入方已有类型化入口。仓内旧入口调用全部为测试。迁移后的测试继续核对代际、注册发现、日志与因果归属。 | 现有日志、发现、诊断与代际测试走类型化消息。因果拒绝用例现在使用真实的旧序号准入拒绝以检查已知节点和回执归属。 |
| F06 内置发现 | 宪法与现有内置目录的九项目标一致，未修改运行时目录。 | 文档检查与现有发现测试。 |
| F07 事件交接 | 传输层的 worker 接手原 FIFO，直接进入目标代际 Outbox。Observer 的 worker 负责观察投影和镜像，普通观察读取不再调度其他原生系统帧。生产者继续决定事实、订阅序号和代际，交接无需等待出口 I/O。保留 FIFO、代际溢出与最新状态合并，交接中的帧尚未计入代际窗口。 | 既有 `ready_result_stays_on_the_original_pipe_after_a_committed_handoff_race` 和 `association_snapshot_and_commit_take_both_orders_without_global_locks` 对照代际和顺序。三语言原生事件用例核对有权参与代际的快照与更新。 |

F05 只影响直接调用已删除入口的 Rust 内核库消费者。Python、Node.js、Rust 业务 SDK 的 API 和线上帧结构均沿用现行契约。F07 保留一次进程内交接，并将其工作从 Observer worker 调整至独立传输 worker。没有为交接增加队列、固定容量或补偿流程。

## Windows 首轮验收记录

环境为 Windows x64，系统构建 26300，Rust 1.97.1 `x86_64-pc-windows-msvc`，Python 3.13.13，Node.js 24.13.0。验证使用本机隔离实例和临时 SQLite，无生产测试。

- `cargo build --locked --offline --release` 完成优化构建。`cargo build --offline --manifest-path sdk/rust/Cargo.toml --example domain` 完成原生 Rust SDK 测试入口构建。
- `python scripts/check_docs.py` 通过，扫描 110 个 Markdown 文件。`git diff --check` 通过。`cargo fmt --check` 仍报告基线已有格式差异（例如未改动的 `src/core/mod.rs`、`src/core/nucleus.rs`）。未执行无关全仓格式化。
- 初次 `cargo test --locked --offline` 通过 114 个内核库测试及 9 个 C4 测试，随后生命周期套件为 70 通过、4 失败。两项进程树测试在停域前的孙进程存活断言失败，在审计提交基线上单独运行也在同一断言失败。两项 Python/Node 状态镜像测试因 Windows `taskkill` 返回 `The user name or password is incorrect` 未到达后续验收。未重试这两项系统操作。
- 串行补验使用 `cargo test --locked --offline --target-dir target/issue-75-verify -- --test-threads=1`，显式跳过上述四项。内核库 114 通过、1 忽略，C4 9 通过，生命周期 70 通过。对因果拒绝夹具，首次串行补验发现构造旧序号时绕过了客户端序号分配，导致后续日志查询碰到已有提交。夹具现经客户端分配序号，后续查询使用新序号。
- 使用同一目标目录串行补跑 `--test logging --test reliability`。日志 12 通过、1 忽略，包含修正后的因果用例。可靠性 44 通过、7 忽略、1 失败。失败用例 `hard_linked_database_is_rejected_before_recovery_even_without_live_owner` 在设置夹具时创建硬链接遭 Windows `PermissionDenied`，未进入内核校验，也未重复该系统操作。
- 使用同一目标目录和 `--no-fail-fast` 串行执行其余套件。`runtime_trust_help` 3 通过，`rust_discipline` 5 通过，`rust_sdk_e2e` 默认 9 通过、12 忽略，`sdk_e2e` 11 通过，`transport` 6 通过、2 忽略，`unit` 30 通过。
- `cargo test --locked --offline --target-dir target/issue-75-verify --test rust_sdk_e2e domain_events::domain_events_reach_the_owning_generation_in_all_sdks -- --ignored --exact --test-threads=1` 通过。使用同一命令执行 `strict_contracts::sdk_ipc_large_responses_keep_original_status_and_content` 亦通过。两个用例各自启动 Python、Node.js 和 Rust 域进程，分别验证定向事件和合法大回执。

按各用例的最终可用结果计数，Windows 默认套件 313 通过、5 失败、23 默认忽略。另行执行并通过其中 2 个三语言集成用例，余 21 个未运行。整改项的定向回归均通过。

## 原生复验基准

复验源码为 PR #81 已推送的 `a9ffb31722688a1017dc9bd6c0e6f067939b8d47`，树为 `33e374fe497f2398adbec9c5cf70d87d31d3f9b4`。开跑前核对 GitHub `master` 和该 PR 的基准，均为 `391839d915eee36d089f6301d57e33d54f6b1d7d`。仅在隔离实例、临时数据库和测试子进程中验证。

### Windows 首轮未通过用例

解除执行环境限制后，在同一 Windows x64 主机、同一源码上，先串行重跑五项未通过用例。`cargo test --locked --offline --target-dir target/issue-75-verify --test lifecycle process_tree::stopping_a_domain_ -- --test-threads=1` 两项通过。同样方式按 `state_observation::` 筛选另两项，两项通过。`--test reliability hard_linked_database_is_rejected_before_recovery_even_without_live_owner` 一项通过。

| 首轮未通过 | 已确认原因或证据边界 | 当前适用结果 |
| --- | --- | --- |
| 两项进程树测试 | 首轮与整改前基线都在停域前的孙进程存活断言失败。Windows 探测只返回布尔值，原日志无法区分句柄打开失败、等待异常和子进程已退出。该轮未到达停域及回收断言。 | 同一完整访问环境下，整改前基线和整改后均通过两项完整停域和回收断言。旧失败对执行环境敏感，现有日志不足以追认具体系统调用。 |
| Python 与 Node 状态镜像 | 首轮 `taskkill` 返回 `The user name or password is incorrect`，夹具未完成对测试子进程的终止，未到达后续镜像恢复检查。 | 完整访问环境下 `taskkill` 成功，两项均通过真实状态变化、恢复与重新订阅检查。 |
| 硬链接数据库 | 首轮创建测试用硬链接即收到 Windows `PermissionDenied`，尚未调用内核数据库打开和恢复。 | 完整访问环境下成功创建硬链接，内核按预期拒绝打开，测试通过。 |

随后执行 `cargo test --locked --offline --target-dir target/issue-75-verify --no-fail-fast -- --test-threads=1`，未加跳过参数。Windows 默认套件 **318 通过、0 失败、23 默认忽略**。生命周期 74/74、可靠性 45/45（另有 7 项默认忽略），包括先前未通过的五项。

重建 Rust SDK `domain` 示例后，定向域事件及大回执两个三语言用例均通过。`cargo build --locked --offline --release` 成功，生成的 CLI 返回 `atelier-kernel 0.0.10`。文档检查通过。

### 原生 Debian x64

环境为 Debian 12 x64，Linux `6.1.0-28-amd64`，`systemd-detect-virt` 返回 `none`。Rust/Cargo 1.97.1（`x86_64-unknown-linux-gnu`），Python 3.11.2，Node.js 22.22.1。通过 `git archive --format=tar.gz` 导出受测提交。Windows 导出文件与 Debian 解包前文件的 SHA-256 均为 `09023aaa860d0bf846fe00c7c595070d8506e8006350836ad417bebd3eb39aec`。在独立构建目录复用已缓存依赖，关闭增量及测试调试符号，测试框架串行运行。

- `cargo +1.97.1 test --locked --offline --no-fail-fast -- --test-threads=1` 退出码 0，**335 通过、0 失败、23 默认忽略**。其中内核库 119、C4 9、生命周期 78、日志 12、可靠性 51、运行时帮助 3、Rust 静态纪律 5、Rust SDK 默认集成 9、Python/Node SDK 集成 11、传输 8、核心机制 30。子进程夹具的结果未重复计数。
- `cargo +1.97.1 build --offline --manifest-path sdk/rust/Cargo.toml --example domain` 通过。以 `cargo +1.97.1 test --locked --offline --test rust_sdk_e2e` 分别筛选 `domain_events::domain_events_reach_the_owning_generation_in_all_sdks` 与 `strict_contracts::sdk_ipc_large_responses_keep_original_status_and_content`，加 `-- --ignored --exact --test-threads=1`，两项均通过。
- `cargo +1.97.1 build --locked --offline --release` 退出码 0，用时 4 分 16 秒。生成的 CLI 返回 `atelier-kernel 0.0.10`，`python3 -X utf8 scripts/check_docs.py` 通过。

复验未发现需要改变既定架构或业务契约的问题。本次交付只更新验收记录，受测实现仍为 `a9ffb31`。

## 未覆盖范围

本次未运行 macOS、F01 的旧 SDK 快照复现、手动性能探针或其余默认忽略用例。F07 验证了既有发布与传输语义，未测长期驻留。#96、#97、#52、#98、#71 和最终发版前复审仍为独立工作。
