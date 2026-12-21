# atelier-sdk (Python)

`request` 成功时返回完整 `completed` 回执，直接使用 `data` 中的契约结果；执行型处理器完成契约工作后返回，提交型处理器完成声明的提交后返回。

Runtime guarantees and responsibility boundaries for the installed kernel: `atelier-kernel handlers --runtime-trust` (append `--json` for structured help).

Atelier Kernel 的官方 Python 域 SDK：**单层 `AtelierDomain`**、全异步、15 项能力，无门面类、无 `_async` 别名、无同步版。

> 完整能力表、传输模型与 C4 用法见 [docs/sdk/python.md](https://github.com/CurioForges/Kernel/blob/master/docs/current/sdk/python.md)。

15 项能力：生命周期 · 注册处理器 · 发消息 · 请求-响应 · 等待/遗忘 · 上报回执 · 事件回调 · 本域存储 · 查询 · 监督 · 订阅 · 通知 · C4 文件对象 · 日志 · 端口。

监督接口的 `spec` 原样传给内核。支持 `windows_job` 的内核默认启用 Windows Job Object。单个域可在启动或更新规格顶层设置 `"windows_job": False`，主动停域时改为快照清理，异常退出不保证回收后代。

## 安装

```bash
python build_wheel.py .          # 或 pip install .
pip install atelier_sdk-<version>-py3-none-any.whl
```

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

## 传输

内核通过 `ATELIER_IPC_IN`（内核 → 域）与 `ATELIER_IPC_OUT`（域 → 内核）两条单向端点通信，SDK 构造时自动连接，域代码不需要关心传输细节。

Released packages: [GitHub Releases](https://github.com/CurioForges/Kernel/releases). Check the SHA-256 sidecar before installing. The SDK is provided under the [MIT license](https://github.com/CurioForges/Kernel/blob/master/LICENSE).
