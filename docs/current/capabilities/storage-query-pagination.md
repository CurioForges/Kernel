# StorageQuery 排序与游标分页

通过现有的 kernel.storage / StorageQuery 使用分页。旧调用继续按 created_at、record_id 升序查询，保留原有的 limit、过滤行为和 domain/count/items 回包。新功能自 v0.0.7 正式发布起可用，需要支持该契约的内核。客户端调用 `atelier_storage(scope, "StorageQuery", input)`，在 input.params 传入参数。

## 精确聚合

精确聚合（count / exists）已随正式 v0.1.0 发布，以该版本 StorageQuery 公开契约为准。旧预览包请使用其冻结说明；使用匹配的内核和客户端。先通过目标实例的处理器发现查看 `kernel.storage` 的 `StorageQuery` 参数是否声明 `aggregate`。旧版本可能忽略新参数，普通列表或分页响应的 `count` 只代表本次返回的记录数。

沿用同一只读入口和目标域规则。省略 `domain` 查询本域，可选 `record_id`、`category`、`filter` 同时生效。每个过滤键须在 `data` 或 `params` 中精确匹配，双列命中只计一条。显式 null 与缺失键不同，布尔值与整数不同。

| 请求参数示例 | 返回示例 |
| --- | --- |
| `{"domain":"verifier","category":"page","filter":{"rank":10},"aggregate":"count"}` | `{"domain":"verifier","count":2}` |
| `{"domain":"verifier","record_id":"a","aggregate":"exists"}` | `{"domain":"verifier","exists":true}` |

`count` 统计一次读取视图中的全部匹配，`exists` 在首次精确命中时可结束。无匹配返回 0 或 false。两者都不返回记录、分页标志或游标，不受分页行数和响应字节预算截断。计数可能扫描全部候选。一次查询不锁定后续写入，也不提供跨请求的原子准入。

指定 `aggregate` 时省略 `limit`、`page`、`order_by` 和 `cursor`，即使值为 500、false 或 null 也不能同时传入。非法组合或未知模式由内核返回 `contract_invalid` 和 `invalid_storage_query`。读取失败不能当作零匹配。

## 请求和返回

~~~json
{
  "category": "resource_jobs",
  "filter": {"status": "completed"},
  "limit": 20,
  "page": true,
  "order_by": {"column": "data", "key": "completed_at_ms", "type": "integer", "direction": "desc"},
  "cursor": null
}
~~~

- page 必须为 true 才能传入 order_by 或 cursor。首次请求可以省略 cursor 或传 null。
- limit 默认 500，允许 1 到 2000 的整数。下一页可以更改 limit。
- 省略 order_by 时按 created_at 升序。原生列支持 created_at、updated_at，JSON 列支持 data、params。direction 可选 asc 或 desc，默认 asc。
- JSON 排序需要指定 key（顶层字面键）和 type（integer 或 string）。只纳入指定列中存在该键且值符合指定类型的记录。integer 接受有符号 64 位 JSON 整数，string 使用 SQLite BINARY 比较。record_id 作为第二排序键，与主键同向，也使用 BINARY 文本比较。
- record_id、category 和 filter 可组合使用。filter 中每个键必须在 data 或 params 中精确匹配，显式 null 与缺失字段有区别。JSON 排序只从 order_by.column 指定的列取值。

回包包含 domain、count、items、has_more、next_cursor。count 等于本页 items 长度。has_more 为 true 时，原样传回 next_cursor。最后一页的 has_more 为 false，next_cursor 为 null。字节预算为序列化后完整结果（包含游标）2 MiB，可能在达到 limit 前截页。单条记录与所需续页游标无法装入空页时，终态为 execution_failed，错误码为 resource_exhausted。

参数无效或游标损坏、被修改、与查询不匹配时，终态为 contract_invalid，错误码为 invalid_storage_query。游标与有效目标域、record_id、category、规范化 filter 和排序绑定，并以当前逻辑数据库的持久密钥签名。它可在同一数据库重启后继续使用。独立库各有自己的密钥，完整数据库副本会继承原库身份。每次调用都执行正常的域存储访问规则。

## 跨页一致性

使用日级业务库的持久宿主在同一视图内查询 TMP 和正式记录。成功返回的全部 TMP
记录在同一事务中续期，已就绪的并发续期可以合并提交。记录迁移保留分页键。
聚合与续页探测不改变临时记录生命周期。多个文件使用 SQLite 回滚日志原子提交，
长查询会占用共用的业务读取连接，续期结果在事务提交后才返回。

各文件的排序索引完整时，SQLite 按排序键合并有序扫描。JSON 排序续页保留同值组和后续值的索引范围。含 JSON 等值过滤时，各文件可独立选取候选索引，再对精确匹配结果排序和合并。

每页使用同一 SQLite 读取视图。跨页请求各自读取当时的数据。排序值和过滤成员关系稳定时，分页会完整遍历静态结果。DESC 下追加到已读区间的记录需要从第一页刷新。删除会让该记录从续页消失，修改排序值或过滤字段可能使记录跨过边界并造成漏读或重复。历史列表应选用业务写入后保持稳定的排序键。客户端停止等待时，已经提交的 SQLite 查询仍按现有消息生命周期执行。

## 索引维护

当前内核中，分页查询按主键指定记录时仍直接查询该记录。其他分页查询有已建好且完整覆盖过滤键的 JSON 等值索引时，直接用字段索引查找候选，再按指定顺序分页。两列命中同一记录只返回一次。命中密集时，处理并排序大量候选会使首屏和续页变慢。没有可用字段索引时沿用下述排序路径。

已发现字段需要的排序索引缺失时，内核登记排序需求并提示维护。预期存在的索引丢失时同样提示，每个索引在单次内核运行期间最多提示一次。使用已有的 --rebuild-storage-indexes，在维护窗口构建登记的排序索引。尚未发现的 JSON 字段先保留有限的待处理请求，字段出现后可在维护时构建。详见[存储索引维护](storage-indexes.md)。

已建立排序索引时，SQLite 从页边界定位并按索引顺序读取，直到找到足够的精确匹配。匹配稀疏时仍可能扫描大量候选。索引尚未构建或丢失时结果保持相同，SQLite 可能临时排序，并使用已覆盖的等值过滤索引缩小候选范围。日级业务读取连接与写入事务存在资源竞争，长查询可能延迟其他读取；不承诺每个来源域的处理器调用串行。其他设施按自己的资源与契约运行。
