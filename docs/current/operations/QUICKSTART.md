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

使用同一版本的内核和 SDK。按上方步骤生成示例、检查单域规格，以指定的数据库和文件根启动实例。用 `control attach` 提交规格，待 `control snapshot` 显示 `active` 后调用处理器。重启时沿用同一个实例数据库，已装配的域会自动恢复。

离线自检前先关停该宿主。默认 `--smoke-test` 验证恢复域的应用就绪和处理器注册；在独立示例实例追加 `--smoke-probe sample_py.ping ping "Received ping"`，还会验证真实调用、四阶段回执及指定的持久日志。
