# Atelier Kernel 发布包与产品变体（Variant）开发指南

Windows 无界面内核为宿主提供 `Local\\AtelierKernelShutdown-<PID>` 命名事件。启动器发送该事件后，内核退出主循环并执行已有的 Supervisor 关闭和进程回收；这会中断仍在执行的任务。停止完成以内核进程实际退出为准。该入口是宿主管理接口，不改变域消息或 C ABI。

本文档面向**变体组装者**与**业务域开发者**，说明如何直接使用 **Atelier Kernel 预编译运行包** 与 [统一客户端](../protocol/CLIENT_ABI.md) 构建新的产品变体，**使用 Python/Node.js 域无需安装 Rust 编译环境，也无需修改内核源码**；开发 Rust 域需要 Cargo，运行编译后的域不需要工具链。

---

## 一、发布包组成结构

以[正式平台范围](../release/README.md#platform-support)为准：Windows x86_64、Linux x86_64。Linux ARM64 仅可选补测；macOS（全部架构）与 Windows ARM64 不属于适配、测试或发布目标。v0.1.2 使用[对应冻结说明](../../versions/v0.1.2/README.md)，发布状态以发布页为准；以下初始化示例与直接 CLI 装配参数已纳入 v0.1.1。v0.1.0 使用[历史冻结说明](../../versions/v0.1.0/README.md)，详见[版本差异](../release/README.md)。历史预览包使用各自冻结说明。

从 GitHub Actions Artifacts / Releases（或本地运行 `./scripts/build_dist.sh` 后的 `dist/` 目录）获取的发布包包含两大核心部分：

```text
atelier-kernel-runtime-<os>-<arch>/
├── atelier-kernel                        # 1. 预编译 Rust 微内核可执行程序（Windows 下为 atelier-kernel.exe）
├── atelier_client.dll                    # 2. Windows 客户端（另含 atelier_client.dll.lib）；Linux 为 libatelier_client.so。
├── README.md                             # 3. 内核介绍与最高准则
├── docs/                                 # 4. 宪法、架构、能力与 客户端文档（入口 docs/INDEX.md），含 kernel.svg 图标
├── include/                              # atelier.h、atelier-abi.json
├── bindings/                             # Rust、Python、Node.js、Go 生成绑定
└── domains/                              # 示例
```

---

## 二、3 步快速创建一个新产品变体（Variant）

### 第 1 步：一键初始化变体目录脚手架

使用内核自带的 `--init` 命令，可在任意位置生成一套干净的变体工程目录（包含 `sample_py.json` 与示例域脚本）：

```bash
./atelier-kernel --init ./my-product-variant
```

生成的目录结构如下：
```text
my-product-variant/
├── sample_py.json            # 可选的一次性装配规格，不是持久运行配置
└── domains/
    └── sample_domain.py      # 示例业务域脚本
```

---

### 第 2 步：接入客户端

同目录动态库名为 `atelier_client.dll`或 Linux 的 `libatelier_client.so`。示例规格已指向生成它的内核旁的客户端和 bindings/python 中的正式生成绑定，不再生成手写 FFI 声明。按 [C ABI](../protocol/CLIENT_ABI.md) 的 `atelier_handler` 注册契约和回调，再调用 `atelier_run`。Python、Node、C、Go 与 Rust 都使用同一套函数。

### 第 3 步：启动实例并装配域

用 `--db` 选择实例、用 `--root` 指定 C4 根。启动一个带控制管道的内核，以 `control attach --spec FILE` 或直接 CLI 参数逐条提交单域规格；同时提供时显式参数优先。应用通过注册和启动握手、装配规格成功持久提交后，内核发布路由，数据库成为唯一权威。原 JSON 只是一次性启动参数，可修改或删除，不影响已提交规格；内核重启根据同一数据库恢复，省略规格的滚动更新也不读取原文件。参见 [控制通道](control-plane.md) 的 attach 说明、[快速开始](QUICKSTART.md) 与 [两域示例](../examples/README.md#attach-the-two-domains)。

使用 `atelier_request` 等待单个目标终态，或 `atelier_begin` 注册完成回调；`atelier_fanout` 返回逐目标结果。回执中的 message_id 用于关联；公共 ABI 没有独立按 ID 重取已释放结果槽的方法。详见 [消息与回执](../protocol/MESSAGE_IDENTITY.md)。

---

## 三、内核命令行参数一览 (`atelier-kernel --help`)

| 参数 | 说明 |
| :--- | :--- |
| `--rebuild-storage-indexes` | 停止使用该数据库的内核后回填字段并构建登记的缺失索引 |
| `--control-pipe <name>` | 启用本机控制通道，供启动方逐条 `attach` 业务域 |
| `--control-token <token>` | 控制通道握手令牌（在 `hello` 里比对）；省略则不校验 |
| `--db <path>` | 控制通道模式下的账本路径（**必填**），也可用于单次 CLI 调用选择账本对应的内核。相对路径按当前进程的工作目录解析 |
| `--root <path>` | 控制通道模式下的 C4 项目根（**必填**）；同上 |
| `--init <dir>` | 在目标目录一键生成新变体配置模板与示例域脚手架 |
| `--check <path>` | 机器宪法静态检查（M1–M7）+ 账本行级完整性；退出码非 0 表示有违规 |
| `--smoke-test` | 恢复实例已装配的域，等应用和处理器就绪后退出 |
| `--smoke-probe <domain.handler> <message-type> <expected-log>` | 配合 `--smoke-test`，执行指定消息的契约示例，校验四阶段回执和该域在探针发出后写入 `hub_logs` 的指定日志，不接受无关启动日志 |
| `call <domain>.<handler> '<JSON>'` | 向正在运行的内核发起一次本机调用，输出终态回执。旧写法可省略 `call` |
| `--stream` | 普通流式调用，输出逐增量及终态 JSON 行 |
| `--envelope` | 单次 CLI 调用使用消息信封，显式填写 `message_type`、可选 `delivery`、`params` 和 `data` |
| `--cli` | 从选定实例恢复示例域，并接入终端交互式 REPL 前端 |
| `--auto` / `-a` | 等实例中已装配的 `order` 和 `inventory` 示例域就绪后运行自动演练 |
| `--version` / `-v` | 查看内核版本号 |
| `--help` / `-h` | 查看命令行帮助 |

控制通道的协议、回执和错误码见 [控制面](control-plane.md)。

### 调用业务处理器

域在内核中注册处理器，原生域 IPC 和本机 CLI 都按 `<domain>.<handler>` 地址投递。CLI 使用本机命名端点，默认使用 `./data/atelier_kernel.db`，也可用 `--db <path>` 选择实例。

本机 `call` 经内核常规路由向业务和内置处理器提交消息。内置处理器使用各自的消息契约，可用下文的消息信封指定消息类型和参数。

```bash
./atelier-kernel --db ./demo/kernel.db --root ./demo/data --control-pipe demo-kernel
# 在另一个终端接入，待 snapshot 显示 active 后调用
./atelier-kernel control attach --pipe demo-kernel --spec ./demo/sample_py.json
./atelier-kernel call sample_py.ping '{"text":"hello"}' --db ./demo/kernel.db
```

普通 JSON 作为消息的 `data`，处理器名作为默认 `message_type`，`params` 默认为 `{}`。需要显式填写消息类型、交付策略或参数时，CLI 加 `--envelope`；delivery 默认 durable，可填 volatile。例如 `{"message_type":"Echo","params":{"trace":true},"data":{"text":"hello"}}`。

CLI 等待内核的终态回执并将其以 JSON 写入标准输出。`completed` 退出码为 0，其他终态退出码为 1。合法地址对应的域或处理器不存在时，内核返回 `target_invalid`。

`--port-relay` 是内核托管端口转发时自用的内部子进程模式，不要手工调用。

---

## 四、存储枢纽（`kernel.storage`）权限与 API 速查

内核为每个域自动创建独立的 SQLite 表 `store_<domain_id>`，遵循**“写严格隔离、读可跨表”**原则：

| 操作 | `message_type` | ABI 操作 | 权限规则 |
| :--- | :--- | :--- | :--- |
| **新增/覆盖** | `StorageInsert` | `atelier_storage` | **仅限本域表**（传入其他 `domain` 参数将被拒绝并返回 `ExecutionFailed`） |
| **局部/全量更新** | `StorageUpdate` | `atelier_storage` | **仅限本域表**（默认 `patch: true` 递归合并内层 `data` JSON，支持业务结构无感演进） |
| **删除** | `StorageDelete` | `atelier_storage` | **仅限本域表**（按 `record_id` 或 `category` 删除） |
| **查询** | `StorageQuery` | `atelier_storage` | **可查本域或跨域只读**：不传 `domain` 时查本域表；传 `domain="order"` 时只读查询 `store_order` 表 |

持久宿主的新业务记录默认是 TMP。通过现有 `StorageInsert` 或 `StorageUpdate` 的
`params.permanent: true` 正式注册。正式注册与写入、条件版本和关联传播一起提交，
直到主动删除才结束保留。后续写入省略 `permanent` 或传 `false` 时沿用正式状态。
临时记录在最后一次有效访问满 72 小时后过期。返回记录的列表和分页会续期。
聚合、未匹配的候选、分页探测行和关联查询不续期。续期保留记录标识、内容和业务时间戳。

持久宿主按 UTC 日期管理业务 TMP、日志和终态回执。`--db` 指定在途消息、
传输、C4 索引及域装配的 SQLite 库。相邻的 `<db>.data` 包含 `business`、`logs` 和 `receipts`，
业务正式库位于 `business/permanent.sqlite`。备份时保留同一实例的主库和完整数据目录。
从旧布局启动时请选择新库路径，旧布局数据留在原路径。

---

## 五、内核统一接管的多语言日志体系（Unified Multi-State Logging）

Atelier Kernel 内建独立的结构化日志基础设施。不仅能跨语言统一接管子进程日志，还原生支持**多状态结构化日志**：

### 域的独立环境变量

域启动项支持可选的 `env` 字符串映射，无需 `/usr/bin/env` 或 shell 包装：

```json
{
  "domain_id": "engines",
  "command": "/srv/engines/.venv/bin/python",
  "args": ["/srv/engines/main.py"],
  "env": {"GCP_MODELS_DIR": "/home/Architecture/checkpoints/"}
}
```

内核固定启动目录为[域的 C4 根](../capabilities/native-c4.md)，规格不再接受 `working_dir`。请指定可独立解析的命令和绝对入口路径。

未设置 `env` 或设置 `{}` 时保持继承环境的原行为；配置值覆盖继承值，空字符串是有效值。
这些值按字面传入进程，不做 `$VAR`、`~`、shell 或相对路径展开；相对值由业务进程自行解释。
手动启动、保存配置的重启、自动重启和候选域更新使用同一套进程启动逻辑；
传入新 spec 的更新以新 spec 的完整 `env` 为准，省略 `env` 代表空覆盖映射而非合并旧 spec。
无 spec 的启动、重启和滚动更新均采用已提交规格。失败候选保留旧规格。

`ATELIER_IPC_*`（不区分 ASCII 大小写）保留给内核，配置拒绝覆盖它。
环境键不能是空字符串、不能含 `=` 或 NUL；值不能含 NUL；仅大小写不同的键同时出现会被拒绝。
JSON 的 `env` 必须是字符串到字符串映射，不能用 null、数组或数值代替。
运行态摘要显示真实 command/args，不返回 env 值；不要从该摘要重建完整 spec。
监督接口参见 [客户端操作](../protocol/SDK_CONTRACT.md#client-operations)，不要把 C ABI 设施方法和控制面操作名混用。

### 1. 三大出口（Three Sinks）

- **控制台**输出诊断文字。
- **实时订阅**是有界的尽力交付，慢订阅者可能丢副本。业务 Web 可以将订阅桥接到 SSE；`/api/logs/stream` 是应用示例，不是内核原生路由。见[观察能力](../capabilities/observation.md)。
- **普通持久日志**服从[宪法的持久日志缓冲契约](../architecture/CONSTITUTION.md#持久日志缓冲契约后续修复)。实时丢副本不意味着丢弃已持久接收的记录；写入故障显式报告，也不保证同步接收零等待。已导入记录通过[历史分页](../capabilities/log-query-pagination.md)读取。

### 2. 多状态日志形态（Multi-State Log Patterns）

五种语言调用均通过 `atelier_log(scope, level, message, fields)`（生成绑定提供相同接口）。多状态通过 fields JSON 对象表达，不需要旧 SDK 的 logger 对象或关键字参数。

| 日志形态 | 用法 | 去向 | 特性与用途 |
| :--- | :--- | :--- | :--- |
| **分级日志** | `atelier_log(scope, "info", msg, fields)`，fields 含 layer/component | 控制台 + 实时订阅 + `hub_logs` | 记录事实与业务状态。 |
| **生命周期起止配对** | fields 中可写 `{"phase":"start"}` / `{"phase":"finish"}` | 控制台 + 实时订阅 + `hub_logs` | phase 是日志字段，不自动制造开始/完成事实；实际因果分组见[日志契约](../capabilities/log-query-pagination.md#message-and-period-observations)。 |
| **临时实时进度** | fields 含 `{"ephemeral":true,"key":"job","frac":0.5,"waiting":false}` | **仅实时订阅** | 前端按 `key` 原地更新进度条，`frac`∈[0,1]，`waiting:true` 渲等待脉冲，`done:true` 清除。**不落 `hub_logs`**，防止高频刷屏膨胀数据库。 |
| **显式进度终态** | 同上再加 `state="completed" \| "failed" \| "cancelled"` | **仅实时订阅** | 显式状态优先于 `done`；终态会把该 `key` 从活动进度表移除。见 [进度状态](../capabilities/progress.md)。 |
| **控制台刷屏过滤** | fields 为 `{"console_only":true}` | **仅终端控制台** | 引擎心跳与高频调试，既不入库也不推送。 |
| **子进程裸输出兜底** | 域内第三方库裸 `print` 或未捕获 tracebacks | 控制台 + 实时订阅 + `hub_logs` | 内核 supervisor 异步文本泵自动截获 `stdout` / `stderr`，标记为 `layer: "SUBPROCESS"` 并统一接管。 |

### 3. 结构化日志

处理器用当前回调的 `scope` 调用 `atelier_log(scope, "info", "处理中", fields)`。例如 `fields` 为 `{"ephemeral":true,"key":"import","frac":0.5}`。结束时在 `fields` 中设置 `done:true`，失败可写 `state:"failed"`。

## 六、如何触发自动化构建与发布

在仓库根目录执行 `./scripts/build_dist.sh` 可本地构建发布包，输出至 `dist/packages/` 和平台暂存目录。正式版本的触发条件、产物和校验见 [GitHub 分发](GITHUB_DISTRIBUTION.md)。Gitea 是版本权威；GitHub 不递增版本或创建标签。

# 异常退出与自动重启

`auto_restart` 默认启用，`max_restarts` 默认 10（`null` 表示不限），`restart_delay_ms` 默认固定 500 ms。进程存活超过五秒后再退出会清零连续重启计数；自动拉起失败会记录故障并在预算允许时再次尝试。显式停止后不会被自动拉起，需显式启动。进程重新注册只是恢复可用，不重放旧业务消息；见[宪法的故障收敛](../architecture/CONSTITUTION.md#核心可靠性重实现的内部边界)。

# 异步调用契约

公开方法和语言差异以 [客户端操作](../protocol/SDK_CONTRACT.md#client-operations) 为准。`atelier_request` 成功时返回一个目标的完整 `completed` 回执，直接使用其中的 `data`；受理、收到及开始执行均是非终态。

`transport_closed` 只表示客户端观察到本地传输断开并结束等待。没有收到权威回执时，不能据此证明内核已记录终态，也不能证明远端未产生副作用。按 [本地等待与内核终态](../protocol/SDK_CONTRACT.md#local-transport-safeguards) 和 [消息身份与重启语义](../protocol/MESSAGE_IDENTITY.md) 判断，不盲目重发。

# Waiting by ID

业务方使用 `atelier_begin` 保持完成回调，按需要设置本地时限。当前公共 ABI 不暴露旧 SDK 的 send/wait_result。等待结束且结果未知时，按[结果所有权](../protocol/SDK_CONTRACT.md#result-ownership)保留已有身份并遵循生产域的公开恢复契约，不盲目重发。

### 滚动更新复用已提交规格

显式规格用于本次候选，省略规格则复用上次提交结果。普通候选失败保留旧规格和健康旧代际。

域端口托管配置与原生客户端启动示例见 [端口绑定](../capabilities/port-bindings.md)。公开端口只在启动配置的ports绑定中声明，域通过 atelier_bindings 读取内核分配的内部端点。
