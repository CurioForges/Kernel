# 统一处理器契约发现与帮助信息：设计及实施计划

## 目标与非目标

在严格处理器契约（PR #13）基础上，让 AI 与开发者能够先低成本发现业务能力，再按需理解及精确调用。内置八个基础设施目标和业务域处理器使用同一契约描述模型、同一查询规则和同一投影逻辑。CLI 只是展示端，禁止将发现机制实现在 CLI 或各 SDK 中。

本 PR 不重构业务执行、路由、代际、持久化、权限或传输协议；不新增 MCP 服务、不引入独立索引数据库、不迁移下游业务仓库、不部署、不发版。PR #14 的容量调整独立处理，不能降低既有限额、授权或测试要求。

## A. 单一信息真源

- 复用现有显式业务契约（name、purpose、version、messages：message_type、params_schema、data_schema、result_schema、example）；业务契约仍由生产者注册，内核编译验证、原子发布，不能从注释或签名推导。
- 将 src/builtin_handlers.rs 的硬编码文本目录替换为内核共享的内置契约描述源。完整清点 kernel.registry/storage/logger/telemetry/notify/runtime/observer/supervisor 的实际分发器、协议常量与 SDK 方法，按实际支持的消息类型、参数、成功结果、示例定义；不可编造或遗漏能力。动态消息类型、单向事件/无成功回包操作须明确标注适用协议与结果语义，不伪造固定 message_type 或成功回包。需要表达动态类型或事件时使用最小、明确、可验证的公共模型扩展；不要为其引入第二套契约。
- 统一描述视图可区分 kind=builtin/business；内置描述不假装是活跃业务进程，不分配 instance_id、不进入业务路由表；业务描述保留实际代际与状态。内置能力依旧通过原生 SDK/既有授权入口使用；不把 kernel.* 暴露为 call/HTTP 业务目标。
- 内置契约必须与真实实现核对，以可执行 fixture/正反例覆盖，尤其存储、监督等有副作用能力。此次不是擅自把业务 Schema 准入机制套到所有内置协议上；若需要改变内置调用的校验语义，先提出独立方案。帮助查询永不执行 example。
- 内置离线目录与运行时发现共享同一份编译进内核的描述源；删除重复手写帮助内容。运行时只读取 active generation 的业务契约（保留已有显式 include_inactive 语义），不泄露候选代际。

## B. 两种粒度、两种格式，构成三级使用路径

1. directory：只返回 target、purpose/description、必要类型与状态/代际等摘要；按域及目标筛选，确定性排序。目录不含 messages Schema 或 examples，不先克隆/序列化整份契约再裁剪。在内核端执行投影及大小预算；支持现有 domain、target、handler 等筛选。默认目录用于快速定位，精确目标用于深入阅读。
2. full：返回同一描述源的完整契约，无损保留 JSON Schema 2020-12、消息类型、示例、版本与元数据。
3. text/json：仅为输出格式。CLI 默认无 target 为 directory 文本，有 target 为 full 文本；--json 选择结构化输出，--view directory|full 允许显式选择粒度。详细文本须呈现 params/data/result、必填/可选字段、示例及所有影响语义的约束；不尝试自造完整 Schema 解释器，复杂 oneOf/if/then/$ref 等可原样显示对应 JSON Schema 片段，不得误导或丢弃约束。文本从同一 JSON 投影生成，不增加第三份数据。

建议的查询参数：view=directory|full，scope=business|builtin|all（命名如需调整应在实现中统一并说明）；过滤器沿用现有字段。显式非法值返回稳定错误，空匹配为 count=0。默认兼容规则见 C。对大目录/全量详情保持有界，若超限给明确缩小范围指引，不静默截断；只有确有需要时复用已有分页能力，不另建复杂基础设施。

## C. 全入口接入与兼容

- 统一内核查询服务：现有 router.query_handlers / handler_snapshot / available_handlers / handler_description 等复用同源查询/投影，内部执行用的 typed access 不通过文本转换；保留既有业务路由语义。
- 运行时 IPC：kernel.registry / QueryHandlers 接受统一 view/scope 和筛选参数。未提供新参数时保持既有 full + business 行为及回包形状（旧调用方依赖 contract）；显式 scope=builtin/all 为新发现能力，不改变业务路由列表或权限。现有控制面 handlers op 使用同一服务，JSON envelope/id/ok/error 保持兼容。协议不返回 CLI 专用文本。
- Python query_handlers、Node.js queryHandlers、Rust query_handlers 以及 raw IPC：统一传参/返回结构，更新类型声明、文档和真实跨语言测试；不要为三语言复制查询规则、构建独立索引或新增一组重复 API。
- CLI：沿用 control handlers --pipe NAME，增加 --view、--json（或 --format text|json）、--scope，沿用 --domain/--target，补齐必要筛选参数；默认无 target 简明目录，有 target 详细文本。明确记录 stdout 默认变化（此前默认 JSON），提供旧自动化等价命令 --view full --json --scope business；检查仓库内部脚本/调用者并更新。JSON 模式保留标准回包 envelope，错误及退出码一致、stdout 不混入日志。
- 离线 CLI：保留 handlers --builtin，无实例/token 时从相同静态描述源读取；支持 --target kernel.storage、--message-type StorageQuery（若增加消息类型筛选则所有发现入口统一支持其语义）、--view、--json。示例：handlers --builtin 为目录；handlers --builtin --target kernel.storage 为详细文本；同命令加 --json 为完整契约。运行时 scope=all 可发现两类目标。
- 全量盘点其他已存在操作方式：内核交互前端、Rust 公共 API、控制面本地 IPC、HTTP invocation 及任何已有 handler discovery/help 入口。存在发现/帮助能力的入口必须接入统一查询规则，不得留下一套并行目录。HTTP 若只有业务调用入口而无发现入口，不新增未授权的公开发现 API；不扩张监听范围或认证能力。控制 snapshot / QueryRuntime 的拓扑路由列表保持原职责，不升级为全量契约。
- 同步架构、宪法、SDK_CONTRACT、控制面、三语言 SDK、AGENTS、CLI help 与站点相关文档；明确“内置可发现”不等于“内置可作为业务调用”。列出下游需要显式 JSON 的旧脚本迁移清单，不在本 PR 修改外部仓库。

## D. 命令示例（目标行为）

    atelier-kernel control handlers --pipe NAME
    atelier-kernel control handlers --pipe NAME --domain pipelines
    atelier-kernel control handlers --pipe NAME --target pipelines.video_term_add
    atelier-kernel control handlers --pipe NAME --target pipelines.video_term_add --json
    atelier-kernel control handlers --pipe NAME --scope all --view directory --json
    atelier-kernel handlers --builtin
    atelier-kernel handlers --builtin --target kernel.storage
    atelier-kernel handlers --builtin --target kernel.storage --json

SDK/IPC 示例 params：{"view":"directory","scope":"all"}；或 {"view":"full","scope":"business","target":"pipelines.video_term_add"}。SDK 默认不变；以上例子不是声明现有实现已支持。

## E. 实施及验收

- [ ] 先提供现有入口/消费者清单、统一契约结构与兼容策略，核对与当前 master、在途 PR #14 的冲突；不扩大范围。
- [ ] 迁移内置目录及全部实际支持消息；共享查询服务/目录投影，完整详情与注册原文等价。比较离线与运行时内置 JSON 描述一致。
- [ ] CLI 文本、JSON、目录、详细帮助；三语言 SDK、raw IPC、控制面、已有交互/其他帮助入口对同一过滤条件的结果一致（除各自 envelope/表现形式）。
- [ ] 验证空结果、非法筛选/粒度/范围、无实例离线查询、鉴权失败、错误输出、退出码、复杂 Schema 保真、滚动更新旧/新代际可见性、拒绝注册不改变目录，系统事件与内置能力不混入业务路由；帮助查询不产生业务副作用。
- [ ] 测试近 1 MiB 单域及多域大契约目录：目录 payload 不包含 Schema、不会物化所有契约；full 受现有 IPC frame 与预算约束；给出目录与全量的实际字节量、耗时对照，避免虚构 Token/性能收益。
- [ ] 三语言真实进程/控制 CLI 端到端测试；Windows x64、Linux x64/ARM64、macOS ARM64、SDK 和分发 CI 均通过；不跳过历史故障测试。报告未运行项及实际失败，不将测试启动视为通过。
- [ ] 以草稿 PR 提交实现、测试结果及变更统计供审查；未经授权不合并、不发版、不部署、不触碰现有运行实例。
