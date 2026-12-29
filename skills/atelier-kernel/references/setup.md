# Install and extend

Use a runtime and SDK built or released together. Select the matching platform and CPU architecture from the [actual release assets](https://github.com/CurioForges/Kernel/releases), and verify the archive using the checksum from that release. For a development checkout, build the binary with `cargo build --locked --release --bin atelier-kernel` using that checkout's toolchain requirements, and use the SDK from the same revision. A preview release uses its own versioned documentation and installed help. If the required feature is absent, select an available build with that capability.

For the public walkthrough, open `docs/current/operations/agent-skill.md` in the matching source checkout. It sets up an isolated instance and shows a real invocation and extension. For the existing installation, static checks and smoke probes, read the matching Quickstart (`docs/current/operations/QUICKSTART.md`).

## Initialize and check

- `--init DIR` creates a sample domain and process spec. Use a fresh directory. `--check SPEC` checks source and configuration. Start the host with explicit `--db DATABASE --root FILE_ROOT --control-pipe NAME` and attach the spec from a second shell. A fresh database starts with no assembled business domains. An existing instance restores its saved assembly.
- Wait for readiness and registration on the intended instance. With the isolated host stopped, use `--db DATABASE --root FILE_ROOT --smoke-test` to verify the saved assembly. Adding `--smoke-probe TARGET TYPE EXPECTED_LOG` executes a real call. Select a known safe test operation in the demo instance.

## Add a domain

1. Check `atelier-kernel sdk --help`. A build with SDK project commands supports `sdk install python|node|rust --project DIR`, `sdk status LANGUAGE --project DIR` and `sdk LANGUAGE --help SYMBOL --project DIR`. Use the SDK assets next to the executable, or `--artifacts DIR` with matching package files and checksums. `--offline` uses local packages and toolchains. If your installed runtime lacks these commands, use its matching installation guide for the wheel, npm tarball or Rust crate.
2. Follow the matching language guide (`docs/current/sdk/python.md`, `nodejs.md`, or `rust.md`). Declare each handler's purpose, version, message types, schemas and shareable examples. Register the declarations using the SDK and run the SDK application startup handshake. Let the host manage the domain's generation and IPC. Call neighbors by public contract, and keep persistence and C4 usage within the domain's assigned scope.
3. Create one process spec. Use `control attach --help` for current fields and stable paths for the interpreter, working directory and script. Run `--check SPEC`, attach on the authorized instance and let the host finish readiness and assembly. Discover the live contract and use it for a safe call. New routes require no Skill changes.
