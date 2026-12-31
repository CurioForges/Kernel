# Atelier native client

Build the workspace with `cargo build --locked --release`. The dynamic library is the public client. Formal adaptation targets are Windows x86_64 and Linux x86_64; Linux ARM64 is optional supplementary verification. Other legacy compiler paths do not extend [release platform support](../docs/current/release/README.md#platform-support). The rlib serves internal Rust callers and transport tests. It is not published as a package.

[ABI 2.0](../docs/current/protocol/CLIENT_ABI.md) · [Domain contracts](../docs/current/protocol/SDK_CONTRACT.md) · [Quickstart](../docs/current/operations/QUICKSTART.md)

The build script generates `atelier.h` from the actual exported signatures in [ABI source](src/abi.rs). Set `ATELIER_GENERATE_HEADER=1` for `cargo build --locked -p atelier-client` to refresh the checked-in header. The unit suite checks the shipped declarations against the generated header.


## Generated language bindings

The same export parser also generates `include/atelier-abi.json` (C signatures, nullable
arguments, FFI conversion and ownership), and the language generator consumes that
description. To regenerate and verify locally:

```sh
ATELIER_GENERATE_HEADER=1 cargo build --locked -p atelier-client
python client/bindings/generate.py target/generated-bindings
python tests/bindings/generation.py
```

Use the matching runtime archive's `bindings/` directory for Rust, Python, Node.js
and Go. It contains directly usable modules, examples and dependency instructions,
not independent protocol clients. C users include the matching header directly.
Live facility contracts still come from `atelier_describe`; generated bindings do
not repeat the operations or their business schemas. A changed native signature
requires regenerated declarations and bindings, not edits to four language-specific
lists.
