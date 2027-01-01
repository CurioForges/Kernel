# Atelier Kernel 0.1.1

Stable maintenance release. The public contract is permanently frozen starting with v0.1.0 (对外契约永久冻结). This release preserves ABI 2.0 and existing operations, while adding optional compatible log-query dimensions and repairing existing behavior.

## Highlights

- Group durable fan-out admissions in the existing receipt writer (#150).
- Correct Windows native C4 backing file identity; WinFsp retains its accepted concurrent open-handle identity boundary (#153).
- Retain terminal progress facts in Logger history (#154).
- Extend QueryLogs with grouped root/direct-child/raw-record paging and explicit missing-parent semantics (#155).
- Align the generated-binding initialization example, explicit CLI attach parameters, Agent Skill, architecture documents and website publishing (#142, #144, #147, #148, #140, #158).

## Platforms and validation

Formal release targets remain Windows x86_64 and Linux x86_64. Native issue acceptance and the ordinary Linux x64 quick check passed before version preparation. The final versioned archives are subject to the existing formal release workflow.

## Distribution

Use the matching runtime archive, native library and generated language bindings. Check the archive checksums from the selected release host. The Gitea release is the version authority; GitHub publishes the same tagged commit. Downstream rebuild is a separate explicit action.
