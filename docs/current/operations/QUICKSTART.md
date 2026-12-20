# Quickstart

The installation commands below use the published v0.0.9 bundle as a worked example. For a different release, download its matching bundle and use the wheel filename and version from that bundle. For the behavior documented on current development, build the kernel and SDKs from the same checkout.

[中文](#中文) · [Distribution and checksums](GITHUB_DISTRIBUTION.md)

## Install an SDK with a development build

Use the executable and the three SDK packages from the same build. For an
extracted runtime bundle that includes the SDK CLI, use its adjacent `sdk/`
directory. Create the target project directory before running these commands.

```sh
mkdir demo
atelier-kernel sdk install python --project demo
atelier-kernel sdk status python --project demo
atelier-kernel sdk python --help AtelierDomain.send --project demo
```

When running the binary from the bundle directory on Windows, use
`.\atelier-kernel.exe`. On Linux/macOS use `./atelier-kernel`. The SDK commands
are independent of the runtime smoke test below. See the [SDK CLI reference](cli.md#sdk-project-commands)
for Node, Rust, local packages and explicit toolchains.

Download the runtime archive for your OS/architecture from [v0.0.9](https://github.com/CurioForges/Kernel/releases/tag/v0.0.9). Save its `.sha256` file next to it. Compare `Get-FileHash <archive> -Algorithm SHA256` (PowerShell) or `shasum -a 256 <archive>` (macOS/Linux) against the checksum before extracting. Open a terminal in the extracted runtime directory. The `sdk/` directory contains all three SDKs.

**Windows PowerShell** (with Python on PATH):

```powershell
python -m venv .venv
$env:PATH = "$PWD\.venv\Scripts;$env:PATH"
python -m pip install .\sdk\atelier_sdk-0.0.9-py3-none-any.whl
.\atelier-kernel.exe --version
.\atelier-kernel.exe --init .\demo
$kernel = (Resolve-Path .\atelier-kernel.exe).Path
Push-Location .\demo
& $kernel --check .\kernel_boot.json
& $kernel --config .\kernel_boot.json --smoke-test
Pop-Location
```

**Linux/macOS** (with Python 3 and venv):

```sh
python3 -m venv .venv
. .venv/bin/activate
python -m pip install ./sdk/atelier_sdk-0.0.9-py3-none-any.whl
./atelier-kernel --version
./atelier-kernel --init ./demo
(cd demo && ../atelier-kernel --check kernel_boot.json && ../atelier-kernel --config kernel_boot.json --smoke-test)
```

Expect `atelier-kernel 0.0.9`, zero constitution violations and `[SmokeTest] Variant smoke test PASSED`. The last command boots the generated Python domain and verifies readiness and handler registration without invoking a business handler by default. For a real request and its four receipts, append `--smoke-probe sample_py.ping ping "Received ping"` to that command while using this generated demo. It exits when done. Run the same config without `--smoke-test` to keep the kernel running. The example does not start an HTTP listener.

To build from source, use a Rust toolchain that supports edition 2024 and a native C toolchain for bundled SQLite:

```sh
cargo build --locked --release
cargo test --locked
```

Use `target/release/atelier-kernel` (or `atelier-kernel.exe` on Windows) and install the checkout's SDK with `python -m pip install ./sdk/python`. Repeat the init and check steps. `--smoke-test` boots the configured domains and verifies registration. With the generated demo, add `--smoke-probe sample_py.ping ping "Received ping"` to verify all four receipts and the exact probe message persisted by the sample domain. Use a separate demo directory or select a probe whose example is safe for the configured environment. Use the [Python](../sdk/python.md), [Node.js](../sdk/nodejs.md) and [Rust](../sdk/rust.md) guides to write your own domain.

## 中文

从 [v0.0.9](https://github.com/CurioForges/Kernel/releases/tag/v0.0.9) 取对应系统和架构的运行包与 `.sha256` 文件，用上方命令核对 SHA-256 后解压。在解压目录执行相应平台的命令：先建 Python 虚拟环境并安装包内 SDK，再生成示例、检查配置、运行自检。默认自检只验证真实 Python 域就绪与处理器注册，不调用业务处理器。要核验真实调用、四阶段回执和结构化日志，请仅在上述示例配置的自检命令后加 `--smoke-probe sample_py.ping ping "Received ping"`。不启动 HTTP 服务。

从源码构建时使用支持 Rust 2024 edition 的工具链和本机 C 编译器，运行 `cargo build --locked --release`，并从 `sdk/python` 安装 SDK。按上方步骤生成并检查示例。源码版的 `--smoke-test` 启动配置中的域并验证注册。在独立示例目录追加 `--smoke-probe sample_py.ping ping "Received ping"`，可验证四阶段回执和该域写入的指定探针日志。写自己的域请查看 [Python](../sdk/python.md)、[Node.js](../sdk/nodejs.md) 和 [Rust](../sdk/rust.md) 指南。
