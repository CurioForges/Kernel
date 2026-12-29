# #100 Debian 生命周期测试偶发并发超时

只读归因阶段，与 #94 / PR99 的回执代际修复独立。GitHub 与 Gitea 当前正式主干一致；此 PR 的施工基线为当前正式主干，PR99 的已验证提交仅作为既有证据来源，不在本分支重复实施。

## 已知事实

- PR99 commit 4343c8aa67f7d9ab5215c4bbf4eccebdeacc537b：Windows 全量通过；Debian 默认全量生命周期目标 76/77，其中一项并发测试超时，随后同 commit 串行生命周期目标 77/77（148.58s）。
- 尚无证据证明首次超时由产品回归、并发调度、测试夹具或主机负载中的任何一项造成。
- 保留首次失败和复验成功，不删失败、不把串行成功当并发稳定证明。

## 本阶段规范

核对已有测试摘要、时间线、资源记录和普通测试的预期行为，报告确切事实、缺失证据、可归属的职责边界。此阶段不重新执行故障注入、异常或压力探测，不修改产品、测试或环境，不操作生产服务。若仅靠现有普通证据无法确认根因，明确记录未知以及后续正常、小范围验证所需的证据，先交付分析报告。未经独立确认与授权不扩展为修复任务；保持草稿，禁止自动合并。\n\n## Dot 静态证据归因（2026-12-29）

### 可确认的事实
1. #99 的修复提交 `4343c8aa67f7d9ab5215c4bbf4eccebdeacc537b` 未修改 `tests/cases/lifecycle/integration.rs`（与正式基线 `df92b68` 路径差异为空）。
2. 首次 Debian 全量的生命周期目标 76/77；同一源码的整组生命周期串行复验 77/77，耗时 148.58s。串行仅限制测试框架同时执行的用例数量，目标用例内部仍实际并发。
3. 这不是 #99 首次伴随出现的问题。此前 #91 的[原始验收报告](https://github.com/CurioForges/Kernel/pull/91#issuecomment-8164518145)明确记录了同名测试：Debian 默认套件 worker 接收超时，worker_0 收到 91/120；同一实现单独复验 9.78s 通过。[独立复核报告](https://github.com/CurioForges/Kernel/pull/91#issuecomment-8164585650)保留首轮失败并确认未查明根因。

### 测试代码的确定性设计缺口
[`test_concurrent_multidomain_stress`](https://github.com/CurioForges/Kernel/blob/4343c8aa67f7d9ab5215c4bbf4eccebdeacc537b/tests/cases/lifecycle/integration.rs#L1454) 的 worker 接收截止时间在各 worker 线程启动时就开始计算（固定 15 秒）；随后其余 worker、发送方仍需建立与注册，所有发送方只在自己的屏障处共同起跑。worker 的计时没有与发送方真正开始工作同步，因此固定接收窗口混入了准备阶段开销，且各 worker 的有效业务时间可能不一致。默认套件同时执行其他用例，会增加资源竞争的可能；这解释为何该判据可能敏感，但现有数据无法量化本次的实际准备时间、排队时间、I/O 或调度延迟。

### 判断和责任
- **已知缺口**：测试计时边界没有隔离准备阶段，容易将准备或调度延迟混入业务接收窗口。应归属测试编排与判据，不应直接归给 Router/SDK 或以提高内核超时作为修复。
- **未证明**：#99 首轮异常的具体根因；如存在生产消息延迟，责任仍须按实际链路证据判定。此记录不能作为并发稳定承诺。
- **优先建议**：若后续明确授权完善测试，先保证测试的准备阶段与实际业务测量边界一致，并分别记录准备、业务、排空耗时；不删除并发覆盖、不放宽正确性断言、不改生产内核，也不凭此简单加大固定时限。

本轮仅使用既有测试结果、公开源代码与此前公开验证报告，未再次运行测试、未访问被拒绝的资源或恢复受限会话。未执行根因复现实验；不伪造数据、不宣称该次超时已精确定位。\n\n## Test-only rewrite and validation (2026-12-29 15:17 Beijing)

Owner authorized independent rewrite after PR99 merge; the branch incorporates latest GitHub/Gitea master `2f730c605ae08fd427941491efa20e0bbc7b9dbe` without rewriting prior audit history.

- In `tests/cases/lifecycle/integration.rs`, register every worker and sender before the business threads start, then release workers and senders from one shared barrier. Preparation is no longer included in their receive interval.
- The unchanged 15-second value is now an inactivity watchdog, refreshed on real delivery or completion progress; it is no longer a fixed total message-processing throughput threshold. The expected message counts still bound progress, and a stall still fails with the prior diagnostics.
- Retain all four workers, eight senders, 480 business submissions, the three delivery policies, interleaved storage writes, expected completion/delivery counts, durable persistence/terminal assertions, and volatile/ephemeral eviction assertions. Participant setup is deliberately separate from concurrent business handling; this does not claim concurrent registration coverage.
- No production source, SDK, public contract, expected results, test count or normal CI configuration changed. No prior failed result is reclassified and no new root-cause claim is made.

Actual local validation: Windows x64, Rust/Cargo 1.97.1, `cargo check --offline --locked --test lifecycle` succeeded (48.62s); `git diff --check` passed. This verifies compilation, not runtime correctness. No product workload, fault injection, stress run, or restricted operation was executed during the rewrite. The rewritten runtime test has not been run. Keep this PR Draft and do not mark it verified/Ready based on compile-only evidence.
\n