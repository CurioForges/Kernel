# #48 和 #56：本域字段关联及定向事件

本施工使用 [#48 的权威值规则](https://github.com/CurioForges/Kernel/issues/48#issuecomment-7899076866)、[五个空运行周期算法](https://github.com/CurioForges/Kernel/issues/48#issuecomment-7899143361)及 [#56 的统一域事件契约](https://github.com/CurioForges/Kernel/issues/56)。

- Ready 只声明认证域自己的 `group_id/record_id/path`，相同组自动聚合。本域字段必须已存在。绑定失败整体回滚，声明代通过原管道取得结构化 Ready 结果，域接任照常。 [D02](https://github.com/CurioForges/Kernel/pull/49#issuecomment-8116328332)
- Storage 的同一 SQLite 事务提交权威值、已绑定副本、索引和保护。离线仍同步；最后退出后保留权威值。持久宿主每次启动原子结算已结束周期，达到五个连续空周期删除组元数据。 [D01](https://github.com/CurioForges/Kernel/pull/49#issuecomment-8116262844)
- 六种关联事实经现有 `kernel.events` 交接。关联事务只在 COMMIT 到内存交接之间取 Storage 发布锁；订阅和候选激活在 Registry/Sessions/Supervisor 锁之前读已提交快照。候选首快照失败用原订阅的 `snapshot_failed` 结束。 [D03](https://github.com/CurioForges/Kernel/pull/49#issuecomment-8116396889) · [Dot 锁序复审](https://github.com/CurioForges/Kernel/pull/49#issuecomment-8116622647)
- 已获取数据库独占权后，复用结构检查，在 Ledger 建表和恢复前拒绝既有结构不符的库。空新库照常初始化，不迁移。去除各项关联固定数量边界，保留现有字节、路径和资源约束。 [最终 D04](https://github.com/CurioForges/Kernel/pull/49#issuecomment-8116442334) · [D05](https://github.com/CurioForges/Kernel/pull/49#issuecomment-8116428262)

验收范围为 Windows 和原生 Debian、三套 SDK、六种关联事实与四种既有事实、故障和快照竞态。当前契约见[原子数据关联](../current/capabilities/atomic-data-associations.md)与[域事件](../current/capabilities/domain-events.md)。
