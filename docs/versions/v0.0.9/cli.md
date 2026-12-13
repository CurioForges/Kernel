# CLI and error handling

Run the installed CLI's help to see the operations and options available in your version.

```text
atelier-kernel --help
atelier-kernel call --help
atelier-kernel control --help
```

On Windows use `atelier-kernel.exe`. See the [control-plane reference](../../capabilities/control-plane.md) for authentication, named pipe behavior, attach/detach and rolling updates. Supply a control token only when your instance requires it. Do not put real tokens in commands that will be logged.

Builds with unified handler discovery support these commands:

```text
atelier-kernel control handlers --pipe NAME
atelier-kernel control handlers --pipe NAME --target DOMAIN.HANDLER
atelier-kernel control handlers --pipe NAME --scope all --view directory --json
atelier-kernel handlers --builtin --target kernel.storage
```

With no target, the CLI prints a directory. With a target, it prints schemas and examples. Scripts that parsed the former JSON default can append `--view full --json --scope business`. The offline catalog works without a kernel or token. Online queries use the existing control handshake. Help displays examples without running them. Run the installed binary's handler help for its supported filters and output options.

Check the control reply's `ok` flag; read its error information when false. For a processor call, inspect the receipt status before consuming its business `data`. Refer to the [SDK and message contract](../../SDK_CONTRACT.md) for envelopes and errors. Storage and process supervision options on unmerged branches are not part of this reference.
