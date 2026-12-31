# Install and extend

Use an executable and native library from the same archive. Select Windows x86_64 or Linux x86_64; Linux ARM64 is optional where a compatible native build exists. Other architectures and macOS are not current targets. Verify the archive against its release checksum. [Release assets](https://github.com/CurioForges/Kernel/releases) and the matching versioned docs are authoritative; older previews do not implement the current ABI. An unreleased source checkout can run `cargo build --locked --release` and `python client/bindings/generate.py OUTPUT`.

Windows initialization checks WinFsp, can install the bundled signed installer with administrator authorization, and verifies an actual mount. Linux requires /dev/fuse and mount permissions (fusermount3 for unprivileged mounts); ordinary FUSE is supported. No symbolic-link substitute. Use a fresh isolated directory for experiments.

```text
atelier-kernel --init ./demo
atelier-kernel --check ./demo/sample_py.json
atelier-kernel --db ./demo/kernel.db --root ./demo/data --control-pipe demo-kernel
```

From a second terminal, attach the generated spec with `control attach --pipe demo-kernel --spec ./demo/sample_py.json`. The attach reply acknowledges process start; check the snapshot for active, then discover the live route. An existing instance restores previously assembled domains from its own ledger. To smoke-test an isolated stopped instance, see installed `--help` for `--smoke-test` and `--smoke-probe`.

## Extend the application

1. Use matching `include/atelier.h`, `include/atelier-abi.json`, shared library and generated `bindings/` with its README/examples. Use ABI major 2. Python uses ctypes via Binding, Node uses Koffi, Go uses cgo and libffi, Rust uses the generated crate, C uses the header. The native library manages IPC and scope; don't construct wire envelopes manually.
2. Open the client, register each complete handler definition using `atelier_handler` (generated `handler`), and run using `atelier_run` (`run`). Register needed event listeners before startup completes. Use the callback's scope for nested calls, logger writes and facilities. Separate callback interaction and result modes. Choose durable or volatile per business request. Inspect `describe(scope)` for nine live facility contracts. No separate public SDK installation is needed.
3. Use an absolute interpreter/executable and entry script in the process spec. Kernel sets the C4 generation working directory. Use `--check SPEC` then authorized `control attach`; discover the new handler after readiness. See the matching [public example](https://github.com/CurioForges/Kernel/blob/master/docs/current/operations/agent-skill.md).
4. Keep callbacks alive until outstanding work settles and the native run/close lifecycle ends. For event-loop languages use their generated asynchronous methods for waits requiring callbacks. Do not close from a native callback.

The current source includes [Quickstart](https://github.com/CurioForges/Kernel/blob/master/docs/current/operations/QUICKSTART.md) and [ABI documentation](https://github.com/CurioForges/Kernel/blob/master/docs/current/protocol/CLIENT_ABI.md). For a release use its matching docs and artifacts instead.
