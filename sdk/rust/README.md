# Atelier Rust SDK

A successful `request` returns the full `completed` receipt. Use its `data` directly under the processor contract. An execution handler returns after completing its contracted work; a submission handler returns after completing its contracted submission.

Runtime guarantees and responsibility boundaries for the installed kernel: `atelier-kernel handlers --runtime-trust` (append `--json` for structured help).

Independent crate, no dependency on kernel internals. Single cloneable AtelierDomain, snake_case, Tokio async IPC on Unix domain sockets and Windows named pipes. No default timeout or business retry.

```sh
cargo test --manifest-path sdk/rust/Cargo.toml --all-targets
cargo build --manifest-path sdk/rust/Cargo.toml --example domain
cargo test --locked --test rust_sdk_e2e -- --ignored
```

The integration suite requires Python and Node and the built SDK example. CI runs Linux and Windows; compilation or a mocked transport pass alone is not full acceptance.

## Register a business handler

Call `handler(name, contract, f)` with an explicit JSON definition. `run` and `run_with`
await the kernel's registration receipt before application startup. See the
[handler contract](https://github.com/CurioForges/Kernel/blob/master/docs/current/protocol/SDK_CONTRACT.md#business-handler-contracts)
and the executable example for the fields and receipt behavior.

## C4 Rust language adaptation

Rust cannot monkey-patch std::fs/tokio::fs, and Drop cannot await or report an asynchronous adoption failure. Therefore Rust **does not implement enable_file_interception or implicit adoption on Drop**. Use the SDK virtual-path APIs:

```rust
let meta = domain.write_vfs("vfs://out/example.bin", b"content").await?;
let file = domain.open_vfs("vfs://out/example.bin", None).await?;
let reference = domain.file_reference("out/example.bin", None);
let file = domain.open_file_reference(&reference).await?;
```

For large streaming writes use new_staging_file(), write/flush and close the native handle, then put_object(virtual_path, &staging_path). A completed kernel receipt confirms adoption; use the returned result directly. If the put ends without a terminal receipt or reports an unknown outcome, preserve the staging path and reconcile through get_object/list_objects before retrying; do not delete or retry blindly. write_vfs is the convenience method for in-memory bytes; for explicit recovery use the staged API. No raw writes into the indexed domain root. No automatic cleanup/overwrite retry.

The wire marker is unchanged: {"__atelier_file__":{"owner":"domain","virtual_path":"out/example.bin"}}. JSON input/output remains serde_json::Value, not a file handle. Use open_file_reference on a marker (including a nested value selected by the domain). The native handle is read-only; put_object creates/overwrites via the kernel; cross-domain get/list/delete use the original owner rules. Python/Node retain existing automatic handle decoding on inbound messages. C4 does not introduce an OS sandbox; raw filesystem calls are not intercepted; the Rust checker covers recognised direct literal-path operations, not arbitrary dynamic calls. The language-specific exception does not permit direct SQLite access or bypassing the kernel object index.

## Transport specifics

send(target, ..., Option<Duration>) and send_many(targets, ...) are the Rust single/multi-target forms. request consumes its known receipt on timeout/cancellation; send + wait_result retains late results. wait_results returns each outcome in input order. log and report_receipt are async to await transport writes. The SDK has one fixed serialized write buffer, not a business admission limit. Full buffer waits rather than rejecting or silently dropping. An explicit timeout before queue admission reports submitted=false; after enqueue an outcome can be uncertain. Shutdown or EOF ends local waits, never cancels remote effects.

Managed port listeners must be bound inside run_with(on_start, on_close); ready and startup-error frames are flushed before returning. Event callbacks must return promptly.

## Install from a release

Download `atelier-sdk-<version>.crate` from the [same release as your kernel](https://github.com/CurioForges/Kernel/releases) and check its SHA-256 sidecar. From your Cargo project:

```sh
tar -xzf atelier-sdk-0.0.9.crate
```

Then add to `Cargo.toml`:

```toml
[dependencies]
atelier-sdk = { path = "atelier-sdk-0.0.9" }
```

See the [Rust SDK guide](https://github.com/CurioForges/Kernel/blob/master/docs/current/sdk/rust.md) and the packaged `examples/domain.rs`. The Rust SDK is offered under the [MIT license](https://github.com/CurioForges/Kernel/blob/master/LICENSE).
