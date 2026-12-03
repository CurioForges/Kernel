# Rust Domain SDK（候选）
独立 Cargo crate，单层 AtelierDomain、snake_case、Tokio 异步；不链接内核私有实现。

## 安装
解压发布包 sdk/atelier-sdk-<version>.crate，在域 Cargo.toml 以 path 依赖引用解压后的目录。开发时需要 Rust/Cargo，运行编译后的业务域无需额外语言运行时；kernel_boot.json 的 command 指向可执行文件。

```rust
use atelier_sdk::AtelierDomain;
use serde_json::json;
#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let d = AtelierDomain::new("order");
    d.handler("echo", "Echo JSON", |msg| async move { Ok(json!({"echo":msg.data})) });
    d.run().await?;
    Ok(())
}
```

## API
run/run_with/shutdown/bindings；handler；send/send_many/request；wait_result/wait_results/forget_result/report_receipt；on_*；storage_*；query_*；supervisor_*；subscribe_*/unsubscribe_*；notify/log；stats。request 返回完整 Receipt；基础设施方法返回 data；Option<Duration> 的 None 不设置默认超时；DomainExecutionFailed(Value) 原样传递业务失败。

## C4
Rust 不拦截 std::fs/tokio::fs，Drop 不自动归档。持久业务文件通过 write_vfs 或 new_staging_file + put_object（先 flush、关闭句柄再等待归档回执）；open_vfs/get_object/list_objects/delete_object 使用同一内核索引。file_reference 构造 __atelier_file__ 标记，open_file_reference 显式解析为只读原生句柄。归档不确定时保留暂存路径并对账，禁止盲重试。Python/Node 行为不变。详见 [SDK README](../../sdk/rust/README.md)。

## 静态检查
atelier-kernel --check <domain目录> 扫描 Rust AST（排除 SDK、测试、构建目录）。识别显式数据库/内核 crate 导入和路径，IPC 环境字面量与 env!/option_env!，越域字面量 include 和 #[path]，已知 std/tokio fs/File/OpenOptions 字面量操作。Rust 原生 API 即使使用 vfs:// 也不能自动归档；合法原生资源使用现有 .atelier-c4-native 或 native-file:，不免除 M4/M5。

限制：不做 Cargo 依赖解析、类型推导、宏展开、全程序数据流或 OS 沙箱；变量路径、间接调用、复杂作用域、依赖别名及路径依赖仍需审查。不是完整隔离证明。

## 验收
Linux x86_64、Windows x86_64、macOS x86_64/arm64 CI，独立 SDK 测试、真实三语言内核交互、端口测试、Rust 静态检查；crate 与内核版本一致并纳入 SHA-256 分发清单。候选尚未正式发布。
