# Python SDK

Atelier Kernel 的官方 Python 域 SDK：**单层 `AtelierDomain`**、全异步、15 项能力，无门面类、无 `_async` 别名、无同步版。

包位置：`sdk/python`（`atelier_sdk`）。Node 端见 [nodejs.md](nodejs.md)，跨语言语义见 [../SDK_CONTRACT.md](../protocol/SDK_CONTRACT.md)。

开发分支的 `atelier-kernel --check` 使用内置 Ruff AST 检查 Python 导入、专用环境键和已知文件调用，并报告解析失败。详见[域源码静态检查](../operations/cli.md#域源码静态检查开发分支未随-v009-发布)。

## 安装

从 [同版本发行页](https://github.com/CurioForges/Kernel/releases/tag/v0.0.9) 下载 wheel 并核对 SHA-256。源码安装可在仓库根目录运行 `python -m pip install ./sdk/python`。

```bash
python -m pip install ./atelier_sdk-0.0.9-py3-none-any.whl
```


## 存储聚合（开发分支，未随 v0.0.9 发布）

使用配套开发版内核和 SDK，沿用现有查询入口。聚合时 SDK 省略默认 limit。显式传入的分页参数由内核拒绝。见[精确聚合](../capabilities/storage-query-pagination.md#精确聚合开发分支未发布)。

~~~python
result = await domain.storage_query(domain="verifier", category="page", filter={"rank": 10}, aggregate="count")
~~~

## 原子数据关联

用 `run_async(storage_associations=...)` 传入本域位置，在 Ready 前注册 `on_ready_result` 获取关联结果。有关启动声明、查询和条件写入参数，请见[原子数据关联](../capabilities/atomic-data-associations.md#sdk)。

## 存储查询分页

查询返回本页 items 和 next_cursor。续页沿用相同查询参数，并将 next_cursor 原样传入 cursor。完整参数与错误语义见[排序与游标分页](../capabilities/storage-query-pagination.md)。

~~~python
page = await domain.storage_query(
    category="jobs", limit=20, page=True, cursor=None,
    order_by={"column": "data", "key": "finished_at", "type": "integer", "direction": "desc"},
)
~~~

## 最小示例

以下示例使用包含处理器契约的内核和 SDK。

```python
import asyncio
from atelier_sdk import AtelierDomain

domain = AtelierDomain("order")

@domain.handler("create", {
    "purpose": "创建订单并写入本域存储",
    "version": 1,
    "messages": [{
        "message_type": "CreateOrder",
        "params_schema": {"const": {}},
        "data_schema": {"type": "object", "required": ["id"], "properties": {"id": {"type": "string"}}},
        "result_schema": {"const": {"ok": True}},
        "example": {"params": {}, "data": {"id": "demo-1"}, "result": {"ok": True}},
    }],
})
async def on_create(msg):
    await domain.storage_insert(msg.data["id"], "sales_order", msg.data)
    return {"ok": True}

asyncio.run(domain.run_async())
```

## 15 项能力

| # | 能力 | 方法 |
| :--- | :--- | :--- |
| 1 | 生命周期 | `run_async(on_start=, on_close=)` / `shutdown()` |
| 2 | 注册处理器 | `handler(name, contract)` |
| 3 | 发消息 | `send(targets, message_type, params, data)` → 消息 id |
| 4 | 请求-响应 | `request(target, ...)` → **完整 `completed` 回执**（直接消费其中的权威业务载荷 `receipt["data"]`）；`target` 只接受单个字符串；非 `completed` 抛 `DomainRequestError` |
| 5 | 等待/遗忘 | `wait_result` / `wait_results` / `forget_result` |
| 6 | 上报回执 | `report_receipt(message_id, target, status, data)` |
| 7 | 事件回调 | `on_receipt` / `on_log` / `on_notify` / `on_observation` / `on_telemetry` |
| 8 | 本域存储 | `storage_insert` / `storage_update` / `storage_delete` / `storage_query` |
| 9 | 查询 | `query_logs` / `query_handlers` / `query_runtime` / `query_observer` / `query_progress` |
| 10 | 监督 | `supervisor_start` / `supervisor_stop` / `supervisor_restart` / `supervisor_update` |
| 11 | 订阅 | `subscribe_logs` / `subscribe_telemetry` / `subscribe_notify` / `subscribe_observer`（+ `unsubscribe_*`） |
| 12 | 通知 | `notify(level, message, title, details)` |
| 13 | C4 文件对象 | `enable_file_interception` / `put_object` / `get_object` / `delete_object` / `list_objects` |
| 14 | 日志 | `logger.debug/info/warn/error`；多状态用关键字参数：`phase=` / `ephemeral=` / `key=` / `frac=` / `waiting=` / `done=` / `state=` / `console_only=` |
| 15 | 端口 | `bindings`（`ATELIER_PORT_BINDINGS` 的解析结果） |

`wait_results` 并发等待已有消息 ID，按输入顺序返回完整成功回执或原等待异常。单项超时后可用同一 ID 再调 `wait_result`。`storage_insert` 省略 `upsert` 时允许不同消息覆盖同一记录，设为 `False` 时拒绝这种重复写入。

## 传输

SDK 构造时连接内核为该代际准备的两条单向端点，域代码不需要关心传输细节：

| 变量 | 方向 |
| :--- | :--- |
| `ATELIER_IPC_IN` | 内核 → 域（域只读） |
| `ATELIER_IPC_OUT` | 域 → 内核（域只写） |

Windows 用命名管道（文件 API），Unix 必须 `socket.connect()`。细节见 [命名端点传输](../capabilities/transport.md)。

在滚动更新或托管端口场景下，SDK 等待 `on_start` 完成再报告应用就绪。详见 [启动握手](../protocol/SDK_CONTRACT.md#application-startup-handshake)。

## C4 虚拟文件

```python
domain.enable_file_interception()          # 把 vfs:// 映射到平铺 object_id 文件
with open("vfs://out/clip.mp4", "wb") as f:
    f.write(payload)
meta = await domain.get_object("out/clip.mp4")   # 文件对象：size / file_type / physical_path
```

消息里放文件对象时，SDK 自动编码为 `{"__atelier_file__": {"owner", "virtual_path"}}`，接收方按逻辑路径解析回可读句柄。

## 版本

内核与三语言 SDK 同版发布；改动须核对 [公共契约](../protocol/SDK_CONTRACT.md) 与 Python、Node.js、Rust 的实现。

## 流式结果（开发分支）

调用 `request` 时可传入 `on_chunk`。同步回调返回或异步回调完成后，SDK 才释放下一帧额度。处理器使用 `emit_stream`，并可通过 `msg.wait_cancelled()` 等待协作停止信号。

会话双方订阅后，调用方可用 `open_session` 开启，通过同一 `request` 传入 `session={"operation": "call", "session_id": session_id}`，再用 `close_session` 结束。 [会话与流式契约](../protocol/SDK_CONTRACT.md#handler-sessions-development)

## Handler discovery

The SDK defaults to full business contracts. To list summaries for both business and built-in targets:

```python
directory = await domain.query_handlers(view="directory", scope="all")
```

Pass `target` for an exact address and `view: "full"` for its complete contract. Filters use the kernel field names, including `message_type` and `include_inactive`. See [query parameters, response shapes and errors](../protocol/SDK_CONTRACT.md#handler-discovery). Built-in descriptions refer to native SDK/IPC facilities. Discovery never runs examples.

## Handler periods

`with domain.period("name"):` observes one directly nested period in an active handler. Names are nonempty ASCII letters, digits, hyphens or underscores. Sends and dedicated log frames use the current native task context. For independently scheduled work use `domain.capture_context()` to capture the active context explicitly. Capturing a context does not extend the handler lifetime. Once the handler has exited, ordinary communication continues and its expired context is not a verified parent. The message still has only one direct message parent, including when its submission originated inside a period. Use [QueryLogs](../capabilities/log-query-pagination.md#message-and-period-observations) for the recorded evidence.
