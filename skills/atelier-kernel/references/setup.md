# Install and extend

Use an executable and native library from the same archive. Select Windows x86_64 or Linux x86_64; Linux ARM64 is optional where a compatible native build exists. Other architectures and macOS are not current targets. Verify the archive against its release checksum. [Release assets](https://github.com/CurioForges/Kernel/releases) and the matching versioned docs are authoritative; older previews do not implement the current ABI. An unreleased source checkout can run `cargo build --locked --release` and `python client/bindings/generate.py OUTPUT`.

Windows initialization checks WinFsp, can install the bundled signed installer with administrator authorization, and verifies an actual mount. Linux requires /dev/fuse and mount permissions (fusermount3 for unprivileged mounts); ordinary FUSE is supported. No symbolic-link substitute.

## Build a new application

Atelier Kernel runs the business processes of your application. For example, a media application can have a UI domain, a task domain, and a processing domain. The UI calls declared task handlers, and the task domain calls processing handlers. Each runs independently with the same kernel instance.

### 1. Organize your application

Choose an installation location for your runtime and programs, and a writable data location for this application instance. A possible layout (names are examples; use your application's own locations):

```text
MyApp/
  launcher                 # the application entry point
  runtime/                 # unpacked matching runtime archive
    atelier-kernel[.exe]
    atelier_client.dll or libatelier_client.so
    include/
    bindings/
  domains/
    ui/                    # desktop/web/CLI domain if appropriate
    tasks/
    processing/
  install/
    ui.json                # first-assembly process specifications
    tasks.json
    processing.json
  data/
    kernel.db              # instance ledger / persisted assembly
    c4/                    # project file root
```

Keep the runtime and native library together; copy or import the official binding for each domain's language. Bundle the domain executable or its interpreter, entry point and its own dependencies with the application. The data directory may be separate from the installed files. Select paths using the conventions of your product and host.

### 2. Implement the application domains

For each business responsibility, implement an independent program and its callable processors. Start with the generated binding examples in the runtime archive. Register handler names, input/result schemas, message types and examples, then run the binding. For the media example, a task handler can invoke the processing handler through its native callback scope and return the result to the UI. The same binding provides storage, file objects, logs, progress, events and the other kernel facilities through live `describe(scope)`. See [calls](calls.md), [the native ABI](https://github.com/CurioForges/Kernel/blob/master/docs/current/protocol/CLIENT_ABI.md), and the extension example below.

A concrete starting point is the runnable [generated-binding domain example](https://github.com/CurioForges/Kernel/blob/master/docs/current/examples/agent_skill_domain.py): copy the matching language binding, register the handler, and call the declared target from the callback. Replace its demo operation with your own application logic.

Choose the UI that fits the application. A web domain can serve HTTP on its own configured port (or use the kernel's managed port binding and the endpoint returned by `atelier_bindings`); a desktop domain can create a window; a command-line entry point can use the local invocation CLI. The application decides which interface and address to expose.

### 3. Set up the runtime and launch the application

During installation, prepare the matching runtime and its native filesystem prerequisite. To check initialization and generate a runnable sample on a new installation, use `atelier-kernel --init <fresh-demo-directory>`. The sample is useful for development; your application's own process specifications describe the programs to run.

For an example task domain, put its actual absolute interpreter, entry script and library paths into `install/tasks.json` (use `atelier_client.dll` on Windows):

```json
{
  "domain_id": "tasks",
  "command": "/absolute/path/to/python3",
  "args": ["-u", "/absolute/path/to/MyApp/domains/tasks/main.py"],
  "env": {"ATELIER_CLIENT": "/absolute/path/to/MyApp/runtime/libatelier_client.so"}
}
```

Create equivalent specifications for the other domains. Use your language's built executable instead of an interpreter where appropriate. The kernel sets each managed program's working directory to its C4 domain root.

The application launcher can execute the following lifecycle using the installed executable (paths and pipe name are illustrative). It starts the kernel as a child process or connects to the application's already-running instance, waits for its control channel, and on initial installation assembles the required domains:

```text
atelier-kernel --check /absolute/MyApp/install/tasks.json
atelier-kernel --db /absolute/MyApp/data/kernel.db --root /absolute/MyApp/data/c4 --control-pipe myapp-instance
atelier-kernel control hello --pipe myapp-instance
atelier-kernel control attach --pipe myapp-instance --spec /absolute/MyApp/install/tasks.json
atelier-kernel control snapshot tasks --pipe myapp-instance
atelier-kernel control handlers --pipe myapp-instance --scope all --view directory --json
```

The host process in the second line stays running; the launcher can start it in the background and execute the following lines when it responds. Repeat the check/attach for the other domains on the first assembly. Once the required domains report active, the application can use its UI and processor routes. For managed installation, choose an instance-specific pipe and the control authentication described in the [control plane](https://github.com/CurioForges/Kernel/blob/master/docs/current/operations/control-plane.md).

For the next normal application start, use the same database and C4 root. The kernel restores previously assembled domains from the ledger. The JSON specs are installation inputs, not configuration files read on every restart; on current master, direct attach parameters can also supply the same spec (explicit parameters take precedence). The launcher can attach newly added domains and use the control operations for upgrades. It can handle startup with the normal application entry point, so the end user opens MyApp and its required runtime and domains come up together.

### 4. Deliver and update

Ship the launcher, matching kernel executable/library/bindings, business programs and their dependencies, and first-assembly inputs. Initialize the application data on the target machine. The same installed launcher can start the existing instance again; use the actual existing instance and its data when updating. To change a domain use `control update` with its new spec, and inspect readiness. The kernel handles the domain transition and preserves the other active domains. Package these files with the application's installer or portable distribution.

## Integrate a capability subsystem

An existing desktop application, service, or tool can run a particular capability (for example a media-processing subsystem) on Atelier Kernel while leaving the rest of the application as it is. Package the kernel runtime, the subsystem's domains and their instance data as above. The host application can start it when the capability is needed or connect to an already-running subsystem. Invoke its declared handlers via the local CLI, or implement a managed gateway domain using the native ABI to expose the interface the host application uses. The host application owns its chosen integration interface, including any web or network transport. On restart, the subsystem restores its assembled domains from its ledger just like a complete kernel-based application.

## Run an isolated example

Use a fresh isolated directory for experiments. The two-terminal commands show the individual steps that a launcher can perform for an installed application:

```text
atelier-kernel --init ./demo
atelier-kernel --check ./demo/sample_py.json
atelier-kernel --db ./demo/kernel.db --root ./demo/data --control-pipe demo-kernel
```

From a second terminal, attach the generated spec with `control attach --pipe demo-kernel --spec ./demo/sample_py.json`. The attach reply acknowledges process start; check the snapshot for active, then discover the live route. An existing instance restores previously assembled domains from its own ledger. To smoke-test an isolated stopped instance, see installed `--help` for `--smoke-test` and `--smoke-probe`.

## Extend the application

1. Use matching `include/atelier.h`, `include/atelier-abi.json`, shared library and generated `bindings/` with its README/examples. Use ABI major 2. Python uses ctypes via Binding, Node uses Koffi, Go uses cgo and libffi, Rust uses the generated crate, C uses the header. The native library manages IPC and scope; don't construct wire envelopes manually.
2. Open the client, register each complete handler definition using `atelier_handler` (generated `handler`), and run using `atelier_run` (`run`). Register needed event listeners before startup completes. Use the callback's scope for nested calls, logger writes and facilities. Separate callback interaction and result modes. Choose durable or volatile per business request. Inspect `describe(scope)` for nine live facility contracts. No separate public SDK installation is needed.
3. Use an absolute interpreter/executable and entry script in the process spec. Kernel sets the C4 generation working directory. Use `--check SPEC` then authorized `control attach`; discover the new handler after readiness. See the matching [public example](https://github.com/CurioForges/Kernel/blob/master/docs/current/operations/agent-skill.md).
4. Keep callbacks alive until outstanding work settles and the native run/close lifecycle ends. For event-loop languages use their generated asynchronous methods for waits requiring callbacks. Do not close from a native callback.

The current source includes [Quickstart](https://github.com/CurioForges/Kernel/blob/master/docs/current/operations/QUICKSTART.md) and [ABI documentation](https://github.com/CurioForges/Kernel/blob/master/docs/current/protocol/CLIENT_ABI.md). For a release use its matching docs and artifacts instead.
