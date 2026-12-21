# 原子数据关联

各域在应用初始化完成时声明希望同步的本域字段。每个域通过本域存储读写真实副本。内核在同一个 SQLite 事务内提交源记录、关联副本、索引和关联版本。单次查询读取提交前或提交后的视图。连续查询仍可能跨过提交点。

## 初始化声明

域通过现有应用 Ready 帧的可选 `storage_associations` 提交本代完整清单。每个条目包含 `group_id` 和完整的 `members`。列表为空或成功 Ready 省略字段时，本代不声明绑定。该用于声明的 Ready 帧最多 256 KiB，每域一次最多 32 个组。SDK 在注册和 `on_start` 完成后发送。域可以在此后通过 `StorageAssociationQuery` 查看声明结果。

```json
{
  "frame_type": "ready",
  "storage_associations": [
    {"group_id":"job-status","members":[
      {"domain":"worker","record_id":"r1","path":"/state"},
      {"domain":"dashboard","record_id":"row9","path":"/item/status"}
    ]}
  ]
}
```

组 ID、域名和记录 ID 最长 128 字节。每组 2 至 8 个成员，跨至少两个域。路径是最长 256 字节、最深 16 层的非根 JSON Pointer，使用 `~0` 表示波浪号，使用 `~1` 表示斜线。路径只沿对象键访问，可使用整个对象或数组作为字段值。对象键顺序无关，数组项顺序有意义，整数和浮点表示分别比较。显式 JSON null 是值。字符串和数字之间没有隐式转换。

## 生效、释放及修复

- 完整声明授权本域字段，绑定归域。参与同步的域须声明匹配的成员清单。同一组的清单顺序无关。首次创组须清单各方均确认且各字段已存在、值精确相等。有冲突时暂停，不选择任何一方作为值来源。
- 候选初始化期间旧代继续提供业务和绑定同步。候选成功接任后，Storage 才应用声明。进程按原流程接任，绑定在随后 SQLite 提交后生效。失败候选保留旧绑定。完全相同的有效清单沿用原绑定、保护及版本，跳过 SQLite 绑定写事务。
- 接任时未收到声明等效于明确空声明。完整清单省略旧组时只解除该域对应字段保护，退出的字段不再参与同步，原值保留。其他域的声明和保护继续有效。最后一个受保护成员释放后，关系清理，组 ID 可重新使用。声明事务错误保留已确认状态并记录告警。
- 字段缺失时，本域完成声明后可在 `StorageInsert` 或 `StorageUpdate` 附上 `initialize_associations: true` 填充自己缺失的字段。同一事务会尝试激活所有已声明且值一致的组。已有值冲突时，域可先用有效声明省略该组，修正解除保护后的本域数据，再按一致清单重启确认。更改清单时可使用新组 ID，或在原组完整释放后复用原 ID。
- 已生效组接入清单内的新位置时，Storage 在同一事务中读取旧有效位置、对齐新增字段、更新索引与组版本并授予授权。旧有效位置用当前已提交值，一个旧位置即使用它的值。新增位置的旧值不参与选择。若新增位置没有记录或字段父对象，声明保持未确认并报告原因。
- 滚动更新期间，候选及退役代际不能借用在役声明修改受保护字段。切换应用声明时，发现遗漏、无效声明或初值冲突会记录告警。控制面结果包含已确定的组状态。域启动和更新沿用既有就绪条件和失败规则。

候选阶段只准备声明。接任后到 SQLite 提交之间，旧绑定仍是存储权威，待确认的新字段拒绝可能被对齐覆盖的独立写入。内核在这段期间崩溃时重启使用 SQLite 已提交的保护状态，由正常初始化重新声明。进程单独停止不会解除域的已提交绑定，域使用空清单或省略组主动退出。

## 查询和条件写入

`StorageAssociationQuery` 的目标为 `kernel.storage`，参数为 `group_id`，`data` 为空对象，默认使用 Ephemeral。查询向组成员返回 `group_id`、`state`、`revision` 以及带 `authorized` 的声明清单。三种组状态为 `pending`、`active`、`suspended`。业务值通过 `StorageQuery` 返回。使用 `atelier-kernel handlers --builtin --target kernel.storage` 查看内置请求契约。

`StorageInsert` 和 `StorageUpdate` 允许给出可选的 `expected_revision` 对象。键为本次写入记录所属组 ID，值为查询返回的不透明版本字符串。写入事务先核对全部给出的条件，未列出的组按普通写入处理。变更数据、初始化和发布有效声明会生成新版本。多个组的同步共用一笔事务。修改活动组的值时保留 JSON 类型，移除路径、同组多个候选值不一致或删除命中受保护记录均会失败。

参数错误返回 `invalid_storage_association`。条件不匹配、越权、字段冲突、删除命中受保护记录及关联未激活，分别返回 `association_revision_conflict`、`association_not_authorized`、`association_conflict`、`association_bound_record` 和 `association_inactive`。组不存在时返回 `association_not_found`。单库最多 1,024 个组，每记录最多 32 个受保护路径，关联事务的副本读取与写入各有 32 MiB 展开预算。

派生写入更新副本的 `data` 与 `updated_at`，保留其 `message_id` 及其他列。源写沿用 CRUD 元数据和回执。`Completed` 在存储提交后发出，确认写入成功，无需额外读回。若本地等待结束仍未拿到终态，或终态明确报告执行结果未知，可按存储契约查询值和版本，再决定是否重试。重新提交获得新的消息身份。

## SDK

| 操作 | Python | Node.js | Rust |
| --- | --- | --- | --- |
| 完整声明 | `run_async(storage_associations=...)` | `runAsync({ storageAssociations })` | `run_with_associations` 的 `StorageAssociationDeclaration` 列表 |
| 查询 | `storage_association_query` | `storageAssociationQuery` | `storage_association_query` |
| 条件写入和初始化缺失字段 | `storage_insert` / `storage_update` 的关键字参数 | `storageInsert` / `storageUpdate` 的最后一个 options 参数 | `storage_insert_with_associations` / `storage_update_with_associations` 的 `StorageAssociationWriteOptions` |

## 数据库维护

旧库升级会创建固定的关联与字段保护元数据表。启动和 `--check` 校验列结构，原域表继续使用八列。域的运行时绑定同意在内核重启后由初始化声明重新建立。升级保护在旧宿主启动期间阻止准备对象索引的迁移语句，成员表也独立保护数据写入。降级前完整解除所有关联，或恢复未建立关联的备份。
