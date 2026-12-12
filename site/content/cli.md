# CLI and error handling

Use the CLI from the v0.0.7 release. It lists available control operations and inputs at runtime rather than relying on development-branch command lists.

```text
atelier-kernel --help
atelier-kernel call --help
atelier-kernel control --help
```

On Windows use `atelier-kernel.exe`. See the [control-plane reference](../lifecycle/) for authentication, named pipe behavior, attach/detach and rolling updates. Supply a control token only when your instance requires it. Do not put real tokens in commands that will be logged.

Check the control reply's `ok` flag; read its error information when false. For a processor call, inspect the receipt status before consuming its business `data`. Refer to the [SDK and message contract](../contract/) for envelopes and errors. Storage and process supervision options on unmerged branches are not part of this reference.
