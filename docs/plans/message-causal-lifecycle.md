# 记录消息因果生命周期与处理器子周期

工单：[#45](https://github.com/CurioForges/Kernel/issues/45)。施工以工单、[业主 D1–D5/D6 定案](https://github.com/CurioForges/Kernel/pull/46#issuecomment-8126565310)和[独立架构复审](https://github.com/CurioForges/Kernel/pull/46#issuecomment-8126864221)为准。

## 边界

生命周期默认记录，消息单一直接父节点。复用现有消息身份、Ledger 和日志存储，不增加独立 Trace 身份；只允许执行中的处理器创建直接子周期。

## 施工顺序

1. 以最新主干核对 Router、Ledger 权威状态、日志与三端 SDK 出口，定清消息、投递尝试、代际及子周期身份。
2. 实现三端 SDK 处理器上下文与子周期，并在内核权威状态转换处记录事件；不把 SDK 等待超时记为消息终态，不改变处理器签名或业务投递语义。
3. 复用现有 journal、日志表与查询，加入因果索引、按消息 ID 聚合与完整性标记；持久化失败告警，不阻断业务。
4. 验证三端并发隔离、重试/滚动更新/异常退出、不符结构拒绝、查询跨分页与启动期和运行期日志故障隔离；同步契约和 Help。不改 Web UI。
