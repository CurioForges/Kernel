# 版本化文档规范

- 当前读者入口是 [文档索引](../INDEX.md)。 [current.json](current.json) 是官网正在维护的发行版本指针；这里的版本必须有对应正式 Git tag 和发行产物。站点按该版本构建，公开地址为 `docs/<version>/`；无版本的文档地址指向当前版本。
- 每个维护版本使用 `docs/versions/vX.Y.Z/`。该目录含 `README.md`（发布、兼容、升级及验收说明）、`pages.json`（每项依次为分组、URL slug、标题与仓库相对 Markdown 路径），以及仅针对该版本的上手或操作说明。分组统一为 Start、Guides、Reference、Internals、Examples、Version。
- 完整版本正文在该发行目录内，子目录统一为 architecture、protocol、capabilities、sdk、operations、examples、release。页面清单不得引用版本目录之外的正文；官网直接渲染同一份内容。根目录只保留入口、版本规范、项目级材料及必要的旧路径导向，不平行维护。新版本发布时先核对实际发行包和 CLI/SDK 行为，再更新 canonical 文档和当前版本指针；用带提交 ID 的链接引用旧源文档。
- 目前只生成 v0.0.9，不补做版本下拉菜单、不回填历史站点。已有标签与仓库历史不改。将来如需并行维护旧版，再从对应审核过的提交冻结旧内容，不把主线更新自动套到旧版。
- 文档评审应检查发行包名和安装命令、破坏性变更、行为与边界、已实测和未实测项；运行站点的链接、锚点、搜索和版本检查。文档更新不修改二进制、SDK 或发行标签。
