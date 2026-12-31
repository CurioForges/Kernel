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

Open the project in Codex and select `$atelier-kernel`. For a running instance supply the executable, ledger path and bare control pipe. The Skill discovers current handlers rather than maintaining a list.

## Install the runtime

Select Windows x86_64 or Linux x86_64 from the [distribution](GITHUB_DISTRIBUTION.md); verify its checksum and unpack the complete archive. Linux ARM64 is optional; macOS and Windows ARM64 are outside support. Windows checks WinFsp during initialization, asking for administrator authorization if installation is required. Linux requires FUSE and sufficient mount permissions. Use a matching executable, shared library and generated bindings. Current development uses ABI 2.0; the already published v0.0.10 preview predates it. For an unreleased checkout follow [the development build instructions](QUICKSTART.md) and generate bindings with `python client/bindings/generate.py <output>`. Do not mix preview binaries and current bindings.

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

## 中文

只安装 **一个** atelier-kernel Skill，将整个目录复制到 Codex 项目的 `.agents/skills/`；正式支持 Windows x86_64、Linux x86_64。Linux ARM64 可选补测，其余平台不在当前适配范围。运行时与 ABI 2.0 共享库、生成绑定必须来自同一发行包或源码构建。使用真实 CLI help 和运行实例自描述发现处理器，不写死业务功能；扩展通过公开原生 ABI 注册回调。文件使用 C4 普通文件 API 和显式提交；不传递物理路径。回执、日志、因果分组各自保留原有语义，滚动更新使用控制通道。上面的示例适用于实际隔离实例。
