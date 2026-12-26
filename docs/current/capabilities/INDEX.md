# 能力与契约索引

先判断需要的是业务处理器、内核内置设施，还是本机控制面。本机 `call` 和 HTTP 调用入口都按常规路由和目标契约发送消息。观察事件不代替业务结果。

## 四大核心契约

| 契约 | 入口 |
| --- | --- |
| C1 端点身份与命名空间 | [宪法](../architecture/CONSTITUTION.md#c1--物理管道身份与命名空间契约) · [命名端点传输](transport.md) |
| C2 消息信封和显式处理器契约 | [宪法](../architecture/CONSTITUTION.md#c2--两层消息结构与-10-类标准-message_type-契约) · [严格注册](../protocol/SDK_CONTRACT.md#business-handler-contracts) · [发现](../protocol/SDK_CONTRACT.md#handler-discovery) |
| C3 四阶段回执、错误与幂等边界 | [宪法](../architecture/CONSTITUTION.md#c3--四阶段回执与零盲发契约) · [消息身份与扇出](../protocol/MESSAGE_IDENTITY.md) |
| C4 大文件与虚拟对象 | [宪法](../architecture/CONSTITUTION.md#c4--存储枢纽数据对象索引契约大文件不走管道) · [C4 SDK 语义](../protocol/SDK_CONTRACT.md#c4-file-objects-vfs) |

## 内置设施

| 目标 | 查阅入口 |
| --- | --- |
| kernel.registry | [处理器注册与发现](../protocol/SDK_CONTRACT.md#handler-discovery) |
| kernel.storage | [按域读写与 C4](../operations/VARIANT_GUIDE.md) · [原子数据关联](atomic-data-associations.md) · [游标分页](storage-query-pagination.md) · [索引维护](storage-indexes.md) |
| kernel.logger | [日志和进度](observation.md) · [历史分页](log-query-pagination.md) · [进度状态](progress.md) |
| kernel.telemetry | [运行指标](observation.md) |
| kernel.notify | [通知和告警](observation.md) |
| kernel.runtime | [运行拓扑](../architecture/ARCHITECTURE.md) · [实际域状态快照](domain-state-observation.md) |
| kernel.observer | [生命周期观察与丢失边界](observation.md) · [状态镜像](domain-state-observation.md) |
| kernel.events | [域事件订阅、快照与增量](domain-events.md) |
| kernel.supervisor | [滚动更新](../operations/control-plane.md) · [端口绑定](port-bindings.md) · [进程回收](process-reaping.md) |

## 使用和边界

[事实生产者权威](../architecture/CONSTITUTION.md#producer-authority) · [三语言 API 对照](../protocol/SDK_CONTRACT.md#api-semantics-and-naming-python-nodejs-and-rust) · [Python](../sdk/python.md) · [Node.js](../sdk/nodejs.md) · [Rust](../sdk/rust.md) · [控制面](../operations/control-plane.md) · [CLI](../operations/cli.md) · [回压](outbox-overflow.md) · [进程诊断](process-diagnostics.md)
