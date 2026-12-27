# Quickstart

These instructions use the current development runtime and its matching SDK. For a released runtime, follow the instructions in its versioned documentation.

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

## Start an instance and attach the generated domain

Build the kernel with a Rust toolchain that supports edition 2024 and a native C toolchain for bundled SQLite. Install the matching SDK into your activated Python virtual environment:

```sh
cargo build --locked --release
python -m pip install ./sdk/python
```

With the kernel on PATH, initialize and check the demo, then leave the host running:

```sh
atelier-kernel --init ./demo
atelier-kernel --check ./demo/sample_py.json
atelier-kernel --db ./demo/kernel.db --root ./demo/data --control-pipe demo-kernel
```

In a second terminal in the same directory, with the same Python environment:

```sh
atelier-kernel control attach --pipe demo-kernel --spec ./demo/sample_py.json
atelier-kernel control snapshot sample_py --pipe demo-kernel
atelier-kernel call sample_py.ping '{"text":"hello"}' --db ./demo/kernel.db
```

Wait for `active` before invoking the handler. The attach receipt acknowledges process attachment and gives an operation ID for diagnostics. To verify recovery, stop the host and restart with the same database and root. The domain is restored without another attach.

For an offline smoke test, stop the host and run `atelier-kernel --db ./demo/kernel.db --root ./demo/data --smoke-test`. It restores the registered domains and verifies readiness and registration. Adding `--smoke-probe sample_py.ping ping "Received ping"` to the same command executes the example, verifies all four receipts, and checks the exact persisted log. Run the probe in the demo instance.

On Windows use `atelier-kernel.exe`. Read the [control plane](control-plane.md) and the [Python](../sdk/python.md), [Node.js](../sdk/nodejs.md) and [Rust](../sdk/rust.md) guides for application code.

## 中文

从 [v0.0.9](https://github.com/CurioForges/Kernel/releases/tag/v0.0.9) 取对应系统和架构的运行包与 `.sha256` 文件，用上方命令核对 SHA-256 后解压。在解压目录执行相应平台的命令：先建 Python 虚拟环境并安装包内 SDK，再生成示例、检查配置、运行自检。默认自检只验证真实 Python 域就绪与处理器注册，不调用业务处理器。要核验真实调用、四阶段回执和结构化日志，请仅在上述示例配置的自检命令后加 `--smoke-probe sample_py.ping ping "Received ping"`。

从源码构建时使用支持 Rust 2024 edition 的工具链和本机 C 编译器，运行 `cargo build --locked --release`，并从 `sdk/python` 安装 SDK。按上方步骤生成并检查示例。源码版的 `--smoke-test` 启动配置中的域并验证注册。在独立示例目录追加 `--smoke-probe sample_py.ping ping "Received ping"`，可验证四阶段回执和该域写入的指定探针日志。写自己的域请查看 [Python](../sdk/python.md)、[Node.js](../sdk/nodejs.md) 和 [Rust](../sdk/rust.md) 指南。
