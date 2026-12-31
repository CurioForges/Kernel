# #96 统一 Rust 客户端与 C ABI 2.0

[原工单](https://github.com/CurioForges/Kernel/issues/96) · [唯一草稿 #102](https://github.com/CurioForges/Kernel/pull/102) · [当前契约](../current/protocol/CLIENT_ABI.md) · [能力与删除清单](issue-96-migration.md) · [双平台原始结果摘录](issue-96-abi2-results.txt)

## 版本和边界

基线 `2b9210fd0e5182132421c30b323e78f2e011d67a`，初始草稿 `250a32191d7c80f58f71e9b5af730c67af8915a4`。承接 [ABI 1.0 原始记录](issue-96-verification.md)与 [1.1 回调版记录](issue-96-callbacks.md)。本轮 [aec7d2f8559de3da0563834b75a82aaaca5ac4a1](https://github.com/CurioForges/Kernel/commit/aec7d2f8559de3da0563834b75a82aaaca5ac4a1) 为公共 ABI 及五语言实现，[eee9a0ac630ffd13db75943bef373d0cddf59290](https://github.com/CurioForges/Kernel/commit/eee9a0ac630ffd13db75943bef373d0cddf59290) 为 Node 进程故障注入修正。[c5d1ba124de2a7f33c4db4ab9f0f9785ebd7b43b](https://github.com/CurioForges/Kernel/commit/c5d1ba124de2a7f33c4db4ab9f0f9785ebd7b43b) 仅调整 CLI 对照测试的独立任务。

遵循[九项独立方法](https://github.com/CurioForges/Kernel/issues/96#issuecomment-8194468956)、[正交组合](https://github.com/CurioForges/Kernel/issues/96#issuecomment-8194531617)、[示例边界](https://github.com/CurioForges/Kernel/issues/96#issuecomment-8194604750)、[排除业务迁移](https://github.com/CurioForges/Kernel/issues/96#issuecomment-8194626093)和[双平台范围纠正](https://github.com/CurioForges/Kernel/issues/96#issuecomment-8202583200)。按 [PR 的入口删除决定](https://github.com/CurioForges/Kernel/pull/102#issuecomment-8204388982)和[统一异步决定](https://github.com/CurioForges/Kernel/pull/102#issuecomment-8204538751)，移除两个公开符号，选择递增 ABI 主版本。加载前检查高 16 位等于 2，打开时传 `{"abi":2,"domain":"worker"}`。未改内核线协议、数据格式、调度、权威校验或持久消息机制。

## 设计和证据

- 生产路径为 [Rust 客户端](../../client/src/lib.rs)、[句柄与操作表](../../client/src/abi.rs)和[直接调用](../../client/src/abi/direct.rs)。[构建脚本](../../client/build.rs) 从 Rust 导出生成[头文件](../../client/include/atelier.h)，单测核对声明。动态库返回的每个输出要么显式释放一次，要么作为回调结果转移给 Rust。回调和输入的借用期、跨线程限制及取消竞争见[所有权约定](../current/protocol/CLIENT_ABI.md#ownership-and-execution)。
- `atelier_describe` 调用运行中内核的 QueryHandlers，限定内置、完整视图。它保留所有实时契约，增补 method、生成声明、参数、缺省、事件名、回调和结果错误约定。九项分别是 `atelier_registry`、`atelier_storage`、`atelier_logger`、`atelier_telemetry`、`atelier_notify`、`atelier_runtime`、`atelier_observer`、`atelier_events`、`atelier_supervisor`。调用只需作用域、该契约的操作名和可省略的输入对象。各操作的参数、结果和例子由内核契约提供。
- 普通请求可省略 body 和 chunk。按消息组合 `interaction_mode`（ordinary / session）与 `result_mode`（single / stream）。会话操作和 ID 归入 session，流式消费通过 chunk 回调授信。Rust 管理分发、关联、回执、生产端取消与因果。`atelier_request` 同步返回完整回执，`atelier_begin` 回调完成并以操作 ID 取消，`atelier_fanout` 返回有序逐项结果。`atelier_defer` 与 `atelier_finish` 让宿主协程在回调返回后异步交付一次结果。scope 过期后不可复用。
- [独立测试](../../tests/cases/sdk/native.rs) 分别启动 [Python ctypes](../../tests/ffi/direct.py)、[Node Koffi](../../tests/ffi/direct.js)、[C](../../tests/ffi/direct.c)、[Go cgo](../../tests/ffi/direct.go)、[外部 Rust extern C](../../tests/ffi/direct.rs)。每个进程直接注册和运行、调用九项设施、返回自身的实时描述、收事件、处理四组合、嵌套调用和协作关闭。Python 对端逐一核对目录与实时契约、日志父边、增量与终态。C、Go、Rust 各经四代共 64 次并发嵌套调用，逐消息核对四阶段。中间代被监督器断开不写关闭标记，末代必须执行关闭钩子并释放。
- Python 对端还直接断言异步成功、无效目标、流消费阻塞期间取消和生产端感知、阶段、扇出、暂存写入、文件引用、读取与删除。闭包及 Future / Promise 适配留在测试目录。原有完整契约套件使用 Python、Node FFI 和内部 Rust 示例，覆盖严格注册、异常编码、跨语言持久化与关联、进度因果、端口、事件、流、会话、载荷和断连。它与五语言直调分开计数。历史 1.1 的轮询向量不计入 2.0。
- C4 保留 opt-in 钩子与 ESM 加载器，Python 的同步文件调用改用正式请求入口。原生读写使用暂存、逻辑引用与 StorageObject 操作。未实施 #97 文件系统改造。Go 仅使用 cgo，未新建官方语言包。

## 2026-12-30 本地原生验证

| 环境 | Windows x64 | Debian x64 |
|---|---|---|
| 主机 | build 26300，MSVC Rust 1.97.1 | Debian 12.8，Linux 6.1.0-28-amd64，glibc 2.36，Rust 1.97.1 |
| 运行时 | Python 3.11.15，Node 24.13.0，Koffi 2.16.4 | Python 3.11.2，Node 22.22.1，Koffi 2.16.4 |
| 编译 | MinGW GCC 15.2.0，Go 1.27.5 | GCC 12.2.0，Go 1.19.8 |
| 真实动态库 | DLL，38 个声明解析成功，旧符号查找失败 | SO，38 个声明解析成功，nm 统计 38 个 atelier_ 导出 |
| 所有权 | 32 轮生命周期，256 次并发读与关闭，保留输出及失效 scope 通过 | 同左 |
| sdk_e2e 含忽略项 | 3/3 | 3/3 |
| rust_sdk_e2e 显式契约 | eee9a0a 一次 12/12 | aec7d2f 为 10/12，eee9a0a 复测两项失败与相关会话用例 3/3 |
| 默认回归 | eee9a0a 为 319 通过、8 失败。c5d1ba1 为 326 通过、1 失败，剩余诊断用例单跑通过 | aec7d2f 为 338 通过、6 失败，c5d1ba1 完整复跑 lifecycle 78/78 |
| 客户端单测（含在默认回归内） | 18/18 | 18/18 |

在仓库根目录使用各平台本机工具链。Windows 将 Python、Go 与 MinGW 的 bin 加入 PATH，另置 GOCACHE。Debian 从 GitHub 下载已公开的指定 SHA，在已有隔离路径复用 Cargo、Node 缓存，无 WSL 或交叉编译。两机使用 debug 动态库。下面的 python 在 Debian 为 python3，$LIB 为对应动态库路径，PROBE_LIB 取绝对目录。

```sh
cargo build --locked --offline -p atelier-client
cargo build --locked --offline -p atelier-client --example domain
python tests/ffi/build.py target/debug client/include
python tests/ffi/ownership.py "$LIB" client/include/atelier.h
PROBE_LIB="$PWD/target/debug" cargo test --locked --offline --test sdk_e2e -- --include-ignored --nocapture --test-threads=1
cargo test --locked --offline --test rust_sdk_e2e -- --ignored --test-threads=1
# Debian 定向复测
cargo test --locked --offline --test rust_sdk_e2e -- --ignored --test-threads=1 domain_events_reach sdk_handler_terminal_receipts sdk_sessions_cancel_running_stream
# 两机首轮默认回归
cargo test --locked --offline --no-fail-fast -- --test-threads=4
# Windows
cargo test --locked --offline --test lifecycle -- --test-threads=1 invocation:: runtime_queries_finish
cargo test --locked --offline --test reliability completed_durable_history_keeps_results_on_disk_without_live_identity_growth
cargo test --locked --offline --no-fail-fast -- --test-threads=2
cargo test --locked --offline --test lifecycle lifecycle_receipts_and_logger_correlate_faults_after_detach
# Debian
cargo test --locked --offline --test lifecycle -- --test-threads=1 invocation::
cargo test --locked --offline --test lifecycle -- --test-threads=1 invocation::cli_and_domain_ipc
cargo test --locked --offline --test lifecycle -- --test-threads=2
```

Windows 手工设置 `ATELIER_GENERATE_HEADER=1` 后用上述客户端构建命令刷新头文件。`rustfmt --edition 2021 --check client/build.rs client/src/abi.rs tests/ffi/direct.rs`、`gofmt -l tests/ffi/direct.go`、`node --check`（direct.js 和 nodejs/index.js）、`python -m compileall -q client/c4 domains tests/ffi` 及 `python scripts/check_docs.py` 用于格式、语法及链接检查。另从[两域示例](../current/examples/README.md)按顺序提取 Python 和 JSON 代码块，改用 Windows 的 python，通过独立控制管道挂载，调用 worker.echo 和 client.forward，均返回 completed 和 `{"echo":{"text":"hello"}}`。结束临时内核时出现 transport_closed，协作关闭另由五个独立进程验证。

## 首轮失败与修复

1. Windows 早期 9/12。阻塞的快照回调不能串行阻塞后续变更，客户端改为按序进入监听器，允许 deferred 结果异步完成。回归用例通过 fanout 断言逐项失败、成功、本地超时和结果释放，并读取测试内核的持久审计确认迟到终态。Python 无法编码业务失败数据时保留编码错误。一次并发重链使用中的测试程序触发 LNK1104，进程退出后重新编译通过。
2. 双平台 10/12 时两个 Node 故障注入测试均超时。回溯定位到 JS 的 process.exit 没有在运行中的原生调用期间完成退出。改为仅在主动崩溃输入时对该测试子进程自身发 SIGKILL，原有监督器、故障回执、账本和资源释放断言不变。
3. 两机默认回归中六个 CLI 用例的对照进程未写出结果。启动钩子创建的独立 asyncio 任务继承了随钩子返回失效的 scope。显式用独立上下文启动任务，让请求使用域句柄。测试从真实回执监听器队列取四阶段记录并对照消息 ID 和 CLI 终态。Windows 另有一次并发注册超时及一次账本 resident_records 计数差异（0 与 1）。未改变内核实现、超时或测试判据，两个用例均单独或在定向分组复跑通过。
4. Debian c5d1ba1 的 invocation 组复测 11/12，一项在建连阶段未找到控制套接字，单跑通过，随后 lifecycle 整组通过 78/78。Windows c5d1ba1 的 lifecycle 为 73/74，diagnostics.rs:45 等待关联日志超时，单跑 1/1（6.41 秒）。这些重跑不证明时间敏感用例在所有负载下稳定。

默认测试总数按顶层测试结果统计，排除子进程重复输出的 1 项 owner_process_fixture。默认忽略 24 项中，已显式执行 13 项进程和契约测试，6 项由父测试调用的子进程夹具，另 5 项为可选测量。

## 既有证据和未执行项

- 旧 [Windows 1.0](issue-96-windows.txt)、[Windows 1.1](issue-96-callbacks-windows.txt)及[托管任务失败摘录](issue-96-hosted-history.txt)保留。历史[首轮](https://github.com/CurioForges/Kernel/actions/runs/52601935096)暴露干净构建缺动态库，已显式构建。[第二轮](https://github.com/CurioForges/Kernel/actions/runs/52602688591) Linux ARM64 通过，Linux x64 的注册查询时序后来修正。[第三轮](https://github.com/CurioForges/Kernel/actions/runs/52604964417) Linux 两架构通过，macOS ARM64 取消。历史 macOS 有旧 Node 轮询路径 inactive context 与 Intel 并发注册超时。旧轮询路径已删除，未在 macOS 复验。历史 Windows x64 有控制管道连接失败，ARM64 有进程树超时和编译器问题。第三轮全局 CC 干扰 SQLite 构建，x64 出现 LNK2019，ARM64 缺 setjmp.h。本分支已撤下该环境覆盖和临时 push 触发器，平台工具链与分发交 #52。
- 本轮按业主限定未发起六平台任务、完整发布包或其他架构验证。只报告本机原生证据。未跑手工大载荷扩展、性能基准和发布流程。未迁移实际产品域、实施 #97、修改其他仓库、合并或发布。#71 最终对齐随既定文档与 Skill 阶段进行。草稿保持 draft，[待审 PR 的 Linux x64 快检](../../.github/workflows/kernel-pr-tests.yml)由原工作流在进入待审状态时执行。
