# v0.1.0 candidate: combined native integration

Tested 2027-01-01 (UTC+8), dual mainline `d1e20f0916b30455b79126ac13f8d01f56f99d12`. No production domain, kernel runtime or client code was modified. Reused the actual native #71 packages: the runtime/client/Cargo tree is identical to the dual-native #52 tested revision `437467c7cf8126d5af2484a34ecb55f2416a8490` (git diff empty). Packages report the development version 0.0.10; this is candidate functional evidence, not a claim that the 0.1.0 tagged binaries are published.

## Reproduction

Use a matching complete runtime archive, native WinFsp or native Linux FUSE, and Python 3.11 or newer. Copy both fixture files into a directory and run:

```sh
python run.py <extracted-runtime-package> <new-isolated-result-directory>
```

The runner initializes a new project/database, starts three genuine processes using the packaged Python generated ABI binding, registers the exact declared processor combinations, and uses the native CLI and direct binding. It uses a loopback managed port only to verify the kernel's routing target changes and is retained on failed update. It does not exercise network protocol behavior. The read-only isolated Ledger observation witnesses the actual pre-Sent waiting state; the raw business logs alone reconstruct the causal tree. Readiness and hang guards are not performance acceptance thresholds.

## Results

| Combined operation | Windows x86_64 | Debian 12 x86_64 (6.1.0-28-amd64) |
|---|---|---|
| Native initialization, check, real process registration and dynamic discovery | PASS | PASS |
| A→B→C single/stream × ordinary/session, open/call/close, durable and volatile | PASS | PASS |
| Formal C4 object declared in contract and read in C through returned access path | PASS | PASS |
| A.x/B.y association, A updates B through atomic group; TMP record write/query | PASS | PASS |
| Logger, registry, storage, runtime, notify, telemetry, observer, events, supervisor | PASS | PASS |
| Notification and telemetry subscriber values, actual log and observation and domain events | PASS | PASS |
| 14 real business logs, 13 group IDs, 6 B and 6 C subperiods, exact parent/source IDs | PASS | PASS |
| Stable managed endpoint v1→v2, PID changed; failed v2 successor retained v2 | PASS | PASS |
| Stop C, A→C durable pre-Sent awaiting_target in Ledger; Start C delivers unchanged message ID | PASS | PASS |
| Actual detach of three domains | PASS | PASS |

Events observed (not a performance requirement): Windows 8 domain, 137 observer, 20 log, 1 notification, 1 telemetry, 1 Ready result; Debian 8, 136, 20, 1, 1, 1. Both exits were 0. The first Windows exploratory run also completed; the definitive fixture then replaced an unnecessary waiting probe with direct read-only Ledger evidence and added exact causal parent assertions and C4 markers, and was rerun on both platforms.

Evidence: [actual extracted JSON](evidence.json), [runner](run.py), [domain](domain.py). Full raw command logs and isolated run directories were retained on the native testing hosts. SHA-256 (of the actual run bytes; the archived fixture copies differ only by the extra trailing blank line removed):

- run.py: d57720e362a9173b1b53aae7b61d2b46a497649a50ba958f22c1c7544e05f4cd
- domain.py: 556bbd17d0c846c02a9ef14f66d75c055dcbb698a6c1094ebf459a75ecad4eb8
- Windows raw log: fa7b3fd0a2b2e61c1281b4d215aa3de32920f8c137107696cd4f830e20a5f551
- Linux raw log: 851d7a78f65d02d216bae05235633c2a009bf3ef7476445d568949fdc12406ba
- Windows kernel: f68efbd790aefa2a45da9761c7fdb92acc4f52733deba43cedf066047702c147; client: 962666ead55c44dc236e40a3c24c3414bc144660831dcad79d4c4e848b7e27da
- Linux kernel: 45183735537cc3de74fc7df0f82baeaa5359cc8fa6a7a7e3a42e13e3c2c489e5; client: 4257251a7047faacffebe922d2e39a38cb8bb5dc7fd8863442f4f4965dae93e6

This is a combined real-domain test, not a replacement for the #52 63-gate native qualification and its per-feature tests (including source-generation end, recovery, other language bindings and process lifecycle). No new ARM64 or unsupported-platform test. The final versioned release build and independent release review remain separate.
