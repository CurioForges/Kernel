# Atelier Kernel v0.0.9

[正式发行及 SHA-256](https://github.com/CurioForges/Kernel/releases/tag/v0.0.9) · [快速开始](../operations/QUICKSTART.md) · [控制面与 CLI](../operations/control-plane.md) · [SDK 契约](../protocol/SDK_CONTRACT.md) · [版本化文档规范](../../README.md)

## 这个版本改了什么

- 统一业务与内置处理器的契约发现。目录是摘要，详情保留完整 schema 和示例，发现不执行示例；内置设施可以被发现，但不成为公开业务调用路由。
- `control handlers` 默认输出文本。已有 JSON 自动化应显式加 `--view full --json --scope business`；原控制协议和 SDK 不传新参数时依旧返回完整业务契约。`handlers --builtin` 可离线查看内置设施。
- 处理器注册声明每代际合计上限 1 MiB；单个 schema 仍受既有预算。数据库独占锁持有到最后一个持久化组件完成清理并断开连接。
- 继承 v0.0.8 的破坏性改动：未声明显式业务契约的旧域不能注册。升级正在运行的应用前，先迁移并验证所有使用中的域。运行时和 SDK 用同一版本。

## 发行和验证

维护者请参阅[现行手动发版流程](../operations/GITHUB_DISTRIBUTION.md#manual-release-entry-points)。此流程变更不追溯修改 v0.0.9 的发行记录、标签或产物。

GitHub 发行包含 Windows x86-64、Linux x86-64/AArch64、macOS ARM64 四个运行包，另有 Python wheel、Node.js tgz、Rust crate 和校验文件。Gitea v0.0.9 发行提供 Windows 和两种 Linux 运行包；macOS ARM64 从 GitHub 同版本发行下载。分别以各自发行页的 SHA-256 为准，不假设独立构建字节相同。

`--smoke-test` 默认只确认域就绪与注册，不执行业务示例。需要验证往返时，在隔离配置中加入明确的安全探针；详见[快速开始](../operations/QUICKSTART.md)。文档与发行二进制同版，后续文档勘误不改已有 tag 或产物。
