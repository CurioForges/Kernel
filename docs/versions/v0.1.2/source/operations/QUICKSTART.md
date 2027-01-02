# Quickstart

These instructions use the current master runtime and its matching client. For v0.1.2 follow its [frozen quickstart](../../versions/v0.1.2/source/operations/QUICKSTART.md) when the matching release is available. The generated-binding init sample and direct CLI attach parameters are included in v0.1.1; v0.1.0 users should follow their [frozen quickstart](../../versions/v0.1.0/source/operations/QUICKSTART.md). See [version notes and errata](../release/README.md).

[中文](#中文) · [Distribution and checksums](GITHUB_DISTRIBUTION.md)

## Development build

Windows source builds also require libclang for bindgen. The Windows runtime uses [WinFsp - Windows File System Proxy, Copyright (C) Bill Zissimopoulos](https://github.com/winfsp/winfsp). Run `--init` from the complete package to reuse or install the driver and verify a real mount. See [C4 setup](../capabilities/native-c4.md).

Build with Rust and a C toolchain for bundled SQLite. Keep the executable and matching native library together. The sample imports the official generated Python binding from the runtime's adjacent bindings/python directory. For a source build, generate the bindings as shown below before attaching the sample. Put `python` on PATH on Windows and `python3` on Unix. Use a fresh demo directory. No language package installation is needed.

```sh
cargo build --locked --release
python3 client/bindings/generate.py target/release/bindings
```

Linux initialization requires access to `/dev/fuse` and mount permissions. For an unprivileged mount, install the system's fusermount3 helper. Initialization and managed domains require native C4. Select Windows x86_64 (WinFsp) or Linux x86_64 (FUSE); Linux ARM64 is optional supplementary validation only. macOS (all architectures) and Windows ARM64 are out of scope; do not follow current installation steps on them. See [platform support](../release/README.md#platform-support). Use an executable and native client built from the same revision, not the older v0.0.10 SDK.

With the kernel on PATH, initialize and check the demo, then leave the host running:

```sh
atelier-kernel --init ./demo
atelier-kernel --check ./demo/sample_py.json
atelier-kernel --db ./demo/kernel.db --root ./demo/data --control-pipe demo-kernel
```

In a second terminal in the same directory, with the same Python environment, attach and inspect the domain. Wait until the snapshot reports active before running the last command (repeat the snapshot manually if necessary):

```sh
atelier-kernel control attach --pipe demo-kernel --spec ./demo/sample_py.json
atelier-kernel control snapshot sample_py --pipe demo-kernel
atelier-kernel call sample_py.ping '{"text":"hello"}' --db ./demo/kernel.db
```

Wait for `active` before invoking the handler. The attach receipt acknowledges process attachment and gives an operation ID for diagnostics. To verify recovery, stop the host and restart with the same database and root. The domain is restored without another attach.

For an offline smoke test, stop the host and run `atelier-kernel --db ./demo/kernel.db --root ./demo/data --smoke-test`. It restores the registered domains and verifies readiness and registration. Adding `--smoke-probe sample_py.ping ping "Received ping"` to the same command executes the example, verifies all four receipts, and checks the exact persisted log. Run the probe in the demo instance. During intentional host shutdown, disconnect/child termination diagnostics can follow a successful smoke result; use the exit code and actual probe receipt, not those shutdown log lines, for this check.

On Windows use `atelier-kernel.exe`. Read the [control plane](control-plane.md) and the [C ABI](../protocol/CLIENT_ABI.md) for application code.

## 中文

Linux 初始化需访问 /dev/fuse 并具备挂载权限。非特权挂载需安装 fusermount3。正式支持 Windows x86_64 与 Linux x86_64；Linux ARM64 仅可选补测，不阻塞发版；macOS 全架构及 Windows ARM64 不属于适配、测试和发布目标。详见[平台范围](../release/README.md#platform-support)。Windows 源码构建另需 libclang。完整 Windows 运行包首次执行 `--init` 时会复用或安装 WinFsp 并验证挂载，安装需要管理员授权。详见 [C4 部署](../capabilities/native-c4.md)。

使用同一版本的内核和原生客户端。按上方步骤生成示例、检查单域规格，以指定的数据库和文件根启动实例。用 `control attach` 提交规格，待 `control snapshot` 显示 `active` 后调用处理器。JSON 是可选的一次性启动参数，不是持久配置；也可直接提供 CLI 参数，显式参数优先，详见[装配规格](control-plane.md)。装配成功后数据库持有规格，重启时沿用同一个实例数据库，已装配的域自动恢复，不读取原 JSON。

离线自检前先关停该宿主。默认 `--smoke-test` 验证恢复域的应用就绪和处理器注册；在独立示例实例追加 `--smoke-probe sample_py.ping ping "Received ping"`，还会验证真实调用、四阶段回执及指定的持久日志。
