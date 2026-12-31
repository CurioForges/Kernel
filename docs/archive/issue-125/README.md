# Issue #125：业务消息投递契约收敛

- 工单：[Issue #125](https://github.com/CurioForges/Kernel/issues/125)
- 交付：[PR #126](https://github.com/CurioForges/Kernel/pull/126)
- 开发基线：`c166b5e6dc2cc4c881fdd085ec47f4684ce40e72`（GitHub / Gitea master 一致）
- 主体实现与专项测试：`a1acc1981ec2962f9110cef058cd331136b69e8b`
- 验收测试契约对齐：`959515671848da88197e4c89447ead39d69a6a65`（只修改 Linux 停止域 outbox 用例，产品源码未变化）

## 1. 已实现的公开契约

| 目标状态 | Durable（默认） | Volatile（显式） |
| --- | --- | --- |
| 在线 | 原有目标契约校验及投递 | 原有目标契约校验及投递 |
| 已装配、未上线 | 被动暂存，发布上线后按原身份投递 | 立即失败 |
| 未装配 | 立即失败 | 立即失败 |

- 业务域只声明 durable / volatile；默认持久。消息类型不再隐式决定业务交付策略，内部 Ephemeral 不作为第三种业务类型。保留已有消息身份、判重与四阶段回执。
- Rust 调用通过 MessagePolicy；原有 C ABI 的请求、begin、fanout JSON 参数支持 delivery，默认省略。ABI 导出符号及生成绑定数量不变，相关自描述及契约文档同步。
- 来源域每个代际的独立被动暂存池是其代际登记的附属容器，内部只按目标逻辑域分组；没有 Router 全局暂存池或专用全局锁。复用现有目录的短暂同步、来源代际生命周期和消息账本门，保留编码载荷、已有消息 ID、逻辑 ID、序号、因果上下文及调用参数。暂存 Sent 通过现有持久账本发布，正式投递将原有在途记录纳入既有 outbox 提交，不制造第二个 Sent。
- Supervisor 的实际上线发布驱动交付，继续使用原有路由、目标契约与回执通路。源代际切换、退役、非正常退出及目标解除装配驱动未投递消息终态清理；已经正式投递的消息继续沿原有消息相应的生命周期运行。
- 暂存池不是另一个持久队列：重启不重放其载荷，既有启动恢复机制终结未完成记录。不新增轮询、后台线程、自动重试或跨模块事务。
- 本次不涉及业务域迁移、部署、发版或与本工单无关的功能。

## 2. 专项验收

两个真实进程测试（Windows 和原生 Debian 均通过）：
- integration::issue125_offline_assembly_pending_delivery_and_policy：在线两类交付，已装配离线暂存/快速失败，未装配立即失败，注册上线后原 ID、逻辑 ID 与阶段顺序一致；处理器调用因果关系保留；目标无对应处理器时正常失败；源代际退出、目标解除装配与内核重启不重放。
- integration::issue125_source_rolling_cutover_retires_only_undispatched_messages：实际进程滚动切换，旧代际已投递消息正常完成，未投递消息进入明确失败终态，新代际独立暂存并正常完成；源进程异常退出只清退尚未投递的记录。

跨语言实际进程用例验证 Rust、Python、Node 调用及显式 Volatile fanout；生成器确定性检查通过（38 个 ABI 导出 × 4 种语言）。

## 3. 第一轮本地验收记录（原实现 9595156，供历史对照）

| 检查 | Windows x64 | 原生 Debian 12 x64 |
| --- | --- | --- |
| 全量默认用例（顶层统计） | 346 通过，0 失败 | 363 通过，0 失败（原全量与修订后 transport 完整复验合计） |
| 修正后 transport 全套复验 | 6 通过，0 失败，2 忽略；1.69s | 8 通过，0 失败，2 忽略；70.25s |
| Rust/Python/Node 专项（ignored 显式执行） | 12 通过，0 失败；135.12s | 12 通过，0 失败；420.46s |
| Release 构建 | 成功；1m07s | 成功；1m09s |
| #125 两个真实进程专项 | 通过 | 通过 |

默认测试统计排除了由一个顶层测试启动的嵌套 1 项测试输出；跨语言专项单独列出。默认忽略项保持原有标记。Windows 使用 Python 3.11，Debian 使用 Rust 1.97.1、普通 FUSE（ATELIER_C4_MODE=ordinary）。两个平台执行的产品源码一致；Linux 验收使用对应 commit 的源码归档，核对变更文件内容与 Git blob 一致。最后一次测试修订不触及产品代码。

实际指令（平台原生构建目录及现有编译缓存）：

```text
cargo build --locked --offline -p atelier-client --example domain
cargo build --locked --offline
cargo test --locked --offline --no-fail-fast -- --test-threads=4
cargo test --locked --offline --test transport -- --test-threads=4
cargo test --locked --offline --test rust_sdk_e2e -- --ignored --test-threads=1
cargo build --locked --offline --release -j4
python scripts/check_docs.py
python tests/bindings/generation.py
git diff --check
```

Debian 对应 Cargo 命令显式使用 `+1.97.1`。文档检查覆盖 113 份 Markdown；绑定生成和 diff 检查均通过。

验收期间实际发现并处理两项测试问题：
1. Windows 旧诊断夹具误用了 Microsoft Store Python 执行路径，进程启动产生 Win32 error 1920。切回原验收使用的 Python 3.11，原测试及完整回归均通过。未为该问题修改产品代码。
2. Debian 原 outbox 用例仍将已停止但保持装配的域视为立即不可投递。修订该断言以验证新契约：Durable 暂存且无旧 outbox 信封、Volatile 立即 TargetInvalid 且不写入持久账本、解除装配终结暂存。原有大量消息、域隔离、停止与清理断言保留。

未执行：Mac/ARM、额外高负载或断电实验、正式多平台发版构建及生产部署。普通代码 PR 另按既定流程执行 Linux x64 快检，不将快速检查当作合并授权。

## 4. 来源代际所有权纠正（2026-12-31）

业主明确暂存是来源域代际附属容器，不是全局容器加来源标签；它仅是投递路径上的被动等待位置，不拥有独立消息状态。Ledger 仍是消息生命周期唯一权威。已按该边界整改：

- 实现 `bcda3d781ffe837a334cb2ce4d5f66a70d2737fa`：Active DomainEntry 与 CandidateEntry 各自直接持有按目标逻辑域分组的 PendingPool；移除 Router 全局池、专门 Mutex 与按来源全局扫描。来源代际切换时把候选容器移入 Active 并取出原代际容器终结，异常退出、候选取消、卸载直接消费对应容器。目标上线/解除装配只对各来源容器执行目标键检索，不遍历其他目标的待投递消息。没有新增锁、线程、轮询、状态机或跨模块事务；现有域目录锁只保护容器结构短操作，消息的状态转换、回执与投递复用原机制。
- 扩充原 #125 实际进程专项：两个独立来源同时等待同目标，上线后各原 ID/四阶段均正常；同名来源替换时另一来源的等待消息仍为 Sent；目标解除装配终结各自等待消息。既有滚动、异常退出、原原因果及重启不重放断言仍保留。
- 测试修订 `8363d058bdedb3ff8473aa820f844925d8d07227`：只修改 tests/cases/lifecycle/state_observation.rs，不改产品代码。旧 Python 观察测试原始 414 份实际快照已明确收到 revision 912（303 域、300 burst 域均 faulted、worker active），但回调完成顺序末尾为 885,893,899,912,902,896,901；旧判据只选文件末行导致错误判定。原始报告 SHA256 `d2d2a061b241900f50c94546aba822d45b05a66b2bb815f2d9c614333e324f5c`。同产品未改判据独立复跑 3/3 成功；修正为在同一实例流中选择最高 revision，新增现场顺序的确定性判据测试，不改变真实观察订阅契约。
- Debian 第一轮原产品完整回归只有既有 zero-domain preflight 用例失败：控制面实际就绪 9.719s，E05 真实探针到达 2s deadline 后报告 unverified，E20 cleanup_not_confirmed。此次没有改变 preflight 产品源码、阈值或判据；完整 lifecycle 套件再次执行，原用例及所有其他用例通过。只记录首次真实探测超时与复验通过，不把它当作 #125 已证明的产品缺陷，也不推断未测的环境根因。

### 整改后的实际双平台验收

| 检查 | Windows x64 | 原生 Debian 12 x64 |
| --- | --- | --- |
| 两个 #125 专项 | 2/2；5.64s | 2/2；20.17s |
| 全量默认用例（顶层） | 347 通过，0 失败 | 364 通过，0 失败 |
| 修订后完整 lifecycle 套件 | 77/77；40.28s | 82/82；110.52s |
| transport 全套 | 6/6，2 忽略；4.48s | 8/8，2 忽略；82.52s |
| Rust/Python/Node 专项 | 12/12；137.85s | 12/12；465.83s |
| Release 构建 | 成功；43.69s | 成功；1m09s |

默认用例统计按第一次全量各未改动套件的实际通过数，加修订后完整 lifecycle 套件替换原失败套件；新增一个判据单元测试，不重复计嵌套测试和专项。Windows 与 Debian 的全部变更文件核对最终 Git blob 一致；正常 Rust/Python/Node 专项和 Release 使用同一产品源码 bcda3d7，8363d05 仅变更 lifecycle 测试文件。执行命令同上，补充 `cargo test --locked --offline --test lifecycle issue125 -- --test-threads=1`、`cargo test --locked --offline --test lifecycle -- --test-threads=4`。文档检查 113 份、38 个 ABI × 四语言绑定确定性及 diff 检查通过。未新增未执行项、未发版或部署。本次改正后另行转待审并运行新提交的 Linux x64 快检；按业主指令不合并，等待同工单独立实现比较。
