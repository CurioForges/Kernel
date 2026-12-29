<p align="center">
  <img src="docs/kernel.svg" width="112" height="112" alt="Atelier Kernel"/>
</p>

<h1 align="center">Atelier Kernel</h1>

<p align="center">A single-host Rust microkernel for applications made of independent business processes.</p>

[简体中文](README.zh-CN.md) · [Quickstart](docs/current/operations/QUICKSTART.md) · [Agent Skill](docs/current/operations/agent-skill.md) · [Documentation](docs/INDEX.md) · [Releases](https://github.com/CurioForges/Kernel/releases)

## Why Atelier Kernel?

Run each business domain as its own process and define how domains work together through named message handlers. To add or change a domain, you should only need its source and the message contracts it uses, not the implementations of neighboring domains. This is the project's core design rule.

The kernel supplies named-endpoint IPC, message routing and delivery receipts, a durable ledger, domain-scoped storage and file objects, structured logs, and process supervision. A [completed receipt](docs/current/protocol/SDK_CONTRACT.md#completed-and-producer-authority) is the authoritative success result under the processor contract. The kernel can attach, stop or roll-update domains without changing the application code that calls them.

Use it when one host runs multiple independently evolving business domains, especially across Python, Node.js and Rust. A small single-process tool will usually be simpler without it. It is not a distributed cluster scheduler, a container orchestrator, or an OS security sandbox.

## Quickstart

[Download v0.0.9](https://github.com/CurioForges/Kernel/releases/tag/v0.0.9) for Windows x64, Linux x64, Linux ARM64 or macOS ARM64. The files are public; no GitHub or Gitea token is required. Follow the [quickstart](docs/current/operations/QUICKSTART.md) to verify SHA-256, install the bundled Python SDK and verify handler registration and optionally run a real message round trip. The quickstart also covers building from source with `cargo build --locked --release`.

Maintainers: [Gitea and GitHub release entry points](docs/current/operations/GITHUB_DISTRIBUTION.md#manual-release-entry-points) are manual; merges and tag mirroring do not start a formal release.

## SDKs

| Language | Release artifact | Guide |
| --- | --- | --- |
| Python | `atelier_sdk-<version>-py3-none-any.whl` | [Python SDK](docs/current/sdk/python.md) |
| Node.js | `atelier-sdk-<version>.tgz` | [Node.js SDK](docs/current/sdk/nodejs.md) |
| Rust | `atelier-sdk-<version>.crate` | [Rust SDK](docs/current/sdk/rust.md) |

Use the SDK released with your kernel. The [SDK contract](docs/current/protocol/SDK_CONTRACT.md) is the shared reference; language-specific differences, such as Rust's explicit virtual-file APIs, are documented in the SDK guides.

## Built with Atelier Kernel

[RunnerMeld](https://github.com/CurioForges/RunnerMeld) aggregates free CI compute for Gitea Actions. Its Cluster, Web and cloud-provider processes run as separate domains. The kernel supplies hosting, messages and persistence; RunnerMeld owns capacity and runner lifecycle decisions, and Gitea assigns jobs to runners.

[Atelier](https://github.com/CurioForges/App) uses the same kernel to coordinate long-running media production and publishing domains. See the [showcase and project submission guide](SHOWCASE.md) to list your own project by PR.

## Design and contribution

The [Constitution](docs/current/architecture/CONSTITUTION.md) is authoritative: C1–C4 define core contracts, M1–M7 are checked by `--check`, and B1–B6 guide behavior. Start at the [architecture map](docs/current/architecture/ARCHITECTURE.md) or [documentation index](docs/INDEX.md). Read [Contributing](CONTRIBUTING.md), [Security](SECURITY.md), the [Code of Conduct](CODE_OF_CONDUCT.md), and the [Changelog](CHANGELOG.md) for project policies and release history.

Atelier Kernel and the three SDKs are licensed under [MIT](LICENSE). Third-party dependencies retain their original terms; see [Third-party notices](THIRD_PARTY_NOTICES.md).
