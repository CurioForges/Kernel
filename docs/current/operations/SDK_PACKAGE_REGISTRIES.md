# SDK 原生软件包注册表

用和 Kernel Release 相同的版本。下表中的 `0.1.0` 仅示例；只有工作流实际登记的版本才能从注册表安装。现有 Release 和 GHCR 下载方式不变。

| SDK | 正式 Gitea（Atelier） | GitHub Packages |
| --- | --- | --- |
| Python | PyPI：`atelier-sdk` | 无原生 PyPI |
| Node.js | npm：`atelier-sdk` | npm：`@curioforges/atelier-sdk` |
| Rust | Cargo：`atelier-sdk` | 无原生 Cargo |

## 安装

- **Gitea Python**：`python -m pip install --index-url https://git.curioforge.top/api/packages/Atelier/pypi/simple/ atelier-sdk==0.1.0`。私有包用 pip 支持的凭据方式（如 keyring 或受限的 netrc），不要把 PAT 写进命令或项目。不要同时搜索多个可能提供同名包的索引；依赖不可用时，先从信任的源按项目锁定文件安装依赖，再从 Gitea 安装 SDK，关闭这一步的依赖解析。
- **Gitea Node.js**：`npm install atelier-sdk@0.1.0 --registry=https://git.curioforge.top/api/packages/Atelier/npm/`。需要认证时，在用户配置中将读取令牌绑定到 `//git.curioforge.top/api/packages/Atelier/npm/`，不要改全局默认注册表。
- **GitHub Node.js**：在项目级 npm 配置加 `@curioforges:registry=https://npm.pkg.github.com`，用仅有读取权限的令牌按 GitHub Packages 要求认证。可用 `npm install atelier-sdk@npm:@curioforges/atelier-sdk@0.1.0` 保留原来的 `atelier-sdk` 导入名。
- **Gitea Rust**：在项目的 `.cargo/config.toml` 增加以下命名注册表。在依赖中使用 `atelier-sdk = { version = "=0.1.0", registry = "atelier" }`。按实例要求设 `CARGO_REGISTRIES_ATELIER_TOKEN` 为带 `Bearer ` 前缀的读取 PAT。不要把其他 Rust 依赖或默认 crates.io 源切去 Gitea。

```toml
[registries.atelier]
index = "sparse+https://git.curioforge.top/api/packages/Atelier/cargo/"
credential-provider = "cargo:token"
```

## 维护者登记发行版

1. 先按原流程完成各平台的正式 Kernel Release，确认 SDK 附件和 SHA-256 已齐全。
2. 正式 Release 发布并校验后，发版工作流自动登记相同版本的 SDK：Gitea 登记三种语言，GitHub 登记 npm。PR、普通合并、单独推送标签、草稿和通知任务不会登记。失败补发时，可以从正式仓库的 `master` 手动运行 **Publish native SDK packages**，填写同一个正式标签（如 `v0.1.0`）；只允许已合并版本的正式 Release，不补发早于注册表接入的历史版本。
3. Gitea 下载与登记共用正式 Release 工作流已有的 Gitea Actions 密钥（见[软件包登记工作流](../../../.gitea/workflows/publish-sdk-packages.yml)），须能读取发布账号和 Release，并能写入 Atelier 软件包。PyPI 用户名从 Gitea 获取令牌对应的账号，不另配变量。GitHub 使用该仓库工作流的 `GITHUB_TOKEN`（当前 job 的 `packages: write`）。已有 GitHub 包如未授权仓库 Actions 访问，先由包管理员授权。注册表包可见性沿用平台设置，仓库公开不代表包默认匿名可读。
4. Gitea 原样上传 wheel、npm tgz、crate；GitHub npm 只在暂存包变更 scope 和注册表元数据。发布后按精确版本校验注册表摘要。相同版本且字节一致可安全重试，摘要不同立即失败，不删除或覆盖旧包。npm 使用版本专属 dist-tag，不移动已有 `latest`；安装时使用确切版本。平台之间独立，部分失败重跑相同标签即可。

参考：[Gitea Package Registry](https://docs.gitea.com/usage/packages/overview/)、[Cargo Publish API](https://doc.rust-lang.org/cargo/reference/registry-web-api.html#publish)、[GitHub npm Registry](https://docs.github.com/en/packages/working-with-a-github-packages-registry/working-with-the-npm-registry)。
