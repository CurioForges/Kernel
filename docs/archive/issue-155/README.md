# #155 QueryLogs 分组查询开发与验收记录

[工单 #155](https://github.com/CurioForges/Kernel/issues/155) · [草稿 PR #160](https://github.com/CurioForges/Kernel/pull/160) · [当前公开契约](../../current/capabilities/log-query-pagination.md#browse-log-groups)

施工分支为 `feat/155-log-group-query`。施工前 GitHub 主干为 `06dcca58499008030924ce7ee005f1c5e40c952b`，草稿分支为 `6d5c3a7eddc7d74fd5e0d01b529e0e2d5d43247c`。Gitea 使用指定基线，匿名接口返回 403，本机会话未能从 Windows 凭据管理器读取专用账号令牌。

实现提交为 `6ad00015750d64189bc964c96a1952f746e36d1c`。终版复验使用与该提交对应的源码，报告单独提交。

## 实现

`kernel.logger/QueryLogs` 继续处理普通历史查询。显式传入 `parent_group_id: null` 返回真正根组及带 `parent_missing` 标记的缺失父组项。传入父组 ID 读取其直接子组。传入 `group_id` 读取该组自身的原始记录，沿用原有 `before_id` 行游标。

分组页按不可变的组 ID 降序排列，使用 `before_group_id` 继续。每组返回最新匹配原始记录、匹配原始记录数及匹配的直接子组数。组内已保留的进度终态复用 #154 的同一条历史记录。父组是否存在取决于整个保留窗口，与本次内容筛选无关。已过期的父组 ID 原样返回。

Logger 在读取历史时直接使用 UTC 日文件中的 `hub_logs`，跨日去重并聚合。按组和父组各使用一个表达式索引，现存日文件在打开历史库时获得这两个索引。分组 SQL 一次给出本页、摘要和直接子组数，依据已记录的父组 ID 查找。双分日查询计划显示，父组存在性、直接子组数与组摘要分别使用组 ID 索引、父组索引与行主键。分组选项由 QueryLogs 解析，嵌入式 Rust 的公开 `LogQuery` 结构保持原有字段。

## 原生验收场景

测试在四个真实受管 Python 域进程中发出三条并发任务链。根、分支和叶域通过统一客户端写日志，静默中间域只转发。测试源日志覆盖 UTC 跨日、同组多记录、间接子级、已有终态进度、超出 72 小时的父组和未分组日志。已过期父组的日志仍由现有实时订阅收到。历史入口保留了其两个直接子组的真实父组 ID。

通过 Python 域中的 `atelier_logger` 读取同一底库，逐层比较 14 个组、34 条保留记录。逐条核对摘要、组内明细、直接子组数及顺序。页大小为 1 的遍历比较完整原始结果，检查游标推进、无遗漏和重复。组合时间、域和级别筛选验证组统计及父组存在性。原有 Logger 回归验证普通历史、行分页、持久缓冲和实时行为。[四域端到端](../../../tests/cases/sdk/log_groups.rs) · [历史日文件](../../../tests/cases/logging/daily_history.rs) · [线协议与回归](../../../tests/cases/logging/pagination.rs)

## 环境与命令

- Windows 11 x86_64 build 26300，Rust 1.97.1 MSVC，Python 3.11.9，WinFsp。使用本机临时源码副本、原生命名管道和 `ATELIER_C4_MODE=winfsp`。
- 原生 Debian 12.8 x86_64，Linux 6.1.0-28-amd64，Rust 1.97.1 GNU，Python 3.11.2，FUSE ordinary。使用独立挂载命名空间和 `ATELIER_C4_MODE=ordinary`。

两端先构建匹配源码的动态库并通过 `ATELIER_CLIENT` 指定它。命令中的 Python 在 Debian 上使用 `python3`。

```sh
cargo build --locked --offline -p atelier-client
cargo build --locked --offline -p atelier-client --examples
cargo test --locked --offline --test rust_sdk_e2e grouped_log_history_matches_four_native_domains -- --ignored --nocapture
cargo test --locked --offline --test logging -- --test-threads=2
cargo test --locked --offline --workspace --no-fail-fast -- --test-threads=4
cargo test --locked --offline --no-fail-fast -- --test-threads=4
cargo test --locked --offline -p atelier-client -- --test-threads=4
cargo build --locked --offline --release
atelier-kernel handlers --builtin --view full --json
python tests/bindings/generation.py
python scripts/check_docs.py
python ci/github_distribution.py bundle "$PLATFORM"
python tests/ffi/distribution.py "$PLATFORM"
cargo fmt --all --check
git diff --check
```

## 已核对结果

| 测试 | Windows x86_64 | 原生 Debian x86_64 |
| --- | --- | --- |
| 四域 Logger 原生端到端，最终实现 | 1 通过，测试用时 6.66 秒，74 次公开调用合计 3.685 秒 | 1 通过，测试用时 50.58 秒，78 次公开调用合计 28.801 秒 |
| Logger 回归，最终实现 | 12 通过，0 失败，33.66 秒 | 12 通过，0 失败，294.63 秒 |
| 默认回归，首轮分组实现 | 工作区通过，192.01 秒 | Linux x64 快检通过，852 秒 |
| Linux x64 快检，索引查询优化后 | — | 通过，953 秒。终版保留 Rust 结构体字段后复跑了 Logger 与四域用例 |
| 客户端与公开契约 | 工作区中的客户端用例、Logger 自描述与绑定生成通过 | 客户端用例、自描述与绑定生成通过 |
| Release 构建与本地打包，最终实现 | 构建与打包通过，62.96 秒及 9.01 秒 | 构建与打包通过，75 秒及 7 秒 |
| 发行包原生验收，最终实现 | 通过，221.07 秒。ABI 38 项，`sdk_e2e` 4 通过，`rust_sdk_e2e` 14 通过 | 通过，822 秒。ABI 38 项，`sdk_e2e` 4 通过，`rust_sdk_e2e` 14 通过 |

耗时是本次端到端观测，包含调用与响应等待。性能没有通过阈值。

两端 Logger 回归各有一个忽略项。它是由恢复用例实际调用的崩溃子进程入口。绑定生成检查覆盖 38 个 ABI 导出和四套生成绑定，生成头文件和 ABI 元数据与基线一致。打包使用 `windows-x86_64` 或 `linux-x86_64`。

Windows 从 G 盘启动的四域首轮未完成进程注册。使用本机临时目录中的源码、Python 和编译制品后通过。在受限进程中跑 Logger 回归时 WinFsp 拒绝访问，原生重跑通过。Windows 本地发行包复验使用本机 C 编译器、libffi 及解包进程可读取的 Node 依赖路径。全仓格式检查在施工前基线和本次实现上均报格式差异，例如 `client/build.rs`。新增 Rust 模块和新增测试通过单文件格式检查。

## 验收边界

GitHub 的 [Kernel PR tests 工作流](../../../.github/workflows/kernel-pr-tests.yml) 仅在 PR 退出草稿后执行快检作业。本次保留草稿，在原生 Debian 执行同一 Linux x64 快检的构建和测试命令。验收环境覆盖 Windows WinFsp 和 Debian FUSE ordinary。FUSE passthrough、物理断电、其他系统和架构，以及业务 Web 接入未执行。发行包只在本地构建和验证。

本地原始证据位于 `target/issue155-windows-*.log`、`target/issue155-debian-evidence/` 与 `target/issue155-sql-plan.txt`。
