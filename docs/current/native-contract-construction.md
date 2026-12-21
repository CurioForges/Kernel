# Issue #52: fixed construction backlog

Scope: the [72 original coverage points](https://github.com/CurioForges/Kernel/issues/52).
Snapshot: PR #53 at fb3b692e211870d8034a1c0a9d3f405045840a8f; the GitHub and Gitea mainline
was e2bda3a9dafb2582c47fb9a466600a0bad5bed17. At this snapshot, 21 points had
complete mappings, 44 partial, and 7 no mapping. These are construction statuses,
not six-platform qualification results. The 51 open IDs below stay fixed; record
delivery against them in the live coverage table rather than deleting them here.

### P06: real native PID reuse

A separate Linux release check runs the actual guard in a private PID namespace
and mounts a procfs for that namespace only. It observes that the leader's
numeric PID cannot be recycled while the guard holds the session, and is
recycled into a new process group after releasing and reaping the guard.
Repeated cleanup on the old handles must leave the replacement group able to
reply over its own pipe. The test never changes the host PID allocator.
Windows uses a bounded churn fixture with one live child, retaining retired
Job handles but closing exited process handles. It requires actual numeric PID
reuse and verifies that terminating and closing the old Job cannot affect the
replacement. This passed on native Windows x64. The macOS release lanes
run a separate bounded fork/reap fixture, one child at a time. After the actual
supervisor observes the old domain exit, a fixture child must reacquire that
numeric PID and PGID; invoking the production retirement path on the old
instance must leave the new group able to receive its sentinel. Failure to
observe real reuse fails rather than becoming a P06 pass. This code has not
been run on macOS during construction.

### A02/A03: isolated system time changes and suspend/resume

Both Linux release lanes test one-hour process-local realtime jumps in both
directions against an unchanged control and boot a diskless native-architecture
QEMU guest with no network or shared filesystem. In both guests, A02
changes the actual OS wall clock with a parked outbox deadline and checks
both its elapsed timeout and timestamps delivered by the real observer.
On Linux x64, A03 enters ACPI S3, requires QEMU suspend and wake events and a
boottime-minus-monotonic gap, and checks that the outbox is still waiting
after resume and times out within its original monotonic budget.
The host clock and power state are never changed. Linux ARM64 now has a
wall-clock guest entry; it does not assert ACPI S3 suspend. Windows, macOS and
other applicable resume and timer cases remain open.

Run just the guest check with python3 ci/native_time_guest.py --kernel
/path/to/compatible-linux-x64-kernel on a Linux x64 machine with QEMU,
cpio and BusyBox. Use a guest kernel with ACPI S3, devtmpfs and the serial
console built in. Default TCG needs no nested virtualization. The full
Linux x64 lane gets the guest kernel path from the workflow setup step and retains its trace.

### R01: native ordinary and elevated identities

Linux and macOS full lanes launch the same release executable under a real
ordinary uid and effective uid 0. Ordinary startup must work with its own
directories and be denied before readiness when the database and C4
directories are private to root. The same privileged-only fixture must then
reach readiness under root. The fixture checks the live process identity and
ledger owner for both successful boots. It uses disposable hosted machines
with the existing noninteractive sudo capability; no users or policy are
changed. Windows uses an elevated disposable runner and the built-in
LocalService token for the ordinary and denied cases. The same executable
must reach readiness under ordinary access, reject the protected database
with the matching E02 diagnostic as LocalService, and start under the
elevated token. The Windows fixture is wired but has not run under an
elevated runner during construction.

### C01: control listener thread resources

Every release lane requires the existing control-session test: sixteen active
session workers, the next request held pending, and service resuming when a
worker slot is freed. On Linux an additional disposable process limits only
its own virtual address space, so a new listener thread cannot reserve its
stack. The test checks the native OS error, cleanup of the listener endpoint,
and a successful control ping after restoring the limit. Windows reserves
address space without committing memory inside an isolated test process and
checks native thread-start refusal and recovery on the same pipe. This passed
on Windows x64. The macOS case likewise reserves virtual addresses only,
requires a native thread-start error, then checks cleanup and same-endpoint
recovery. It bounds reservation count and subprocess lifetime, and has not
been run on macOS during construction.

### R04: native domain startup resource diagnostics

Only a disposable test subprocess lowers its own soft descriptor limit,
reserves at most 48 descriptors, and exposes just one slot for the two
managed-domain endpoints. The real supervisor reports the domain and EMFILE,
marks it Faulted, and leaves no PID, fixture side effect or socket path.
After restoring the process budget, the same domain starts and detaches.
The Unix case supplements the Linux transport-level test. On Windows, a
disposable Job sets an active-process quota, checks the real native quota
error and Faulted state with no domain PID or side effect, restores the
quota, then starts and detaches the same domain. This passed on Windows x64.
Neither fixture modifies host-wide limits.

### R03: native handle inheritance

The test uses the actual ledger database owner file with a native process
spawn. It checks close-on-exec on Unix or the non-inheritable flag on Windows,
then the child checks native file identity at the original descriptor or
handle value. A reused number is not evidence of inheritance. The child
positively identifies the file from its path and reads deliberately passed
standard input. Linux also keeps the separate pre-exec fork check: the child
can hold the old descriptor while an explicit parent unlock permits a
new owner. Windows has no fork-before-exec phase.

### M02: native shared mapping access modes

A separate child opens a read-only view of a live isolated publisher session
and reads the committed epoch. The OS must deny a shared writable view from
that same scoped descriptor/handle. A separately opened read/write control
maps successfully and sees the same epoch; the test never writes the shared
word or changes any system permission. This is native access-mode enforcement,
not a claim that the product Reader (which uses the dependency's normal
read/write mapping) or all user identities are subject to a new policy.

### B01: native conditional compilation

The full profile records rustc's native OS, family, architecture and pointer
width, builds the release executable, and requires named outcomes from the
existing native suite: Linux guard and POSIX control shutdown, Windows Job
and shutdown event, or macOS process-group cleanup and POSIX control
shutdown. Required cases are checked inside the existing run, not rerun.
A test from another OS or a filtered/ignored outcome cannot substitute.
This is a witness for these supported target paths, not enumeration of
all feature combinations.

### I02/I06: native IPC boundary and large-message recovery

The native endpoint suite compares ASCII and multibyte addresses near the
OS boundary with the direct native bind and exchanges bytes on accepted
names. Unix pathname limits use UTF-8 bytes; Windows measures UTF-16 code
units around the documented limit and checks native parity rather than a
universal hard ceiling. Accepted and refused cases follow the same OS and
address, not a synthetic length check.

The public Python SDK echoes a payload over 2 MiB through real domain IPC
in both directions; the correlated receipt must return the complete data,
then a small follow-up must complete on the same generation. Broken-pipe
coverage combines actual native endpoint EOF and write failure with the
existing supervisor writer test that preserves the OS error in diagnostics.
This does not assert that every disconnection creates a business receipt.

### M04/M05: native ordering and v1 layout

The release profile checks 128 consecutive publications in a native child.
After the initial setup the child observes each commit through the epoch word
alone, then checks an immutable fixture payload written during preparation; no
pipe message from the writer signals a commit. This is an ordering witness on
each native lane, not an exhaustive proof of the architecture's memory model.

A separate child opens the v1 native name without using the product reader.
It checks the 64-bit word at offset zero through baseline, a high-bit epoch and
orderly close, while a second session remains unchanged. A lane tests the
publisher/reader ABI of its own build: interoperation between different
architectures or incompatible layout versions is not a supported contract.

### M07/M08: participant death and recurring generations

The native module tests distinguish forced owner death during preparation and
after commit from reader death after commit. On reader loss, existing readers
retain the published session and a replacement can attach at the current
epoch; a later commit advances both without reinitializing. Candidate and
relay failure remain covered by the existing TX-06 test. Automatic
orphan-object reclamation is an independent capability tracked in #54 and is not
claimed by these tests; the contract discards the old session, not its OS name
on abnormal owner death.

The runtime case rolls the same managed domain and public ports through
blue/green/blue/green/blue. Each old pinned TCP connection finishes on its
original instance. A new call and fresh connections agree on the committed
generation; after drainage, retired instance IDs stay invalid even when the
same logical configuration appears again. Restart isolation and epoch wrap
refusal retain their independent module cases.

## Completion rule

- To close a point for construction, supply executable cases through the release profile
  for every applicable contract variant, or cite a supported-platform/contract reason
  for a variant not applying. An unavailable fixture, missing runner, or unrun test
  is not a non-applicability reason. Existing tests count only for what they actually assert.
- Reuse evidence and run only necessary fixture/build checks during construction. Keep
  the current release-only trigger; run the real six-platform matrix on the release PR.
- If a test exposes a product defect, retain the predicate and record the defect separately;
  do not change product behavior here or write a false passing predicate.

Live mappings: [native_contract_coverage.tsv](../../ci/native_contract_coverage.tsv).

| ID | Group | Contract | Starting state | Open boundary at the snapshot |
|---|---|---|---|---|
| P02 | Process lifecycle | Unexpected parent death | Partial | Linux sample only; Windows/macOS unexpected-death evidence pending |
| P04 | Process lifecycle | Normal and forced exit | Partial | Forced-exit assertion differs by platform; not all signals covered |
| P05 | Process lifecycle | Exit status and signal | Partial | Signals are Unix-specific |
| P06 | Process lifecycle | PID reuse | Partial | Linux guard passed actual PID/PGID recycling and stale cleanup; Windows/macOS remain open |
| P07 | Process lifecycle | Handle release | Partial | 32 isolated transport lifetimes return to the native Windows handle or Linux descriptor baseline; not the full supervisor or macOS |
| I02 | IPC | Endpoint address length | Partial | ASCII lengths around the native pathname or documented pipe boundary: Debian accepts 106/107 and rejects 108, Windows accepts 255/256/257 like direct CreateNamedPipeW. Not a universal Windows ceiling or Unicode test |
| I03 | IPC | Listener readiness | Partial | Higher-level readiness sample only |
| I05 | IPC | Message framing | Partial | Round trip; split/coalesced frame combinations pending |
| I06 | IPC | Large messages and broken pipe | Partial | Real transport-level EOF and native write error after orderly peer close, with an idle live control and same-address reconnect; higher-level domain receipt diagnostics not covered |
| M01 | Shared memory | Shared mapping create/open | Partial | Native publisher creates a session; same-process and child readers open it, replacement can rejoin, and orderly owner close removes it after readers leave; create/open resource failures not exercised |
| M02 | Shared memory | Shared mapping permissions | Unmapped | No scoped native access-mode evidence yet; successful opens by the owner identity do not verify permissions |
| M03 | Shared memory | Atomic layout and alignment | Partial | Actual owner and child validate the aligned 8-byte atomic word at offset zero and baseline epoch; invalid layout rejection not exercised |
| M04 | Shared memory | Cross-process memory ordering | Partial | Concurrent readers and a native child observe old then committed epochs across explicit synchronization; no architecture-wide memory-ordering stress evidence |
| M05 | Shared memory | Cross-process ABI | Partial | Same build on each native lane opens the versioned mapping and reads the same baseline and epoch; no mixed-version or mixed-architecture interoperability claim |
| M07 | Shared memory | Participant or owner death | Partial | Participant failure preserves old publication; forced owner exit before and after commit isolates a new session. Isolated fixture cleanup does not qualify production orphan reclamation (#54) |
| M08 | Shared memory | Restart, slot reuse and ABA | Partial | Epoch does not wrap; prior-session version is rejected even when an old reader survives. Repeated runtime slot reuse after independent rolling generations still needs evidence |
| T02 | TCP | IPv4/IPv6 dual stack | Partial | Explicit IPv4 and IPv6 loopback listeners return the same bytes and EOF behavior; wildcard dual-stack binding is not claimed |
| T03 | TCP | Port reuse and allocation | Partial | IPv4 loopback external bind refusal before domain spawn, then same-port takeover and forwarding after release; wildcard/IPv6 contention not covered |
| T05 | TCP | Timeout wakes blocked connection | Partial | Rolling retirement closes a held stream (actual EOF or reset, not local read timeout); unrelated timeout classes not covered |
| T06 | TCP | Relay recovery | Partial | Candidate start failure only; Kernel-Lab managed_port_relay_recovery fixture to adapt |
| T07 | TCP | Old connection drain | Partial | Holds one IPv4 connection on the old Python generation through the 25s checkpoint and observes close at the retirement deadline; other timing and platform variants need native evidence |
| F02 | Filesystem | Case sensitivity | Partial | C4 ASCII case variants remain distinct across reopen; does not cover Unicode folding or literal filesystem filename policies |
| F03 | Filesystem | Unicode and non-UTF-8 paths | Partial | Unicode plus spaces in sample path; OS byte-path variant pending |
| F04 | Filesystem | Path length and reserved names | Partial | C4 logical CON/NUL.txt and a 304-byte component retain their exact names while actual files use flat generated IDs; not physical OS path limits |
| F05 | Filesystem | Symlink/hard-link identity | Partial | Windows/Unix hard-link diagnostic, unchanged closed database and no sidecars; open recovers after removing alias. Symlink shared ownership covered on Unix only |
| F06 | Filesystem | Rename and overwrite | Partial | Logical overwrite; replacement while reader open pending |
| F07 | Filesystem | Delete open file | Partial | Same-volume native control: Unix unlink with open reader; Windows non-delete-sharing reader rejects unlink and preserves index until close and retry. No claim about other sharing modes or filesystems |
| F08 | Filesystem | Cross-volume move | Unmapped | Need second isolated volume and contract for fallback/errors |
| F09 | Filesystem | Filesystem permissions | Partial | Unix owner write denial on the C4 root with unchanged contents and successful retry; Windows ACLs and other paths not covered |
| F10 | Filesystem | Temporary file cleanup | Partial | Real preflight E20 scratch directories absent after clean exit before harness cleanup; forced exit and blocked I/O not covered |
| D02 | SQLite | WAL | Partial | Live kernel storage writes and pinned read snapshot across blocked and recovered TRUNCATE checkpoint; not crash or power-loss durability |
| D04 | SQLite | Durability sync | Partial | Reads WAL and FULL from the two live SQLite writers, not a second connection. VFS/device flush behavior and acknowledged commits after abrupt power loss require separate isolated storage evidence |
| D06 | SQLite | Native dependency usable | Partial | Runtime launches and opens SQLite; packaging-library inspection separately pending |
| C01 | Concurrency | Thread resource limits | Unmapped | Need controlled and isolated limit, not exhaustion on shared runner |
| C03 | Concurrency | Condition variable wait and wake | Partial | Real empty outbox waiter wakes on enqueue and explicit close before the receive deadline; does not cover every wake site, spurious wakes, or last-sender drop |
| C04 | Concurrency | Blocked worker exit | Partial | Control sessions only |
| A01 | Time | Monotonic time | Partial | Actual outbox elapsed deadlines (0/1/10/40 ms) never return early and expiry leaves the channel usable; no external clock perturbation or other wait sites |
| A02 | Time | Wall clock changes | Partial | Linux x64 guest checks actual changes and observer timestamps; Linux ARM64 process-local oracle only; Windows/macOS open |
| A03 | Time | Suspend/resume | Partial | Linux x64 guest S3 power events, clock-gap witness and outbox deadline oracle; other timer policies and native lanes open |
| A04 | Time | Timer resolution | Partial | Measures 0/1/10/40 ms waits through the native outbox; no precision SLA, platform minimum, or latency percentile is asserted |
| S01 | SDK and environment | Interpreter discovery | Partial | Explicit executable and actual PATH lookup for bare python3 (Windows maps it to python); SDK installer discovery and fallback order are not covered |
| S04 | SDK and environment | Python venv | Partial | Selection boundary and actual offline pip installation of the production wheel into a clean native venv; Kernel SDK installer provisioning and registry access untested |
| S05 | SDK and environment | Node/npm and Rust/cargo | Partial | Real npm pack and offline install into a clean consumer; registry transport and independent Cargo package installation remain untested |
| R01 | Permissions and isolation | Normal vs elevated users | Unmapped | Native jobs do not establish both effective roles |
| R02 | Permissions and isolation | Resource access permissions | Partial | Unix release binary refuses boot before ledger initialization with an E02 denial and recovers after restoring access; other resources not covered |
| R03 | Permissions and isolation | Handle inheritance | Partial | Linux pre-exec fork child demonstrably retains the database owner descriptor after parent drop while a new owner can open; post-exec inheritance and other platforms not covered |
| R04 | Permissions and isolation | Resource exhaustion diagnostic | Partial | Linux transport bind reports native EMFILE under an isolated process descriptor budget, then same-path exchange and cleanup recover; not full-runtime diagnostics, other resources, or other platforms |
| B01 | Build and distribution | Conditional compilation | Partial | Host target compilation; individual cfg path coverage separately tracked |
| B02 | Build and distribution | Dynamic dependencies | Partial | Linux release ELF interpreter and DT_NEEDED names resolve to files on the native test host without LD overrides; not clean-host installation, minimum OS, plugin loading, or Windows/macOS |
| B03 | Build and distribution | Packaging and execute bit | Partial | Runs extracted runtime and compares SDK/template bytes on the four published artifact lanes; Windows Arm and macOS Intel have no release archive |
| L02 | Diagnostics | Text encoding and line endings | Partial | Valid UTF-8 LF config checks and UTF-8 CRLF config boots; malformed byte inputs and diagnostic stream behavior not covered |

### Native process death and exit status

- **P02:** Linux exercises SIGKILL of the live kernel with both a running and a stopped
  original domain group, keeping an unrelated process and an escaped session alive.
  Windows force-terminates the fixture kernel with a known status, checks the domain and
  its child using the original Windows process handles, and verifies an unrelated process
  survives. Abnormal parent-death reclamation is not applicable on macOS: the
  [process-reaping contract](capabilities/process-reaping.md) specifies orderly
  process-group cleanup rather than the Linux guard or Windows Job ownership.
- **P05:** All lanes assert child exit code 0 and a nonzero exit code. Unix lanes also
  assert original SIGTERM and SIGKILL separately with no exit code. POSIX signal numbers
  do not apply to Windows; no Windows signal test is counted as passing.

- **P04:** Explicit domain stop does not auto-restart. The real control host exits
  cleanly, closes control sessions, and reaps the active domain and pending
  candidate when requested via the Windows shutdown event or Unix SIGTERM/SIGINT.
  The Windows normal config host also honors its stop event. On Unix, the normal
  config host does not register an orderly stop signal; this assertion applies
  only to the control host. The forced variants observe Windows Job host termination
  and Unix child SIGKILL. Linux host death and macOS scope are recorded under P02.
- **P07:** Census the process's native open resources during and after 32 split IPC
  lifetimes and eight supervisor attach/detach cycles. Windows uses the handle count,
  Linux uses procfs descriptors, and macOS uses PROC_PIDLISTFDS. Check that open
  resources rise while live and return exactly to the isolated baseline after cleanup.

### Native transaction mapping

- **M01:** The native API refuses an unknown session and refuses a duplicate
  create without changing the owner or either reader's pinned version. An
  independent name still supports allocation. These cases complement the
  existing cross-process open, replacement and orderly close tests.
- **M03:** An actual seven-byte owner mapping fails the layout check before
  reading any atomic word, followed by a valid aligned control. Unix also
  rejects the undersized mapping via the real reopen path. The Windows
  dependency reports page-rounded reopened view length; it does not expose
  the original byte count for that case. The Windows test deliberately uses
  the exact-length owner view and does not claim rejection on reopen.


## Build once, qualify, publish

1. Open the same-repository GitHub `release/v<version>` → `master` PR. Only this PR runs the native qualification matrix. Each lane builds the release binary first; native tests and the package round-trip qualify that exact binary. Test-specific Rust executables still compile separately. The four existing distribution platforms keep their existing release runner OS versions, and Windows ARM64 and macOS x64 still run as native verification lanes.
2. After all six jobs and the gate succeed, the gate retains the exact four archives and three SDK packages as `qualified-kernel-<attempt>`, with a receipt binding the checksums to the tested source tree, workflow run, and attempt. No publishing happens in the release PR.
3. After merging and tagging the same source tree, dispatch **Build Kernel and SDKs** on that GitHub tag with `qualification_run` equal to the successful native run ID. This dispatch verifies the workflow, branch, tree, and checksums; it packages the existing files into OCI and publishes the same files to GitHub Releases. It does not compile or rebuild the archives.
4. On formal Gitea run **Kernel release** on master with `release_tag`. It downloads the already published GitHub assets, rejects a different source tree or changed file, and publishes the very same files. Existing SDK registry publication and domain notifications still happen after the Gitea release. A missing or expired GitHub candidate must be qualified again, never rebuilt in the publisher.
