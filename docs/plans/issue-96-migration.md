# #96 客户端能力与移除清单

[验收记录](issue-96-abi2.md) · [公开调用契约](../current/protocol/CLIENT_ABI.md) · [原始契约](https://github.com/CurioForges/Kernel/blob/250a32191d7c80f58f71e9b5af730c67af8915a4/docs/current/protocol/SDK_CONTRACT.md) · [移除前的入口清单](https://github.com/CurioForges/Kernel/blob/956be772dcfa8f90bc599e9e306e6a3d6ba5b380/client/src/abi.rs)

## 原有能力去向

下表中函数省略 `atelier_` 前缀。原 Python、Node.js 和 Rust 的同义操作共用一行。升级时同时替换动态库、生成声明和调用代码。按[业主决定](https://github.com/CurioForges/Kernel/pull/102#issuecomment-8204388982)移除 `atelier_call`、`atelier_next` 及通用 JSON op 请求。按[统一结果回调决定](https://github.com/CurioForges/Kernel/pull/102#issuecomment-8204538751)撤下分离式等待步骤。保留 AK02、双端点认证、持久准入、处理器契约校验、业务排序和故障语义。

| 原有接口或能力 | 2.0 调用与职责 |
|---|---|
| 域声明、注册、处理器、reply、手动 report_receipt | `open`、`handler`、`run`。回调返回 `ok`、`fail` 或 NULL，异步用 `defer` 与 `finish`。客户端生成回执，内核校验并持久化 |
| 启动和退出钩子、端口、统计、释放 | `run` 的 start / close、`bindings`、`stats`、`shutdown`、`close`、`free` |
| send、send_many、request、wait_result(s)、forget_result、cancel | `request` 返回回执，`begin` 返回操作 ID 并回调结果，`cancel` 取消操作，`fanout` 逐目标按序返回成功或错误。客户端关联并清理等待，超时不推断业务失败 |
| open_session、会话内调用、close_session | 请求 body 的 `session` 组合 operation 与 session_id。使用原有 SessionClose 消息 |
| emit_stream、wait_cancelled、消费信用 | `emit`、`wait_cancelled` 与请求的 chunk 回调。成功消费后再给信用 |
| 事件分发、回执监听 | `on` 绑定各事件，先绑定后订阅。回调按到达顺序进入，异步完成互不阻塞 |
| capture_context、release_context、period | 回调 scope 自动携带因果，`capture` / `release` 跨任务传递。`period` 或 `begin_period` 管理阶段 |
| query_handlers、公开发现 | `registry` 查询业务或内置契约。`describe` 在真实内置契约上附加导出方法、声明及调用语义 |
| storage_insert / update / delete / query、分页、聚合、storage_association_query | `storage` 及原 Storage 消息，保留参数、写入选项、预期修订。关联声明在 run 选项中，事件 `ready_result` |
| 日志、进度、query_logs、query_progress、日志订阅与退订 | `log` 写入，`logger` 查询、订阅与退订，事件 `log` |
| 遥测及订阅与退订 | `telemetry`，事件 `telemetry` |
| 通知及订阅与退订 | `notify`，事件 `notify` |
| query_runtime | `runtime` |
| query_observer、观察订阅与退订 | `observer`，事件 `observation` |
| 域事件订阅与退订 | `events`，事件 `domain_event` |
| supervisor_start / stop / restart / update | `supervisor` 及原 StartDomain、StopDomain、RestartDomain、UpdateDomain |
| staging、put_object、get_object、list_objects、delete_object、file_reference、读写 | `new_staging_file`、原生文件 I/O、`put_object`、`storage` 的 StorageObjectGet / List / Delete、`file_reference`。Python 和 Node 保留 #97 过渡钩子 |

## Client integration

Use the matching runtime library and [direct API](../current/protocol/CLIENT_ABI.md#direct-callbacks). Supply a complete contract and callable to `atelier_handler` and register events with `atelier_on`. Start `atelier_run` with optional startup and close callbacks. Use the scope passed to each callback for nested work. Return a result or a failure. The Rust client owns event dispatch, acknowledgements, causal routing and completion. See the [two-process example](../current/examples/README.md) and [native compile commands](../../tests/ffi/build.py). Close native staging files before publication. Preserve the transition hooks pending #97.

## Migration and deletion inventory

- The in-tree order, inventory, risk, sensor hub and generated samples now register native callbacks. `--init` writes a sample, ctypes declarations and a spec pointing to the sibling runtime library. Existing files remain untouched. Reconfigure the library path if relocating a generated variant.
- Moved the Rust client and its test examples under `client/`, disabled package publishing and removed language-specific offline description code. Removed the Python/Node SDK packages, parallel production IPC implementations, package metadata, builders, language package tests and installation probes. Kept the file-only Python/Node hooks and ESM loader. The raw frame fixture under `tests/ffi` exists solely for protocol fault injection.
- Removed `src/sdk_cli` and its dispatcher, installer tests and archive/toolchain-only dependencies. Removed SDK registry staging and publishing scripts, associated tests, package workflows and current per-language installation pages. Frozen release docs and already published artifacts remain historical records.
- The distribution scripts stage the platform library, generated header, hooks and example domains with the kernel. The existing release inventories and triggers remain separate from the manually selected six-target validation workflow. The old test imports under `tests/ffi` are regression drivers excluded from runtime packages and never used by product domains.
- No separate Go package, no replacement IPC stack, no #97 mount or interception removal. No external product repository was changed. The in-tree examples illustrate the interface. #71 final skill/document alignment, independent review and release remain separate.

## Verification

The old polling probes (`probe.c`, `probe.go`, `probe.rs` and `python/native_vectors.py`) were retired with the polling ABI. All five independent consumers use `tests/ffi/direct.*`. See [the current run record](issue-96-abi2.md) for commands, host, evidence and outstanding checks.
