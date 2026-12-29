# Node.js SDK

Atelier Kernel 的官方 Node.js 域 SDK：**单层 `AtelierDomain`**、全异步、15 项能力，无门面类、无遗留别名。

包位置：`sdk/nodejs`（`atelier-sdk`）。Python 端见 [python.md](python.md)，跨语言语义见 [../SDK_CONTRACT.md](../protocol/SDK_CONTRACT.md)。

开发分支的 `atelier-kernel --check` 使用内置 JavaScript AST 检查 `.js`、`.mjs` 和 `.cjs` 域源码。适用规则、原生资产声明和分析边界见[域源码静态检查](../operations/cli.md#域源码静态检查开发分支未随-v009-发布)。

## 安装

从 [同版本发行页](https://github.com/CurioForges/Kernel/releases/tag/v0.0.9) 下载 tgz 并核对 SHA-256，再从业务项目目录安装。

```bash
npm install ./atelier-sdk-0.0.9.tgz
```


## 存储聚合（开发分支，未随 v0.0.9 发布）

使用配套开发版内核和 SDK，沿用现有查询入口。聚合时 SDK 省略默认 limit。显式传入的分页参数由内核拒绝。见[精确聚合](../capabilities/storage-query-pagination.md#精确聚合开发分支未发布)。

~~~js
const result = await domain.storageQuery({ domain: "verifier", record_id: "a", aggregate: "exists" });
~~~

## 原子数据关联

用 `runAsync({ storageAssociations })` 声明本域位置，在 Ready 前通过 `onReadyResult` 注册结果回调。有关查询和条件写入参数，请见[原子数据关联](../capabilities/atomic-data-associations.md#sdk)。

## 存储查询分页

查询返回本页 items 和 next_cursor。续页沿用相同查询参数，并将 next_cursor 原样传入 cursor。完整参数与错误语义见[排序与游标分页](../capabilities/storage-query-pagination.md)。

~~~js
const page = await domain.storageQuery({
  category: "jobs", limit: 20, page: true, cursor: null,
  order_by: { column: "data", key: "finished_at", type: "integer", direction: "desc" },
});
~~~

## 最小示例

以下示例使用包含处理器契约的内核和 SDK。

```js
const { AtelierDomain } = require("atelier-sdk");

const domain = new AtelierDomain("order");

domain.handler(
  "create",
  async (msg) => {
    await domain.storageInsert(msg.data.id, "sales_order", msg.data);
    return { ok: true };
  },
  {
    purpose: "创建订单并写入本域存储",
    version: 1,
    messages: [{
      message_type: "CreateOrder",
      params_schema: { const: {} },
      data_schema: { type: "object", required: ["id"], properties: { id: { type: "string" } } },
      result_schema: { const: { ok: true } },
      example: { params: {}, data: { id: "demo-1" }, result: { ok: true } },
    }],
  }
);

domain.run();
```

## 15 项能力

| # | 能力 | 方法 |
| :--- | :--- | :--- |
| 1 | 生命周期 | `runAsync({onStart, onClose})` / `run()` / `shutdown()` |
| 2 | 注册处理器 | `handler(name, fn, contract)` |
| 3 | 发消息 | `send(targets, messageType, params, data)` → 消息 id |
| 4 | 请求-响应 | `request(target, ...)` → **完整 `completed` 回执**（直接消费其中的权威业务载荷 `receipt.data`）；`target` 只接受单个字符串；非 `completed` 抛 `DomainRequestError` |
| 5 | 等待/遗忘 | `waitResult` / `waitResults` / `forgetResult` |
| 6 | 上报回执 | `reportReceipt(messageId, target, status, data)` |
| 7 | 事件回调 | `onReceipt` / `onLog` / `onNotify` / `onObservation` / `onTelemetry` |
| 8 | 本域存储 | `storageInsert` / `storageUpdate` / `storageDelete` / `storageQuery` |
| 9 | 查询 | `queryLogs` / `queryHandlers` / `queryRuntime` / `queryObserver` / `queryProgress` |
| 10 | 监督 | `supervisorStart` / `supervisorStop` / `supervisorRestart` / `supervisorUpdate` |
| 11 | 订阅 | `subscribeLogs` / `subscribeTelemetry` / `subscribeNotify` / `subscribeObserver`（+ `unsubscribe*`） |
| 12 | 通知 | `notify(level, message, title, details)` |
| 13 | C4 文件对象 | `enableFileInterception` / `putObject` / `getObject` / `deleteObject` / `listObjects` |
| 14 | 日志 | `logger.debug/info/warn/error`；多状态用 options：`{ phase, ephemeral, key, frac, waiting, done, state, console_only }`（字段名即 `LogRecord` 字段，snake_case） |
| 15 | 端口 | `bindings` |

`waitResults` 按输入顺序返回 `Promise.allSettled` 结果。`fulfilled` 的 `value` 是完整成功回执，`rejected` 的 `reason` 是原等待错误。单项超时后可用同一 ID 再调 `waitResult`。`storageInsert` 缺省 `upsert` 为 `true`，设为 `false` 时拒绝不同消息写入已有记录。

## 传输

| 变量 | 方向 |
| :--- | :--- |
| `ATELIER_IPC_IN` | 内核 → 域（域只读） |
| `ATELIER_IPC_OUT` | 域 → 内核（域只写） |

SDK 用 `net.createConnection(pipePath)` 连接（Windows 命名管道 / Unix domain socket），**不需要任何桥接子进程**。细节见 [命名端点传输](../capabilities/transport.md)。

在滚动更新或托管端口场景下，SDK 等待 `onStart` 完成再报告应用就绪。详见 [启动握手](../protocol/SDK_CONTRACT.md#application-startup-handshake)。

## C4 虚拟文件

```js
domain.enableFileInterception();
fs.writeFileSync("vfs://out/clip.mp4", payload);
const meta = await domain.getObject("out/clip.mp4");  // 文件对象：size / file_type / physical_path
```

- 运行时补丁覆盖 CommonJS 的 `fs` / `fs.promises`；
- ESM 命名导入（`import { writeFile } from "node:fs/promises"`）需要在域入口加
  `node --import atelier-sdk/vfs-loader.mjs domain.mjs`，由 `vfs-shim.mjs` 代理到同一个命名空间。

## 版本

内核与三语言 SDK 同版发布；改动须核对 [公共契约](../protocol/SDK_CONTRACT.md) 与 Python、Node.js、Rust 的实现。

## 流式结果（开发分支）

调用 `request` 时可传入 `onChunk` 和 `AbortSignal`。SDK 等待增量回调完成后再释放下一帧额度。处理器使用 `emitStream` 并可观察 `msg.signal`。

会话双方订阅后，调用方可用 `openSession` 开启，通过同一 `request` 传入 `session: { operation: "call", session_id }`，再用 `closeSession` 结束。 [会话与流式契约](../protocol/SDK_CONTRACT.md#handler-sessions-development)

## Handler discovery

The SDK defaults to full business contracts. To list summaries for both business and built-in targets:

```js
const directory = await domain.queryHandlers({ view: "directory", scope: "all" });
```

Pass `target` for an exact address and `view: "full"` for its complete contract. Filters use the kernel field names, including `message_type` and `include_inactive`. See [query parameters, response shapes and errors](../protocol/SDK_CONTRACT.md#handler-discovery). Built-in descriptions refer to native SDK/IPC facilities. Discovery never runs examples.

## Handler periods

`await domain.period("name", async () => { ... })` observes one directly nested period in an active handler. Names are nonempty ASCII letters, digits, hyphens or underscores. Sends and dedicated log frames use the current native task context. For independently scheduled work use `domain.captureContext()` to capture the active context explicitly. Capturing a context does not extend the handler lifetime. Once the handler has exited, ordinary communication continues and its expired context is not a verified parent. The message still has only one direct message parent, including when its submission originated inside a period. Use [QueryLogs](../capabilities/log-query-pagination.md#message-and-period-observations) for the recorded evidence.
