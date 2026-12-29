# Atelier Kernel Agent Skill

[中文](#中文) · [Skill source](../../../skills/atelier-kernel/SKILL.md) · [Quickstart](QUICKSTART.md)

## Install in Codex

From a source checkout containing this Skill, copy the entire `skills/atelier-kernel` directory into the **project that Codex will open**. Use `.agents/skills/atelier-kernel` for that project or the corresponding directory under `~/.agents/skills/` for your user account. Keep the `references/` directory beside `SKILL.md`. Update an existing installation from the selected checkout as a unit. The Skill follows the [Agent Skills format](https://agentskills.io/specification). This guide uses [Codex project discovery](https://developers.openai.com/codex/skills).

For a fresh project, set `REPO` to the absolute path of your Kernel source checkout and run one of these blocks from the target project:

**POSIX shell**

```sh
mkdir -p .agents/skills
cp -R "$REPO/skills/atelier-kernel" .agents/skills/
```

**PowerShell**

```powershell
New-Item -ItemType Directory -Force .agents/skills | Out-Null
Copy-Item -Recurse (Join-Path $Repo 'skills/atelier-kernel') .agents/skills/
```

Open the target project in a fresh Codex session and select `$atelier-kernel`. For an existing instance, provide the executable path, the instance database path and the bare control pipe name if available. For example, ask Codex to identify the runtime and show the live business handler directory without calling any business handlers.

## Prepare an isolated runtime

The walkthrough uses a current development build with the matching Python SDK. Check `atelier-kernel --version` and `atelier-kernel sdk --help`. [Released runtimes](https://github.com/CurioForges/Kernel/releases) use their own versioned documentation. The public preview v0.0.9 predates the SDK project commands used by this walkthrough. Use the files from a matching build and verify release archives against their [published checksums](GITHUB_DISTRIBUTION.md). For an unreleased checkout, build with `cargo build --locked --release --bin atelier-kernel` and put its executable on PATH. Follow the [SDK CLI reference](cli.md#sdk-project-commands) for versioned local SDK packages and checksums. You can also install the matching Python SDK source into an activated virtual environment with `python -m pip install PATH_TO_CHECKOUT/sdk/python`.

Use the target project as the working directory in both terminals. Activate the Python environment with the matching SDK in each terminal. On Windows use PowerShell 7.3 or later with its default native argument passing, and run `atelier-kernel.exe`. The generated sample uses the Python interpreter on the **host's** PATH. The CLI accepts a bare pipe name. Pick an unused name and substitute it consistently if `atelier-skill-demo` is already in use.

```sh
atelier-kernel --init ./demo
atelier-kernel --check ./demo/sample_py.json
atelier-kernel --db ./demo/kernel.db --root ./demo/data --control-pipe atelier-skill-demo
```

Leave the host running. From the second terminal, identify it and check the empty business directory before attaching the generated sample. For a host launched with a control token, supply it through the current shell's `ATELIER_CONTROL_TOKEN` as documented in [Control Pipe](control-plane.md).

```sh
atelier-kernel control hello --pipe atelier-skill-demo
atelier-kernel control handlers --pipe atelier-skill-demo
atelier-kernel control attach --spec ./demo/sample_py.json --pipe atelier-skill-demo
atelier-kernel control snapshot sample_py --pipe atelier-skill-demo
```

When the sample shows `active`, discover it and read its full contract. The sample call writes a demo health record and emits a log in the isolated instance. The successful call returns a `completed` receipt with `data.received.text` set to `hello`. The second body deliberately violates the declared data schema and fails admission.

```sh
atelier-kernel control handlers --pipe atelier-skill-demo
atelier-kernel control handlers --pipe atelier-skill-demo --target sample_py.ping
atelier-kernel call sample_py.ping '{"message_type":"ping","params":{},"data":{"text":"hello"}}' --envelope --db ./demo/kernel.db
atelier-kernel call sample_py.ping '{"message_type":"ping","params":{},"data":[]}' --envelope --db ./demo/kernel.db
```

## Add a domain and discover it with the same Skill

Save [the Python example](../examples/agent_skill_domain.py) as `demo/domains/skill_demo.py`. It declares one ordinary handler. The handler calls the generated sample with the SDK and uses the returned receipt.

Save the following as `demo/skill_demo.json`, replacing the three paths with absolute paths on your machine. On Windows, use forward slashes in JSON and set the command to the virtual environment's `Scripts/python.exe`. On Linux use its `bin/python`.

```json
{
  "domain_id": "skill_demo",
  "command": "/path/to/venv/bin/python",
  "args": ["-u", "/path/to/demo/domains/skill_demo.py", "v1"],
  "working_dir": "/path/to/demo"
}
```

```sh
atelier-kernel --check ./demo/skill_demo.json
atelier-kernel control attach --spec ./demo/skill_demo.json --pipe atelier-skill-demo
atelier-kernel control snapshot skill_demo --pipe atelier-skill-demo
atelier-kernel control handlers --pipe atelier-skill-demo
atelier-kernel control handlers --pipe atelier-skill-demo --target skill_demo.relay
atelier-kernel call skill_demo.relay '{"message_type":"relay","params":{},"data":{"text":"hello"}}' --envelope --db ./demo/kernel.db
```

Wait for `active` before invoking. The returned `data` is `{"echo":"hello","version":"v1"}`. Use the new receipt's `message_id` to read the call's timeline and its verified child. Replace `MESSAGE_ID` with that value:

```sh
atelier-kernel handlers --builtin --target kernel.logger --message-type QueryLogs
atelier-kernel call kernel.logger '{"message_type":"QueryLogs","params":{"message_id":"MESSAGE_ID"}}' --envelope --db ./demo/kernel.db
atelier-kernel call kernel.logger '{"message_type":"QueryLogs","params":{"message_id":"MESSAGE_ID","relation":"children"}}' --envelope --db ./demo/kernel.db
```

Logger imports persisted rows asynchronously. For diagnostics in this isolated exercise, repeat a bounded read if the expected row has yet to appear.

## Update, observe rollback, and self-check

Copy the spec to `demo/skill_demo_v2.json` and change the final script argument to `v2`. Make a second copy at `demo/skill_demo_broken.json` with final argument `broken`. The same SDK domain deliberately fails application initialization for that argument.

```sh
atelier-kernel control update skill_demo --pipe atelier-skill-demo --spec ./demo/skill_demo_v2.json
atelier-kernel call skill_demo.relay '{"message_type":"relay","params":{},"data":{"text":"hello"}}' --envelope --db ./demo/kernel.db
atelier-kernel control update skill_demo --pipe atelier-skill-demo --spec ./demo/skill_demo_broken.json
atelier-kernel control snapshot skill_demo --pipe atelier-skill-demo
atelier-kernel call skill_demo.relay '{"message_type":"relay","params":{},"data":{"text":"hello"}}' --envelope --db ./demo/kernel.db
```

Both calls should return `version: v2`. The second update should fail and leave the v2 generation serving. Use its `diagnostics.operation_id` to find the corresponding operation log:

```sh
atelier-kernel call kernel.logger '{"message_type":"QueryLogs","params":{"operation_id":"OPERATION_ID"}}' --envelope --db ./demo/kernel.db
```

Stop the isolated host with Ctrl+C. Run the offline check, then optionally run the explicit sample probe to exercise actual message delivery and log persistence.

```sh
atelier-kernel --db ./demo/kernel.db --root ./demo/data --smoke-test
atelier-kernel --db ./demo/kernel.db --root ./demo/data --smoke-test --smoke-probe sample_py.ping ping 'Received ping'
```

## 中文

将仓库的 `skills/atelier-kernel` 整个目录复制到目标项目的 `.agents/skills/`，然后在该项目中新开 Codex 会话并选择 `$atelier-kernel`。现有实例需提供内核可执行文件、数据库路径和控制管道名。可先请 Codex 识别实例并列出业务处理器，只执行只读发现。

上面的示例使用同一源码版本的开发内核和 Python SDK。依次初始化并检查独立实例、发现和调用样例、通过 Python SDK 挂载第二个域、追溯回执和子消息、滚动更新并验证失败回滚。最后先关闭宿主，再执行离线自检。已发布版本请以对应版本的文档和实际帮助为准。
