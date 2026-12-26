# Issue #55 原生处理器会话与流式结果

关联 [#55](https://github.com/CurioForges/Kernel/issues/55)、[草稿 PR #59](https://github.com/CurioForges/Kernel/pull/59) 和 [#56](https://github.com/CurioForges/Kernel/issues/56)。源码基线为 GitHub `master` 的 `1f71c12f2317da5a4dee7adf56b2e654d9ee7e2d`，含 #35 的原子发布、#57 的公共 Outbox 和 #65 的超大结果故障语义。该提交也是交接中已核验的 Gitea 主干。本页记录施工设计，运行时和验收进度以同一 PR 的提交及实测报告为准。

## 已批准的续工边界

[业主 19:28 决策](https://github.com/CurioForges/Kernel/issues/55#issuecomment-8091849137) 已明确双边订阅、退订、不可达与协作停止。GitHub 和正式 Gitea 的共同主干 `5147d6c` 已包含 #60，合并检查点为 `65e8509`。#55 通过同一 `kernel.events` 出口提交 `SessionCreated`、`SessionDestroyed` 和 `MessageCancelled`。#56 仍需完成跨生产者验收。

会话登记和终态竞争使用同一 Router 发布锁。TX-06 成功时，在目录发布区封住旧会话并交接销毁事实。退出 Supervisor 和目录状态锁后，仍在该会话发布顺序内提交对应消息失败和取消通知。旧代定向事件按原订阅交接，原有退休时限继续适用。候选失败保留旧会话和订阅。缺席关闭返回 `closed:false`，活会话仍需原调用代际和目标路由验证。

SDK 停止等待或前端发现连接中断时，同一个来源代际可撤销本次流式或会话调用。内核终态和通知只确认内核状态，执行域收到取消后按其资源契约合作退出。界面层的普通 HTTP 流按响应写入失败检测中断。完全无输出期间的 HTTP 中断检测，以及普通流式执行方是否必须订阅，留待业主确认。

## 源码审计与实施设计

| 责任 | 已核对的入口与拟用机制 |
| --- | --- |
| 契约注册和发现 | [handler_contracts.rs](../../src/handler_contracts.rs) 的 `compile` 是批次权威。业务定义按消息类型编译 `params`、`data`、`result`。[handler_discovery.rs](../../src/handler_discovery.rs) 以原定义和代际做投影。用显式交互、结果两个独立维度，遗漏时分别为普通和单次。流式消息独立声明增量 schema 和示例，成功终态继续使用 `result_schema`。同一发布代际内如果注销或替换会话处理器，需要明确已有会话的行为，禁止借重新注册把旧会话悄悄改绑。 |
| 来源、开启、执行和关闭 | [protocol.rs](../../src/core/protocol.rs) 保留已有 `Send` / `Deliver` 和 `Receipt`，增加与业务 `params` / `data` 分开的模式元数据。一次会话只绑定一个匹配路由。开启先从经过认证的调用方代际及实际接收路由捕获双方身份，再分配运行期唯一的会话 ID。处理器按资源决定接受，只有其有效成功终态才发布会话。开启前创建的临时业务资源由提供域收敛。执行只能使用相同会话、调用方代际和所绑定的处理器。一条执行消息对应一个 `message_id`。关闭按原 ID 幂等，与开启完成、在途成功和切换竞争，须明确原拥有者重复关闭的回执与未知 ID 的区别。会话身份和业务资源状态不写盘，无数量准入、无闲置清理和无业务串行。 |
| 代际选择与原子点 | [router.rs](../../src/router.rs) 的 `handle_pipe_line`、`handle_outbound_message_inner`、`dispatch_domain_target`、`commit_candidate_locked`。[Supervisor](../../src/supervisor/mod.rs) 的 `publish_managed_candidate_locked` 调用点。[transactions.rs](../../src/transactions.rs) 的发布字。现有普通调用选择目标管道和契约后释放目录锁，目标回执由 Ledger 限定在实际交付 channel。会话的代际选择、登记与终止竞争要与同一发布点对齐。切换成功后先在权威内存状态中封住受影响的会话及在途成功入口，再向外发布终态和事件。候选准备或发布失败保持原会话。禁止持目标目录写锁进入现有内部回执发送路径，或持来源 gate 获取另一域 gate。事件、出队和数据库 I/O 不能成为 TX-06 事务锁内的等待点。 |
| 消息终态与传输 | [ledger.rs](../../src/services/ledger.rs) 的 `record_delivery`、`advance_status_locked`、`fail_live` 和消息发布 gate。[outbox.rs](../../src/services/outbox.rs) 的 `accept`、`next`、`acknowledge`。Ledger 为每条消息只有一个终态，同时清除未写 Durable 信封。会话失效按会话索引选择确切在途 ID。Volatile/Ephemeral 的已排队信封也须在公共出队边界撤销。已被写线程取走的帧按可能已交付处理，执行侧协作取消。终态继续定向到原来源代际，失败原因和观察沿现有路径。迟到处理器结果不可覆盖终态。普通非会话消息沿既有排空规则。 |
| 流式数据、背压与终态 | 新增按消息身份和序号关联的增量帧，复用两条物理端点与代际 Outbox。增量不单独分配业务消息 ID，也不生成阶段回执。拟用每条流一个在途数据帧和消费者释放额度的方式施加背压。额度只在调用端消费后释放。管道写成功不足以证明消费。SDK 的生产等待独立于 IPC 读线程，慢流不阻塞同域其他调用。Ledger 绑定的原目标契约负责增量结构校验，序号及成功终态屏障与消息 gate 对齐。消费完所有增量才允许成功终态发布。流失败以同一消息的明确终态结束并解除等待。重用 #65 的物理单帧边界和同一身份失败语义。增量与额度为运行期临时状态，沿公共传输设施排队，不进入审计历史，不重放或续传。普通 Durable 消息仍保留现有生命周期审计，最终成功内容由生产者契约定义。 |
| SDK 与启动 | [Python](../../sdk/python/atelier_sdk/__init__.py) 的 `send` / `_handle` / `_dispatch`、[Node.js](../../sdk/nodejs/index.js) 的 `send` / `request` / 入站分发、[Rust](../../sdk/rust/src/lib.rs) 的 `send_many` / `wait_result` / `handle_frame`。复用现有 seq 与子消息身份关联、写端、连接关闭和终态错误。在入站分发层分离增量、回执及 #56 事件。增量消费及处理器暂停不得阻塞读循环。三端注册、帮助和类型描述与内核同一公开契约。发布旧契约及普通调用时保持现有行为。普通 request 的本地等待超时仍只代表本地等待结束。 |
| CLI 与 HTTP | [invocation.rs](../../src/frontend/invocation.rs) 提供共用的本机来源和消息分发。现有 IPC 会话只收一次请求并返回一个终态。HTTP 路径也返回单次 JSON。普通流式调用采用显式选用的增量响应并保留最后一条内核回执，沿同一调用入口流式消费。原单次 JSON 和退出状态保持现有行为。现有内部来源被各短连接共用，直接公开会话会使不同 HTTP/CLI 客户端共享身份。是否对这些前端开放跨请求的会话、以及独立来源如何建立和销毁需确认。当前机制可以先承载普通单次和普通流式。 |

### 会话发布与在途竞争的实现约束

- 会话表以不可复用的 ID 为主键，反向索引使用明确的参与域和代际。会话主体记录配对的公开路由及两侧代际。开启、执行和关闭登记各自的消息身份。成功开户前的 ID 仅用来关联本次开启和域内资源准备。只有权威开启成功才创建活会话并生成 `SessionCreated`。
- 普通路由当前只持单侧帧 gate 和逐消息发布 gate。TX-06 不能在持目录写锁时取得逐消息 gate。会话交付和完成可在目录锁外使用代际发布许可，两个参与代际按 `instance_id` 顺序取得。TX-06 在持 Supervisor 状态及目录写锁之前取得被替换代际的独占许可。会话消息使用同一许可与 Ledger 的持久终态提交竞争。已经取得会话许可的终态先提交。已成功发布切换的旧会话从发送、执行结果到终态入口都关闭。候选准备和发布失败时不改变会话表。普通调用无须取得会话许可。
- TX-06 成功路径在同一目录发布区内使受影响会话失效，并取走需终结的精确消息 ID。随后释放发布区，在原逐消息路径提交明确失败、处理公共出口中的待写信封并提交统一事件。不得因延迟发布或 Ledger 落库失败重新开放会话。事务准备、物理发送、回调和资源释放都在此发布区外。
- `close` 的重复调用可用同一消息序号重放权威回执。跨新序号的幂等关闭还须决定返回形状。用 `already_absent` 表示目标为空可以零历史状态收敛。如需按 ID 区分曾经关闭与从未存在，须明确墓碑的寿命与可访问方。两种做法均先按活会话记录进行所有权校验，任何一次关闭只影响指定 ID。
- 原生 CLI 与 HTTP 的流式输出可选用逐行 JSON，最后一行是同一消息的终态回执。其主动断开需要精确终止当前消息，因为现有宿主的共用来源仍承接其他调用。这一路径与 SDK 主动放弃使用同一待确认的取消语义。对 HTTP，宿主只能确认增量被响应体写入链路接收，无法确认远程应用已经处理。应用级消费确认若是验收要求，需要单独确定公开协议。

## 验收矩阵

| 场景 | 失效边界与预期 |
| --- | --- |
| S01、S02 | 调用方滚动成功后，用旧 ID 执行或关闭。新代不能使用旧会话。旧代关闭与新代新建不影响后者。检查真实绑定 ID、单一销毁和新代隔离。 |
| S03、S04 | 开启等待资源期间切换调用方或处理器代际，或者让一侧清理滞后到新会话创建。旧开启不能成功发布。完成与销毁基于不可复用的 ID。 |
| S05、S06 | 处理器切换后继续执行旧会话。分别制造待写、已投递、执行中和流被背压状态。同一消息明确失败，旧会话不会转为普通调用。旧进程仍按基线排空普通请求和回收。 |
| S07、S08 | 同会话两次执行与关闭交错、重复关闭、多个同路由会话以及关闭后重开。内核允许并发，关闭仅影响指定会话，旧引用不可命中新会话。 |
| 代际异常 | 候选注册/就绪失败保持旧会话。双侧同时更新与异常退出只产生一次权威销毁。按原绑定代际检查通知、不可达证据及迟到回执吸收。 |
| 流式与相邻路径 | 检查慢消费者阻塞下一次发送、接收顺序、零增量终态、失败和终态竞争、超大结果以及同代其他独立调用能完成。覆盖普通消息四阶段及非会话排空、三 SDK 和同一 CLI/HTTP 调用路径。 |

故障通过隔离的合法 SDK 调用和确定性业务门闩触发。Windows 与原生 Debian 各自用独立测试根。Debian 的 `TMPDIR` 设在 `/home`。引擎域实际迁移另立工单，其资源回收不计入本 PR 的已验收范围。

## 上一阶段普通流式检查点与本地证据

实测代码提交 `d3bd6497d6f6079de93052a114a9757407ac18d2`。普通流式声明、发现、按消息增量、消费额度及终态沿用既有 Router、Ledger 和代际 Outbox。Python、Node.js 和 Rust SDK 各自使用真实子进程接入测试内核，回调内发起普通请求，验证生产者等待额度时同域仍可处理其他消息。

| 验证命令 | Windows x64 | 原生 Debian x64 |
| --- | --- | --- |
| `cargo build --offline --manifest-path sdk/rust/Cargo.toml --example domain` | 通过 | 通过 |
| `cargo test --offline --locked --test rust_sdk_e2e strict_contracts::stream_increments_are_consumed_before_the_durable_terminal_receipt -- --exact` | 1 项通过 | 1 项通过 |
| `cargo test --offline --locked --test rust_sdk_e2e strict_contracts::sdk_stream_consumption_and_terminal_results -- --ignored --exact` | 三套 SDK 通过 | 三套 SDK 通过 |
| `cargo test --offline --locked --test lifecycle invocation::local_call_and_http_route_builtins_and_legacy_targets -- --exact` | 1 项通过 | 1 项通过 |
| `cargo build --offline --locked --release` | 通过 | 通过 |
| `python scripts/check_docs.py`（Debian 用 `python3`） | 通过 | 通过 |

两台机器都使用 Rust 1.97.1。Windows 的 Python 为 3.11.15，Node.js 为 24.13.0。Debian 的 Python 为 3.11.2，Node.js 为 22.22.1。Debian 以 `cargo +1.97.1` 运行表中命令，其默认 1.92.0 低于锁文件依赖的最低要求。本轮 Windows 还执行了 Python、Node.js 和 Rust SDK 单测，分别通过 31、35、13 项。既有三端严格契约真实子进程回归通过。共同基线与当前提交的 `cargo fmt --check` 均返回 1，基线能复现 `src/core/mod.rs` 的格式差异，`git diff --check` 通过。

定向证据覆盖顺序、慢消费、零增量、普通调用并发、部分结果后的业务失败、单帧超限后原域继续服务、来源代际故障时的账本失败，以及迟到成功回执被吸收。CLI/HTTP 用例只验证现有普通调用。SDK 主动放弃、执行域协作取消、CLI/HTTP 流式断开、会话和 TX-06 切换，以及 S01–S08 的会话验收仍待完成。已等待消费额度的处理器需要 #56 通知才能在另一侧失效后及时离开等待。完整验收依赖已批准的统一事件端点及本页所列决策。普通流式阶段未运行完整内核测试矩阵。
