# 传输：命名端点（v2）

内核与每个域代际之间用**一对命名端点**收发带长度前缀的双区段帧。统一 Rust 原生客户端独占端点，本地调用客户端与宿主使用相同帧格式。

## 端点

每次拉起域时内核创建一对端点，nonce 随代际变化：

| 环境变量 | 方向 | 谁 accept | 谁 connect |
| :--- | :--- | :--- | :--- |
| `ATELIER_IPC_IN` | 内核 → 域（域读） | 内核 `accept_writer` | 域 |
| `ATELIER_IPC_OUT` | 域 → 内核（域写） | 内核 `accept_reader` | 域 |

路径由 `endpoint::endpoint_path(domain, nonce)` 生成：

| 平台 | 形式 | 打开方式 |
| :--- | :--- | :--- |
| Windows | `\\.\pipe\atelier-<domain≤12>-<nonce>-in` / `-out` | 文件 API（`open` / `OpenOptions`） |
| Unix | `/tmp/atl-<domain≤12>-<nonce>-in.sock` / `-out.sock` | **必须** `socket(AF_UNIX).connect()`，`open()` 会失败 |

nonce 含代际标识，因此旧代际的端点不会与新代际复用，回执不会串代际。

## 读写语义

- 域 → 内核（`ATELIER_IPC_OUT`）与内核 → 域（`ATELIER_IPC_IN`）都是单向流，各自独立，没有共享锁。
- `EndpointStream::read` 是**阻塞**语义。
- `EndpointReader::read` 是**轮询**语义：没有数据时返回 `WouldBlock`，由 supervisor 的 `pump_frames` 检查停机信号。Unix 收发遇到背压时等待套接字就绪或下一次停机检查；业务代码不要直接依赖它。
- Unix 侧的 listener 是非阻塞的，accept 循环带 `stop` 检查，因此停机不必等待一个永远不会到来的连接。
- Windows 使用字节模式命名管道，Unix 使用 UnixStream。发送端在同一次帧写入内依次写完各区段。短读、短写和背压不形成业务消息边界，收齐后才分发。

## 帧格式

内核、调用客户端和唯一 Rust 原生客户端必须成套使用 `AK02`。旧换行协议不参与协商或自动回退。滚动切换的每个域代际都必须使用与宿主匹配的协议。

| 起始字节 | 宽度 | 内容 |
| --- | --- | --- |
| 0 | 4 | ASCII `AK02` |
| 4 | 8 | 无符号大端整数 E，信封字节数 |
| 12 | 8 | 无符号大端整数 P，载荷字节数 |
| 20 | E | 非空 UTF-8 JSON 信封 |
| 20 + E | P | 独立 UTF-8 JSON 载荷，零长度表示无载荷 |

长度按实际编码字节计算，排除头部，不加行尾符。信封包含帧类型、身份、目标、交付、交互、状态和因果等元数据。来源与代际仍由端点绑定。下表规定载荷内容。

| 帧类型 | 载荷 |
| --- | --- |
| `send` / `deliver` | 含 `params` 和 `data` 的 JSON 对象 |
| `receipt` | 有返回数据时直接传该 JSON 值，省略时 P 为零 |
| `stream_chunk` | 增量的 JSON 值，序号留在信封 |
| `log` | 结构化 `record`，上下文留在信封 |
| `ready` / `ready_result` / `stream_credit` / `cancel_invocation` | P 为零，控制字段在信封 |

JSON `null` 占四字节。接收端按实际到达的字节增长缓冲区，不按对端声明的长度直接预分配，也无需搜索换行。版本错误、不可表示的长度、非法编码、截断及读写失败走既有传输故障路径。域 IPC 没有固定业务帧大小拒绝。单帧仍需相应的内存、运行时表示能力和存储空间。退出故障排空按实际读取状态结束，无固定累计字节上限。诊断行、就绪声明和观察历史保留各自的资源边界。本机 call 入口同样使用 AK02；独立本机管理端点沿用[控制协议](../operations/control-plane.md#2-帧格式)（换行 JSON，无固定帧字节上限）。

## 载荷生命周期

内核对普通外部请求解析一次，使用同一组参数和数据分别校验各目标契约。结果和流式增量按对应契约逐条检查。检查不跨消息复用。普通转发传递不可变的原始编码和字节长度，每个子消息只生成自己的信封。内存队列共享引用，SQLite 在既有事务中保存信封和原始载荷，出队只解信封。启动时保留待处理行的语法、身份、类型和优先级检查，仍按原中断语义收敛。

观察历史按原保留窗口计数，订阅投影把已有结果字节写入事件。显式内容查询、实际处理器执行、会话打开结果封装以及错误替换需要取得内容或生成新载荷。进程间传输、落盘和从数据库读取仍有字节搬运开销。

## 安全

- **Unix**：socket 文件权限收紧为 `0600`，仅创建者可连接。
- **Windows**：命名管道未显式设置安全描述符（`CreateNamedPipeW` 的安全参数传 `NULL`），依赖进程默认 DACL 与 nonce 的不可猜性。这是**已知限制**：共享主机上如需严格同用户隔离，需补一个只含当前用户 SID 的 DACL。
- 两侧的 `stdout` / `stderr` 与协议端点**物理隔离**，由内核作为子进程诊断日志单独采集。

## 归入宪法的不变量（机制变了，约束没变）

- **身份来自端点**：一条入站消息的 `source_domain` 由它到达的那条 outbound 端点决定，域无法在帧里声明别人的身份（M2）。
- **端点专管**：域代码不得自行读写 `ATELIER_IPC_*`；静态扫描 `--check` 会拒绝（M5）。旧名 `ATELIER_IPC_READ_FD` / `WRITE_FD` / `HANDLE_MODE` / `PIPE` 仍留在禁止列表里，设置它们会直接拒绝启动。

## 已废弃

v1 的匿名管道 + fd/HANDLE 传递（`ATELIER_IPC_READ_FD`、`ATELIER_IPC_WRITE_FD`、`ATELIER_IPC_HANDLE_MODE`）已删除。迁移过程见归档 [named-endpoint-migration.md](../../archive/named-endpoint-migration.md)。
