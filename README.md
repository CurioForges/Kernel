<p align="center">
  <img src="docs/kernel.svg" width="112" height="112" alt="Atelier Kernel"/>
</p>

<h1 align="center">Atelier Kernel</h1>

<p align="center">A single-host Rust microkernel for applications made of independent business processes.</p>

<p align="center">
  <a href="README.zh-CN.md">简体中文</a> · <a href="docs/versions/v0.1.2/source/operations/QUICKSTART.md">Quickstart</a> · <a href="docs/current/operations/agent-skill.md">Agent Skill</a> · <a href="docs/INDEX.md">Documentation</a> · <a href="https://github.com/CurioForges/Kernel/releases">Releases</a>
</p>

## Why Atelier Kernel?

Run each business domain as its own process and define how domains work together through named message handlers. To add or change a domain, you should only need its source and the message contracts it uses, not the implementations of neighboring domains. This is the project's core design rule.

The kernel supplies named-endpoint IPC, message routing and delivery receipts, a durable ledger, domain-scoped storage and file objects, structured logs, and process supervision. A [completed receipt](docs/current/protocol/SDK_CONTRACT.md#completed-and-producer-authority) is the authoritative success result under the processor contract. The kernel can attach, stop or roll-update domains without changing the application code that calls them.

Use it when one host runs multiple independently evolving business domains, especially across Python, Node.js, C, Go and Rust. A small single-process tool will usually be simpler without it. It is not a distributed cluster scheduler, a container orchestrator, or an OS security sandbox.

![Atelier Kernel architecture: business processes call generated language bindings and the native Rust client over AK02, reaching the kernel runtime and its infrastructure.](docs/current/figures/overview-en.svg)

## Quickstart

**[v0.1.2](https://github.com/CurioForges/Kernel/releases/tag/v0.1.2) is the next stable maintenance release. The public contract remains permanently frozen since v0.1.0.** Check release availability, download the matching runtime and checksum, and follow its [frozen quickstart](docs/versions/v0.1.2/source/operations/QUICKSTART.md). The [supported platform scope](docs/current/release/README.md#platform-support) is Windows x86_64 and Linux x86_64, using WinFsp and FUSE respectively. Linux ARM64 is optional supplementary verification, not a release gate; macOS (all architectures) and Windows ARM64 are outside the target scope. [Current development instructions](docs/current/operations/QUICKSTART.md) track master; [version notes and errata](docs/current/release/README.md) distinguish post-release CLI/sample changes. Historical [v0.0.10 preview](docs/versions/v0.0.10/README.md) uses the older SDK; do not mix it with ABI 2.0.

Maintainers: [formal releases](docs/current/operations/GITHUB_DISTRIBUTION.md#release-entry-points) run the full qualification and build on a versioned release PR. Merging the verified PR automatically tags and publishes the accepted artifacts; Gitea may import the same published bytes. Ordinary merges do not start a release.

## Native client

The runtime includes one Rust native client library and its matching generated language bindings. Python, Node.js, C, Go and Rust domains call its [C ABI](docs/current/protocol/CLIENT_ABI.md) from independent processes. See the [quickstart](docs/current/operations/QUICKSTART.md) and [message contract](docs/current/protocol/SDK_CONTRACT.md). Use versioned instructions for older releases.

## Built with Atelier Kernel

[RunnerMeld](https://github.com/CurioForges/RunnerMeld) aggregates free CI compute for Gitea Actions. Its Cluster, Web and cloud-provider processes run as separate domains. The kernel supplies hosting, messages and persistence; RunnerMeld owns capacity and runner lifecycle decisions, and Gitea assigns jobs to runners.

[Atelier](https://github.com/CurioForges/App) uses the same kernel to coordinate long-running media production and publishing domains. See the [showcase and project submission guide](SHOWCASE.md) to list your own project by PR.

## Design and contribution

The [Constitution](docs/current/architecture/CONSTITUTION.md) is authoritative: C1–C4 define core contracts, M1–M7 are enforced by the applicable runtime, startup and `--check` checks, and B1–B6 guide behavior. Start at the [architecture map](docs/current/architecture/ARCHITECTURE.md) or [documentation index](docs/INDEX.md). Read [Contributing](CONTRIBUTING.md), [Security](SECURITY.md), the [Code of Conduct](CODE_OF_CONDUCT.md), and the [Changelog](CHANGELOG.md) for project policies and release history.

Atelier Kernel and the native client are licensed under [MIT](LICENSE). Third-party dependencies retain their original terms; see [Third-party notices](THIRD_PARTY_NOTICES.md).

Windows development builds use the [native C4 driver](docs/current/capabilities/native-c4.md). [WinFsp - Windows File System Proxy, Copyright (C) Bill Zissimopoulos](https://github.com/winfsp/winfsp)
