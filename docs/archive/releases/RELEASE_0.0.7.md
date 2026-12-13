# Atelier Kernel 0.0.7 发布候选

StorageQuery 增加显式 page: true 模式。调用方可按时间戳或指定类型的顶层 JSON 字段排序，并用 next_cursor 继续遍历。旧查询调用和回包继续兼容。Python、Node.js 和 Rust 继续使用原有的 storage_query / storageQuery 方法。详见[排序与游标分页](../../versions/v0.0.9/capabilities/storage-query-pagination.md)。

发布候选的内核和三套 SDK 版本均为 0.0.7。正式发布沿用仓库已有的内核压缩包、Python wheel、Node.js tgz、Rust crate 和 SHA-256 校验清单流程。支持原生排序的内核应先就绪，然后由下游的独立改动切换历史查询。需要排序索引的环境应在维护窗口运行 --rebuild-storage-indexes。
