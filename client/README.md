# Atelier native client

Build the workspace with `cargo build --locked --release`. The dynamic library is the public client. The rlib serves internal Rust callers and transport tests. It is not published as a package.

[ABI 1.1](../docs/current/protocol/CLIENT_ABI.md) · [Domain contracts](../docs/current/protocol/SDK_CONTRACT.md) · [Quickstart](../docs/current/operations/QUICKSTART.md)

The build script generates `atelier.h` from the actual exported signatures in [ABI source](src/abi.rs). Set `ATELIER_GENERATE_HEADER=1` for `cargo build --locked -p atelier-client` to refresh the checked-in header. The unit suite checks the shipped declarations against the generated header.
