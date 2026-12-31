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

业主明确暂存是来源域代际附属容器，不是全局容器加来源标签。已按该边界整改，新的完整本地验收证据将在重验完成后补充。第一轮数据不作为整改后的验收。
