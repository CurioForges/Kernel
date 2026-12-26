# 控制通道（Control Pipe）：运行期域接入

内核以**零域**启动，业务域的装配在运行期由外部逐条接入。控制通道是这条路径上唯一的入口，也是内核起来之后、任何业务域起来之前就存在的观测入口。

- 实现：`src/frontend/control.rs`
- 传输：复用 `src/edge/endpoint.rs` 的命名端点（Windows 命名管道 / Unix `AF_UNIX`），**不开放任何 TCP 端口**
- 定位：控制平面**不属于域**。它不经过消息面、不占账本、不产生四阶段回执，直接调用 supervisor / router / observer

---

## 1. 什么时候会有控制通道

只有带 `--control-pipe` 启动才有：

```bash
atelier-kernel \
  --control-pipe atelier-control-a1b2c3d4 \
  --control-token <token> \
  --db   /abs/path/data/atelier_kernel.db \
  --root /abs/path/data
```

| 参数 | 必填 | 含义 |
| :--- | :--- | :--- |
| `--control-pipe <name>` | 是 | 裸管道名（不含 `\\.\pipe\` 前缀）。Windows 实际路径是 `\\.\pipe\<name>`，Unix 是 `/tmp/<name>.sock` |
| `--control-token <token>` | 否 | 在 `hello` 里比对的握手令牌。省略即不校验（仅本机调试） |
| `--db <path>` | 是 | 账本路径。相对路径会按**内核自己的 cwd** 解析成绝对路径 |
| `--root <path>` | 是 | C4 项目根（`project_root`）。同上 |

三点必须知道：

1. **`--config` 在这个模式下被忽略**：内核不解析任何域清单。`--check` / `--smoke-test` 仍走各自的 `--config` 路径，不受影响。
2. **`--db` / `--root` 强制要求显式给出**，没有默认值。相对路径会随启动方的 cwd 漂移，静默读错账本比启动失败更糟。
3. **空域也必须在启动时"记住" C4 根**。内核内部用 `boot_from_config` 完成这件事（它是 `files_root` 的唯一写入点，而 `files_root` 决定 `ATELIER_FILES_ROOT` 的注入）。少了这一步，之后 attach 进来的**每一个**域做 vfs 操作都会直接失败。

---

## 2. 帧格式

UTF-8、一行一个 JSON、`\n` 分隔（`\r\n` 也接受）。

请求必须带 `id`（客户端自增即可）和 `op`：

```json
{"id":2,"op":"attach","spec":{...}}
```

响应原样带回 `id`：

```json
{"id":2,"ok":true,"data":{"domain":"web","pid":12364}}
{"id":2,"ok":false,"error":"invalid_spec","message":"[M1] invalid domain_id ..."}
```

- 空行被忽略。
- 单帧上限 **4 MiB**。超过上限（且始终没有换行）会被当作坏帧，回一帧 `invalid_frame` 后断开连接，避免无限输入吃光内核内存。
- 无法解析的行回 `invalid_frame` 后**继续服务**，不因此断开。

---

## 3. op 一览

| op | 入参 | `data` | 底层 |
| :--- | :--- | :--- | :--- |
| `hello` | `token?` | `{protocol, kernel_version, pid, started_at, uptime_ms}` | 握手（配了令牌时的唯一一次校验点） |
| `attach` | `spec` | `{domain, pid, operation_id}` | `supervisor.spawn_process_domain` |
| `detach` | `domain` | `{domain, was_running, operation_id}` | `supervisor.detach_process_domain`（停进程树、释放端口转发器并从运行态/观察快照中彻底卸载） |
| `update` | `domain`, `spec?`, `probe_handler?`, `timeout_ms?` | `{domain, status, new_pid, old_pid, instance_id, operation_id, association_warnings?}` | `supervisor.update_process_domain` |
| `list` | — | `{domains:[{domain_id, pid, status, restarts}]}` | `list_specs` + router 状态 |
| `snapshot` | `domain?` | 省略域时为 `{domains, routes, messages, uptime_ms}`。指定域时为 `{domain_id, pid, status, restarts, operation_id}` | Supervisor、router 与 observer |
| `handlers` | [发现参数](../protocol/SDK_CONTRACT.md#handler-discovery) | `{count, routes, handlers, description}` | registry 的共享描述和投影 |
| `ping` | — | `{pong, uptime_ms}` | 存活探测 |

### 3.1 `attach` 的 `spec`

与配置文件里的域对象**完全同构**（`DomainProcessSpec`：`domain_id` / `command` / `args` / `env` / `ports` / `working_dir` / `windows_job` / `auto_restart` / `max_restarts` / `restart_delay_ms`），并复用同一套校验：M1（`domain_id` 为 ASCII 字母数字下划线）、C1（`env` 不得含 `ATELIER_IPC_*` 等保留键）、M6（`ports` 名字唯一且端口非零、`working_dir` 必须真实存在）。

Windows 默认尝试把域及其后代纳入独立 Job Object。需要退出该管理的域可在自己的启动或 attach/update 规格顶层设置 `"windows_job": false`。设置随新进程代际生效。主动停域时内核按快照尽力清理后代，已脱离父子链的进程可能遗漏，内核崩溃时也无法保证自动回收。该选项不修改外层 Job 或系统设置，Unix 忽略此字段。

> **`working_dir` 不补默认值。** 配置文件里的域会被自动补成配置文件所在目录（`config.rs`），动态接入的 spec **不会**——写相对路径会按内核 cwd 解析。调用方必须写绝对路径。

### 3.2 重复 `attach` 会被拒

同一个 `domain_id` 已经有活进程时返回 `already_attached`，**不会**静默替换。

理由：内核层面允许同 id 重连（那是端点身份的机制），但对装配方来说"把活着的域换掉"会丢掉全部在途状态。想让新产物生效请用 `update`——它是滚动更新，候选没就绪会自动回滚，旧代际不受影响。

### 3.3 `update` 不带 `spec`

滚动更新期间旧代际继续服务。候选完成契约注册并报告应用启动成功后，内核切换业务路由、契约及已配置的端口。候选启动报错、退出或未能在期限内就绪时，更新失败并保留原服务代际。被拒绝的注册可在期限内重新提交。详见 [SDK 启动握手](../protocol/SDK_CONTRACT.md#application-startup-handshake)。

目标当前没有受管进程时，`update` 走启动路径，并在挂接后返回 `status: "started"`、`old_pid: null` 和本次操作 ID。

- 该域**来自启动文件**（`--config` 起的内核）→ 重读启动文件，采用文件里的最新规格。文件里删掉了这个域，或文件读不出来 → 显式失败，旧代际保留。
- 该域是**运行期动态接入**的（不在任何启动文件里）→ 用内存里的规格。
- 内核压根没有启动文件（`--control-pipe` 模式）→ 用内存里的规格。

进程接任后，控制面等本次关联声明得到存储结果再返回 `update`。候选失败沿用原回滚。正常接任后的遗漏或关联失效通过 `association_warnings` 和内核日志报告。每条告警有 `domain`、`reason` 和 `state`，可确定时附 `group_id`。新组没有建立时为 `not_declared`，无法确定时为 `unknown`。存储事务失败保留旧绑定和原业务数据，进程更新仍可成功。

### 3.4 `snapshot` 与 `list` 的区别

`snapshot` 以 supervisor 的**已知域**为基准，刚 attach、还没 `register_handlers` 的域也在列表里（`status` 为 `spawning`）；`routes` 来自 router，所以未注册的域是空数组。`messages` 是观察流的事件计数（`emitted` / `dropped`），**不是**业务消息数——观察流有界且允许丢弃，所以两个数一起给。

`attach` 在进程挂接后返回。异步故障使用回执的 `data.operation_id` 经 `kernel.logger.QueryLogs` 查询。同步失败在原回执的 `diagnostics` 提供阶段与操作 ID。定向 `snapshot` 返回当前挂接进程的操作 ID。字段和查询方法见[进程诊断](../capabilities/process-diagnostics.md)。

---

### 3.5 Handler discovery

```text
atelier-kernel control handlers --pipe NAME
atelier-kernel control handlers --pipe NAME --target pipelines.video_term_add
atelier-kernel control handlers --pipe NAME --scope all --view directory --json
atelier-kernel handlers --builtin --target kernel.storage --message-type StorageQuery --json
```

`control handlers` 现在默认向 stdout 写文本。无 `--target` 返回目录，有 `--target` 返回详情。用 `--view directory|full` 覆盖粒度，用 `--json` 输出原有控制回包。服务端错误（包括鉴权失败）使用 JSON 错误回包和非零退出码；本地参数或连接错误写 stderr。控制协议本身及 SDK 缺省仍为完整业务契约。

离线 `handlers --builtin` 无需实例或令牌。它支持相同的粒度、格式和 `--domain`、`--target`、`--handler`、`--message-type`。结果只包含内置描述，其 JSON envelope 的 `id` 为 null。运行实例上的内置发现沿用 Control Pipe 鉴权。详细文本将简单 Schema 显示为字段、类型、必填项和约束。组合、引用、条件等复杂 Schema 以 JSON 片段显示。查看帮助不会执行示例。

Both discovery CLIs use an exact, case-sensitive `--message-type` filter. On matching targets, the directory lists only the selected literal type and the full view shows only that literal operation alongside any non-literal native frames or caller-defined operations. Directory capability flags remain visible. Other types do not select a target through a dispatcher fallback. Direct Control Pipe and SDK queries still return all operations of a matching contract.

Full business text includes a request envelope built from the registered example and a command template for POSIX shells and PowerShell 7.3+ with Standard or Windows native argument passing. Replace `KERNEL_DB` with the selected running kernel's ledger path, or use `--config` with that instance's boot configuration. The same request can be built in JSON tools from the selected `contract.messages[]` entry's `message_type`, `example.params` and `example.data`. Review the operation before running the template. Built-in protocols have examples but have no business CLI invocation template.

**旧脚本迁移清单**

- 解析 `control handlers` stdout 的脚本、CI 检查和服务封装追加 `--view full --json --scope business`，并保留现有域或目标过滤器。
- 只需要地址或状态的 JSON 消费者可显式选择 `--view directory --json`。读取 `handlers[].contract` 的消费者需保留 `--view full`。
- 直接发送控制面 JSON 或调用 SDK 的消费者保留现有参数即可。仓库内没有依赖旧 stdout 的脚本，控制 CLI 的集成测试已显式选择 JSON。

## 4. 错误码

| code | 含义 | 调用方动作 |
| :--- | :--- | :--- |
| `unauthorized` | 令牌不符，或没先 `hello` 就发别的 op | 终止，不重试；随后内核会关闭连接 |
| `invalid_frame` | JSON 解析失败 / 缺 `id` 或 `op` / 单帧超限 | 报告并跳过；超长帧会断开连接 |
| `unknown_op` | 不认识的 op | 报告并跳过 |
| `invalid_spec` | `spec` 反序列化或校验失败 | 报告，**不重试**（改配置才有意义） |
| `spawn_failed` | 进程启动失败 | 报告；是否重试由调用方决定 |
| `already_attached` | 该 id 已有活进程 | 改用 `update` |
| `detach_failed` | 进程尚未全部回收，域仍登记在 supervisor 中 | 报告卸载未完成 |
| `update_failed` | 滚动更新失败，旧代际仍存活 | 报告 |
| `handler_discovery_limit` | 契约发现响应超过预算 | 选择目录或缩小筛选范围 |
| `invalid_handler_view` / `invalid_handler_scope` / `invalid_handler_filter` | 无效的发现参数 | 修正粒度、范围或过滤器类型 |
| `unknown_domain` | `detach` / `update` 的目标不存在，或操作持有的域登记已失效 | 报告操作未执行；需要确认同名域当前是否存在时，查询 `snapshot` |
| `shutting_down` | 内核正在退出 | 终止 |

---

## 5. 连接语义

- **有界并发**。每个控制端点最多同时服务 16 条会话。达到上限时，新连接可能在操作系统里等待，也可能返回连接忙或失败。已有会话正常断开后会释放名额，已接入的域继续运行。
- **请求顺序**。同一会话按帧顺序返回响应。其他会话可以在滚动更新期间查询，或更新其他域。同域生命周期操作仍由 supervisor 串行执行。
- **停机**。控制端点停止接入，读写等待中的会话关闭。已交给 supervisor 的操作按现有内核关闭流程收尾。Unix 控制宿主可用 SIGTERM 或 SIGINT 正常退出。
- **每条连接独立握手**。`hello` 通过后同一连接后续帧无需携带令牌。令牌不符或未 `hello` 就发别的 op 会返回 `unauthorized` 并关闭该连接。

---

## 6. 安全边界

- **只在本机**：命名管道 / Unix socket，没有 TCP 监听。
- **令牌不是网络秘密**：它通过命令行参数传递，本机任何进程都能看到同用户进程的命令行。它的作用是防止"同机另一个无权重放连接"，不是防越权进程。
- **管道名带随机后缀**（由启动方生成），避免多安装根互相撞名。

---

## 7. 与既有契约的关系

| 条款 | 影响 |
| :--- | :--- |
| C1 端点身份 | 不变。域仍各自持有自己的端点 |
| C2 两层消息 | 不变。控制平面不属于域，不产生消息 |
| C3 四阶段回执 | 不变。控制命令走 supervisor API，不进账本 |
| C4 `files_root` | 不变，但依赖"空域启动也必须完成 C4 根登记"（见 §1 第 3 点） |
| M6 显式配置 | 不变。动态 `spec` 走同一套校验 |
| B2 认知隔离 | 不破坏：控制平面按 `domain_id` 操作，不读域实现 |

设计过程与备选方案见 [archive/design-domain-attach.md](../../archive/design-domain-attach.md)。
