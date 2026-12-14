# 修复：内核异常重启后旧代际 outbox 残留

状态：已实施并通过本地复测；本 PR 不引入新机制。

## 实测证据

2026-12-14 独立 Linux x86_64 黑盒实验使用 v0.0.9、PR #19 head `1ae6c9d39cef891a0faf7236f57530c188020844` 的 GitHub Actions [构建 49183087123](https://github.com/CurioForges/Kernel/actions/runs/49183087123)，runtime artifact 16704982818，二进制 SHA256 `17d975a6f0f0b06d413b78c999b35bbdd6d46170142aa251e50fb7477a25eb90`。使用独立数据库及合成业务域，不涉及生产数据。

复现：提交 durable Echo 请求，测试处理器进入 Started 后对内核 SIGKILL；重新打开同一数据库并启动内核。旧消息正确收敛为 execution_failed / kernel_restarted_with_inflight_delivery / execution_outcome:unknown，没有重新执行业务。检查 SQLite 发现：

- integrity_check = ok；messages 在途行数 = 0。
- 终态审计记录 3006 条（completed 3005，execution_failed 1），重复终态 = 0。
- kernel_outbox 残留 id=3005、priority=1、frame_type=deliver，delivery_id=`msg_1797249154774_eb52c57a082740c5b4075a9f3e19801a_00000000000000006028`，target=worker0.echo，message_type=Echo，业务 data={"id":"kernel-crash-in-flight","mode":"sleep"}；对应 audit 终态 execution_failed。
- 再次启动（无业务域）并关闭后，旧投递行仍存在。

可见缺陷是已终结投递的持久资源未回收；未观察到重复执行、错误路由或数据丢失。最新 master `713858ac22aed8b540cea5f9b2dddee6259924aa` 中相同恢复路径经静态复核仍存在，但未独立构建运行该版本。

## 根因和修复约束

[src/services/ledger.rs](../../src/services/ledger.rs) 启动恢复事务（354–375 行）将旧 messages 行终结并移入 audit，却未删除对应 kernel_outbox 行。正常 persist_advance 的终态事务（1055–1060 行）会同时删除 messages、对应 delivery_id 的 outbox 并写 audit。

在权威 ledger 启动恢复事务内完成失效旧代际投递的回收，与旧消息收敛保持原子性。既有孤立终态投递也应被清除；不能仅遍历当前 messages 而遗漏已无 live 行的历史残留。检查旧代际控制回执的清理语义及归属，按既有契约处理，不将未经验证的推断扩大为新机制。不删除 audit、业务存储或文件，不增加全历史扫描、定时清理器、重放机制或 SDK 改动。保留启动前坏行校验及显式错误，不以无条件清空掩盖损坏。具体最小 SQL 由实现者按现有所有权/事务语义确定。

## 验收

- [x] 扩展 tests/cases/transport/outbox.rs 的 abrupt_exit_fixture / actual_host_restart_preserves_failure_record_without_replaying_old_generation；构造真实可证明的持久 outbox 行，先断言故障前存在，修复前失败、修复后通过，避免空队列假通过。
- [x] 覆盖已开始业务期间内核异常终止；恢复后旧消息具有唯一 execution_failed 终态、原因正确、execution_outcome=unknown；不重新投递或执行。
- [x] 恢复后旧代际无效 outbox 行为零；重复重启保持零；覆盖已存在的 orphan（audit 已终态、messages 无记录）而非只测试新崩溃。
- [x] 验证恢复事务失败不产生半完成的持久状态；已有坏行校验不退化，历史 audit 不丢失、不重复，正常新代际调用仍可执行。
- [ ] 运行定向回归及全量相关测试，使用真实 Linux 进程重放复现，记录修复前后账本计数及测试命令；跨平台 CI 检查。不得把历史 CI 当成本次修复结果。
- [ ] 不扩大修改范围；不合并、不部署，提交实现和验收证据后等待独立复审。


## 实施与复测结果

仅在现有启动恢复事务追加一条 SQL：回收旧代际有 delivery_id 的业务投递。此时数据库独占锁已经获取，原有坏行校验已通过，旧消息已统一写入终态审计。无需扫描 audit；历史孤立投递也会清除。不改变控制回执、业务存储、SDK 或重放语义。

- 修复前 Windows 回归在清理断言失败：两条确定存在的持久投递（一个 Started、一个已审计终态的孤立记录）重启后仍为 2；修复后为 0，二次重启仍为 0。
- SQLite 触发器模拟清理写入失败：恢复报错，Started 消息、旧审计和两条投递保留，事务没有半提交；移除故障点后恢复正常。坏行仍由原启动校验拒绝。
- 独立 WSL Linux x86_64 进程验证：真实 SDK 处理器进入 Started 后 SIGKILL 内核，业务 outbox 计数 1 → 0 → 0；只有一条 execution_failed 终态，执行结果为 unknown；旧调用未重放，新调用完成，SQLite integrity_check 为 ok。
- Windows：cargo test --locked --offline --test transport --test reliability -- --test-threads=1，43 项通过，0 失败；6 项正常忽略（其中子进程 fixture 由父测试执行）。
- WSL Linux x86_64：transport 7 项通过，0 失败；1 个子进程 fixture 单列忽略。
- 没有改动生产实例、直接合并或发版。远程跨平台 CI 单独核查。
