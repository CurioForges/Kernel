<p align="center">
  <img src="docs/kernel.svg" width="112" height="112" alt="Atelier Kernel"/>
</p>

<h1 align="center">Atelier Kernel</h1>

<p align="center">一个用 Rust 编写的单机微内核，用来运行由独立业务进程组成的应用。</p>

[English](README.md) · [快速开始](docs/current/operations/QUICKSTART.md) · [Agent Skill 安装与示例](docs/current/operations/agent-skill.md#中文) · [文档索引](docs/INDEX.md) · [发行版](https://github.com/CurioForges/Kernel/releases)

## 为什么用 Atelier Kernel？

每个业务域运行在自己的进程里，通过具名消息处理器协作。新增或修改一个域时，只需要理解本域源码和它收发的消息契约，不用阅读其他域的实现。这是本项目的最高设计准则。

内核提供命名端点 IPC、消息路由与投递回执、持久账本、按域存储与文件对象、结构化日志和进程监督。[Completed 回执](docs/current/protocol/SDK_CONTRACT.md#completed-and-producer-authority)权威确认处理器已完成契约定义的操作。内核可以挂载、停止或滚动更新业务域，调用这些域的应用代码不用跟着改。

适合在一台主机上运行多个独立演进的业务域，尤其是同时用到 Python、Node.js 和 Rust 时。小型单进程工具通常不必引入它。它不是分布式集群调度器、容器编排器，也不是操作系统安全沙箱。

## 快速开始

从 [v0.0.9 发行页](https://github.com/CurioForges/Kernel/releases/tag/v0.0.9) 下载 Windows x64、Linux x64、Linux ARM64 或 macOS ARM64 的预编译包。下载无需 GitHub 或 Gitea 令牌。[快速开始](docs/current/operations/QUICKSTART.md#中文)说明如何核对 SHA-256、安装包内的 Python SDK 并验证处理器注册；也可选择执行一次真实消息往返；也说明如何用 `cargo build --locked --release` 从源码构建。

维护者请使用 [Gitea 与 GitHub 的手动发版入口](docs/current/operations/GITHUB_DISTRIBUTION.md#manual-release-entry-points)；合并与标签镜像不会自动发版。

## SDK

| 语言 | 发行文件 | 指南 |
| --- | --- | --- |
| Python | `atelier_sdk-<version>-py3-none-any.whl` | [Python SDK](docs/current/sdk/python.md) |
| Node.js | `atelier-sdk-<version>.tgz` | [Node.js SDK](docs/current/sdk/nodejs.md) |
| Rust | `atelier-sdk-<version>.crate` | [Rust SDK](docs/current/sdk/rust.md) |

使用和内核同版的 SDK。[SDK 契约](docs/current/protocol/SDK_CONTRACT.md)是共同参考；Rust 的显式虚拟文件 API 等语言差异见各自指南。

## 使用 Atelier Kernel 构建

[RunnerMeld](https://github.com/CurioForges/RunnerMeld) 聚合多家厂商的免费算力供 Gitea Actions 使用。Cluster、Web 与厂商进程作为独立业务域运行。内核负责托管、通讯和持久化；RunnerMeld 决定容量和运行器生命周期，具体任务由 Gitea 分配。

[Atelier](https://github.com/CurioForges/App) 用同一个内核协调长时间运行的媒体生产与发布域。更多信息见[应用案例与登记指南](SHOWCASE.md)，开源与闭源项目都可通过 PR 自愿登记。

## 设计与贡献

以[最高宪法](docs/current/architecture/CONSTITUTION.md)为准：C1–C4 定义核心契约，M1–M7 由 `--check` 检查，B1–B6 规定行为边界。可从[架构图谱](docs/current/architecture/ARCHITECTURE.md)或[文档索引](docs/INDEX.md)开始。提交前请阅读[贡献指南](CONTRIBUTING.md)、[安全报告](SECURITY.md)、[社区行为规范](CODE_OF_CONDUCT.md)和[变更记录](CHANGELOG.md)。

Atelier Kernel 和三个 SDK 使用 [MIT 许可证](LICENSE)。第三方依赖保留其原授权，见[第三方说明](THIRD_PARTY_NOTICES.md)。
