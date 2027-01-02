# Atelier Kernel 0.1.2

Stable maintenance release. The public contract is permanently frozen starting with v0.1.0 (对外契约永久冻结). This release preserves ABI 2.0 and all existing operations.

## Highlights

- Add optional `QueryLogs.ungrouped_only` to page original ungrouped records, including retained terminal progress, without changing ordinary or grouped queries (#164).
- Support opt-in Windows WinFsp Mount Manager directory registration; the default remains unchanged (#162).
- Correct the registry ordering test fixture to lock the actual business database after service sharding.

## Platforms and validation

Formal release targets remain Windows x86_64 and Linux x86_64. Targeted native issue acceptance and ordinary Linux x64 quick check passed before version preparation. The final versioned archives are subject to the existing formal release workflow.

## Distribution

Use the matching runtime archive, native library and generated language bindings. Check the archive checksums from the selected release host. Gitea is the release/tag authority; GitHub publishes the same tagged commit. Downstream rebuild is a separate explicit action.
