# CLI and error handling

Run the installed CLI's help to see the operations and options available in your version.

```text
atelier-kernel --help
atelier-kernel call --help
atelier-kernel control --help
```

`--init` verifies a real C4 mount before writing the sample. Linux requires FUSE. Platforms without a C4 mount backend report unsupported. On Windows use `atelier-kernel.exe`. Run `atelier-kernel.exe --init ./demo` once to check [WinFsp - Windows File System Proxy, Copyright (C) Bill Zissimopoulos](https://github.com/winfsp/winfsp) and test a real C4 mount before creating the sample. Only initialization can request administrator approval to install the bundled signed MSI. [Setup and diagnostics](../capabilities/native-c4.md). See the [control-plane reference](control-plane.md) for authentication, named pipe behavior, attach/detach and rolling updates. Supply a control token only when your instance requires it. Do not put real tokens in commands that will be logged.

Builds with unified handler discovery support these commands:

```text
atelier-kernel control handlers --pipe NAME
atelier-kernel control handlers --pipe NAME --target DOMAIN.HANDLER
atelier-kernel control handlers --pipe NAME --scope all --view directory --json
atelier-kernel handlers --builtin --target kernel.storage
```

With no target, the CLI prints a directory. With a target, it prints schemas and examples. Scripts that parsed the former JSON default can append `--view full --json --scope business`. The offline catalog works without a kernel or token. Online queries use the existing control handshake. Help displays examples without running them. Run the installed binary's handler help for its supported filters and output options.

For an ordinary handler that declares streaming results, pass `--stream` to `atelier-kernel call`.
The command prints increment frames and then the terminal receipt as newline-delimited JSON.
Its exit status follows the terminal receipt. See the
[streaming contract](../protocol/SDK_CONTRACT.md#streaming-results-development).

### Lifecycle diagnostics

```text
atelier-kernel control snapshot DOMAIN --pipe NAME
atelier-kernel call kernel.logger '{"message_type":"QueryLogs","params":{"operation_id":"OPERATION_UUID"}}' --envelope --db ./data/atelier_kernel.db
```

A domain snapshot includes the current process operation ID. Use the operation ID from control receipts or a snapshot with the existing Logger query. Synchronous lifecycle failures can include `diagnostics` with the existing error fields. CLI failures before sending a request have no Kernel receipt. See [process diagnostics](../capabilities/process-diagnostics.md).

### Runtime Trust Contract

```text
atelier-kernel handlers --runtime-trust
atelier-kernel handlers --runtime-trust --json
```

This opt-in help describes the installed kernel's guarantees, their preconditions, caller responsibilities, authoritative results, failure semantics and diagnostics. It reads no local instance or database, does not execute requests, and does not change the handler directory or its existing JSON. Text and JSON use the same [contract source](../protocol/runtime-trust.json); JSON reports the installed version as `data.kernel_version`. For business calls, discover the active processor's own contract rather than treating this offline reference as its schema.

Check the control reply's `ok` flag; read its error information when false. For a processor call, `completed` supplies the authoritative business `data` under the processor contract. Consume it directly. Other terminal statuses report failure; a local argument or IPC error can end the call without a receipt. See [Completed and producer authority](../protocol/SDK_CONTRACT.md#completed-and-producer-authority). Storage and process supervision options on unmerged branches are not part of this reference.

## 域源码静态检查

`atelier-kernel --check [PATH]` 接受单域进程规格、源码目录或单个域源码文件，缺省检查当前目录。附加 `--db <路径>` 可只读检查已有的实例库。内核内嵌五种语言的成熟语法解析器，检查时无需启动域进程，也无需安装 Python、Node.js、Go、C 或 Rust 工具链。目录扫描沿用现有范围，跳过旧 SDK 副本、依赖、构建和测试目录及已有测试文件命名（包含 Go 的 `*_test.go`）。扫描扩展名为 `.py`、`.js`、`.mjs`、`.cjs`、`.rs`、`.go`、`.c`、`.h`，以及 `go.mod`；TypeScript 不在范围内。

| 规则 | Python（Ruff） | JavaScript（Oxc） | Rust（syn） | Go（Tree-sitter Go / go.mod） | C（Tree-sitter C） |
| --- | --- | --- | --- | --- | --- |
| M4 域边界 | 越过域根的相对导入、明确 sqlite3 导入或直接动态导入 | 越过域根的模块加载或导出、已知 SQLite 模块 | 已知 SQLite/内核 crate 及越域 include、#[path] | 已知 SQLite 驱动导入或 database/sql.Open 静态 SQLite 驱动；识别已知域模块 import、直接 require 和本地 replace | 已知 SQLite 头文件及常见直接函数调用、可确定的跨域私有头文件/源码 include |
| M5 专用 IPC | os 环境 API 静态键 | process.env 静态键及解构 | AST 中 ATELIER_IPC_ 字符串及 env!/option_env! | os.Getenv、LookupEnv、Setenv、Unsetenv 静态键 | 已知 C / Windows 环境 API 静态键 |
| M6 | 读取或解析失败，报告文件、行号 | 同左 | 同左 | 同左 | 同左 |

源码根按 `domains/<域>` 识别；独立 Rust / Go 项目按相应 Cargo.toml / go.mod 识别，独立 C 源码目录以显式扫描目录为根（单文件则以其所在目录为根）。运行时 C4 工作目录不是源码根。Go 的已知模块来自扫描范围内的 go.mod 和同一 domains 目录下各域根的 go.mod；不访问远程依赖或自动解析 go.work、构建标签和 module cache。cgo 紧邻 import C 的注释前言由同一 C 解析器检查（不解析 #cgo 构建参数）；精确匹配随内核分发的公共 ABI 声明内容的头文件视为已知公开制品，不把其 C++ 条件链接包装误判为业务源码语法错误。C 的引号 include 使用包含文件的目录，绝对路径可检查；宏与编译器 include search path 需额外构建上下文。合法公开 C ABI 头文件、公共依赖和域内引用不视为跨域私有引用。静态可确认的另一域路径才报告 M4；未知依赖不能推断为违规。

源码检查不再对标准文件 API 或 C4 路径字面量执行 C4 静态门禁。C4 文件对象的公开消息契约、运行时引用校验以及原生虚拟文件系统仍然有效。源码读取或解析失败给出 M6 诊断，有违规时退出码 1，已执行检查没有发现违规时为 0。

源码检查不是编译器、完整依赖图或安全沙箱。动态路径、宏、编译条件、复杂或间接的别名及字面量转义不能可靠静态判定时不作结论；Go 对可能遮蔽导入别名的调用保守处理。Python 使用词法作用域，JavaScript 使用 Oxc 符号，Rust 使用 syn 的语法树和词法作用域。Go/C 使用 Tree-sitter 语法树的已知节点，而非字符串搜索；不执行源代码、不调用编译器。涉及分支或执行顺序的动态重绑定需要另行审查。

持久内核宿主启动时执行[环境预检](preflight.md)。诊断经标准错误流输出，便于与正常 CLI 返回值分别读取。

## Storage maintenance

Stop the host using the selected instance before `atelier-kernel --db ./data/atelier_kernel.db --rebuild-storage-indexes`. See [index maintenance](../capabilities/storage-indexes.md).

## Domain client

Use the [native library and generated header](../protocol/CLIENT_ABI.md) in the runtime bundle. The former language package installer and project probes have been retired.
