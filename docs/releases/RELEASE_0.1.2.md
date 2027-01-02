# Atelier Kernel 0.1.2

Stable maintenance release. The public contract is permanently frozen starting with v0.1.0 (对外契约永久冻结). This release preserves ABI 2.0 and all existing operations.

## Highlights

- Add optional `QueryLogs.ungrouped_only` to page original ungrouped records, including retained terminal progress, without changing ordinary or grouped queries (#164).
- Support opt-in Windows WinFsp Mount Manager directory registration; the default remains unchanged (#162).
- Correct the registry ordering test fixture to lock the actual business database after service sharding.

## Platforms and validation

Formal release targets remain Windows x86_64 and Linux x86_64. Targeted native issue acceptance and ordinary Linux x64 quick check passed before version preparation. The versioned release PR runs full native qualification and produces the exact archives that are automatically published after merge.

## Distribution

Use the matching runtime archive, native library and generated language bindings. Check the archive checksums from the selected release host. GitHub publishes the verified release PR archives; Gitea can import the same tag and bytes after source synchronization. Downstream rebuild is a separate explicit action.
