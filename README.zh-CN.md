<p align="center">
  <img src="docs/kernel.svg" width="112" height="112" alt="Atelier Kernel"/>
</p>

<h1 align="center">Atelier Kernel</h1>

<p align="center">一个用 Rust 编写的单机微内核，用来运行由独立业务进程组成的应用。</p>

<p align="center">
  <a href="README.md">English</a> · <a href="docs/versions/v0.1.2/source/operations/QUICKSTART.md">快速开始</a> · <a href="docs/current/operations/agent-skill.md#中文">Agent Skill 安装与示例</a> · <a href="docs/INDEX.md">文档索引</a> · <a href="https://github.com/CurioForges/Kernel/releases">发行版</a>
</p>

## 为什么用 Atelier Kernel？

每个业务域运行在自己的进程里，通过具名消息处理器协作。新增或修改一个域时，只需要理解本域源码和它收发的消息契约，不用阅读其他域的实现。这是本项目的最高设计准则。

内核提供命名端点 IPC、消息路由与投递回执、持久账本、按域存储与文件对象、结构化日志和进程监督。[Completed 回执](docs/current/protocol/SDK_CONTRACT.md#completed-and-producer-authority)权威确认处理器已完成契约定义的操作。内核可以挂载、停止或滚动更新业务域，调用这些域的应用代码不用跟着改。

适合在一台主机上运行多个独立演进的业务域，尤其是同时用到 Python、Node.js、C、Go 和 Rust 时。小型单进程工具通常不必引入它。它不是分布式集群调度器、容器编排器，也不是操作系统安全沙箱。

![Atelier Kernel 整体架构：独立业务进程通过生成绑定、统一原生客户端和 AK02 访问内核运行时与基础设施。](docs/current/figures/overview-zh.svg)

## 快速开始

**[v0.1.2](https://github.com/CurioForges/Kernel/releases/tag/v0.1.2) 是稳定维护版本。自 v0.1.0 起，对外契约永久冻结。** 在发布页确认可用后下载对应运行包与校验文件，按 [0.1.2 冻结快速开始](docs/versions/v0.1.2/source/operations/QUICKSTART.md) 操作。[正式平台范围](docs/current/release/README.md#platform-support)为 Windows x86_64 与 Linux x86_64，分别依赖 WinFsp 与 FUSE；Linux ARM64 仅可选补测，macOS 全架构与 Windows ARM64 不属于适配、测试或发布目标。[当前开发文档](docs/current/operations/QUICKSTART.md)随主干更新，[版本说明与勘误](docs/current/release/README.md)注明发版后的 CLI 和初始化示例差异。[v0.0.10 历史预览版](docs/versions/v0.0.10/README.md)使用旧 SDK，不能与 ABI 2.0 混用。

维护者请按[正式发版流程](docs/current/operations/GITHUB_DISTRIBUTION.md#release-entry-points)，版本 PR 待审执行完整验收及构建，合并后自动打标签并发布已验收产物，Gitea 可手动导入同一批产物。普通 PR 合并不启动发版。

## 原生客户端

运行包包含一个 Rust 原生客户端动态库与对应的生成语言绑定。Python、Node.js、C、Go 和 Rust 业务进程通过 [C ABI](docs/current/protocol/CLIENT_ABI.md) 调用，参阅[快速开始](docs/current/operations/QUICKSTART.md)和[消息契约](docs/current/protocol/SDK_CONTRACT.md)。旧发行版请使用对应的版本文档。

## 使用 Atelier Kernel 构建

[RunnerMeld](https://github.com/CurioForges/RunnerMeld) 聚合多家厂商的免费算力供 Gitea Actions 使用。Cluster、Web 与厂商进程作为独立业务域运行。内核负责托管、通讯和持久化；RunnerMeld 决定容量和运行器生命周期，具体任务由 Gitea 分配。

[Atelier](https://github.com/CurioForges/App) 用同一个内核协调长时间运行的媒体生产与发布域。更多信息见[应用案例与登记指南](SHOWCASE.md)，开源与闭源项目都可通过 PR 自愿登记。

## 设计与贡献

以[最高宪法](docs/current/architecture/CONSTITUTION.md)为准：C1–C4 定义核心契约，M1–M7 按各规则由运行时、启动自检与 `--check` 共同执行，B1–B6 规定行为边界。可从[架构图谱](docs/current/architecture/ARCHITECTURE.md)或[文档索引](docs/INDEX.md)开始。提交前请阅读[贡献指南](CONTRIBUTING.md)、[安全报告](SECURITY.md)、[社区行为规范](CODE_OF_CONDUCT.md)和[变更记录](CHANGELOG.md)。

Atelier Kernel 和原生客户端 使用 [MIT 许可证](LICENSE)。第三方依赖保留其原授权，见[第三方说明](THIRD_PARTY_NOTICES.md)。

Windows 开发版使用 [C4 原生挂载](docs/current/capabilities/native-c4.md)。 [WinFsp - Windows File System Proxy, Copyright (C) Bill Zissimopoulos](https://github.com/winfsp/winfsp)
