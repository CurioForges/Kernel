# Atelier Kernel Agent Skill

[中文](#中文) · [Skill source](../../../skills/atelier-kernel/SKILL.md) · [Quickstart](QUICKSTART.md)

## Install in Codex

Copy the complete `skills/atelier-kernel` directory from the matching runtime package or source checkout into the project Codex opens, under `.agents/skills/atelier-kernel`. Keep the references beside SKILL.md. Use the [Agent Skills format](https://agentskills.io/specification) and [Codex project skills](https://developers.openai.com/codex/skills).

POSIX (REPO is the checkout's absolute path):

```sh
mkdir -p .agents/skills
cp -R "$REPO/skills/atelier-kernel" .agents/skills/
```

PowerShell ($Repo is the checkout's absolute path):

```powershell
New-Item -ItemType Directory -Force .agents/skills | Out-Null
Copy-Item -Recurse (Join-Path $Repo 'skills/atelier-kernel') .agents/skills/
```

Open the project in Codex and select `$atelier-kernel`. Describe what you want to build or operate. For a new application, provide its intended functions and platform; the Skill guides the agent through packaging, domain development and application startup. For extending an installed application, point to its existing launcher and domains. For operating a running instance, supply the executable, ledger path and bare control pipe. The Skill discovers current handlers rather than maintaining a list.

## Use the Skill to build an application

Example request: "Build a desktop media application using Atelier Kernel. Package the runtime with the app, let the app launcher start it, and implement independent UI, task and processing domains." The [application setup reference](../../../skills/atelier-kernel/references/setup.md#build-a-new-application) walks through the runtime and data layout, native processor registration, first assembly and subsequent starts. The application launcher starts or connects to its own instance; the kernel restores and supervises its assembled domains. The application can use its own UI, CLI or web entry point. For an existing application that only needs a processing capability, follow the [subsystem example](../../../skills/atelier-kernel/references/setup.md#integrate-a-capability-subsystem) with that application's own integration interface.

The next sections are a runnable isolated developer example of the same installation, attachment and invocation operations. An application launcher can perform these steps on behalf of its user.

## Install the runtime

Select Windows x86_64 or Linux x86_64 from the [distribution](GITHUB_DISTRIBUTION.md); verify its checksum and unpack the complete archive. Linux ARM64 is optional; macOS and Windows ARM64 are outside support. Windows checks WinFsp during initialization, asking for administrator authorization if installation is required. Linux requires FUSE and sufficient mount permissions. Use a matching executable, shared library and generated bindings. Stable 0.1.x releases use ABI 2.0; the v0.0.10 preview predates it. For a source checkout follow [the development build instructions](QUICKSTART.md) and generate bindings with `python client/bindings/generate.py <output>`. Do not mix preview binaries and current bindings.

Use the executable from the selected package on PATH. Verify `--version` and `--help`. In a clean directory:

```sh
atelier-kernel --init ./demo
atelier-kernel --check ./demo/sample_py.json
atelier-kernel --db ./demo/kernel.db --root ./demo/data --control-pipe demo-kernel
```

From a second terminal:

```sh
atelier-kernel control hello --pipe demo-kernel
atelier-kernel control snapshot --pipe demo-kernel
atelier-kernel control attach --pipe demo-kernel --spec ./demo/sample_py.json
atelier-kernel control snapshot sample_py --pipe demo-kernel
atelier-kernel control handlers --pipe demo-kernel --target sample_py.ping --view full --json
atelier-kernel call sample_py.ping '{"text":"hello"}' --db ./demo/kernel.db
```

Wait for active before the call. Read the live declared message and result. The last command returns a Completed receipt with the sample's echoed data. An invalid schema returns a failure; it does not execute the processor.

## Extend with the generated binding

Copy [agent_skill_domain.py](../examples/agent_skill_domain.py) and the package's `bindings/python/atelier.py` into the same example directory. Use the absolute paths of the actual installed Python interpreter and matching native library. Create a JSON spec, substituting real paths:

```json
{
  "domain_id": "skill_demo",
  "command": "/absolute/path/to/python3",
  "args": ["-u", "/absolute/path/to/agent_skill_domain.py", "v1"],
  "env": {"ATELIER_CLIENT": "/absolute/path/to/libatelier_client.so"}
}
```

Use `atelier_client.dll` on Windows. No old SDK package install is needed. The managed working directory is the native C4 domain root, not the location of the script. Save the spec as `demo/skill_demo.json`.

```sh
atelier-kernel --check ./demo/skill_demo.json
atelier-kernel control attach --pipe demo-kernel --spec ./demo/skill_demo.json
atelier-kernel control snapshot skill_demo --pipe demo-kernel
atelier-kernel control handlers --pipe demo-kernel --scope all --view directory --json
atelier-kernel control handlers --pipe demo-kernel --target skill_demo.relay --view full --json
atelier-kernel call skill_demo.relay '{"text":"hello"}' --db ./demo/kernel.db
```

Once active, the ordinary call returns `data:{"echo":"hello","version":"v1"}`. The actual domain registers via the generated binding, calls the sample processor, and emits a real log. Discover `kernel.logger` before querying QueryLogs; use the actual returned log causal fields rather than a separate relation query. The CLI supports `--envelope` for explicit type/params/data. For sessions or streams see the Skill's calls reference and [native ABI](../protocol/CLIENT_ABI.md).

To roll the isolated domain forward, copy the spec to `skill_demo_v2.json` with its last argument changed to `v2`. Run `atelier-kernel control update skill_demo --pipe demo-kernel --spec ./demo/skill_demo_v2.json` and rediscover/call the same route. To verify the failure path, create a third spec ending in `broken` and submit that as the candidate; the old v2 should still serve. Read the control failure and its operation_id using the live logger contract. Stop the isolated test host when finished.

## Trace a failed request and roll forward

Follow the [troubleshooting reference](../../../skills/atelier-kernel/references/troubleshooting.md) to diagnose this independent example as an application developer. It uses two actual domains and the official v0.1.2 runtime, not simulated receipts or a UI. The worker's first implementation intentionally rejects a valid task. The fixed implementation serves exactly the same declared processor contract.

In a fresh example directory, copy [skill_troubleshooting_domain.py](../examples/skill_troubleshooting_domain.py) and the installed package's `bindings/python/atelier.py` together. Create these four process specs. Substitute the absolute interpreter, script and native library paths as in the previous example. On Windows use `atelier_client.dll` and escaped backslashes or forward slashes in JSON.

| File | `domain_id` | Last two `args` entries (after `-u`, absolute script path) |
| --- | --- | --- |
| `tasks.json` | `skill_tasks` | `skill_tasks`, `v1` |
| `worker-v1.json` | `skill_worker` | `skill_worker`, `v1` |
| `worker-broken.json` | `skill_worker` | `skill_worker`, `broken` |
| `worker-v2.json` | `skill_worker` | `skill_worker`, `v2` |

For example, `worker-v1.json` is:

```json
{"domain_id":"skill_worker","command":"/absolute/python3","args":["-u","/absolute/skill_troubleshooting_domain.py","skill_worker","v1"],"env":{"ATELIER_CLIENT":"/absolute/libatelier_client.so"}}
```

Start a new host with its own database, root and pipe. Use the same example directory in both terminals, and stop this isolated host when finished.

```sh
atelier-kernel --init ./demo
atelier-kernel --check ./worker-v1.json
atelier-kernel --check ./tasks.json
atelier-kernel --db ./demo/kernel.db --root ./demo/data --control-pipe skill-trace
```

From the second terminal:

```sh
atelier-kernel control hello --pipe skill-trace
atelier-kernel control attach --pipe skill-trace --spec ./worker-v1.json
atelier-kernel control snapshot skill_worker --pipe skill-trace
atelier-kernel control attach --pipe skill-trace --spec ./tasks.json
atelier-kernel control snapshot skill_tasks --pipe skill-trace
atelier-kernel control handlers --pipe skill-trace --scope all --target skill_tasks.relay --view full --json
atelier-kernel control handlers --pipe skill-trace --scope all --target skill_worker.format --view full --json
atelier-kernel control handlers --pipe skill-trace --scope all --target kernel.observer --view full --json
atelier-kernel control handlers --pipe skill-trace --scope all --target kernel.logger --view full --json
```

Wait for each domain's active status. First submit the invalid input and then the valid input:

```sh
atelier-kernel call skill_tasks.relay '{"task_id":"demo","text":5}' --db ./demo/kernel.db
atelier-kernel call skill_tasks.relay '{"task_id":"demo","text":"hello"}' --db ./demo/kernel.db
```

The first request reports `contract_invalid` with a schema path ending in `/properties/text/type`. The second reports `execution_failed`. Capture the second request's actual `message_id` as `ROOT_ID`. Query the activity, then imported logs:

```sh
atelier-kernel call kernel.observer '{"message_type":"QueryObserver","params":{"message_id":"ROOT_ID","limit":100}}' --envelope --db ./demo/kernel.db
atelier-kernel call kernel.logger '{"message_type":"QueryLogs","params":{"message_id":"ROOT_ID","limit":20}}' --envelope --db ./demo/kernel.db
```

The root's observer events are `sent`, `received`, `started`, `execution_failed`. Its task logs contain the business task ID and the actual child ID also reported by the native request error. Copy the `causal.group_id` as `ROOT_GROUP` from a root log; if the just-emitted logs are still importing, repeat the same query once they are visible. Then:

```sh
atelier-kernel call kernel.logger '{"message_type":"QueryLogs","params":{"parent_group_id":"ROOT_GROUP","limit":20}}' --envelope --db ./demo/kernel.db
```

Read the worker group ID (`CHILD_GROUP`) and `summary.causal.message_id` (`CHILD_ID`) from the returned `data.groups`. Check that `summary.causal.source_message_id` matches `ROOT_ID` and the returned parent group matches `ROOT_GROUP`. Query the child:

```sh
atelier-kernel call kernel.logger '{"message_type":"QueryLogs","params":{"group_id":"CHILD_GROUP","limit":20}}' --envelope --db ./demo/kernel.db
atelier-kernel call kernel.observer '{"message_type":"QueryObserver","params":{"message_id":"CHILD_ID","limit":100}}' --envelope --db ./demo/kernel.db
```

The error log says the worker formatter v1 rejects valid text; the child invocation reached Started and ended `execution_failed`. The root propagated the error. Locate and repair the worker, not the kernel or relay. In this exercise the v2 spec selects the repaired worker. Before applying it, try the candidate whose startup fails:

```sh
atelier-kernel control update skill_worker --pipe skill-trace --spec ./worker-broken.json
atelier-kernel control snapshot skill_worker --pipe skill-trace
atelier-kernel call kernel.logger '{"message_type":"QueryLogs","params":{"operation_id":"OPERATION_ID","limit":30}}' --envelope --db ./demo/kernel.db
```

Use the actual `diagnostics.operation_id` returned by the failed update as `OPERATION_ID`. Its first fault is `application_startup`, with the explicit intentional failure; the old worker PID stays active. Then apply the repaired spec:

```sh
atelier-kernel --check ./worker-v2.json
atelier-kernel control update skill_worker --pipe skill-trace --spec ./worker-v2.json
atelier-kernel control snapshot skill_worker --pipe skill-trace
atelier-kernel control handlers --pipe skill-trace --scope all --target skill_worker.format --view full --json
atelier-kernel call skill_tasks.relay '{"task_id":"demo-fixed","text":"hello"}' --db ./demo/kernel.db
```

Compare the old/new instance IDs, PIDs and declared contract. The final request returns `completed` with `data:{"echo":"hello","version":"v2"}`. Query that new message ID via QueryObserver and verify all four normal stages. Detach `skill_tasks` and `skill_worker` via `control detach DOMAIN --pipe skill-trace`, then stop only this test host. The same workflow applies to existing applications with their own actual routes, input, process specs and business task associations.

## 中文

排查跨域请求时，使用 [Skill 排障流程](../../../skills/atelier-kernel/references/troubleshooting.md)，先保留原请求回执，按消息 ID 查看四阶段观察记录和真实因果日志，再按父分组逐层查看关联处理器；使用域状态、处理器自描述与进程诊断确认故障归属。修复后通过官方滚动更新重新执行原场景。[双域实操](#trace-a-failed-request-and-roll-forward) 可在独立实例中完成故障定位、候选启动失败与修复验收。

安装 Skill 后可以直接告诉 Agent 要做什么：从零构建应用、为已有应用接入或更新业务域、操作运行中的实例，或在已有软件中接入一个由 Kernel 承载的独立能力子系统。构建应用时，将运行时放在应用安装目录（或选择已有安装），为实例指定数据库、C4 文件根及控制管道，按业务职责实现独立域，通过官方语言绑定注册和调用处理器。应用启动器负责启动或连接实例，首次装配各域；后续正常启动沿用同一个数据库，由内核恢复已装配域。用户打开应用即可进入它自己的桌面、Web 或 CLI 界面。详见 [完整使用流程及示例](../../../skills/atelier-kernel/references/setup.md#build-a-new-application)。

只安装 **一个** atelier-kernel Skill，将整个目录复制到 Codex 项目的 `.agents/skills/`；正式支持 Windows x86_64、Linux x86_64。Linux ARM64 可选补测，其余平台不在当前适配范围。运行时与 ABI 2.0 共享库、生成绑定必须来自同一发行包或源码构建。使用真实 CLI help 和运行实例自描述发现处理器，不写死业务功能；扩展通过公开原生 ABI 注册回调。文件使用 C4 普通文件 API 和显式提交；不传递物理路径。回执、日志、因果分组各自保留原有语义，滚动更新使用控制通道。上面的示例适用于实际隔离实例。
