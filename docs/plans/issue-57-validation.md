# Issue #57 本地验收

代码和用例验收提交 `8636b6c5b4c88ac604d7f4be8b8b5de54870e163`。目标为草稿 [PR #61](https://github.com/CurioForges/Kernel/pull/61) 的 `work/issue-57-shared-message-backpressure`。源行为和每项回归的对应关系见[实施审计](issue-57-audit.md)。

## 性能对照

在基线 `deb932206da60849a9b78bfefa64c35645960263` 和 Outbox 实现检查点 `7b32358` 的归档副本中，用相同的 Rust debug 探针各运行一次。用一个空账本的单代际真实 Outbox，轮流写入 1100 条 `LogEvent`、`ObservationEvent`、`TelemetryEvent`、`NotifyEvent`，每条 8192 字节数据及索引。入队结束后逐条取出并确认写入，断言实际交付数及递增顺序。探针从只读版本归档构建，出队过程使用测试消费者。

| 原生平台 | 版本 | 接受及交付 | 入队 ms | 出队与确认 ms | 进程峰值 KiB |
| --- | --- | ---: | ---: | ---: | ---: |
| Windows x64 | `deb9322` | 31 / 1100 | 336.011 | 2.023 | 6,540 |
| Windows x64 | `7b32358` | 1100 / 1100 | 1,146.798 | 477.385 | 7,124 |
| Debian x64 | `deb9322` | 31 / 1100 | 480.944 | 1.069 | 10,520 |
| Debian x64 | `7b32358` | 1100 / 1100 | 456.854 | 182.355 | 10,636 |

Windows 峰值取工作集，Debian 取 `getrusage(RUSAGE_CHILDREN).ru_maxrss`。这些是单进程、单次、固定大小样本。旧版仅对 31 条执行出队确认，因此出队时间用于说明交付成本，不能据此计算新版吞吐下降比例。测试期间的编译和调度也会影响耗时。

复跑使用证据目录中的 `issue57_outbox_probe.rs` 和 `measure_process.py`。把探针放到对应归档副本的 `examples/issue57_outbox_probe.rs`，执行 `cargo build --locked --example issue57_outbox_probe`，用 `measure_process.py <binary> 31` 或 `<binary> 1100` 执行。Debian 使用 `cargo +1.97.1` 并设 `TMPDIR=/home/atelier-kernel-issue57.1ax68k/tmp`。输出包括归档源路径、断言的交付数、两个阶段的耗时和峰值。同一构建缓存中的另一个归档须重新编译库，首次未重编译的输出已被带交付断言的结果替换。

## 证据目录

- Windows `G:\Atelier-dot\1502\core-kernel\target\issue57`。测试使用 `x86_64-pc-windows-msvc`、Rust 1.97.1、Python 3.11.15、Node 24.13.0。
- Debian `/home/atelier-kernel-issue57.1ax68k`。测试使用 Debian 12.8、`x86_64-unknown-linux-gnu`、Rust 1.97.1、Python 3.11.2、Node 22.22.1。源目录为其 `core-kernel` 子目录，临时文件和构建均在 `/home` 的隔离工作区内。

## Windows x64

| 命令 | 结果与日志 |
| --- | --- |
| `cargo test --locked -- --test-threads=1` | 全量通过，顶层套件共 262 项通过。`windows-final-cargo-test.log` 包含 Python/Node 真内核套件、传输和 16 MiB 响应隔离、并发及回收用例 |
| `cargo build --locked --release` | 通过，`windows-final-release.log` |
| `python -m unittest discover -s sdk/python/tests -q`，`PYTHONPATH` 指向当前源码 | 31 项通过，`windows-python.log` |
| `node --test sdk/nodejs/tests/domain.test.mjs` | 35 项通过，`windows-node.log` |
| `cargo test --offline --manifest-path sdk/rust/Cargo.toml --all-targets` | Rust SDK 13 项通过，`windows-native-rust-sdk.log` |
| `cargo build --offline --manifest-path sdk/rust/Cargo.toml --example domain` 后执行 `cargo test --locked --test rust_sdk_e2e -- --ignored --test-threads=1` | 示例构建通过，真实内核集成 7 项通过，含 Rust/Python/Node 往返、响应隔离与系统事件分类。`windows-native-rust-example.log`、`windows-native-rust-sdk-e2e.log`。该批次和验收提交的运行时代码一致 |
| `python scripts/check_docs.py`、发布二进制 `--help`、`git diff --check` | 通过，`windows-report-docs.log`、`windows-help.log` |

定向检查覆盖 1025 目标、65537 活跃消息、1025 受管规格、35 个并发持锁请求、17 连接、65 个排序待办、四流的两个 Outbox 阈值，以及各端 4097 个孤立提交。首轮受限 Windows 的 `taskkill` 返回凭据错误，原生串行环境复跑通过。首轮 Rust 集成早于示例构建，缺失二进制。固定运行顺序后 7 项均通过。初次原生全量发现两项旧测试以观察帧丢弃为通过条件。更新同一测试组后，全量通过，保留了真实订阅、业务继续执行和历史独立性的检查。

## Debian x64

| 命令 | 结果与日志 |
| --- | --- |
| `cargo +1.97.1 test --locked -- --test-threads=1` | 全量通过，顶层套件共 279 项通过。`debian-final-cargo-test.log` |
| `cargo +1.97.1 build --locked --release` | 通过。首次完成最终提交构建见 `debian-release-8636b6c.log`，同提交复跑见 `debian-final-release.log` |
| `cargo +1.97.1 test --locked` 分别选择 `--lib old_`、`--lib registry_accepts_more_than_1024`、`--test unit fanout_passes_the_old_target_bound`、`--test lifecycle control_serves_more_than_sixteen`，以及 `--test reliability` 的 `slow_observer_spills`、`observation_larger_than_history_budget`、`storage_order_registry_tracks_only_discovered` | 14 个定向用例通过。`debian-final-targeted.log` |
| `PYTHONPATH="$PWD/sdk/python" python3 -m unittest discover -s sdk/python/tests -q` | 31 项通过，`debian-python.log` |
| `node --test sdk/nodejs/tests/domain.test.mjs` | 35 项通过，`debian-node.log` |
| `cargo +1.97.1 test --offline --manifest-path sdk/rust/Cargo.toml --all-targets` | Rust SDK 13 项通过，`debian-final-rust-sdk.log` |
| `cargo +1.97.1 build --offline --manifest-path sdk/rust/Cargo.toml --example domain` 后执行 `cargo +1.97.1 test --locked --test rust_sdk_e2e -- --ignored --test-threads=1` | 示例构建通过，真实内核集成 7 项通过。`debian-final-rust-example.log`、`debian-final-rust-sdk-e2e.log` |
| `python3 scripts/check_docs.py`、发布二进制 `--help` | 通过，`debian-final-docs.log`、`debian-help.log` |

首轮并行全量中的 `test_concurrent_multidomain_stress` 有工作线程在截止前少收部分消息。用同一运行时代码串行复跑后，该用例和整组 67 项生命周期用例通过。

## 验收边界

`cargo fmt --check` 在基线和变更版均报告既有差异，例如 `src/core/mod.rs` 的模块顺序。Windows 使用 Rust 1.97.1 的组件，Debian 使用已安装的 stable 1.92.0 格式化组件，未对全仓重排。`git diff --check` 通过。

全量测试保留仓库的默认忽略标记，另执行了 Rust SDK 集成指定的忽略用例。人工历史压测、生产环境、macOS、本地以外的 CI 及发版部署不在本地运行记录中。观察流的峰值样本适用于表中负载，实际传输依赖代际在线及可用的临时存储。保留的独立问题与源码依据列在[实施审计](issue-57-audit.md)。
