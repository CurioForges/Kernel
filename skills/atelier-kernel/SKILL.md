---
name: atelier-kernel
description: Build applications with Atelier Kernel, extend existing applications, integrate a kernel-powered subsystem, or operate an installed instance. Covers application packaging and startup, independent business domains, native ABI processors, messages, storage, C4 files, logs, failed-request tracing, and rolling updates.
---

# Atelier Kernel

Start with what the user wants to do:

- **Build a new application:** follow [application setup](references/setup.md#build-a-new-application) to package the runtime, choose the business domains, create the application launcher, register their processors, and run the application. The launcher starts or connects to the kernel; the kernel starts and supervises the assembled domains. The application can expose its own desktop UI, web UI, CLI, or other interface.
- **Extend an existing application:** find its runtime and domain definitions, then follow [extend the application](references/setup.md#extend-the-application) to add or update a domain using the generated language bindings and existing processor contracts.
- **Operate an installed instance:** use the discovery and invocation steps below and [operations](references/operations.md) for maintenance and [failed-request tracing](references/troubleshooting.md) using receipts, real causal logs, process state and rolling updates.

An existing external application can also use a [kernel-powered subsystem](references/setup.md#integrate-a-capability-subsystem), starting or connecting to that subsystem while retaining its own application structure.

## Discover and use a running instance

1. Identify the executable, ledger path and bare control pipe name from the user's launcher or workspace. Run `--version`, `control hello --pipe NAME` and `control snapshot --pipe NAME`. Use the same instance's ledger for every call.
2. Discover with `control handlers --pipe NAME --scope all --view directory --json`. For a chosen route use `--target DOMAIN.HANDLER --view full --json` with the same pipe and scope. Read message type, schemas, mode and examples before calling. A new domain requires no change to this Skill.
3. Invoke a declared ordinary call using `call DOMAIN.HANDLER JSON --envelope --db DATABASE`; streaming uses `--stream`. Session participants use the matching native client. Read [calls](references/calls.md) for modes, delivery, receipts and files.
4. For installation or development, use the matching C ABI and generated language bindings in [setup](references/setup.md). For maintenance and failure diagnosis, use [operations](references/operations.md). The authoritative business outcome is the completed receipt; actual log records carry causal display data.
