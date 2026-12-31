# Issue #120 — Node generated binding completion lifetime

Implementation e5dd1a795d3f7e7bfc25f8cb76f961362e248d74; fixture syntax correction cb54d077902bc7730310fbd2b309c7ca2f7413d2. Base 77ef16ed1c8c467a9c125a31f7d83346f3c82301.

## Responsibility and implementation

The C ABI, Rust runtime/client, routing, metadata/header and other languages are unchanged. Node's official generated binding uses the existing native begin / begin_period completion path for requestAsync / periodAsync. A begin operation has its own one-shot completion registration, even if several operations reuse the same JavaScript function. It is released on the next JS turn after the callback returns or immediately on explicit native start rejection. The terminal envelope, not admission or operation ID, resolves the Promise. Ordinary synchronous exports and the established lifetime of reusable handler, listener, work and chunk callbacks remain unchanged. Async start itself does not take a host worker. No per-call Web FFI, native ABI export, worker pool or query loop was added. The existing requirement to settle outstanding work before close still applies.

## Evidence

Generated index.cjs SHA256 (identical Windows and Debian): 2370f15ae53d6db71cbd17db9fe9f1306b22031f26a08269aa08fa773415fe0a.
Template SHA256 a6616af2159a1dcac310183f7bcdbf35d6e01807840a8af7694b5948e79906a0, CI Node fixture SHA256 2d91a8671673629cf015fb1d4badbdc30c18b6640eae121e96531daa13ee38a7 identical on both hosts.

Original real Web experiment: 3/4 long holds entered, independent ping and QueryLogs waited; 64 completed begin callbacks retained 64 pins (1 to 65). In the corrected binding both platforms executed 8300 real sequential native begin operations (exceeds Koffi's 8192 registered-callback slots) with peak one completion registration, then zero. Eight concurrent operations sharing one callback returned eight separate results; four long requests entered before release and independent ordinary call and logger query completed before release (zero of the four holds had returned); cancel delivered invocation_abandoned; missing target returned target_invalid; explicit start rejection did not leave a completion. Period request and shutdown passed. After close, zero completion slots, registered persistent callbacks and handles. Actual elapsed time Windows 92265 ms, native Debian 4321 ms, observations rather than performance requirements. The same source fixture and original result JSON are archived beside this report.

Repro: generate the official bindings, install the official Node package dependency in its own directory, then run:
python run.py <matching-kernel-exe> <matching-native-client-library> <generated-node-index.cjs> <new-test-root> 8300
The runner uses a real independent Kernel, genuine callbacks and results, reports progress and no-progress watchdog separately, and shuts down its own instance after evidence is saved. No production data is involved.

Windows x64 Node 24.13.0 and native Debian x64 Node 22.22.1: cargo test --locked --test sdk_e2e native::generated_clients -- --ignored --nocapture --test-threads=1 passed on both (1 integrated suite, all five peers including generated Python/Node/Go/Rust, Node 64 nested calls over four generations, all four modes, C4, BigInt, period, cancellation and close). Actual suite durations 16.70s and 60.13s. The test's added four held streams, independent logger and ordinary call, 64 sequential and eight shared-callback begins, failure and explicit start rejection all passed. Test library and auxiliary peer binaries were reused from the #114 release acceptance since their ABI/sources are identical; the Rust harness was compiled against current source. Windows kernel/client binary hashes 335c82b728ba9228af6b09dacc2496856c170bee2f9aa5d3d91c1123d3df0089 / b8dfbc3eb1ff3182bfefcfbd4625799b8959a6cb3193920506a2d991b3f9d271; Linux 13bb1f9bebfc8b09ecc33427a29262e1e45ccfdc3154177d2557c6109dff3812 / 9f1a7e6855a24f0de3c30a010562144453119f53ef0c80bb4eb35f3eb307d40a.

python tests/bindings/generation.py passed deterministic 38-export x four-language generation on both. Early setup attempts failed due missing LIBCLANG_PATH, default Debian Rust 1.92 versus required >=1.96, a duplicate test fixture variable, and missing Windows libffi runtime DLL for the unchanged Go test peer. Fixed the fixture syntax and used the existing correct toolchain/library locations (no shared dependency pruning); full reruns passed. No ignored failure classified as product success.

## Web integration

The actual existing preview Web at 18002 loaded the newly generated candidate with the same native client, not copied hand-written FFI. Repeated original held HTTP experiment: 4/4 actual entries; unrelated web.ping and QueryLogs both completed before gate release; 4/4 terminal receipts, observed 156ms excluding release completion. Existing Web mounted HTTP/log/SSE/causal browser checks 4/4; all 70 groups / 152 real simulated business logs preserved, no extra history query on expansion. Web source unit tests 118/118 and build passed locally. Production 8000 and other domains untouched. Web PR #5 remains separate.
