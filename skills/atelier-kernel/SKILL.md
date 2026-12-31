---
name: atelier-kernel
description: Install, operate, or extend Atelier Kernel applications. Use for discovering live domain contracts, invoking processors, creating native ABI domains, C4 files, diagnosing logs and receipts, or rolling domain updates.
---

# Atelier Kernel

Choose the intended host and instance. Its executable, live CLI help, handler declarations and matching C ABI are authoritative; do not guess processor names or reproduce runtime mechanisms in a business domain.

1. Identify the executable, ledger path and bare control pipe name from the user's launcher or workspace. Run `--version`, `control hello --pipe NAME` and `control snapshot --pipe NAME`. Use the same instance's ledger for every call.
2. Discover with `control handlers --pipe NAME --scope all --view directory --json`. For a chosen route use `--target DOMAIN.HANDLER --view full --json` with the same pipe and scope. Read message type, schemas, mode and examples before calling. A new domain requires no change to this Skill.
3. Invoke a declared ordinary call using `call DOMAIN.HANDLER JSON --envelope --db DATABASE`; streaming uses `--stream`. Session participants use the matching native client. Read [calls](references/calls.md) for modes, delivery, receipts and files.
4. For actual installation or domain development, read [setup and extension](references/setup.md). Use matching C ABI and generated language bindings, not a second SDK or wire protocol.
5. For maintenance and failure diagnosis, read [operations](references/operations.md). Use the authoritative receipt for business outcomes and real log records for causal display.

Respect the user's selected instance and authorized operations. Do not infer authorization from a contract example. Never treat logs, progress or a local wait failure as a terminal business result. Keep control and invocation local; business domains own their own network communication.
