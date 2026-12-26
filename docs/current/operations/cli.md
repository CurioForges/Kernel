# CLI and error handling

Run the installed CLI's help to see the operations and options available in your version.

```text
atelier-kernel --help
atelier-kernel call --help
atelier-kernel control --help
```

On Windows use `atelier-kernel.exe`. See the [control-plane reference](control-plane.md) for authentication, named pipe behavior, attach/detach and rolling updates. Supply a control token only when your instance requires it. Do not put real tokens in commands that will be logged.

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
Its exit status follows the terminal receipt. The HTTP invocation endpoint selects the same
response format with `Accept: application/x-ndjson`. See the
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

## 域源码静态检查（开发分支，未随 v0.0.9 发布）

`atelier-kernel --check <路径>` 接受启动配置、变体目录、域目录或单个域源码文件。内核内置三种解析器，检查源码时无需启动域进程或安装 Node.js、Python。目录扫描沿用现有范围，跳过 SDK 副本、依赖、构建和测试目录及已有测试文件命名。扫描扩展名为 `.py`、`.js`、`.mjs`、`.cjs` 和 `.rs`。Node SDK 随包提供的 TypeScript 类型声明和业务 `.ts` 源码均不属于此扫描范围。

| 规则 | Python（Ruff） | Node.js（Oxc） | Rust（syn） |
| --- | --- | --- | --- |
| M4 域边界 | 越出域根的相对导入、显式 `sqlite3` 导入及常见字面量动态导入 | 越出域根的字面量相对加载，覆盖 `require`、`import`、`import()` 与再导出。识别 `sqlite3`、`better-sqlite3` 和 `node:sqlite` | 显式 SQLite 或内核 crate 导入和路径、越域的字面量 `include` 和 `#[path]` |
| M5 专用 IPC | `os.environ`、`os.environb` 及已知 `os` 环境 API 的字面量保留键 | `process.env` 的静态属性访问及常见解构，包含从 `node:process` 的直接导入 | AST 中 `ATELIER_IPC_` 开头的字符串字面量及 `env!`、`option_env!` 的显式键 |
| C4 文件操作 | `open`、常见 `os` 文件操作和直接 `Path("…")` 文件调用的字面量路径须使用 `vfs://` | 已知 `fs` / `fs.promises` 文件操作的字面量路径须使用 `vfs://`。识别直接导入、别名及常见解构 | 已知 `std::fs` / `tokio::fs`、`File` 和 `OpenOptions` 的字面量路径须改走 SDK 或声明原生用途，即使写成 `vfs://` 也不会被 Rust SDK 自动接管 |

合法原生资产可在域根的 `.atelier-c4-native` 中按**源码相对路径**声明，也可在操作所在行附 `native-file:` 注释。声明只豁免 C4。源码读取或解析失败会给出 `M6` 诊断，源码诊断包含文件和行号。有诊断时退出码为 `1`，已执行的各项检查未发现违规时为 `0`。

`.mjs` 按 ES 模块解析，`.cjs` 按 CommonJS 解析，`.js` 支持两类模块语法。源码检查不读取包的模块配置或解析依赖。变量路径、间接调用、复杂别名、跨文件数据流和 Rust 宏展开需要另行审查。退出码 `0` 只表示已执行的检查未发现违规。

Python 根据所在词法作用域识别内置名称与显式导入，局部同名业务绑定按其自身作用域处理。JavaScript 依据 Oxc 符号区分同名变量，重绑定的别名不再推定为标准库。Rust 在词法作用域中区分显式导入和同名局部绑定，包括函数及闭包参数、匹配分支和循环或条件中的模式绑定。涉及分支或执行顺序的动态重绑定需要另行审查。

持久内核宿主启动时执行[环境预检](preflight.md)。诊断经标准错误流输出，便于与正常 CLI 返回值分别读取。
## SDK project commands

The development build provides these commands before runtime startup. They use
the current directory unless `--project DIR` is supplied.

```sh
atelier-kernel sdk install python --project ./domain
atelier-kernel sdk install node --project ./domain
atelier-kernel sdk install rust --project ./domain
atelier-kernel sdk status --project ./domain --json
atelier-kernel sdk python --help AtelierDomain.send --project ./domain
atelier-kernel sdk node --help AtelierDomain.send --project ./domain --json
atelier-kernel sdk rust --help AtelierDomain::send --project ./domain
```

`status` reads the project SDK version, path, toolchain and availability of source
descriptions. Omit the symbol to list all declarations. JSON output uses stdout and
tool diagnostics use stderr. Invalid arguments return exit status 2. Failed
queries and installation errors return 1. An installed version conflict must be
resolved in the project before installation can proceed.

`install` uses uv, npm or Cargo and pins the exact kernel version. A fresh
Python project uses `pyproject.toml`, `uv.lock` and `.venv`. An existing plain
virtual environment stays in place. Node records a project-local tarball in its
dependency lock. Cargo records a project-local Rust source dependency. When a
toolchain must be downloaded, the command shows its official source and
user-level destination. Use `--runtime X.Y.Z` to request a stable runtime version.
`--env PATH` selects an existing Python virtual environment or a specific Node or
Cargo executable. Cargo workspaces that would route writes to an ancestor are
reported before installation.

The executable checks its adjacent `sdk/` directory first. Use
`--artifacts DIR` to supply a directory with the versioned SDK packages and
their `.sha256` files. This supports builds from the same checkout before a release
exists. `--offline` disables toolchain and package downloads, so native dependency
caches must already contain anything the project needs. Published SDK packages
that predate self-description cannot provide help for this development build.

Python and Node query the selected installation's native `describe` API. Rust
calls the linked SDK library after Cargo confirms the project resolves the same
version and source. SDK commands operate without a running kernel.
