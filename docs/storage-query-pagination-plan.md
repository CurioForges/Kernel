# StorageQuery 原生排序与游标分页实施计划

基线：`f7ff63719365805319ae695eb0e83f9f8272a085`（master，实施前复核版本）。
需求来源：[RunnerMeld PR #24](https://github.com/CurioForges/RunnerMeld/pull/24#issuecomment-7627806907)。本计划是通用内核能力，不引入 RunnerMeld 业务概念。

## 1. 已核实的现状

- `src/services/storage.rs:333-405` 的 `handle_query` 支持 record_id/category/顶层 JSON 等值 filter/limit；SQL 固定按 created_at、record_id 升序，Rust 精确过滤后停止，响应为 domain/count/items。
- `src/services/storage/indexes.rs` 和 `docs/capabilities/storage-indexes.md`：已有按域表、顶层字面键登记、维护窗口重建部分表达式索引及候选定位，必须保留 data OR params 的精确等值匹配、缺失与 null 区别，不能用 SQL 候选替代精确过滤。
- `docs/capabilities/log-query-pagination.md` 已有 QueryLogs 无状态 keyset、limit+1、字节预算的先例；日志整数 ID 与可更新的通用存储记录语义不同，不得简单复制其一致性承诺。
- Python `storage_query` 当前有五个位置参数；Rust `storage_query(Value)` 原样转发，Node `storageQuery` 类型声明当前没有分页参数。SDK 只转发协议和返回内核数据（SDK_CONTRACT）。
- RunnerMeld 目前为了最近任务每次最多读 10,001 条后内存排序和 offset 分页，达到限制即失败；目标是原生有界页面，而不是提高固定总量上限。

## 2. 目标与边界

在现有 `kernel.storage / StorageQuery` 增加显式 opt-in 的排序与 keyset 游标页；不增加处理器、不新增存储表/业务状态副本/游标会话/SQL 自由输入，不要求业务域构建索引或自行排序。保留按域写隔离、读共享、固定域表八列和原有 CRUD。不要为了本需求重写存储服务或引入通用查询语言。

### 建议的最小 wire 契约（实施前核对后在此文档冻结）

旧调用不带新字段时，保持既有默认升序、limit 行为、返回形状及过滤语义，不强行改变现有调用的返回行数。新调用通过 `page: true` 显式启用（即使 cursor 为空也可分页）；新参数仅适用分页模式，错误参数不得静默忽略。示例：

```json
{
  "category": "resource_jobs",
  "filter": {"status": "completed"},
  "limit": 20,
  "page": true,
  "order_by": {"column": "data", "key": "completed_at_ms", "type": "integer", "direction": "desc"},
  "cursor": null
}
```

```json
{"domain":"cluster","count":20,"items":[],"has_more":true,"next_cursor":"<opaque continuation>"}
```

上例 items 为占位示意（实际 count 必须等于 items 长度）。cursor 由内核生成，调用方原样传回；最后一页 has_more=false、next_cursor=null。count 是本页记录数，不是全库 COUNT。默认分页排序可使用 created_at + record_id；支持原生 created_at/updated_at 及显式 data 或 params 顶层字面键（首版支持 integer/string，其他类型不虚构支持）。record_id 是唯一稳定的二级排序键，明确同向排序和 SQLite BINARY 文本比较，确保相同排序值不会漏读。禁止自由 SQL、嵌套 JSON 路径表达式和隐式 data/params 排序取值。

对于显式 JSON 排序字段，第一版定义为仅返回存在且符合指定类型的记录；缺失、null、类型不匹配不属于该排序集合（文档明确，不能默默把它们当作 0；业务如需全覆盖由权威写入者提供统一排序键）。整数排序只接受 SQLite 有符号 64 位可精确表示的 JSON 整数，布尔/浮点/字符串不得混为整数。核对 SQLite JSON 类型、超范围转换、字符串转义和比较行为；对无法可靠实现的类型明确拒绝或延后。

cursor 至少绑定有效目标域、category、record_id、规范化 filter、排序定义和最后实际返回记录的排序值+record_id、格式版本；不跨库或不同查询复用，设计数据库身份绑定或明确其使用边界。无需服务端游标状态；cursor 不作为权限凭证，每次重新执行原有域访问规则。禁止 cursor 内容拼接成 SQL，限制长度和类型，非法/不匹配返回明确契约错误。页大小允许改变（不改变排序/过滤）；新模式明确正整数上限及字节预算（参考 QueryLogs 与实际传输帧上限确定），不改变旧模式。无 OFFSET、无为了 has_more 的全表 COUNT。limit+1 必须在完整精确过滤后判断；字节预算提前截页时 cursor 指向最后实际返回记录，首行超预算明确失败，不可静默跳行。

### 一致性语义

单页使用 SQLite 同一读取视图；跨页不是跨请求事务或历史快照。静态数据、不可变排序键且过滤成员关系不变时，按 keyset 完整遍历且不重复；正常追加到已读方向的记录留给下一次从第一页刷新，不使旧页偏移。并发删除会使该记录不可见；修改排序键或过滤成员关系可能跨边界造成漏读或重复，明确记录此限制；不能宣称任意可变数据下绝对无重复/无遗漏。RunnerMeld 的已完成历史应使用权威生产者确定后不再变动的排序键（若原数据缺失需另行确定业务契约），实时新增通过独立推送处理。

## 3. 实施工作包（未实施）

- [ ] S00 基线与契约：复核 storage.rs、indexes.rs、实际协议错误映射、帧大小、三个 SDK 的转发与实际发布版本；记录原有查询计划、时延、读取行数；冻结参数命名、默认行为、错误码和一致性边界。
- [ ] S01 内核查询：复用现有 handle_query，参数化 SQL 构造 keyset (sort_value, record_id) 边界，正确处理 ASC/DESC、并列键、主键/category、现有候选索引和 Rust 精确过滤；只累积有界页，不先拉全表到 Rust 再排序/切片。旧查询回归不变。
- [ ] S02 索引：复用现有维护窗口、发现登记与独占锁。为内置排序及需要的 JSON 排序字段设计可用的组合/表达式索引（category 条件、排序值、record_id；按实际查询计划决定组合），覆盖 JSON 类型/存在性谓词。不得每次普通写入或查询动态 DDL、不得为所有字段盲目组合爆炸。明确索引缺失/新字段的正确性回退与性能告警；索引构建可重复、可恢复，原过滤索引兼容。实际 EXPLAIN QUERY PLAN 验证覆盖路径无全量临时排序，区分低选择性过滤的固有代价；无索引路径不得声称同等性能。
- [ ] S03 游标与资源边界：无状态编码与校验、limit+1、响应字节预算、超大单记录、无效输入及错误回执；避免新增无界内存和长锁阻塞。新模式有界但不虚构任意筛选下的扫描量上限。
- [ ] S04 SDK：Python 在现有五位置参数之后加可选关键字参数；Node 转发相同 snake_case wire 字段，补齐 index.d.ts；Rust 保留 Value 接口并补文档/示例。检查仓库内 distributions/兼容入口是否需要同步。SDK 不做数据库、排序、分页和业务校验，不新增门面或方法族。
- [ ] S05 文档：新增 docs/capabilities/storage-query-pagination.md，更新 docs/INDEX.md、SDK_CONTRACT.md 与各语言 SDK 文档、必要 CLI 示例及发布说明；明确 count、缺失类型、cursor、预算、索引维护、非快照语义与版本兼容。
- [ ] S06 验收：Rust 单元/集成、真实隔离内核三 SDK 端到端、跨平台 CI，报告准确 HEAD 与基准，不在生产库执行索引维护。
- [ ] S07 发布衔接：按既有发布流程给出版本/产物，另由 RunnerMeld PR 切换现有历史查询；不在内核仓库引入 RunnerMeld 代码，不提前声称下游迁移完成。

## 4. 必须通过的验收

| ID | 内容 |
|---|---|
| A01 | 旧 StorageQuery wire 形状、默认排序、limit、等值过滤、主键、跨域读/本域写隔离回归 |
| A02 | ASC/DESC、相同排序值超过多页、负整数/边界整数、字符串字面键、data/params 显式排序、空页/恰好整页/最后一页 |
| A03 | 过滤候选与 Rust 精确过滤不一致时，跨页不遗漏后续匹配；null/缺失/布尔/浮点/超范围、恶意键名和 SQL 注入输入 |
| A04 | 游标篡改/畸形、跨域/过滤/排序变更、不同页大小、同库重启继续；明确错误而非返回第一页 |
| A05 | 并发追加、删除、更新排序键/过滤字段，验证所声明而非虚构的跨页语义 |
| A06 | 响应字节预算提前截页、单记录超预算、页大小边界、超长 cursor、取消/并发查询与写入 |
| A07 | 索引未建、已建、维护重建、新字段、索引丢失、历史回填失败与恢复；与未索引结果一致 |
| A08 | 100/1,000/10,000/100,000 条（至少）真实 SQLite 数据，含高匹配率、稀疏匹配与重复排序值；第一页及深页，页大小 20/50。报告 p50/p95、返回字节、候选/精确过滤行数、EXPLAIN、索引大小与维护耗时；对比原全量读取+排序路径。不得以单次基准替代结果正确性。覆盖超过 10,000 仍可分页。 |
| A09 | Python、Node、Rust 原接口兼容与新分页实际 wire 回包、错误回执、全链路集成；Windows/Linux/macOS CI |
| A10 | 不新增业务状态、数据库、游标服务、后台周期轮询；无生产部署操作；新增公共接口和代码量审查 |

## 5. 完成定义

所有工作包与验收附源码、测试和实测证据。单页返回有界，索引支持的常用历史路径不随总历史行数线性传输或 Rust 内存排序；旧接口无破坏。无法达到的性能/一致性目标必须明确说明。此提交仅为实施计划，未修改运行时代码、未执行上述测试，也未指定未经验证的发版版本。
