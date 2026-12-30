# #114 因果日志交付记录

[工单及业主回复](https://github.com/CurioForges/Kernel/issues/114) · [草稿 PR #117](https://github.com/CurioForges/Kernel/pull/117) · [当前查询契约](../../current/capabilities/log-query-pagination.md#message-and-period-observations)

2026-12-31 本地验证。GitHub 与 Gitea 主干均核对为 `e31045af8031630424aadecc453020ebed8ccab7`。沿用 `refactor/issue-114-causal-logs` 的交付记录提交 `16054ad40c2605ede640b2408fcfbde4d2509ec8`，实现、当前文档与测试见 `aa443ab1713c5f95477c56e8912d557ba3d20cc9`。

## 行为与证据

- Router 和 Ledger 停止为提交、拒绝、回执、故障结算及启动恢复制作日志。原先的 Capture、异步观测队列和仅供该队列使用的内存采样随之移除。显式日志仍走独立 WAL，内核真实诊断仍可见。消息状态、回执提交及发布、去重、Observer 与存储分工不变。
- 处理器进入仍核对运行中的消息、代际和通道。显式周期按实例号区分，沿用直接子周期和结束语义。已接纳的子消息仅保留上游轻量周期引用。正常退出、失败与代际退役释放本地引用。没有全局历史表或额外持久化调用树。
- 持有日志缓冲现有写锁时选最近已成功写入的祖先，在同一次写入中记录自身和父周期，成功后才发布状态。域锁、消息锁和作用域锁均不等待这次 I/O。仅控制台、进度和注入的写失败都没有产生可选父级。
- 直接来源字段与有效日志父级分别保留。查询沿实际日志的组标识读取。父组未变时重复原文归为一个关系节点，历史明细逐条可读。父组变化后保留原路径并开始新组。保留期内首条丢失时同组其他行可代表该组，整组不可见时返回缺失证据。旧库不回填。升级后关系游标从第一页开始。
- [链路测试](../../../tests/cases/logging/causal.rs)覆盖静默四域链、四阶段回执、跳过中间周期、父结束、迟到祖先、原文与拒绝。[回收测试](../../../tests/cases/logging/retirement.rs)用弱引用验证异常退役、跨代际持有边界及最后一个扇出子消息释放。[日志测试](../../../tests/cases/logging/memory.rs)覆盖 16 路并发、50,000 层释放、2,105 个双日志子周期、游标上界、缺失证据和缓冲故障。
- [真实进程测试](../../../tests/cases/sdk/causal.rs)验证 Python、Node.js、Rust 的显式周期、任务传递、同名并发、过期、失败与取消。五语言 ABI 测试中校验端和 Plain 处理器显式写日志，静默的订单示例只返回业务结果。未修改业务域、SDK、C ABI、头文件或 #112 持久化策略。内核仓内未找到独立 Web 关系消费者。只读核对 domain-web 的 `9badb60fb847485389958248725b0bb1e503169e`，`kernel-observation.mjs` 调用 queryLogs 的普通筛选和历史分页，未请求关系游标。未迁移或运行外部 Web。

## 环境与命令

| 环境 | 工具 |
| --- | --- |
| Windows x86_64，build 26300，i5-13600K，WinFsp | Rust 1.97.1 MSVC、libclang 18.1.1、Python 3.11.15、psutil 7.2.2、Node 24.13.0、Go 1.27.5、MinGW GCC 15.2.0 |
| 原生 Debian 12.8 x86_64，Linux 6.1.0-28-amd64，Intel N200，C4 ordinary | Rust 1.97.1 GNU、Python 3.11.2、Node 22.22.1、Go 1.19.8、GCC 12.2.0、libffi 3.4.4、psutil 5.9.4 |

两个独立工作区分别安装 koffi 2.16.4，指定本地 npm 缓存，未修改全局 npm。Windows 用 `python -m pip install --target target/i114/deps --no-cache-dir libclang==18.1.1 psutil`，设置 PYTHONPATH 和 LIBCLANG_PATH。仅在当前进程指定编译器、工作区内的 Go 缓存和 libffi 路径。Debian 用 `apt-get download libffi-dev`、`dpkg-deb -x` 解包到独立目录，设置 CGO_CFLAGS 和 CGO_LDFLAGS。未执行系统级安装。Debian 使用 python3、`cargo +1.97.1` 或同版本 RUSTUP_TOOLCHAIN、`-j4` 和 `ATELIER_C4_MODE=ordinary`。调试套件的 ATELIER_CLIENT 指向各自的 target/debug 动态库。

```text
npm install --prefix . --no-save --no-package-lock --ignore-scripts --no-audit --no-fund koffi@2.16.4
cargo build --locked -p atelier-client
cargo build --locked -p atelier-client --example domain
cargo test --locked --no-fail-fast -- --test-threads=4
cargo test --locked --test rust_sdk_e2e -- --ignored --test-threads=1
cargo build --locked --release
python ci/github_distribution.py bundle <windows-x86_64|linux-x86_64>
python tests/ffi/distribution.py <windows-x86_64|linux-x86_64>
python scripts/check_docs.py
cargo fmt --check
git diff --check
```

发行包脚本执行所有权检查、运行时冒烟、直接与生成绑定构建、`cargo test --locked --test sdk_e2e -- --include-ignored --test-threads=1 --nocapture` 及上述完整契约套件。仅本地构建，未发布。

## 验收结果

两端核对了 208 个源码、测试和构建输入文件的 SHA-256，结果一致。默认测试只计顶层测试结果，不再累加嵌套的 owner_process_fixture。下列各行之间有重叠，不能相加。

| 验证 | Windows | 原生 Debian |
| --- | --- | --- |
| 默认 cargo test | 336 通过，0 失败，29 忽略 | 353 通过，0 失败，30 忽略 |
| 其中客户端单测 | 19/19 | 19/19 |
| 其中 logging | 12 通过，1 忽略，11.42 s | 12 通过，1 忽略，169.11 s |
| 其中 sdk_e2e / rust_sdk_e2e | 2 通过 2 忽略 / 9 通过 12 忽略 | 2 通过 2 忽略 / 9 通过 12 忽略 |
| 调试版 rust_sdk_e2e 显式运行忽略项 | 12/12，129.63 s | 12/12，199.72 s |
| 发行包 sdk_e2e 全部域进程 | 4/4，33.75 s | 4/4，108.21 s |
| 发行包 rust_sdk_e2e 完整契约 | 12/12，111.31 s | 12/12，165.71 s |
| 发行包 SHA-256 | `4e13e9fe9de30ec182a990d8450ae6432acb6733280337b4ccb08471afa8af61` | `544232cd62106f6c7f8d823ba7787fc7577dbff47cfe35d5b3ff21560dcb554f` |

两平台调试和 release 构建、发行包本地验收通过。Debian 的积压恢复和大历史分页测试收到超过 60 秒提示后均正常完成，记录整个日志组实测耗时。Windows 发行包使用最终运行时代码，后续仅补充回归测试。直接接入测试覆盖 Python、Node.js、C、Go、Rust，生成绑定覆盖 Python、Node.js、Go、Rust。生成的 Rust 探针主动 panic 用于验证异常边界，套件成功结束。Debian 另跑 `cargo test --locked -p atelier-client -j4` 通过 19 项，`cargo test --locked --lib --test logging --no-fail-fast -- causal:: logging::memory_tests kernel_domain::tests --test-threads=2` 通过 7 + 4 项（1.61 s、9.28 s）。

### 首次失败、复测与未覆盖范围

- Windows 早期日志测试有一项假定静默父周期产生可查询行。改为让测试父子显式写日志。首次发行包验收缺 Go 所需的 ffi.h，改用工作区内的 MinGW libffi。随后域进程测试 2/4 通过，旧探针假定静默的 order.echo 也提供日志关系。更新五语言测试端，校验显式日志和静默结果，两端复验均通过。
- Debian 初次构建的包名拼写及源码副本缺少嵌入用的 sample.py、demo.py 已更正。首次调试版显式契约测试 10 通过、2 失败，211.72 s。`sdk_sessions_cancel_running_stream_and_release_resources` 与 `sdk_stream_consumption_and_terminal_results` 在重新启动当前测试程序时报告 SpawnFailed / ENOENT。同期发行包测试重新构建了相同路径的测试程序，未跟踪到系统调用，无法确定因果。发行包及单独串行复测各 12/12 通过。未调整超时或按运行时长判失败。
- Windows `cargo fmt --check` 仍失败。基线与实现分别有 1,138 和 1,132 处 Diff in 输出，未做全仓格式重写。对两个 causal.rs 实现及 logging 下 causal、memory、retirement、native_dispatch 和 sdk 下 causal 测试执行 `rustfmt --edition 2024 --config skip_children=true --check` 通过。`python scripts/check_docs.py` 扫描 113 份 Markdown 全部通过。`git diff --check` 和测量补丁的 `git apply --check` 通过。
- 部分默认忽略项是由父测试自动调用的子进程夹具。未单独执行其他手工测试（挂载媒体、StorageQuery 压测等），未在其他架构、macOS、远程 CI 或生产环境做本地验收。未合并、发版或部署。

## 同负荷对照

[原始统计](results.csv)按平台、版本、每秒计划请求数拆分。每档全新实例数据库，4 个生产者和 4 个 echo 域通过稳定 C ABI 投递 Durable，开环输入 5 秒后等实际结束。主表每个测点各一次，只在同平台内比较。延迟从实际提交到完成回调，包含回执路径。完成时间从首个计划时刻到最后一次完成回调。主库、WAL 和日志缓冲主文件按退出时实际长度分别记录，不把 WAL 等同于净数据增量。

| 平台 | 次/秒 | 版本 | 完成 / 审计 | 负荷日志 / 总日志 | 主库 B | WAL B | 缓冲库 B | P50 / P95 / P99 ms | 完成耗时 ms |
| --- | ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Windows | 160 | 基线 | 800 / 800 | 5600 / 5729 | 8544256 | 4515552 | 159744 | 8.472 / 14.165 / 18.655 | 4983.967 |
| Windows | 160 | 实现 | 800 / 800 | 0 / 43 | 688128 | 4169472 | 4096 | 8.065 / 11.657 / 12.852 | 4984.487 |
| Windows | 320 | 基线 | 1600 / 1600 | 11200 / 11329 | 17006592 | 4861632 | 262144 | 8.155 / 15.444 / 19.648 | 5005.724 |
| Windows | 320 | 实现 | 1600 / 1600 | 0 / 45 | 1052672 | 4173592 | 4096 | 7.895 / 11.392 / 12.493 | 4996.969 |
| Debian | 40 | 基线 | 200 / 200 | 1400 / 1529 | 2560000 | 4243632 | 73728 | 50.934 / 138.896 / 248.674 | 4956.114 |
| Debian | 40 | 实现 | 200 / 200 | 0 / 44 | 425984 | 4157112 | 4096 | 39.929 / 417.115 / 525.947 | 4947.145 |
| Debian | 80 | 基线 | 400 / 400 | 2800 / 2931 | 4272128 | 4301312 | 143360 | 168.967 / 389.579 / 458.137 | 4998.675 |
| Debian | 80 | 实现 | 400 / 400 | 0 / 45 | 532480 | 4157112 | 4096 | 38.611 / 48.912 / 57.864 | 4988.750 |

核对每条成功终态的目标、序号、返回值及唯一审计身份。每档完整性检查为 ok，messages 与 kernel_outbox 均为空。负荷日志按审计消息 ID 关联，包含已接纳且超过导入游标的缓冲记录。总日志还包含启动、退出和其他真实诊断。Windows 基线两档分别有 39、34 条待导入记录，仅统计 hub_logs 会少算。未用延迟阈值判定正确性。

主测的两个版本各完成并审计 3,000 次。静默负荷关联日志从 21,000 条降至 0 条。每档主库文件减小，日志缓冲库降至 4,096 B。Windows 两档和 Debian 80 次/秒的 P95 下降，Debian 40 次/秒的 P95 从 138.896 ms 升至 417.115 ms。该档 P50 下降且无尾部积压，无法据此认定各档延迟均改善。CSV 中 primary 是主表，preliminary 是 Debian 与其他 SDK 验证时段重叠的初测，单列保留。

Debian 默认测试结束后，40 次/秒再做两组，每次 200 个请求。repeat1 先实现后基线，P95 按基线到实现为 500.045 → 63.718 ms。基线有 4 次在输入窗口后完成，最后完成时间为 5,400.162 ms。repeat2 先基线后实现，P95 为 219.184 → 112.167 ms。四次均完成并审计 200 条，基线各 1,400 条负荷日志，实现各 0 条。主测的 P95 上升未在两次复测中复现，原因未定位。短时结果不能作为稳定提速倍数。

### 复现实验

从两个提交分别用 `git archive` 导出隔离目录，构建 `cargo build --locked --release -p atelier_kernel -p atelier-client`。Windows 用 `--manifest-path` 与 `--target-dir`，Debian 实现版复用本次基线依赖目录，事先另存基线二进制。每平台共用同一份 [peer.rs](../issue-112/peer.rs) 及基线动态库。测量不插桩。在一次性源码副本内执行 `git apply docs/archive/issue-114/measure.patch`，仅将旧测量脚本的回执事务探针换为日志统计。[计数脚本](count.py)对停机后的数据库只读补计。

```text
rustc --edition=2021 -O docs/archive/issue-112/peer.rs --extern serde_json=<release/deps/libserde_json-*.rlib> -L dependency=<release/deps> -L native=<library-dir> -l dylib=<library> -o <peer>
python docs/archive/issue-112/measure.py --kernel <binary> --peer <peer> --output <variant> --rates 160 320
python docs/archive/issue-114/count.py <variant>/160 <variant>/320
```

Windows 库名为 atelier_client.dll，DLL 与 peer.exe 同目录。Debian 库名为 atelier_client，链接追加 `-C 'link-arg=-Wl,-rpath,$ORIGIN'`，使用 40、80 两档。实际运行将应用补丁的脚本放入独立工作区，保留原归档。

| release 二进制 SHA-256 | 基线 | 实现 |
| --- | --- | --- |
| Windows | `8db6b5baed3b50573c1661f9f39ca4dba1990eea3b1540407e7bf695c46d0280` | `335c82b728ba9228af6b09dacc2496856c170bee2f9aa5d3d91c1123d3df0089` |
| Debian | `19f56b933882e97f0a372241c3b99c7bae6575debb06fbc1ea1e6d08a8b35b79` | `13bb1f9bebfc8b09ecc33427a29262e1e45ccfdc3154177d2557c6109dff3812` |
