# #71 · Atelier Kernel Agent Skill 历史候选验收

> Historical SDK-based candidate only; see [final native ABI acceptance](issue-71/README.md).

验收日期为 2026-12-29。施工沿用 [Issue #71](https://github.com/CurioForges/Kernel/issues/71) 的草稿 [PR #82](https://github.com/CurioForges/Kernel/pull/82)。交付一个符合 [Agent Skills 规范](https://agentskills.io/specification) 的 `atelier-kernel` 目录、三篇按任务读取的参考说明、公开安装入口和最小 Python SDK 示例。安装只需复制 Skill 目录。业务能力从已选实例实时发现。

## 版本与环境

- 两端 master 和运行时源码基线均为 `2d94c9007a58795d39d2c6f70621dcee15b08676`。平台候选报告 `atelier-kernel 0.0.10`。Skill、参考说明与可运行示例以 `151264f7c502fc2736297664c160c62c86464068` 的内容通过验收。验收提交之后的公开说明补充了预览包来源。
- [v0.0.10 公开预览](https://github.com/CurioForges/Kernel/releases/tag/v0.0.10) 指向标签提交 `695411c1848fd1d41157715c6629701695f18263`。已查发布状态、运行时资产和校验文件名称。本次真实运行使用上述源码基线构建的候选。

| 环境 | 构建与安装 | 端到端 |
| --- | --- | --- |
| Windows x64，系统构建 26300，PowerShell 7.7，Python 3.11.15，Rust 1.97.1 | `cargo build --locked --offline --bin atelier-kernel`。从同源码用 `python -m pip wheel --no-deps --no-build-isolation --no-index -w ARTIFACTS ./sdk/python` 构建 wheel。指定独立 SDK 缓存，在新虚拟环境执行 `atelier-kernel sdk install python --project PROJECT --env VENV --artifacts ARTIFACTS --offline --json`。 | 安装、发现、调用、日志、更新、失败回滚和离线恢复通过。Codex CLI 0.180.0-alpha.5.1 列出项目 Skill 且 `enabled: true`。 |
| 原生 Debian 12.8 x86_64，Linux 6.1.0-28-amd64，Python 3.11.2，Rust 1.97.1 | `CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo +1.97.1 build --locked --offline --bin atelier-kernel -j 4`。构建目录约 811 MiB，复用本机依赖缓存。使用同一打包命令，从经 SHA-256 检查的本地 wheel 执行 `VENV/bin/python -m pip install --no-deps --no-index WHEEL`。离线 SDK 安装命令如实报告机器缺少 uv。 | 安装、发现、调用、日志、更新、失败回滚和离线恢复通过。Codex CLI 0.179.0 列出项目 Skill 且 `enabled: true`。 |

两端分别将完整目录复制到空项目的 `.agents/skills/`，使用独立数据库、文件根与控制管道。同版本 SDK 自描述通过 `atelier-kernel sdk status python --project PROJECT --env VENV --json` 和 `atelier-kernel sdk python --help AtelierDomain.request --project PROJECT --env VENV --json` 核对，均得到 `ready`、`help_available: true` 和版本 0.0.10。

## 公开流程与结果

完整参数、示例及替换项见 [公开安装和使用流程](../current/operations/agent-skill.md)。两端以自动断言执行下列公开 CLI；Windows 另由本任务 Codex 读取已安装 Skill，按其指引执行实际只读发现和一次契约内调用，得到 `completed` 与 `{"echo":"agent acceptance","version":"v1"}`。

| 路径 | 实跑命令与结果 |
| --- | --- |
| 初始化与实例识别 | `--init ./demo`、`--check ./demo/sample_py.json`、`--db ./demo/kernel.db --root ./demo/data --control-pipe PIPE`。用 `control hello --pipe PIPE` 确认版本和 PID，`control snapshot --pipe PIPE` 返回空域，`control handlers --pipe PIPE --json` 返回空业务路由。 |
| 契约与普通调用 | `control attach --spec ./demo/sample_py.json --pipe PIPE` 返回 `assembly_status: pending`。就绪后用 `control handlers --target sample_py.ping --pipe PIPE` 读取契约。以 `call sample_py.ping JSON --envelope --db ./demo/kernel.db` 发送契约内对象，收到 `completed`；将 `data` 改为数组后收到 `contract_invalid`，退出码非零。内置描述及通过 `call kernel.registry` 执行 `QueryHandlers` 的只读发现也通过。 |
| 新域和 SDK 调用 | 用 `--check ./demo/skill_demo.json` 检查公开 Python 示例规格并 `control attach`。同一个 Skill 的四个文件哈希均未变。目录新增 `skill_demo.relay`，按其完整契约调用。域通过 Python `AtelierDomain.request` 调用样例域，并直接使用回执数据，返回 `{"echo":"hello","version":"v1"}`。 |
| 日志和因果 | 发现 `kernel.logger` 的 `QueryLogs` 后通过 `call kernel.logger JSON --envelope --db ./demo/kernel.db` 按 `message_id` 读到 `sent`、`received`、`started`、`completed`，以 `relation: children` 找到指向 `sample_py.ping` 的已验证子消息，并按子消息 ID 读到 `Received ping`。 |
| 更新和失败回滚 | `control update skill_demo --pipe PIPE --spec ./demo/skill_demo_v2.json` 返回不同的旧、新 PID，调用返回 v2。将候选改为故意在 SDK 启动时失败的 `./demo/skill_demo_broken.json`，同命令返回 `update_failed`，`diagnostics.stage` 为 `application_startup`。定向 snapshot 仍为 v2 PID，调用仍为 v2，按 `diagnostics.operation_id` 查到了故意注入的故障。 |
| 离线自检 | 停止各自隔离宿主，两端退出码均为 0。执行 `--db ./demo/kernel.db --root ./demo/data --smoke-test`，恢复两个域并确认注册。追加 `--smoke-probe sample_py.ping ping 'Received ping'`，确认四阶段回执和持久日志。 |

## SDK 和文档核对

- Windows 从同源码离线打包 Node.js tarball 和 Rust crate，以 `sdk install node`、`sdk install rust` 搭配 `--project PROJECT --artifacts ARTIFACTS --offline --json` 分别安装。用实际帮助查询 Node.js `AtelierDomain.request` 和 Rust `AtelierDomain::request`，均返回版本 0.0.10 的签名。
- Windows 已有回归 `cargo test --locked --offline --test lifecycle native_cli_flushes_stream_results_and_cancels_disconnected_calls` 和 `cargo test --locked --offline --test rust_sdk_e2e native_sessions_require_both_subscriptions_and_cancel_only_the_closed_session` 各通过一项。构建既有 Rust SDK 示例 `cargo build --offline --manifest-path sdk/rust/Cargo.toml --example domain` 后，执行 `cargo test --locked --offline --test rust_sdk_e2e CASE -- --ignored --nocapture`，其中 `CASE` 分别为 `sdk_stream_consumption_and_terminal_results` 与 `sdk_sessions_cancel_running_stream_and_release_resources`，每项覆盖 Python、Node.js、Rust SDK 并通过。
- `python scripts/check_docs.py`、`python scripts/test_docs_snapshot.py`（3 项）、Skill 格式检查和 `git diff --check` 通过。文档站 `npm ci --ignore-scripts`、`npm run build`、`node verify.mjs` 通过。npm 安装时报告现有依赖有一项高危审计告警，本工单未改动站点依赖。

## 证据指纹

记录原始文件的 SHA-256。日志保存在各自隔离的验收目录中。

| 文件 | SHA-256 |
| --- | --- |
| 两端运行时源码归档 | `d5b757ba988217f13c9fed8548ffef8cf46691268415b4c73ecf11f8cbd376c7` |
| Debian 验收使用的 Skill、指南和示例归档 | `d16b6def6d650563f61b52706379e96cd23bc11a415e5b280d90f84ad9c0f1f4` |
| Windows 候选二进制 | `e387b2f5eb2587c50352e6830d5cd4aac697a3f09807df22664a1e3c264c4bb1` |
| Windows Python wheel | `1cc1a624d2fc803b3dd242d905546e2b510402931bb126f54acb0bc55b56a5be` |
| Windows `windows-final.log` | `adc505d3f0b148e10d4805d126caff153de8e3cd2482d839909629997ea6991e` |
| Windows `windows-codex-final.log` | `89ed2860262955cf5b973d3c38e786f41dc7ff2ec7397ad092a7c4a548a10056` |
| Windows 三 SDK 流式与会话 `modes-sdk.log` | `5390e25242d66f06bb9809bfa82833b3e22c61eda37338df9145c0f019cbe4b3` |
| Debian 候选二进制 | `56f451ba1e806f47c370f8b6aea24451d47b366aa7a7550737c15fcb5cdc7bec` |
| Debian Python wheel | `8d77ae9a23c1879fda48bb429d9910024f497ee2c462bf5e30e9d9f5a4ab317e` |
| Debian `linux-final.log` | `668bf2e9b9327cfa5414f49a1985ccacdf4c54c74b96d8935ba238922fe9e868` |
| Debian `linux-codex-final.log` | `4f1b6586557e5e916efabba8f08a3d06b4c3e447053fdee5394e0823da47349f` |

## 待最终核对

- #75 对齐 0.1.0 最终 CLI/SDK、处理器声明及发布后的下载链接。预览包只核对发布元数据与资产清单，正式包下载未执行。
- Codex 项目发现由真实本地 `skills/list` 验证。当前 Agent 的运行记录和两端公开命令验收均已保留。未另开基于模型的独立会话评测隐式选用，未验证其他 Agent、macOS 或 ARM64。
- 代码变化仅含公开示例。内核、SDK、公共运行时契约、工作流和冻结版本文档保持原状。PR 继续保持草稿，独立审查、合并、发版与部署仍按各自流程执行。
