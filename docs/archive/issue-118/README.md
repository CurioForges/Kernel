# Issue #118 · 取消日志关系树查询

首轮基线为 `77ef16ed1c8c467a9c125a31f7d83346f3c82301`。交付分支纳入业主确认的双仓主干 `fe1773accd8aa78d9e4e720e8fd8b04e7c4027c8`。该更新包含 #120 的 Node 生成模板、对应测试及文档。两个基线之间的改动与 #118 补丁无重叠，合入前后本地补丁的 SHA-256 一致。[Issue #118](https://github.com/CurioForges/Kernel/issues/118) · [PR #119](https://github.com/CurioForges/Kernel/pull/119) · [主干更新 PR #121](https://github.com/CurioForges/Kernel/pull/121)

## 改动

- 移除 `QueryLogs` 的 `parent`、`children`、`ancestors`、`subtree` 模式及专用关系节点、游标、SQL 遍历和三个索引的创建。已有数据库仍可读，沿用其物理索引。原关系参数按普通查询的未知字段规则处理。
- 普通历史页继续按已导入日志行的 ID 分页，支持现有筛选和旧时期记录的证据字段。真实日志继续记录输出时的有效父周期、直接来源及分组。实时订阅与进度沿用原接口。公开自描述现在只列普通历史页。[当前 QueryLogs 文档](../../current/capabilities/log-query-pagination.md)
- A → B → C → D 回归逐条验证 D 初次输出记录 A 为有效父周期、C 为直接来源，B 迟到后只影响 D 的后续输出。该测试同时核对静默链零日志、重复原文、分组标识，以及实时日志与历史因果字段相同。

## 验证环境与命令

| 环境 | 工具 |
| --- | --- |
| Windows x86_64，build 26300，WinFsp | Rust 1.97.1 MSVC、Python 3.11.15、Node 24.13.0、Go 1.27.5、MinGW GCC 16.2.0 |
| 原生 Debian 12.8 x86_64，Linux 6.1.0-28-amd64，C4 ordinary | Rust 1.97.1 GNU、Python 3.11.2、Node 22.22.1、Go 1.19.8、GCC 12.2.0、libffi 3.4.4 |

两端用 `npm install --prefix <独立目录> --cache <独立缓存> --no-save --no-package-lock --ignore-scripts --no-audit --no-fund koffi@2.16.4`，用 `NODE_PATH` 指向该目录。Debian 通过 `RUSTUP_TOOLCHAIN=1.97.1`、`CARGO_BUILD_JOBS=4`、`ATELIER_C4_MODE=ordinary` 选择环境。Windows 使用工作区内的便携 Go 和 MinGW。两端使用各自的调试动态库与发行包内动态库，Go 构建缓存留在本次验收目录。

```text
cargo build --locked -p atelier-client
cargo build --locked -p atelier-client --example domain
cargo test --locked --no-fail-fast -- --test-threads=4
cargo test --locked --test logging causal::silent_chains_parent_retirement_and_late_ancestor_groups -- --exact
cargo build --locked --release
python ci/github_distribution.py bundle <windows-x86_64|linux-x86_64>
python tests/ffi/distribution.py <windows-x86_64|linux-x86_64>
python scripts/check_docs.py
cargo fmt --check
git diff --check
```

Debian 调用 `python3`。发行包脚本分别运行 ABI 所有权检查、运行时冒烟、直接和生成绑定构建、`cargo test --locked --test sdk_e2e -- --include-ignored --test-threads=1 --nocapture` 和 `cargo test --locked --test rust_sdk_e2e -- --ignored --test-threads=1`。

## 首轮双原生验收

两端核对了 11 个改动文件在统一换行符后的 SHA-256。默认套件只统计顶层结果，各行有重叠。耗时为实测记录。

| 验证 | Windows | 原生 Debian |
| --- | --- | --- |
| 默认工作区套件 | 334 通过、0 失败、29 忽略，141.66 s | 351 通过、0 失败、30 忽略，596.16 s |
| 日志组 | 12 通过、1 忽略，11.45 s | 12 通过、1 忽略，168.84 s |
| A → B → C → D 单独执行 | 1/1，0.19 s | 1/1，0.17 s |
| 发行包域进程套件 `sdk_e2e` | 4/4，32.60 s | 4/4，74.94 s |
| 发行包完整契约套件 `rust_sdk_e2e` | 12/12，104.60 s | 12/12，185.67 s |

两端调试客户端、示例、release 构建、文档检查均通过。发行包验证覆盖 Python、Node、C、Go、Rust 的直接接入以及 Python、Node、Go、Rust 的生成绑定。Debian 初次传输的 Windows 归档含 CRLF，换用 LF 归档后补丁成功应用。Windows 初次测试遇到可执行文件占用和链接错误，串行重跑通过。首次打包启动过早，重试遇到上次留下的空 staging 目录，移出该目录后打包及验收通过。

全仓 `cargo fmt --check` 在首轮基线和补丁版均报告 1132 处格式差异。独立 `rustfmt --edition 2024 --config skip_children=true --check` 检查通过的文件为 `src/services/logs/causal.rs`、`src/kernel_domain/logging.rs` 和变更的五个 Rust 测试文件。保留仓库现有格式，`git diff --check` 通过。

## 合入 fe1773a 后复验

主干更新只涉及 Node 生成绑定、相关测试和文档。两端使用首轮已验证的 Rust 构建产物，以新模板重新打包并运行发行包验收。两端重新运行文档检查、`python tests/bindings/generation.py`、上述因果链命令，以及 `cargo test --locked --test logging pagination::query_logs_wire_preserves_shape_and_rejects_invalid_cursor -- --exact`。Node 生成模块 SHA-256 两端一致，为 `2370f15ae53d6db71cbd17db9fe9f1306b22031f26a08269aa08fa773415fe0a`。

| 验证 | Windows | 原生 Debian |
| --- | --- | --- |
| 因果链 | 1/1，0.11 s | 1/1，0.17 s |
| 查询自描述与普通页 | 1/1，0.11 s | 1/1，0.13 s |
| 发行包域进程套件 `sdk_e2e` | 4/4，31.86 s | 4/4，75.71 s |
| 发行包完整契约套件 `rust_sdk_e2e` | 12/12，99.83 s | 12/12，169.40 s |

文档检查和四语言确定性生成检查均通过。发行包域进程套件包含 #120 的四条并发流、独立查询、回调释放和拒绝路径。新基线运行上述针对性验证及完整发行包验收，工作区默认全量结果沿用首轮。跳过默认忽略项中超出发行包套件的手工用例。macOS、ARM、Debian FUSE、#120 独立长压测及 Web 实验未复验。原始日志位于本地 `target/issue118`，Debian 日志副本位于其 `debian` 子目录。
