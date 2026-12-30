# #96 统一客户端与 ABI 1.1 历史开发和验收记录

> 本文仅保留 1.1 当时的命令、接口与结果。最新决策取消轮询接口并将本地验收限定为 Windows 与原生 Linux。见 [ABI 2.0 交付记录](issue-96-abi2.md)和[托管运行失败摘录](issue-96-hosted-history.txt)。

[工单](https://github.com/CurioForges/Kernel/issues/96) · [原草稿 #102](https://github.com/CurioForges/Kernel/pull/102) · [接口契约](../current/protocol/CLIENT_ABI.md) · [生成头文件](../../client/include/atelier.h) · [Windows 输出摘录](issue-96-callbacks-windows.txt)

## 施工边界

基线为 `2b9210fd0e5182132421c30b323e78f2e011d67a`，原草稿头为 `250a32191d7c80f58f71e9b5af730c67af8915a4`。保留 `59ae376385bd955c1bfccc28a81c8450806d9443` 的 [ABI 1.0 记录](issue-96-verification.md)与[旧实测输出](issue-96-windows.txt)。本轮实现提交为 [52ba708b7c956c688faeb0c48a93fef06b12b6cc](https://github.com/CurioForges/Kernel/commit/52ba708b7c956c688faeb0c48a93fef06b12b6cc)。

按业主的[公共接口重写](https://github.com/CurioForges/Kernel/issues/96#issuecomment-8194436329)、[九项设施与自描述](https://github.com/CurioForges/Kernel/issues/96#issuecomment-8194468956)、[正交参数](https://github.com/CurioForges/Kernel/issues/96#issuecomment-8194531617)、[示例边界](https://github.com/CurioForges/Kernel/issues/96#issuecomment-8194604750)及[最终范围纠正](https://github.com/CurioForges/Kernel/issues/96#issuecomment-8194626093)施工。产品业务域迁移完全排除在本工单施工和验收范围外。按[文件过渡决定](https://github.com/CurioForges/Kernel/issues/96#issuecomment-8173795037)和[Go 决定](https://github.com/CurioForges/Kernel/issues/96#issuecomment-8173870858)保留 C4 过渡钩子并以 cgo 直连，不建设独立 Go SDK。

## 谁负责什么

- [Rust 客户端](../../client/src/lib.rs)保持唯一 AK02 实现、消息关联、回执、取消、会话、信用、上下文与资源释放。进程隔离、端点认证、持久化、契约校验与缓存、路由和主管策略沿用内核职责。业务处理器返回数据或失败。内核仍裁决终态。
- [回调接口](../../client/src/abi/direct.rs)把处理器、事件和生命周期挂到同一客户端。每次进入外语回调产生临时作用域，由 Rust 保存消息与因果上下文，回调返回后回收。监听器按注册实例顺序接收消息。回调在阻塞线程池执行，允许重入。Node 以 Koffi 异步启动运行循环。宿主需要保留回调、管理本语言对象生命周期和异常转换。等待本事件循环时须使用非阻塞 FFI 调用。
- [基础接口](../../client/src/abi.rs)维护版本、句柄、输出所有权与异步操作表。`atelier_begin` 和原有轮询入口共用完成及取消逻辑。外语块消费失败中止流，只有消费成功才授予下一份信用。Rust 无法强制终止已执行中的外语代码。超时或取消不能证明远端未执行。
- [构建脚本](../../client/build.rs)解析两个 Rust 源文件和回调签名。`ATELIER_GENERATE_HEADER=1` 构建可更新头文件。单测比较生成结果，包测试比对头文件并对实际库解析全部 31 个函数。基础六个符号作为 ABI 1.0 的低层接口保留，直接回调路径不需要轮询、回调编号或显式回复。
- [示例](../../domains)仅保留 FFI 声明、所有权转换、契约和示例逻辑，移除旧的本地泵、回调路由、手动关联、上下文转发和回复。`--init` 使用同一套示例。原官方 Python、Node 包、独立 Rust 发布入口、安装器、注册表和包工作流的[移除清单与原接口逐项映射](issue-96-migration.md)继续适用。测试夹具不进入运行包。文件拦截、ESM 适配和显式暂存继续按 [C4](../current/protocol/CLIENT_ABI.md#c4) 使用。#97、#52、#71 的最终对齐、终审和发布仍各自独立。

## 能力映射

`atelier_describe(scope)` 在连接内调用 `QueryHandlers`，选择 `scope=builtin`、`view=full`。每一行保留原始契约并关联导出方法。用途、操作、参数和数据的类型、必填项、样例、结果、事件与协议取自正在运行的内核。返回对象还包含生成的 C 声明、所有权、参数缺省、错误及事件映射。通用形态为 `method(scope, operation, input)`，无输入传 NULL。只有 `domain_message` 操作按消息调用，事件通过监听器接收，日志帧通过 `atelier_log` 发送。

| 设施 | 直接入口 | 五个独立进程各自调用 | 其余能力按实时契约发现 |
|---|---|---|---|
| kernel.registry | `atelier_registry` | QueryHandlers | 注册、注销，运行时自动注册 |
| kernel.storage | `atelier_storage` | StorageQuery | 写入、更新、删除、关联查询与对象操作 |
| kernel.logger | `atelier_logger` | QueryProgress | 日志查询、日志订阅与退订 |
| kernel.telemetry | `atelier_telemetry` | SubscribeTelemetry | 指标消息、遥测事件与退订 |
| kernel.notify | `atelier_notify` | SubscribeNotify | 通知消息、通知事件与退订 |
| kernel.runtime | `atelier_runtime` | QueryRuntime | 域装配查询 |
| kernel.observer | `atelier_observer` | SubscribeObserver | 观察查询、快照、变更与退订 |
| kernel.events | `atelier_events` | SubscribeDomainEvents | 代际事件与退订 |
| kernel.supervisor | `atelier_supervisor` | StopDomain，目标为测试专用的不存在域 | 启动、更新、重启与停止 |

| 共性用途 | 接入方式 |
|---|---|
| 建立域、发布契约、启动与关闭 | `atelier_open`、`atelier_handler`、`atelier_on`、`atelier_run`、`atelier_bindings`、`atelier_shutdown`、`atelier_close` |
| 处理器结果与内存 | NULL 成功空值、`atelier_ok`、`atelier_fail` 或转交原有结果指针。未转交的每个输出由 `atelier_free` 释放一次 |
| 业务调用、并发与因果 | `atelier_request` 返回完整回执，`atelier_fanout` 有序返回逐目标结果。`atelier_begin` 配合 `atelier_cancel`。当前作用域传给 `atelier_period`、`atelier_log` 或嵌套调用 |
| 会话与流 | `interaction_mode` 默认为 ordinary，可选 session。`result_mode` 默认为 single，可选 stream。会话信息按 `session` 分组，流式消费使用 chunk 回调。生产者调用 `atelier_emit` 和 `atelier_wait_cancelled` |
| 显式保留消息 ID、后续等待、遗忘、统计、暂存与文件引用 | [低层操作表](../current/protocol/CLIENT_ABI.md#operation-reference)中的 `send`、`wait_result`、`wait_results`、`forget_result`、`stats`、`new_staging_file`、`file_reference` 等继续有效 |

## 证据分层

1. [独立进程测试](../../tests/cases/sdk/native.rs)将同一契约注入 [Python](../../tests/ffi/direct.py)、[Node](../../tests/ffi/direct.js)、[C](../../tests/ffi/direct.c)、[Go](../../tests/ffi/direct.go)、[Rust](../../tests/ffi/direct.rs)。每个进程自行注册和启动，调用九项方法，取真实自描述，接收事件，处理两轴四组合并嵌套调用。共同的 Python 调用方逐一比较实时目录、声明与符号，检查块、会话关闭和日志祖先。Python 自调用另验端口读取、周期、日志、扇出、异步取消与生产者取消通知。最后各进程执行协作关闭、关闭钩子和释放，由独立标记确认。C 与 Rust 仅解析固定测试输入。
2. [包验证](../../tests/ffi/distribution.py)先启动解压后的内核，另以本次源码的内核集成测试加载解压库。原探针针对 4 个示例域各执行 16 次并发调用，三种编译语言共核对 192 条四阶段嵌套结果和 33 次更新。原契约套件覆盖 Python、Node FFI 与内部 Rust 示例，另有外部 Rust 直连。
3. [补充输入驱动](https://github.com/CurioForges/Kernel/blob/956be772dcfa8f90bc599e9e306e6a3d6ba5b380/tests/ffi/python/native_vectors.py)使 C、Go、Rust 可执行程序分别接替旧回归向量中的 Python 客户端调用。实际端点和动态库在各自可执行程序内，Python 经标准输入输出提供测试向量并断言。每轮包含 Python 进程用例和 11 项适用契约，跳过仅针对内部 Rust 示例的端口用例。这些结果与五语言直接回调证据分列。未把每一条负向向量分别重写成五套独立应用。


## 复现与实测

Windows 本地为 2026-12-30 UTC+8，系统 build 26300 AMD64，Rust 1.97.1 x86_64-pc-windows-msvc、Python 3.11.15、Node 24.13.0、Koffi 2.16.4、MinGW GCC 15.2.0、Go 1.27.5 windows/amd64，启用 cgo。以下命令从仓库根运行，Go、GCC 和 Python 已在 PATH，使用独立的测试目录和工作区内的构建缓存。原生进程和硬链接测试在 Windows 进程沙箱外运行。使用新暂存目录创建本地 0.0.10 运行包，未发布。

```sh
cargo build --locked --offline -p atelier-client
cargo test --locked --offline -p atelier-client
cargo build --locked --offline -p atelier-client --example domain
cargo test --locked --offline --no-fail-fast -- --test-threads=4
cargo build --locked --offline --release
target/release/atelier-kernel.exe --check domains
python ci/github_distribution.py bundle windows-x86_64
python tests/ffi/distribution.py windows-x86_64
python -m unittest discover -s ci/tests -v
python scripts/test_docs_snapshot.py
python scripts/check_docs.py
python -m compileall -q domains tests/ffi
node --check tests/ffi/direct.js
node --check domains/demo.js
rustfmt --edition 2021 --check client/build.rs client/src/abi.rs tests/ffi/direct.rs tests/ffi/probe.rs
rustfmt --edition 2024 --check tests/cases/sdk/native.rs
gofmt -l tests/ffi/direct.go tests/ffi/probe.go
```

解包用例设置 `PROBE_LIB` 为解压目录，`ATELIER_CLIENT` 为其中的平台库路径。下列命令由 `distribution.py` 调用。最后两项对每个 `NATIVE_VECTOR` 路径分别执行一次，`NATIVE_REPORT` 指向本轮的独立操作记录。

```sh
python tests/ffi/ownership.py <library>
python scripts/smoke_runtime.py <kernel>
python tests/ffi/build.py <directory> <directory>/include
cargo test --locked --test sdk_e2e -- --include-ignored --test-threads=1 --nocapture
cargo test --locked --test rust_sdk_e2e -- --ignored --test-threads=1
cargo test --locked --test sdk_e2e python:: -- --test-threads=1
cargo test --locked --test rust_sdk_e2e -- --ignored --skip rust_managed_ports --test-threads=1
```

### Windows 本机输出

- `52ba708` 的客户端单测 18 项通过，工作区 327 项通过、0 失败、24 忽略。计数扣除子进程 `owner_process_fixture` 自己打印的 1 项成功。24 项中 13 项在包验证显式运行，6 项由父测试调用的子进程夹具，5 项可选性能测量未运行。
- 对解压库执行全部声明解析，错误输入、版本不匹配、异步结果、空释放、释放后句柄、关闭后仍可读取的输出、32 轮生命周期和 256 次并发关闭等待均通过。初始化、变体检查、注册、四阶段消息、恢复及持久日志通过。强制清理测试进程会出现端点断连输出，五个独立进程的协作关闭另有标记实证。
- 包集成 3/3、显式契约 12/12。Go、C、外部 Rust 分别通过 1/1 和 11/11，每种程序记录到 43 类操作响应。响应统计包括错误路径，不能解释为每个方法的每个参数已穷举。操作名、平台包和动态库 SHA-256 见[原始摘录](issue-96-callbacks-windows.txt)。文件内 `b1618` 前缀区分路径修复后的重跑，其余为 `52ba708` 对应实现的本地运行。
- `--check domains` 扫描 7 个文件，0 违反。将[两域示例](../current/examples/README.md)的两个 Python 和两个 JSON 代码块分别写入临时目录，Windows 使用 `python`，启动独立内核并通过控制管道接入。`worker.echo` 和 `client.forward` 都返回 `{"echo":{"text":"hello"}}`。下载回归 5 项、文档快照 3 项、文档检查与所列语法和格式检查通过。[站点预览](https://github.com/CurioForges/Kernel/actions/runs/52601941024)验证了旧 C4 锚点修复。
- 本地调试中，单独从裸 release 目录加载库时缺少 C4 钩子，完整包复测已通过。某次重编译与正在执行的示例进程争用 `domain.exe` 导致 LNK1104，退出后重建成功。因果查询断言等待日志索引可见，最长 5 秒，仅限测试，不影响客户端行为。

### 原生运行记录

[首轮](https://github.com/CurioForges/Kernel/actions/runs/52601935096)在干净机器发现测试依赖 `target/debug/deps` 下不保证存在的动态库。本地旧产物掩盖了问题。[b1618fc6adeb84e3a0194b4b85afaa7bdcc032c0](https://github.com/CurioForges/Kernel/commit/b1618fc6adeb84e3a0194b4b85afaa7bdcc032c0)显式构建客户端，测试和示例默认加载 `target/debug` 的导出文件。包测试仍以解压目录为准。[第二轮](https://github.com/CurioForges/Kernel/actions/runs/52602688591)在工作区测试失败时仍运行包测试，保留原失败退出码。原生任务使用 [workflow 中的命令](../../.github/workflows/native-client.yml)，含 `npm install --no-save --ignore-scripts koffi@2.16.4` 和 `cargo test --locked --no-fail-fast`。

[90ebfebf3fe1e26e439bc8dcb6ff89589aa48c8c](https://github.com/CurioForges/Kernel/commit/90ebfebf3fe1e26e439bc8dcb6ff89589aa48c8c) 仅调整示例。将风控定时器放回启动回调，在关闭回调停表，异步提交并记录失败。用临时控制管道挂载 order、risk、inventory，通过 `call risk.set_auto_traffic` 禁用后间隔 4 秒查询两次 `call risk.audit '{}'`，计数均为 0。启用并等待 7.3 秒后计数为 2。Windows 重新构建、打包与解压，重跑所有权、`smoke_runtime.py` 和 `sdk_e2e -- --include-ignored`，3/3 通过，包括五语言直调与协作关闭。复用针对同一头文件和库编译的探针。`sample11f.log` 对应的 DLL 与 `b1618pack.log` 的 SHA-256 相同，包哈希随示例内容变化。

Windows 在 `b1618fc` 复跑工作区仍为 327 通过、0 失败、24 忽略。解压包 3+12 项和三轮 1+11 项均通过。在 `90ebfeb` 解压包额外启动一个隔离的临时 ctypes 测试域，通过 `call worker.check --envelope` 分别发送 fail 和 read。首次回调保存作用域编号并返回 `atelier_fail`，终态为 `execution_failed` 且错误对象原样保留。第二次通过 `atelier_bindings` 访问已返回的旧作用域得到 `client_closed`。见 `negative11.log` 摘录。

第二轮 Linux x86_64 包验证通过，工作区的 CLI 发现夹具在异步注册完成前查询而得到空目录。Windows ARM64 的预装 GCC 无法链接 ARM64 DLL，且两项进程树测试未在 20 秒内取得孙进程 PID。[956be772dcfa8f90bc599e9e306e6a3d6ba5b380](https://github.com/CurioForges/Kernel/commit/956be772dcfa8f90bc599e9e306e6a3d6ba5b380) 只修正测试与原生验收环境。发现夹具等同一消息 ID 的注册终态，原断言保留。Windows 单跑 `cargo test --locked --offline --test lifecycle discovery_cli_projects_the_same_contracts_offline_and_through_control` 通过。[第三轮](https://github.com/CurioForges/Kernel/actions/runs/52604964417) 使用 `--test-threads=4`，Windows ARM64 的 C 与 cgo 使用 [LLVM-MinGW 20261215 原生工具](https://github.com/mstorsjo/llvm-mingw/releases/tag/20261215)。没有改变内核生命周期、进程树实现或测试超时。
