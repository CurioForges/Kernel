# 原子数据关联

域可以将本域字段加入一个有名称的关联组。各域读写各自的存储记录，内核在同一个 SQLite 事务中提交源记录、权威值、所有已绑定副本、索引与版本。单次读取只能看见提交前或提交后的状态。

![存储关联：域通过 Ready 声明成员，一次事务同步提交权威值、绑定副本、索引与版本；正式与 TMP 记录生命周期不同。](../figures/storage-zh.svg)

图例：实线为逻辑数据与事务方向；橙色 TMP 和绿色正式记录为不同生命周期。源码：[Storage](../../../src/services/storage.rs)、[关联组](../../../src/services/storage/associations.rs)、[生命周期](../../../src/services/storage/lifecycle.rs)、[索引](../../../src/services/storage/indexes.rs)。

## Ready 声明

域完成注册和启动回调后，客户端用 Ready 的 `storage_associations` 提交该代的全部本域位置。每个位置只需 `group_id`、`record_id` 和 `path`。内核从认证管道识别域，按相同组 ID 自动聚合。

~~~json
{"frame_type":"ready","storage_associations":[{"group_id":"job-status","record_id":"r1","path":"/state"}]}
~~~

组 ID 和记录 ID 必须非空白，最长 128 字节。路径是最长 256 字节、最深 16 层的非根 JSON Pointer。使用 `~0` 表示波浪号，`~1` 表示斜线。路径只沿对象键访问，叶可为数组、对象或显式 null。同一域可加入多个互不重叠的位置。声明 Ready 沿用 256 KiB 字节边界，关联没有按组数、成员数、路径数或条件项数设置的固定上限。

本域记录和字段必须在 Ready 前存在。首个成功提交为新组写入初值，同批首次声明多个位置时初值须相等。后续成员继承已有权威值，字段类型冲突、缺失、重叠或提交失败拒绝整份绑定变更。记录的其他字段和已有绑定保持原样。

## 接任和反馈

候选初始化期间旧代继续服务。内核在新代接任后提交关联，切换过程不依赖绑定成功。相同且已确认的声明无需重写。省略清单或传空列表会释放该域原位置。候选启动失败保留原绑定。进程停止、退出或卸载不会自行解绑，已绑定副本继续同步。

原代通过普通代际 IPC 接收一次 `ready_result`，其中 `association_status` 是 `applied` 或 `rejected`，`association_warnings` 是结构化原因。可定位的错误包括 `group_id`、`record_id`、`path` 和 `detail`。没有关联工作的隐式 Ready 可省略应答。调用方应在发送 Ready 前注册回调，可在启动前通过 `atelier_on` 注册，回调由启动后的接收循环调度。普通接入和处理器注册不以等待该结果为条件。滚动更新发起方同时通过控制回执看到已有告警。

## 查询、写入和回收

`kernel.storage` 的 `StorageAssociationQuery` 接受可选的 `params.group_id`，data 为空对象，始终使用 Ephemeral（不受调用者 delivery 意图影响）。任何已认证业务域均可查询。

- `params={}` 返回 `{"groups":[...]}`，其中包含所有关联组及成员绑定概览。没有关联组时返回 `{"groups":[]}`。
- `params={"group_id":"job-status"}` 直接返回该组的 `group_id`、`state`、不透明 `revision` 和 `members`。未知组返回 `association_not_found`。

概览和详情使用同一组结构。每个成员包含 `domain`、`record_id`、`path` 和 `authorized`。成员位置来自已提交的绑定；`authorized` 表示当前宿主周期中该成员所属域是否已确认该组的写入授权。进程离线不会自动解除绑定。查询可见离线成员和 `suspended` 组，包括没有成员的保留组。单次响应来自同一已提交视图，只包含关联元数据，不读取业务字段值。查询没有关联专属数量上限，使用公共传输与运行时资源约束。

活动组的有效成员可通过跟踪投递修改关联值。当前代和仍有合法来源绑定的排空代均按当前生效的成员关系同步，关系声明和成员变更仍由接任及 Ready 确认控制。未恢复确认的源、候选或退役代不能借旧绑定修改被保护字段。

`StorageInsert` 和 `StorageUpdate` 可用 `expected_revision` 对本次记录涉及的组作条件写入。任一条件不满足时整次写入失败。写入必须保留关联路径和 JSON 类型，同一次写入对一个组的提议值必须一致。受保护记录不可删除。派生写入保留副本的原消息 ID 和其他列。32 MiB 的现有关联读写展开预算继续适用，耗尽会明确报错。

所有成员退出后内核保留最后提交的权威值。每次持久宿主启动对上一周期原子结算。有成员成功入组或恢复确认的周期清零连续计数，随后退出不改变这一事实。五个已结束的连续空周期销毁该组和保护元数据，业务记录保留。重新加入仍在保留期内的组会继承原权威值。

绑定元数据与业务记录的生命周期独立。业务写入同步更新的 TMP 副本随此次写入续期，
读取关联元数据和计算副本不续期。需要长期保留的成员记录可通过写入参数 `permanent: true`
正式注册。已到期的 TMP 成员按缺失记录处理，依赖该副本的同步写入会拒绝整次写入。

有关定向变更和首次快照，见[域事件](domain-events.md#storage-associations)。

## 统一客户端

通过 `atelier_on` 监听 `ready_result`，在 `atelier_run` 的选项 `storage_associations` 传入声明数组。
通过 `atelier_storage` 调用 `StorageAssociationQuery`。省略输入可发现全部关联组，在 `params.group_id` 填入组名可查询指定组。
条件写入使用 `StorageInsert` 或 `StorageUpdate` 的 `params.expected_revision`。

## 数据库维护

在取得数据库独占权后，持久宿主先用统一结构检查核对现有表，再进行初始化和恢复。空新库按当前结构创建。旧关联表格式须使用对应版本的内核，当前版本不迁移该格式。验收使用新建库。
