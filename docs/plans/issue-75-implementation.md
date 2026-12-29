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

## Windows 验收

环境为 Windows x64，系统构建 26300，Rust 1.97.1 `x86_64-pc-windows-msvc`，Python 3.13.13，Node.js 24.13.0。验证使用本机隔离实例和临时 SQLite，无生产测试。

- `cargo build --locked --offline --release` 完成优化构建。`cargo build --offline --manifest-path sdk/rust/Cargo.toml --example domain` 完成原生 Rust SDK 测试入口构建。
- `python scripts/check_docs.py` 通过，扫描 110 个 Markdown 文件。`git diff --check` 通过。`cargo fmt --check` 仍报告基线已有格式差异（例如未改动的 `src/core/mod.rs`、`src/core/nucleus.rs`）。未执行无关全仓格式化。
- 初次 `cargo test --locked --offline` 通过 114 个内核库测试及 9 个 C4 测试，随后生命周期套件为 70 通过、4 失败。两项进程树测试在停域前的孙进程存活断言失败，在审计提交基线上单独运行也在同一断言失败。两项 Python/Node 状态镜像测试因 Windows `taskkill` 返回 `The user name or password is incorrect` 未到达后续验收。未重试这两项系统操作。
- 串行补验使用 `cargo test --locked --offline --target-dir target/issue-75-verify -- --test-threads=1`，显式跳过上述四项。内核库 114 通过、1 忽略，C4 9 通过，生命周期 70 通过。对因果拒绝夹具，首次串行补验发现构造旧序号时绕过了客户端序号分配，导致后续日志查询碰到已有提交。夹具现经客户端分配序号，后续查询使用新序号。
- 使用同一目标目录串行补跑 `--test logging --test reliability`。日志 12 通过、1 忽略，包含修正后的因果用例。可靠性 44 通过、7 忽略、1 失败。失败用例 `hard_linked_database_is_rejected_before_recovery_even_without_live_owner` 在设置夹具时创建硬链接遭 Windows `PermissionDenied`，未进入内核校验，也未重复该系统操作。
- 使用同一目标目录和 `--no-fail-fast` 串行执行其余套件。`runtime_trust_help` 3 通过，`rust_discipline` 5 通过，`rust_sdk_e2e` 默认 9 通过、12 忽略，`sdk_e2e` 11 通过，`transport` 6 通过、2 忽略，`unit` 30 通过。
- `cargo test --locked --offline --target-dir target/issue-75-verify --test rust_sdk_e2e domain_events::domain_events_reach_the_owning_generation_in_all_sdks -- --ignored --exact --test-threads=1` 通过。使用同一命令执行 `strict_contracts::sdk_ipc_large_responses_keep_original_status_and_content` 亦通过。两个用例各自启动 Python、Node.js 和 Rust 域进程，分别验证定向事件和合法大回执。

按各用例的最终可用结果计数，Windows 默认套件 313 通过、5 失败、23 默认忽略。另行执行并通过其中 2 个三语言集成用例，余 21 个未运行。整改项的定向回归均通过。

## 未覆盖范围

本机无法启动 WSL（`Wsl/E_ACCESSDENIED`），本阶段没有原生 Debian 或 macOS 验收。四项 Windows 生命周期用例的限制如上。未复跑 F01 的旧 SDK 快照复现，未运行手动性能探针或完整忽略用例矩阵。F07 验证了既有发布与传输语义，未测长期驻留或推导资源安全保证。#96、#97、#52、#98、#71 和最终发版前复审仍为独立工作。
