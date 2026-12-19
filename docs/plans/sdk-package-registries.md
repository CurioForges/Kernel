# 三语言 SDK 原生注册表发布

## 范围
给既有正式版本增加原生安装渠道。注册表是分发层，不改 SDK API、内核运行时、#29 安装/自描述模块或 #31 终态回执。原 Release 附件与 GHCR 分发保留；不注册到 pypi.org、npmjs.com 或 crates.io，不回填历史版本，不因创建或合并本 PR 自动发版。

| 目标 | Python | Node.js | Rust |
| --- | --- | --- | --- |
| 正式 Gitea `git.curioforge.top/Atelier` | 原生 PyPI：`atelier-sdk` | 原生 npm：`atelier-sdk` | 原生 Cargo：`atelier-sdk` |
| GitHub Packages | 无原生 PyPI，保留 Release wheel / 既有 GHCR 附件 | 原生 npm：`@curioforges/atelier-sdk` | 无原生 Cargo，保留 Release crate / 既有 GHCR 附件 |

Gitea 保留现有 manifest 包名；Python 导入名仍为 `atelier_sdk`。GitHub npm 要求 scope，仅在发布暂存目录生成 scoped 包及正确的 repository 元数据，复用同一 tag 上的 SDK 源码与文件清单，不维护第二份 SDK；普通发布归档和 Gitea 包不改名。安装文档说明两种 npm 包名的区别，以及需要时如何在 GitHub 源使用 npm 别名保留原 import。公开可见不等于客户端匿名安装；按实测记录两个站的权限要求，不默认改变可见性。

参考：[Gitea 支持列表](https://docs.gitea.com/usage/packages/overview/)、[GitHub Packages 支持列表](https://docs.github.com/en/packages/learn-github-packages/introduction-to-github-packages)、[GitHub npm](https://docs.github.com/en/packages/working-with-a-github-packages-registry/working-with-the-npm-registry)。

## 实施
1. 以最新主分支为起点，复用 `.gitea/workflows/release.yml` 与 `.github/workflows/build-kernel.yml` 的 SDK 构建和发布关口。核对正式 Gitea 实例启用的 PyPI/npm/Cargo 端点、组织包归属和最低所需权限；在支持的情况下将包关联到 `Atelier/core-kernel`。普通 PR 或分支 CI 只能打包/检查，不拿发布凭据。
2. 由正式 Release 的明确发布步骤推进，校验 tag、提交、内核版本与三端原生 manifest/实际包版本一致；三种格式均从同一版本源码生成。PyPI 用 twine 上传既有 wheel；Gitea npm 复用经验证的 tgz；Gitea Cargo 用对应 alternate registry 及同一 tag 的 crate，验证 Cargo 实际发布的 crate 包内容和依赖解析。不改开发工作区或全局工具链。GitHub npm 仅对本仓库发布步骤授予 `packages: write`，优先使用该工作流的 `GITHUB_TOKEN`。
3. 分目标记录包名、精确版本、源提交、下载 URL 或摘要及校验结果。已存在且内容等价可继续；同版本内容不一致、没权限、网络故障必须明确失败，不自动覆盖、删除或改版本。部分成功可重试未完成目标，不误报全部成功。不把令牌写进仓库、日志、URL 或制品。
4. 更新 `docs/current` 安装说明（Gitea PyPI/npm/Cargo 和 GitHub npm），为 Python、Node、Rust 提供隔离的固定版本安装或编译样例。避免全局 npm 源替换、避免用公共 extra-index 静默解析同名 Python SDK；Cargo 依照既有依赖来源解析。保留现有 Release / GHCR 路径，不改冻结归档。

## 验收
- PR CI 验证包名、版本、同一 tag 来源、scoped npm 与原包的文件/API 一致，以及错误版本、重复同内容、重复不同内容、无权限断言；使用测试夹具，不在正式注册表占位。
- 获得实际发布授权后，用下一次获准版本从四个原生目标分别读回并验证：Gitea 三端以及 GitHub npm。用清洁环境实际 pip 安装/import、npm 安装/import、Cargo 从 Gitea registry 解析并编译最小依赖；记录 Windows/Linux 结果与访问权限。没有实际发布及读回时，明确写“流程已验证，正式注册未执行”。
