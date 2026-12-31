# Issue #113 日级存储与保留期

[工单和业主定案](https://github.com/CurioForges/Kernel/issues/113) · [草稿 PR #124](https://github.com/CurioForges/Kernel/pull/124)

施工基线为 `e9f4f1960ab384786ebbd573b2aab0112bd8c1a0`。
实现提交为 `8185ee23f9679c4bdd456c15f80cf817ffa61125`。

## 实现

- `--db` 指定在途账本、传输、C4 索引和域装配所在的主库。相邻的 `<db>.data` 分为 `business`、`logs` 和 `receipts`。日文件名采用 `YYYY-MM-DD.sqlite`，日期按 UTC 计算。正式业务记录及关联元数据位于 `business/permanent.sqlite`。
- 新建业务记录默认 TMP。有效读写将记录归入最后活动所在日。列表和分页只续期实际返回的记录，聚合、扫描和续页探测不计入活动。同一查询的续期一次提交，并发排队的续期可按组提交。业务时间戳和分页键在读取迁移时保持原值。
- `StorageInsert` 和 `StorageUpdate` 接受 `params.permanent: true`。正式登记、业务写入、关联传播和现有条件版本检查同一事务提交。省略参数或传 `false` 时，已登记记录继续作为正式记录保留。正式记录通过既有删除入口删除。
- 日志按产生时间归档，保留全局日志 ID 和现有日志缓冲。回执按终态结算时间归档，保留 #112 的组提交，并与删除在途及待发状态一起提交。未完成消息沿用重启失败收敛。日志、回执查询都不续期。
- TMP 和历史默认保留满 72 小时。过期数据停止参与逻辑查询。在事务和文件访问结束、文件内最后保留记录到期后回收日文件。跨库移动与提交使用 SQLite 附加库回滚日志事务。检测到旧混合布局时，启动提示改用新库路径，旧库数据保留。

## 验收范围

专项使用独立临时库及可控 UTC 时钟，验证跨午夜分页、正式登记与覆盖、关联更新的提交和回滚、整文件回收、日志与回执时间边界、未完成回执的恢复、进程在晋升事务未提交时退出后的唯一性恢复，以及四条并发续期共享一次提交。

性能样本使用四个并发线程，对 200 条已有 TMP 逐条跨日读取和更新，其中 100 次更新正式登记。测量包含实际 SQLite 提交，用时是验收记录。

## 索引补充验收

首次维护后，日表在事务中从正式库的 SQLite 索引定义继承已建立的 JSON 等值和分页排序索引。正式区与所有现存日分片共用自动字段发现、排序需求登记和 `--rebuild-storage-indexes`。临时记录移日和正式注册通过普通 SQLite 行操作更新目标索引。

专项同时使用正式库和三个 UTC 日文件，核对每个文件的两个 JSON 等值索引和一个排序索引，合计 12 个。验证了默认 TMP 跨日读取后的归属和正式登记后的唯一性，也验证了未发现字段登记、字段后续发现、缺失索引回退和维护修复。[业主补充定案](https://github.com/CurioForges/Kernel/issues/113#issuecomment-8244658383)

测试对实际执行的 SQL 运行 `EXPLAIN QUERY PLAN`。排序首屏的四个分支均使用排序索引，由 `MERGE (UNION ALL)` 合并，计划未使用临时排序树。续页同时出现 `<expr>=? AND record_id>?` 与 `<expr>>?` 的索引范围。等值过滤页在四个分支分别使用 `data` 和 `params` 的等值索引，对同一条记录去重，再按要求排序。验证覆盖筛选后的页内容、相同排序值的续页、以及跨页记录唯一性。

## 本地执行

Windows 使用 `x86_64-pc-windows-msvc`、Rust 1.97.1 和本机 WinFsp。Debian 12.8 使用 `x86_64-unknown-linux-gnu`、Rust 1.97.1 和 `ATELIER_C4_MODE=ordinary`，在用户授权的新隔离目录运行。

| 最终源码专项 | Windows | Debian |
| --- | ---: | ---: |
| `cargo test --locked --offline --lib issue113 -- --nocapture` | 9 通过 | 9 通过 |
| 四线程的 200 次跨日读取、200 次更新，含 100 次晋升 | 5.68 秒 | 25.37 秒 |
| 四个存储区的首屏、续页和筛选，含 SQLite 执行计划采样 | 147.90 毫秒 | 670.12 毫秒 |

样本来自开发构建。索引样本使用七条业务记录，涵盖真实分片、查询计划和事务，而非规模压测。

使用以下命令完成构建和验收。Debian 的 Cargo 命令使用 `cargo +1.97.1`，Python 命令使用 `python3`。

```sh
python scripts/check_docs.py
python tests/bindings/generation.py
cargo build --locked --offline -p atelier-client --example domain
cargo build --locked --offline
cargo test --locked --offline --lib issue113 -- --nocapture
cargo test --locked --offline --no-fail-fast -- --test-threads=4
cargo test --locked --offline --test rust_sdk_e2e -- --ignored --test-threads=1
cargo build --locked --offline --release -j4
git diff --check
```

Windows 默认工作区套件通过，共 343 个顶层测试。单独启用的 Rust、Python、Node 合同套件 12 项通过。Windows release 构建通过。用 release 版在隔离实例装配测试域，重启后执行 `--smoke-test --smoke-probe shard_probe.ping Probe "issue113 release probe"`，得到全部四阶段回执，并查到该探针写入的持久日志。

Debian 默认工作区套件通过，共 360 个顶层测试。单独启用的 Rust、Python、Node 合同套件 12 项通过，耗时 421.12 秒。Debian release 构建通过，使用同一合成域执行重启探针，验证了域恢复注册、全部四阶段回执和指定日志的持久化。

文档检查通过。绑定生成检查确认 38 个导出覆盖四套绑定且生成可复现。仓库全量 `cargo fmt --check` 在工作区和施工前基线均报告已有差异，本次采用新增文件局部格式化与补丁空白检查。

早期 Debian 运行中，首次日志分片建表的多次提交触发了日志探针超时。将建表、首批日志和导入游标纳入同一事务后，最终套件通过。早期 Windows 全量运行遇到停机夹具在 PID 文件写完前读取的竞态，单测复跑和最终全量通过。

本地覆盖为 Windows MSVC 和 Debian `ordinary` 后端。macOS、Linux FUSE passthrough、`ATELIER_LARGE_MATRIX` 扩展矩阵和物理断电没有实测。进程退出恢复使用隔离数据库验证。
