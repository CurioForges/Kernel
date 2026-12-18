# AGENTS.md · Atelier Kernel 代理工作指南

这是操作入口，不是第二份契约。先看 [当前版本文档入口](docs/INDEX.md) 和 [能力索引](docs/versions/v0.0.9/capabilities/INDEX.md)，再按任务选下方正文。遵循目标产品正在使用的内核与 SDK 版本，不用归档方案或别的版本解释实际行为。

## 先定边界，再动代码

1. **使用内核开发业务**：只读本域代码和它收发消息的公开契约。按[宪法 B2：认知隔离](docs/versions/v0.0.9/architecture/CONSTITUTION.md#第二级--行为规范b1b6)工作。不要为了一个域的需求顺手改相邻域、SDK 或内核，也不要绕过域边界去导入私有实现、共享私有文件或直连 SQLite。发现现有契约无法表达必要事实，列出具体缺口和证据，单独确定改动范围。
2. **消费其他域的数据**：遵循[宪法的信息权威归属](docs/versions/v0.0.9/architecture/CONSTITUTION.md#producer-authority)。按合法公开契约收到的数据直接用，不重复业务校验、重算或另建权威副本。错误从事实生产域修；没有事实就不编造，调用失败也不表示远端副作用没发生。
3. **修改内核或 SDK**：先定位[架构与源码映射](docs/versions/v0.0.9/architecture/ARCHITECTURE.md#二模块划分与源码映射)，按[最高宪法](docs/versions/v0.0.9/architecture/CONSTITUTION.md)判断不变量。改公共契约时同时核对 Python、Node.js、Rust 三个 SDK 和版本化正文；只改业务域时不要把业务策略塞进内核。

## 按任务查正文

| 我要做什么 | 直接使用 |
| --- | --- |
| 创建变体、配置启动、跑第一个域 | [快速开始](docs/versions/v0.0.9/operations/QUICKSTART.md#中文) · [变体开发指南](docs/versions/v0.0.9/operations/VARIANT_GUIDE.md) |
| 写处理器及可验证示例 | [严格注册](docs/versions/v0.0.9/protocol/SDK_CONTRACT.md#business-handler-contracts) · [Python](docs/versions/v0.0.9/sdk/python.md) · [Node.js](docs/versions/v0.0.9/sdk/nodejs.md) · [Rust](docs/versions/v0.0.9/sdk/rust.md) |
| 找入口、看参数与返回、调用其他域 | [处理器发现](docs/versions/v0.0.9/protocol/SDK_CONTRACT.md#handler-discovery) · [三语言 API 对照](docs/versions/v0.0.9/protocol/SDK_CONTRACT.md#api-semantics-and-naming-python-nodejs-and-rust) · [两域可运行示例](docs/versions/v0.0.9/examples/README.md) |
| 判定回执、超时、重试或副作用是否发生 | [消息身份与幂等边界](docs/versions/v0.0.9/protocol/MESSAGE_IDENTITY.md) · [SDK 传输与本地等待边界](docs/versions/v0.0.9/protocol/SDK_CONTRACT.md#local-transport-safeguards) |
| 持久化记录、分页或跨域交付文件 | [StorageQuery](docs/versions/v0.0.9/capabilities/storage-query-pagination.md) · [原子数据关联](docs/versions/v0.0.9/capabilities/atomic-data-associations.md) · [C4 文件对象与引用](docs/versions/v0.0.9/protocol/SDK_CONTRACT.md#c4-file-objects-vfs) · [Rust 显式归档](docs/versions/v0.0.9/sdk/rust.md#c4)。使用 SDK，不自行传物理路径或内部对象 ID。 |
| 订阅、查看日志与实际域状态 | [观察与订阅](docs/versions/v0.0.9/capabilities/observation.md) · [域状态镜像](docs/versions/v0.0.9/capabilities/domain-state-observation.md)。按正文先设回调再订阅；观察流不是业务回执。 |
| 动态接入、滚动更新或查 CLI 用法 | [控制面](docs/versions/v0.0.9/operations/control-plane.md) · [CLI](docs/versions/v0.0.9/operations/cli.md) · [启动就绪握手](docs/versions/v0.0.9/protocol/SDK_CONTRACT.md#application-startup-handshake) |

## 验证与交付

- **只改业务域**：按[快速开始](docs/versions/v0.0.9/operations/QUICKSTART.md)运行配置检查和注册自检；涉及执行行为时，再在隔离环境跑真实的公开处理器调用。默认自检只确认注册，只有显式选择的安全探针才会执行示例。
- **改内核**：按[贡献指南](CONTRIBUTING.md)运行内核测试和构建；把回归放进已有 [tests/cases](tests/cases/) 分组，不新建顶层测试二进制。
- **改公共契约或 SDK**：核对三语言入口并按 [Kernel 构建工作流](.github/workflows/build-kernel.yml) 和 [Rust SDK 工作流](.github/workflows/rust-sdk.yml) 执行受影响的单测与真实内核集成；区分 [现有 SDK 端到端套件](tests/sdk_e2e.rs) 和 [Rust 端到端套件](tests/rust_sdk_e2e.rs)，不把前者当 Rust 通过。
- **只改文档**：遵循[版本化文档规范](docs/versions/README.md)，运行 [文档检查器](scripts/check_docs.py)；站点有变化时按[站点说明](site/README.md)构建并检查。改安装或调用示例时执行示例，不用链接检查代替行为验证。
- 交付时说清楚改动边界、实跑命令与结果、未实测的路径。没授权的合并、发版或部署不包含在验收中。
