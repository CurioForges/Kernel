# #132: Go/C constitution checks and retirement of source-level C4 checks

Implementation baseline: GitHub/Gitea master 8478cdd63ddfd6edc8e7034dae0cf5e7c50b3314. Actual tested code commit: 4c2d12433f7b7bc954d270098e446d997f73593c. Owner directly authorized construction using mature language parsing libraries, not a hand-built source parser.

## Responsibility and implementation

- The CLI source check embeds the existing Ruff Python, Oxc JavaScript and syn Rust parsers unchanged for M4/M5/M6. Go and C use the upstream Tree-sitter Go/C grammars. go.mod uses the maintained Grammar Orchard Go module grammar, on the same Tree-sitter 0.26.13 parser. No external Go/C language toolchain or module execution is required at check time. The locked additions are tree-sitter, tree-sitter-go, tree-sitter-c, tree-sitter-gomod-orchard and two supporting dependencies; notices include their actual upstream license texts.
- Source-root identification is separate from runtime C4 cwd: a domain within domains/&lt;id&gt; has that source root; standalone Go uses nearest go.mod, and standalone C uses explicitly selected directory or file directory. Only known declared foreign domain roots/modules are private dependencies. Recognizes Go import/module/explicit local replacement, C quoted/absolute source/header include, and known direct SQLite driver imports/functions. Public generated ABI headers, intra-domain imports and ordinary shared dependencies remain legal. Go cgo immediately attached C preamble is parsed by the same C grammar, ignoring build directives while preserving source positions. An exact byte-normalized match to the current generated public C ABI header is recognized as the known declaration artifact; an arbitrary similarly named header is not exempted. This avoids misclassifying the conditional C++ linkage wrapper in the generated public artifact as C-source syntax.
- M5 detects actual known environment API accesses to ATELIER_IPC_* for Go/C using syntax nodes and literal arguments; existing language rules remain. Diagnostic refers to unified native client/public ABI, not the retired SDK. Syntax failure is M6, file/line and nonzero exit.
- Removed only source-level C4 checks, .atelier-c4-native config, native-file comment markers and C4-only parsing/visitors/test cases. No C4 static rule is introduced for Go/C. Normal file APIs are not a static C4 violation; this does not authorize old virtual paths or other invalid operations at runtime.
- C4 file objects, virtual mounts, ObjectHub, x-atelier-c4 runtime schema extension, AK02, message routing, process creation, ABI and storage/logs remain unchanged. No process/runtime source file participates in the code diff other than the CLI help string.
- Static analysis is not a compiler/linker, safe sandbox or complete dependency graph. Dynamic import/include paths, custom preprocessor macro expansions, go.work, build flags, remote modules, version-specific ambiguous replacements, uncommon escape spellings and arbitrary dynamic/shadowed alias resolution are not claimed. Test directories and prior scan exclusions remain. TypeScript is out of scope.

## Verification

Both Windows x86_64 and **native Debian x86_64** (not WSL), Rust 1.97.1, exact locked source and generated public ABI, tested in isolated directories:

| Command | Windows | Debian |
| --- | --- | --- |
| cargo test --locked --test lifecycle constitution:: | 8 passed | 8 passed |
| cargo test --locked --test rust_discipline | 4 passed | 4 passed |
| cargo build --locked -p atelier-client | passed | passed |
| cargo test --locked --test c4 (actual client library path) | 9 passed | 9 passed |
| cargo test --locked --test runtime_trust_help | 3 passed | 3 passed |
| --check current actual client/include/atelier.h | exit 0 | exit 0 |
| --check generated Go binding directory (6 source/manifests) | exit 0 | exit 0 |
| --check client/bindings/examples (4 source files) | exit 0 | exit 0 |
| --check intentionally malformed go.mod | M6 line 1, exit 1 | M6 line 1, exit 1 |

The committed positive/negative CLI fixtures run with PATH empty, demonstrating interpretation is embedded and independent of external language tools. Real fixture diagnostics assert exact rules and lines for Go direct private module/replacement/import, SQLite and private endpoint use; C header/include, SQLite and private IPC use, cgo preamble; five-language syntax failures and removal of source-level C4 gate. The existing C4 native behavioral suite retains real cross-domain/file-object tests with x-atelier-c4 runtime declaration.

Initial Windows C4 suite with a shared Cargo target lacked its expected debug DLL in the checkout's default fixture path (6 passed, 3 domain-start failures). Set ATELIER_CLIENT to the actual newly built native library, no production or test source change, and reran the full 9/9. Debian isolated checkout used the same unchanged client sources' prior library at the expected fixture location for the first 9/9; rebuilt the current client and reran all nine using explicit actual library path, 9/9. An intervening redundant invocation with an incorrectly expanded environment path was stopped; it is not counted as a passing or failed product test. Existing embedded preflight diagnostics occasionally reported probe deadlines/temporary cleanup unverified under contention, but the complete functional suites passed. Timing is recorded, not a functional acceptance threshold.

Local document checker, 38 exports x four generated binding deterministic coverage, and git diff --check succeeded; no ABI changes. Full post-ready Linux x64 quick check and website preview are separate CI gates. Full release matrix, long-run qualification, production deployment and #52 are not claimed by this work.

## Same-head quick-check follow-up

GitHub Linux x64 quick check 52958744769 at 9c66eb3 failed in `abi::distributed_metadata_matches_exports` (18 of 19 client tests passed before Cargo stopped). Parsing both exact JSON strings logged by the failing assertion gives identical values recursively; only object key order differed. The locked dependency feature graph shows Tree-sitter activates `serde_json/preserve_order` for build dependencies, changing the ABI build script's serialization. This is a build-artifact determinism regression introduced by the new parser dependency, not an ABI schema or runtime change.

Corrected by calling serde_json's existing `Value::sort_all_objects` immediately before serializing generated ABI metadata (b7ba584025ccd07fe081691583899a336d3dcdfa). The existing byte-for-byte header/metadata assertions remain unchanged, and neither distributed artifact nor generation contract changed. Re-ran `cargo test --locked --workspace --lib` with the unified feature graph: Windows x86_64 19 client + 129 kernel passed, 5 existing ignored; native Debian x86_64 19 client + 133 kernel passed, 6 existing ignored. Both passed the original failing exact-artifact assertion and `python tests/bindings/generation.py` (38 exports x four binding targets). Windows also rebuilt the native client and set `ATELIER_CLIENT` to its actual shared Cargo-target DLL. Earlier Windows workspace invocation passed client 19/19 but missed the expected DLL in six process-fixture tests; corrected only the environment and reran all tests. Debian default Rust 1.92 was too old for existing Oxc/Ruff, so the successful repeat used installed Rust 1.97.1 explicitly. One native concurrent storage test ran over 60 seconds and completed successfully; no timing gate added. Prior static and C4 runtime evidence remains applicable; no changes to those paths. Fresh same-head quick check is separate and required.
