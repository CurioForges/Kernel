# 建立内核域级事件订阅与定向交付

关联 [#56](https://github.com/CurioForges/Kernel/issues/56) 与[草稿 PR #60](https://github.com/CurioForges/Kernel/pull/60)。通用入口以 `1f71c12f2317da5a4dee7adf56b2e654d9ee7e2d` 为主干基线，包含 #35、#57 与 #65。12 月 26 日确认先独立建设 #56 的通用入口。

提供统一的订阅、初始快照与增量交付；事件仅从权威状态提交点产生，接收方来自真实关联及参与关系，不新增依赖图或广播，不替换旧 Observer。

## 源码与权威边界

| 事件或入口 | 生产者、对象、参与者和提交时机 |
| --- | --- |
| 订阅与退订 | [Router](../../src/router.rs) 使用已认证域和代际。普通成功订阅固定一个精确 Outbox，滚动候选订阅在提交后初始化。重复订阅返回原 ID。切换、失败、退订和退出按实际代际清理。 |
| 起始快照 | [Supervisor](../../src/supervisor/mod.rs) 从已安装进程及 relay 已确认目标构建本代绑定快照。在持有同一域状态锁时把快照项与结束标记提交到事件模块，随后状态改变只能在标记之后交接。空快照只有结束标记。 |
| `PortBindingChanged` | 初次激活在应用 Ready 后由现有 `Forwarder::switch` 得到成功确认。每个实际改变的绑定由所属域的本代接收，重复确认同一后端不产生第二个事件。TX-06 成功发布后，新代候选订阅以新后端为首次快照，旧代停止收新事实。未提交候选、真实后端未改变的 relay 恢复和旧连接排空不生成绑定变更。停止和故障撤销后端时，所属代际已经退出或正在收口，没有继承该订阅的参与代际。 |
| `AssociationCreated`、`AssociationChanged`、`AssociationSuspended`、`AssociationRestored`、`AssociationDestroyed`、`AssociatedDataChanged` | 待 #48 提供关联成员和事务提交权威。退出或销毁需要提交时原成员，其他情况采用该事务定义的相关成员。现有 Storage 路径只作为旧模型保留。 |
| `SessionCreated`、`SessionDestroyed`、`MessageCancelled` | 待 #55 提供权威会话参与者与终态、原执行代际。参与者订阅前提、活动会话退订、不可达语义及执行侧协作停止仍待决定。三类事实接同一端点与配送。 |

[事件模块](../../src/services/events.rs) 按生产者提交给它的实际域及代际查订阅，只持有订阅和序列。生产者在其权威状态锁下完成发布，并在释放同一锁前交接已提交事实；快照读取同一权威，订阅登记与快照交接处于相同顺序。涉及更多权威源的快照接入时，需要在同一顺序边界内读取并发布所有相关源，不能先提交后靠异步回调补登记。该阶段没有假定 #48 或 #55 的锁与状态形状。

唯一的出站交接沿用 Router 的公共系统帧发送器。它捕获实际代际 Outbox，避免出队时重新查当前域。事件进入 [Outbox](../../src/services/outbox.rs) 的普通系统帧 FIFO，共用内存窗口向临时 SQLite 的介质切换，且走原有物理写入故障处理。状态锁内只做状态投影和内存交接。物理写入、临时库及业务回调在锁外运行。事件身份和订阅序列见[公开契约](../current/capabilities/domain-events.md)。

## 阶段边界

本阶段交付通用入口、三套 SDK、帮助和现有端口生产路径。关联、会话和取消九项的接入与验收仍在 #56，依赖 #48 和 #55 的生产者。草稿 PR 保持开放，阶段合并由业主另行决定。

## 本地验收记录

实现提交为 `c8521f2f09fc1ef3c1bbcac6b3e5f232112a5eb3`，沿现有分支普通合入主干。GitHub 和 Gitea 的 `master` 读回均为 `1f71c12f2317da5a4dee7adf56b2e654d9ee7e2d`。GitHub fetch 成功，Gitea 的指定账号在 fetch 时无法取得可用凭据，主干读回使用 `ls-remote`。#55 的独立流式提交不在本 PR 祖先中。

`ca7093f483973d5b7058eb6c379b94f46fb739b4` 只修正帮助回归的断言。处理器发现返回整份契约，测试按消息名选择 `DomainEvent` 后再检查协议类型。两份源码包的哈希在 Windows 生成并在 Debian 现场校验。

| 源码包 | SHA-256 |
| --- | --- |
| `issue56-c8521f2.tar` | `f2f968b91efdbd889752baa698300da3c0bc8a5f654f4ad975a78d6438a29a25` |
| `issue56-ca7093f.tar` | `ed4cf06893d66ecb8d13ff9540d33257a653530eb853b149b874c23318243db7` |

| 环境 | Rust | Python | Node.js |
| --- | --- | --- | --- |
| HUR 原生 Windows x64，10.0.26300 | 1.97.1 | 3.11.15 | 24.13.0 |
| 原生 Debian 12 x64，Linux 6.1.0-28-amd64 | 1.97.1 | 3.11.2 | 22.22.1 |

真实进程验收使用公开 SDK 和控制入口、两路环回端口和真实 relay。每种 SDK 验证了首次快照与提交后增量、重复订阅、退订后快照重建、启动就绪与订阅同时开始、无关订阅者隔离、失败候选、旧连接排空前后的代际隔离、实际子进程退出和重新接入。回调门闩证明后续两个增量可以在第一个回调结束前完成，且回调可通过同一 SDK 发起普通请求。普通调用和 Observer 快照与状态事件也经真实入口验收。公共 Outbox 回归覆盖混合系统事件跨内存和临时盘依次取出。

| 实跑命令（Debian 的 Cargo 使用 `+1.97.1`） | Windows | Debian |
| --- | --- | --- |
| `cargo build --offline --manifest-path sdk/rust/Cargo.toml --example domain` | 通过 | 通过 |
| `cargo test --offline --locked --test rust_sdk_e2e domain_events::domain_events_reach_the_owning_generation_in_all_sdks -- --ignored --exact --nocapture` | 三套 SDK 子进程通过 | 三套 SDK 子进程通过 |
| `cargo test --offline --locked`（Windows 追加 `--no-fail-fast`） | 262 项通过 | 279 项通过 |
| `cargo test --offline --locked --test rust_sdk_e2e -- --ignored --test-threads=1 --skip domain_events::domain_events_reach_the_owning_generation_in_all_sdks` | 6 项通过，帮助断言另见复测 | 6 项通过，帮助断言另见复测 |
| `cargo test --offline --locked --test rust_sdk_e2e strict_contracts::strict_contracts_across_three_sdk_processes -- --ignored --exact`（`ca7093f`） | 通过，覆盖三套 SDK | 通过，覆盖三套 SDK |
| `cargo build --offline --locked --release` | 通过 | 通过 |
| `cargo test --offline --manifest-path sdk/rust/Cargo.toml` | 13 项通过 | 13 项通过 |
| `python -m unittest discover -s sdk/python/tests`（Debian 用 `python3`，`PYTHONPATH=sdk/python`） | 31 项通过 | 31 项通过 |
| `node --test sdk/nodejs/tests/domain.test.mjs` | 35 项通过 | 35 项通过 |
| `python scripts/check_docs.py`（Debian 用 `python3`） | 通过 | 通过 |
| `cargo fmt --check`（Debian 另用已安装 rustfmt 的 `+stable`） | 返回 1，基线可复现 | 返回 1，见相同基线文件 |

两端验证了 release 二进制的 `handlers --builtin --target kernel.events --json`，目录包含两个订阅请求和一项无回复的内核事件。Windows 站点用 `npm ci --ignore-scripts`、`npm run build`、`node verify.mjs` 验证了 120 个 HTML 页面和本地链接。格式检查的基线差异见 `src/core/mod.rs`、`src/core/nucleus.rs`。新增 Rust 文件的单独格式检查及 `git diff --check` 均通过。Windows 第一次全量在受限环境里无法结束 Observer 用例自行启动的子进程，原生重跑两项均通过。

源码包、哈希和 Windows 核心验收原日志保存在工作树的 `target/issue56-evidence/`。Debian 原始记录保存在 `/home/kernel-issue56.hda9M9/logs/`，并已复制到 `target/issue56-evidence/debian/logs/`。验收范围是上述两台隔离测试机，正式六平台工作流、其他系统与生产环境未运行。其余与本阶段无关的默认忽略用例沿用仓库测试选择。
