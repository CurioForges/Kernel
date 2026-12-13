# Open-source readiness / 开源交付规范验收

本次任务仅补齐 Atelier Kernel 对外开源交付规范；现有内核架构、协议和 SDK 行为不变。完成后可将本任务清单保留为维护检查表或移除，避免复制正式契约。

## P0 — 授权与包一致性（合并前必须完成）

- [x] 由项目所有者明确内核及 Python、Node.js、Rust SDK 的许可证与版权所有者；不得由代理自行选择或扩大授权。当前 Python 与 Node.js 元数据声明 MIT，但根许可证正文未找到，内核和 Rust SDK 未声明许可证。确认是否统一为 MIT 或采用明确的分组件授权方案。
- [x] 在所有者确认后添加标准许可证正文，统一各组件的包元数据、README 授权说明和实际发行包中的许可证；核对第三方依赖及复制代码的授权/通知义务，必要时提供相应声明。
- [x] 验证源码发行、运行时归档及三种 SDK 包的许可证内容和版本一致性；不得以未经确认的声明代替授权。

## P1 — 对外文档及社区规范

- [x] 更新根 README：明确项目定位、工程价值、适用与不适用场景、三语言 SDK、四平台目标、真实应用 RunnerMeld、源码构建及已实际可匿名下载的预编译包使用方式。保留 Logo、契约入口与现有设计准则。不得宣称尚未验证的平台或功能已通过。
- [x] 提供英文项目入口及中文版本，保持同一文档结构、契约链接和语义一致；不要翻译复制整套契约成为第二真源。
- [x] 补齐 CONTRIBUTING.md、SECURITY.md、CODE_OF_CONDUCT.md、CHANGELOG.md（历史依据真实 tag/提交；不虚构），及适当的 Issue/PR 模板。先确认是否已有组织级默认文件或其他有效路径，避免重复。安全报告渠道需真实可用，不虚构联系人或承诺响应时限。
- [x] 更新文档索引及 SDK 快速开始，校验所有内部链接、命令及示例，核对 GitHub Community Standards 可识别的文件路径。

## P2 — 发行验收

- [x] 对照实际 GitHub Releases，检查现有公开发行入口、匿名下载、平台文件名及 SHA-256 校验；未发布的产物明确标注。验证 Python wheel、Node.js tgz、Rust crate 可按文档方式使用。
- [x] 保持 Gitea 版本权威与现有跨平台构建分发契约。公开仓库优先使用 GitHub 免费标准 runner；已有同版本且同源码修订的 Gitea 产物可作为缺失产物补充，先核对来源和校验值。不为本任务重建构建系统、不新增服务、不改变版本或 tag，不将私有构建凭据暴露给用户。
- [x] 检查最终 diff 仅包含文档、许可证、包元数据和确有必要的发行打包调整；运行受影响的包构建/校验、文档链接及适用回归测试，提交实际证据、未完成项和阻塞项。

## 边界

GitHub 社区健康文件是推荐实践，不等于平台强制规则。不得修改内核业务逻辑、IPC、存储、监督器、SDK API、机器宪法或消息契约；不得改造 RunnerMeld 或其他仓库。本次任务不引入额外抽象、运行时依赖或大规模重构。许可证由所有者确认，其他不受阻事项可先完成。完成后等待审查，不自行合并。

## 实施与验收记录

- 授权：所有者已确认内核及 Python、Node.js、Rust SDK 统一采用 MIT，版权署名 CurioForges。四份 LICENSE 正文一致。第三方按锁定依赖的发布目标闭包保留上游说明，见 [THIRD_PARTY_NOTICES.md](../../THIRD_PARTY_NOTICES.md)。
- 社区文件：核查 GitHub Community Profile，默认分支变更前没有贡献、行为规范、许可证、或 Issue/PR 模板被识别；账户级 `.github` 仓库查询未找到。已在仓库标准位置补齐，并通过 GitHub API 确认私密漏洞报告入口已启用。合并后才会刷新默认分支的社区健康列表。
- 已发行附件：从公开 [v0.0.6](https://github.com/CurioForges/Kernel/releases/tag/v0.0.6) 匿名下载 4 个内核包、3 个 SDK 包、7 个独立校验文件与总表，15 个文件通过校验。macOS ARM64 来自同一提交的 Gitea 构建；该版本没有 GHCR 包。历史 tag 和附件均未修改。
- 快速开始与 SDK：Windows x64 上用公开发行二进制和 wheel 运行 `--init`、`--check`、`--smoke-test`，通过真实注册、消息终态和结构化日志检查。Node.js tgz 已安装并导入，Rust crate 已作为路径依赖编译和运行。另有 91 项相对路径与锚点检查通过。
- 新打包：本地重打 Python wheel、Node.js tgz、Rust crate，并核对 MIT 正文、版本和包元数据；Python/Node 安装验证及 Rust crate 编译通过。用原版四平台二进制在本地组装 GitHub 运行时归档并验证文件与校验值，核对 Gitea 组装脚本会带相同授权文件。此步骤未发布、未改动已有发行文件，也不等于在 Linux 或 macOS 上实际启动。
- 回归与范围：Windows `cargo test --locked`、`cargo build --locked --release`、两项显式三语言/端口 Rust SDK 集成用例通过。变更仅包含文档、社区文件、许可证、包元数据和打包清单。不改内核实现、SDK API、IPC、存储、架构、版本或 tag。等待 PR 审查，不自行合并。
