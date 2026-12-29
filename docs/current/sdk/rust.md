# Rust Domain SDK
独立 Cargo crate，单层 AtelierDomain、snake_case、Tokio 异步；不链接内核私有实现。

## 安装
从 [v0.0.9 发行页](https://github.com/CurioForges/Kernel/releases/tag/v0.0.9) 下载 `atelier-sdk-0.0.9.crate` 并核对 SHA-256。在域的 Cargo 项目中执行 `tar -xzf atelier-sdk-0.0.9.crate`，再声明 `atelier-sdk = { path = "atelier-sdk-0.0.9" }`。路径相对于使用方的 Cargo.toml。这不是 crates.io 安装项。开发时需要 Rust/Cargo，运行编译后的业务域无需额外语言运行时；单域进程规格的 `command` 指向可执行文件。

以下示例使用包含处理器契约的内核和 SDK，另需 `serde_json = "1"` 和 `tokio = { version = "1", features = ["macros", "rt-multi-thread"] }`。

```rust
use atelier_sdk::AtelierDomain;
use serde_json::json;
#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let d = AtelierDomain::new("order");
    d.handler("echo", json!({
        "purpose": "Echo JSON",
        "version": 1,
        "messages": [{
            "message_type": "echo",
            "params_schema": {"const": {}},
            "data_schema": true,
            "result_schema": {"type": "object", "required": ["echo"]},
            "example": {"params": {}, "data": {"text": "hello"}, "result": {"echo": {"text": "hello"}}}
        }]
    }), |msg| async move { Ok(json!({"echo": msg.data})) });
    d.run().await?;
    Ok(())
}
```


## 存储聚合（开发分支，未随 v0.0.9 发布）

使用配套开发版内核和 SDK，沿用现有查询入口。Rust 直接传入 JSON 参数。显式传入的分页参数由内核拒绝。见[精确聚合](../capabilities/storage-query-pagination.md#精确聚合开发分支未发布)。

~~~rust
let result = domain.storage_query(serde_json::json!({"domain":"verifier","category":"page","filter":{"rank":10},"aggregate":"count"})).await?;
~~~

## 原子数据关联

用 `run_with_associations` 传入本域 `StorageAssociationDeclaration`，在 Ready 前注册 `on_ready_result` 获取结果。有关查询和条件写入参数，请见[原子数据关联](../capabilities/atomic-data-associations.md#sdk)。

## 存储查询分页

查询返回本页 items 和 next_cursor。续页沿用相同查询参数，并将 next_cursor 原样传入 cursor。完整参数与错误语义见[排序与游标分页](../capabilities/storage-query-pagination.md)。

~~~rust
let page = domain.storage_query(serde_json::json!({
    "category": "jobs", "limit": 20, "page": true, "cursor": null,
    "order_by": {"column": "data", "key": "finished_at", "type": "integer", "direction": "desc"}
})).await?;
~~~

## API
run/run_with/shutdown/bindings；handler(name, contract, f)；send/send_many/request；wait_result/wait_results/forget_result/report_receipt；on_*；storage_*；query_*；supervisor_*；subscribe_*/unsubscribe_*；notify/log；stats。request 成功时返回完整 `completed` 回执，直接使用契约内权威结果 data；基础设施方法返回 data；Option<Duration> 的 None 不设置默认超时；DomainExecutionFailed(Value) 原样传递业务失败。

`wait_results` 按输入顺序返回 `Vec<Result<Receipt>>`，单项超时后可用同一 ID 再调 `wait_result`。`storage_insert` 始终显式接收 `upsert: bool`。直接调用原生 `StorageInsert` 时，省略 JSON 参数 `upsert` 等同于 `true`。

在滚动更新或托管端口场景下，`run_with` 等待 `on_start` 完成再报告应用就绪。无需初始化时可用 `run`。详见 [启动握手](../protocol/SDK_CONTRACT.md#application-startup-handshake)。

## C4
Rust 不拦截 std::fs/tokio::fs，Drop 不自动归档。持久业务文件通过 write_vfs 或 new_staging_file + put_object（先 flush、关闭句柄再等待归档回执）；open_vfs/get_object/list_objects/delete_object 使用同一内核索引。file_reference 构造 __atelier_file__ 标记，open_file_reference 显式解析为只读原生句柄。收到归档成功回执后直接使用结果；未收到终态或终态明确报告结果未知时，保留暂存路径并对账，不盲重试。Python/Node 行为不变。详见 [SDK README](../../../sdk/rust/README.md)。

## 静态检查
`atelier-kernel --check <域目录>` 使用 syn 检查 Rust 域源码。Rust 原生文件 API 即使传入 `vfs://` 也不能自动归档。覆盖规则、合法原生资源声明及分析限制见[域源码静态检查](../operations/cli.md#域源码静态检查开发分支未随-v009-发布)。

## 验收
[v0.0.9](https://github.com/CurioForges/Kernel/releases/tag/v0.0.9) 已公开发行 SDK crate 和校验文件。支持的运行包平台见[分发指南](../operations/GITHUB_DISTRIBUTION.md)；实机测试范围以对应验收记录为准。

## 流式结果（开发分支）

调用 `request` 时可用 `RequestOptions::default().on_chunk(...)` 设置逐增量异步闭包。闭包完成后，SDK 才释放下一帧额度。处理器使用 `emit_stream` 并可通过 `msg.wait_cancelled()` 等待协作停止信号。

会话双方订阅后，调用方可用 `open_session` 开启，通过同一 `request` 的 `RequestOptions::in_session` 提供会话 ID，再用 `close_session` 结束。 [会话与流式契约](../protocol/SDK_CONTRACT.md#handler-sessions-development)

## Handler discovery

The SDK defaults to full business contracts. To list summaries for both business and built-in targets:

```rust
let directory = domain.query_handlers(json!({"view":"directory","scope":"all"})).await?;
```

Pass `target` for an exact address and `view: "full"` for its complete contract. Filters use the kernel field names, including `message_type` and `include_inactive`. See [query parameters, response shapes and errors](../protocol/SDK_CONTRACT.md#handler-discovery). Built-in descriptions refer to native SDK/IPC facilities. Discovery never runs examples.

## Handler periods

`domain.period("name", async { ... }).await` observes one directly nested period in an active handler. Names are nonempty ASCII letters, digits, hyphens or underscores. Sends and dedicated log frames use the current native task context. For independently scheduled work use `domain.capture_context() and CausalContext::run` to capture the active context explicitly. Capturing a context does not extend the handler lifetime. Once the handler has exited, ordinary communication continues and its expired context is not a verified parent. The message still has only one direct message parent, including when its submission originated inside a period. Use [QueryLogs](../capabilities/log-query-pagination.md#message-and-period-observations) for the recorded evidence.
