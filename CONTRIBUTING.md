# Contributing / 贡献指南

1. Open a [GitHub issue](https://github.com/CurioForges/Kernel/issues) for a reproducible defect or a proposed contract change. Report security issues privately using [SECURITY.md](SECURITY.md).
2. Read [the Constitution](docs/current/architecture/CONSTITUTION.md), [architecture](docs/current/architecture/ARCHITECTURE.md) and [agent guide](AGENTS.md) before changing the kernel or the client. Keep domain boundaries and wire contracts explicit. Discuss breaking changes before implementing them.
3. Branch from `master` and keep the patch focused. Add regression cases to the appropriate existing test suite. When changing the client or protocol, update the relevant contract and check all affected languages.
4. Open a PR with what changed, why, compatibility impact and commands/results you actually ran. Mark any platform not tested. The mandatory native release targets are Windows x86_64 and Linux x86_64; Linux ARM64 is optional supplementary verification. See [platform scope](docs/current/release/README.md#platform-support); do not broaden the matrix to macOS or Windows ARM64. Do not include credentials, private project data or database dumps.

For Node integration use `npm install --no-save --ignore-scripts koffi@2.16.4` in the checkout. For core changes run `cargo fmt --check`, `cargo build --locked -p atelier-client` (creates the shared library used by process tests in `target/debug`), `cargo test --locked`, and `cargo build --locked --release`. For packaging changes, build and inspect the affected packages; for documentation, check links and run changed examples. [Quickstart](docs/current/operations/QUICKSTART.md) shows the live smoke test. Use public GitHub runners for this public mirror; Gitea remains the version/tag authority. Contributors do not need private Gitea credentials to build or test the public repository.

欢迎中英文 Issue 与 PR。请说明版本、系统和架构、复现步骤、预期与实际结果。契约变更先讨论，提交时附上实际测试证据。
