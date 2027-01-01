# #154 Logger 进度终态历史

- [工单 #154](https://github.com/CurioForges/Kernel/issues/154) · [草稿 PR #157](https://github.com/CurioForges/Kernel/pull/157)
- 基线 `c316005cdb141095b4de45908136e0e793bb9a68`
- 草稿启动提交 `58f2df31022e4a8a9ba34067bff5fdc1b7f6c4f7`
- 功能提交及双端测试源码 `91c998f09d2269837c83cf20ffa1e042bd1c7038`

## 实现

Logger 在原生日志入口归一化进度状态。对于带 key 且有已验证产生周期的真实终态，每个周期和 key 接纳一次，沿用 Logger 独立缓冲、UTC 日级历史、稳定 ID 和 72 小时保留期。去重在日志缓冲接纳时完成，提交失败时该 key 仍可接纳。既有表结构兼容早期历史。

`QueryLogs` 用原有日志记录形状返回终态，`ephemeral` 为 `true`，`causal.event` 为 `progress_terminal`。记录携带实际状态、进度值、原生周期身份及已存在的日志分组。只有进度的周期仍可保留终态。终态不会建立普通日志分组或改变后来日志的父级。实时流仍发送原记录，`QueryProgress` 继续读取活动集合。 [进度契约](../../current/capabilities/progress.md) · [历史读取](../../current/capabilities/log-query-pagination.md#terminal-progress)

## 功能验收

原生 C ABI 用例启动两个受管 Python 域和独立历史读取域。它在实时订阅观测到中间更新，通过 `QueryProgress` 检查两域的活动 key。断开读端并重新启动后，通过 `atelier_logger(..., "QueryLogs", ...)` 的普通来源域与层筛选读取 6 条普通日志和 8 条终态。随后正常关闭内核，使用同一数据库重开，比较包括历史 ID、原生周期、分组、实际状态和值的完整响应。内核重开后的活动集合为空。

用例覆盖显式 `failed`、`cancelled`、旧式 `done=true` 完成，包含不等于 1 的实际终态比例及空比例。同一周期内不同 key、同域不同周期的同名 key 和不同域的同名 key 均各自归属。重复终态只有一条历史。只上报中间状态的 key 在历史中没有终态。[原生用例](../../../tests/cases/sdk/progress.rs) · [跨日保留与回收](../../../tests/cases/logging/daily_history.rs)

## 实测环境与命令

- Windows 11 x64 build 26300，Rust 1.97.1 MSVC，Python 3.11.15，WinFsp 2.2.26323。内核和受管进程通过真实命名管道通信。测试使用本机临时目录中的测试制品和 checkout 内的测试数据目录。
- Debian 12.8 x86_64，Linux 6.1.0-28-amd64，Rust 1.97.1 GNU，Python 3.11.2，FUSE 3.14.0。使用功能提交的源码快照和独立挂载命名空间，设置 `ATELIER_C4_MODE=ordinary` 与 `C4_TEST_MODE=ordinary`。Debian 调试和测试构建关闭调试符号。

两端将 `ATELIER_CLIENT` 指向同源码构建的动态库。Windows 设置 `ATELIER_C4_MODE=winfsp` 和 `C4_TEST_MODE=winfsp`。Debian 使用 `python3`。校验本机自描述时，从相应构建目录执行内核命令。

```text
cargo build --locked --offline -p atelier-client
cargo build --locked --offline -p atelier-client --examples
cargo test --locked --offline --workspace --no-fail-fast -- --test-threads=4
cargo test --locked --offline --test rust_sdk_e2e terminal_progress_history_recovers_through_native_logger -- --ignored
cargo test --locked --offline -p atelier_kernel --lib services::objects::native::tests:: -- --include-ignored --skip mounted_media --test-threads=1
cargo test --locked --offline --test rust_sdk_e2e -- --ignored --test-threads=1
cargo test --locked --offline -p atelier_kernel --lib transaction_cutover -- --test-threads=1
cargo test --locked --offline -p atelier_kernel --lib -- --test-threads=2
cargo build --locked --offline --release
atelier-kernel handlers --builtin --view full --json
python tests/bindings/generation.py
python ci/github_distribution.py bundle <windows-x86_64|linux-x86_64>
python tests/ffi/distribution.py <windows-x86_64|linux-x86_64>
python -X utf8 scripts/check_docs.py
cargo fmt --check
git diff --check
```

耗时用于记录各轮实际用例运行时长。

## 记录

| 检查 | Windows x64 | Debian x86_64 |
| --- | --- | --- |
| #154 原生端到端 | 1 通过，2.52 秒 | 1 通过，18.89 秒 |
| C4 原生功能组 | WinFsp 8 通过，6.25 秒 | FUSE ordinary 8 通过，20.80 秒 |
| 内置 Logger 自描述 | 通过 | 通过 |
| 工作区常规回归 | 359 通过、0 失败、35 忽略 | 首轮 370 通过、5 失败、35 忽略，失败仅在内核库组。完整内核库补跑 135 通过、0 失败、10 忽略 |
| 完整 `rust_sdk_e2e` | 13 通过，116.98 秒 | 13 通过，444.83 秒 |
| Release 构建 | 通过，43.13 秒 | 通过，6 分 57 秒 |
| 本地发行包 | 通过。38 个 ABI 导出、原生 C4 smoke、`sdk_e2e` 4 通过（37.38 秒）、`rust_sdk_e2e` 13 通过（98.54 秒） | 通过。38 个 ABI 导出、原生 C4 smoke、`sdk_e2e` 4 通过（222.57 秒）、`rust_sdk_e2e` 13 通过（399.12 秒） |

Windows 的可执行制品在本机临时目录下运行。直接从 G 盘运行的首轮，WinFsp 返回 `STATUS_CANCELLED`，部分 Rust SDK 子进程返回 `os error 5`。相同提交、临时源码快照及本机制品上的重跑通过。两端独立域进程套件的首轮均缺少原生程序目录 `PROBE_LIB`，完整发行包验收生成并提供该目录后通过。

Debian 首轮运行前只构建了 SDK example。为动态库补齐 `target/debug/libatelier_client.so` 后，#154 原生用例和首轮受影响的事务切换组分别通过，后者 9 通过、0 失败，59.23 秒。完整内核库补跑 135 通过、0 失败、10 忽略，164.63 秒。

两端绑定生成检查通过，覆盖 38 个 ABI 导出和四种生成绑定。文档检查、新增 Rust 用例格式检查和 Git 空白检查通过。全仓库 `cargo fmt --check` 报告基线已存在的差异，包括 `client/build.rs`。生成头文件和 ABI 元数据与基线一致。

工作区保留原始证据。Windows 日志位于 `target/issue154-windows-*.txt`，Debian 日志位于 `target/issue154-evidence/debian/`。

## 验收边界

跨日回收用例以明确时间戳验证 72 小时边界，端到端用例使用真实文件库正常关闭和重开。本轮未测试物理断电、FUSE passthrough、其他操作系统或架构、浏览器 Web 页面，以及 `mounted_media` 性能比较。发行包验证使用本地构建产物。GitHub 的 PR 基线已核对，Gitea 镜像基线未独立复核，本会话没有取到该主机的凭据。
