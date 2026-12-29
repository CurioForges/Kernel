# Discover and invoke a handler

Use `atelier-kernel control --help`, `atelier-kernel handlers --help` and `atelier-kernel call --help` from the selected installation. On Windows the binary is `atelier-kernel.exe`. The control pipe uses local IPC and may require `ATELIER_CONTROL_TOKEN` in the current shell. `call` selects the invocation endpoint through the running instance's database path. Explicit paths help when the CLI and host have different working directories.

## Discover

```text
atelier-kernel control handlers --pipe NAME --scope all --view directory --json
atelier-kernel control handlers --pipe NAME --target DOMAIN.HANDLER --scope all --view full --json
atelier-kernel handlers --builtin --target kernel.registry --message-type QueryHandlers
```

The last command shows compiled-in declarations without connecting. To query the active registry through the call interface, send `QueryHandlers` to `kernel.registry` with `--envelope --db DATABASE`. For a directory, set `params` to `{"view":"directory","scope":"all"}`. For one contract, use `{"view":"full","scope":"all","target":"DOMAIN.HANDLER"}`. Inside a domain, use Python/Rust `query_handlers` or Node.js `queryHandlers`. Narrow a query if it exceeds the discovery budget. Built-in discovery also describes protocols such as events and one-way frames. Use `call` only for a supported domain message that returns a receipt.

## Invoke

Use the exact declared message type and construct one JSON argument with `message_type`, `params` and `data`. Pass it via `atelier-kernel call DOMAIN.HANDLER JSON --envelope --db DATABASE`. Keep the JSON a single argument. The full text view includes POSIX and PowerShell templates on runtimes that support them. The short form with no `--envelope` sets the message type to the handler name and treats the JSON argument as data.

| Declaration | Invocation |
| --- | --- |
| Ordinary, single result | Use local `call`. Inside an SDK domain use `request` for the terminal receipt. `send` submits and returns a message identity. |
| Ordinary, streaming result | Use `call --stream` for increment frames followed by the terminal receipt. In an SDK domain use `request` with Python `on_chunk`, Node.js `onChunk` or Rust `RequestOptions::on_chunk`. Increment delivery is ordered and temporary. A partial stream can end in failure. |
| Session, single or streaming result | Use the authenticated SDK participants. Both generations subscribe to directed domain events before open. Open returns the kernel-issued session ID and opening result. Use the ID as SDK session metadata for later calls and close. Each operation has its own receipt. Supply a stream consumer when the selected message declares it. A live session belongs to its original participants and can end on explicit close, generation exit or successful cutover. See the installed SDK's `open_session`/`close_session` or Node.js `openSession`/`closeSession` help. |

## Interpret

- `sent`, `received` and `started` are milestones. A terminal `completed` is success for what the producer promised in that contract. Use its `data` directly. If the contract promises job submission, follow the producer's documented completion event or query for later job results.
- On failure, report the terminal status, message ID and returned details. `contract_invalid` can reject admission before delivery. `execution_failed` can carry the producer's original error. `response_contract_invalid` can occur after execution. Preserve the distinction between terminal failure and local CLI/SDK transport or wait errors without a terminal receipt. Do not resubmit a mutation merely because waiting ended.
- For file arguments and results, honor the declared C4 contract. Use SDK file objects and `vfs://` references as specified. Keep large bytes off the message pipe and physical paths and internal object IDs inside their owning domain. Follow the language-specific API, including Rust's explicit file methods.

See the runtime-matched **SDK contract** for discovery, C3 receipts, ordinary/streaming/session semantics, cancellation and C4 (`docs/current/protocol/SDK_CONTRACT.md` in a matching source checkout). Find released documentation through the [Kernel documentation entrance](https://github.com/CurioForges/Kernel/blob/master/docs/INDEX.md).
