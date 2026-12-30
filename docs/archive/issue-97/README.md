# #97 原生 C4 实现及初版实测记录

> 请先看[修订实现和合并基线实测](revised/README.md)。本文仅记录 c2f17b5。12 月 30 日 12:19 至 13:31 的业主决定已取代下文中的暂存、路径、工作目录和权限设计。

2026-12-30，分支 feat/issue-97-c4-native-vfs，草稿 [#103](https://github.com/CurioForges/Kernel/pull/103)。[工单及业主回复](https://github.com/CurioForges/Kernel/issues/97) 要求真实业务迁移和契约验证后才删除旧钩子。本次**保留草稿，不能关闭工单**。未合并、未发布、未部署。

- GitHub master 与本地 origin/master 均为 0f3b79040fb8bf0a7b5f32a85d7bdbfda345cb8e。Gitea 在线复核时凭据管理器未返回令牌，Git 返回 504，公开 API 返回 403。双端起点一致来自业主提供的记录。
- 草稿起点 ebb5c516c8ef8b88417be000c241f1564f060d04。[实现与测试 c2f17b5d4f2eb2151f4c42550d5c719f34537a82](https://github.com/CurioForges/Kernel/commit/c2f17b5d4f2eb2151f4c42550d5c719f34537a82)。优化版复测使用该实现。先期 debug 性能实验早于收紧代际暂存解析及增加进程测试，单独保存。
- 依据还包括业主提供的 #95 REPORT-B 与 REPORT-B-WSL-native-passthrough。未把上次样例计入本次数据。

## 实现路径与边界

[部署和迁移入口](../../current/capabilities/native-c4.md) · [ObjectHub](../../../src/services/objects.rs) · [视图生命周期](../../../src/services/objects/native.rs) · [Linux](../../../src/services/objects/native/linux.rs) · [Windows](../../../src/services/objects/native/windows.rs) · [可执行验收](../../../tests/cases/c4/native.rs)。

1. 持久化宿主从环境读取可选挂载根。Supervisor 创建每代视图，覆盖启动环境中相应的路径变量，进程树继承路径。端点接入后将暂存目录绑定到真实域和代际，启动接收前完成绑定。候选与旧代各持视图，随 ManagedProcess 退役解除绑定。进程 PID 不决定发布权限。
2. StorageObjectPut 使用原调用域和账本的源代际。只将匹配的暂存文件名映射到本代工作目录，拒绝目录穿越、符号链接及其他代际工作目录。旧暂存解析在视图开启时先释放索引锁，避免解析到 FUSE 后递归等待同一锁。随后共用原 put 的先建索引、原子移动、失败回滚和元数据持久化。无第二个提交方法，关闭和进程退出都不发布。提交前必须关闭所有写者。未解决违反此前提的并发写入者隔离。
3. Linux 用 fuser 0.18.0 的纯 Rust 挂载接口。每次查找直接读取 ObjectHub 的 by_path 和 objects。目录前缀使用有序范围，列目录不扫描物理对象。每次 lookup 的节点固定所见文件，目录项和属性 TTL 为零。旧描述符继续使用已打开的 inode，fresh open 查询当前对象。FORGET 与 RELEASE 分开回收，最后一个 open 释放 backing。直通模式的 READ 或 WRITE 回调若被调用会报错。显式 ordinary 使用用户态偏移读写。每代一个挂载，注册、元数据、查找和 fsync 仍有成本。
4. Windows NTFS 在启动时从持久索引生成一次符号链接树。新建在原子移动前准备链接，失败移除，覆盖保留链接目标，通过 FileRenameInfoEx 替换。删除由 ObjectHub 操作。为禁止原地写，每个投影文件持有一个允许读和删除共享的保护句柄。启动成本和句柄数随对象数增加。链接树只能作为本机读取入口，不能从中重建索引。直接修改投影树、大小写碰撞、文件与目录同名以及非标准路径没有通用等价保证。未安装 WinFsp。
5. 原 ABI 2 头文件、四个存储操作、C4 逻辑引用与跨域授权未增加接口。只允许通过原 API 删除已提交对象。没有为跨域写、已发布对象任意 rename、崩溃自动提交或清理残留输出定义新语义。原 C4 没有同账户进程间 OS 沙箱保证。模型、环境、依赖与外部资产均不纳入视图。

## 功能与证据

- mounted_versions 验证标准文件创建、定位修改、fsync、暂存改名、关文件后仍不可见、拒绝其他域和错误代际提交、路径穿越、拒绝将已发布路径当暂存、列目录、拒绝直接写已发布对象、覆盖前后新旧句柄、八线程并发、退役后残留文件、重建 ObjectHub、删除。mounted_process 通过真实 Supervisor、Python ctypes 与 ABI 2 启动处理器，另起子进程写文件，显式 put，滚动切换后覆盖，再在写完未提交时退出 42。检查代际解除及重新打开内核后上个已提交版本仍在。
- Windows x64、Debian x64 ordinary 和 WSL x64 passthrough 以上两项均通过。WSL 编译制品由同架构 Debian 构建，在 WSL 的 ext4 上执行。媒体用例另由真实 FFmpeg 读已发布对象和写暂存文件，校验时长、帧数、分辨率和输出哈希。所有素材由测试生成。未使用独立产品工程或客户素材。
- Debian 6.1 请求直通时，实际挂载测试报 Unsupported / C4 FUSE_PASSTHROUGH unavailable，明确不回退。WSL 优化版 [strace 摘录](wsl-passthrough.txt) 保留 INIT、打开响应与两种 ioctl，重组被抢占的行。INIT reply 7.40、flags2 的 0x20 为 bit 37，max_stack_depth=1。对照 [Linux UAPI](https://github.com/torvalds/linux/blob/v6.18/include/uapi/linux/fuse.h) 和 [fuser 的 backing 生命周期](https://docs.rs/fuser/0.18.0/fuser/struct.BackingId.html)，32 个 0xe5/1 正返回与相同连接上 OPEN/CREATE 尾部的 0x80 和 backing_id 多重集一致，32 个 0xe5/2 返回 0。另有一次目录打开全零响应。媒体轮直通 62 次登记和释放，用户态 READ/WRITE 均 0，普通模式分别 23412/1302。首次跟踪使用 -yy，跟踪器自身在 fuse_dentry_revalidate 等待，隔离挂载卸载并终止本次连接后移除 -yy 重跑，未修改系统配置。
- [测试结果摘录](results.txt) 记录运行结果和失败。未覆盖所有挂载故障、强杀宿主后挂载点回收、跨设备、容量耗尽、长期 FD/RSS 增长、不同用户的 ACL、文件映射写、同时开写句柄进行提交，或旧代长任务一直持有句柄直到强制回收。Windows 和 WSL 均不能替代原生 Linux 直通验收。

## 六平台

| 目标 | 支持与限制 |
| --- | --- |
| Windows x86_64 | Windows 11 build 26300、NTFS、已启用开发者模式。原生路径和旧句柄通过，混用旧钩子失败。无 WinFsp 数据，未证更早系统。 |
| Windows aarch64 | 未实测。 |
| Linux x86_64 | 原生 Debian 12、6.1.0-28-amd64、ext4、root、/dev/fuse，普通模式实测。需在支持真直通的原生内核重验。 |
| Linux aarch64 | 代码依赖面向 Linux，未实测。 |
| macOS x86_64 | 无 macFUSE 后端，未实测。 |
| macOS arm64 | 无 macFUSE 后端，未实测。 |

WSL 补验证明限于 CheckpointMount、Debian 13、6.18.58.1-microsoft-standard-WSL2、CONFIG_FUSE_PASSTHROUGH=y、CAP_SYS_ADMIN、VHD 内 ext4。正式平台矩阵属于 #52。

## 性能

[测量脚本](../../../tests/cases/c4/media.py) 每场景轮换顺序各六轮。各模式读取同一已提交 backing，写入同设备的独立暂存或基线目录。96 MiB 固定内容，1 MiB readinto，写入含 fsync、stat 与删除，随机 3000 × 4 KiB 加哈希，600 次对同一文件 stat。Linux 每轮冷读前只对该 backing 使用 POSIX_FADV_DONTNEED，mincore 实测驻留页数见 JSONL。未清全局缓存，设备或宿主缓存不可控。Windows 未验证冷缓存。转码为 8 秒 1280×720、30 fps、libx264 medium、2 线程、faststart，含 ffprobe、SHA-256 与删除。Linux 输出 969c06e1d3c1fca777eb93388eda5767f03aa98986c1ef06772947bc7a7b6ae3，Windows 输出 57810794520fe8841fef8eff7ebd01d9f1bbcc961752196d05b6eb40b33baf9a，各自各模式一致。

吞吐比为原生耗时中位数除以视图耗时中位数，转码列是耗时增幅。目标为冷读 ≥95%、同步写 ≥90%、转码增幅 ≤3%。短样本波动不能解读为普遍加速。原始逐次分布、CPU 秒和 KiB 采样与表格逐行相连。

| 运行与数据 | 模式 | 冷读 | 热读 | 同步写 | 随机读 | stat | 转码增幅 |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| [windows release](windows-release-media.jsonl) | ntfs | 未测 | 96.01% | 104.31% | 98.71% | 14.31% | -1.57% |
| [debian release](debian-release-media.jsonl) | ordinary | 95.01% | 37.92% | 124.19% | 28.60% | 3.65% | +8.39% |
| [wsl release](wsl-release-media.jsonl) | ordinary | 63.13% | 46.28% | 83.46% | 8.04% | 0.46% | -0.68% |
| [wsl release](wsl-release-media.jsonl) | passthrough | 100.40% | 98.08% | 111.96% | 88.89% | 0.46% | -2.20% |
| [windows debug](windows-media.jsonl) | ntfs | 未测 | 108.91% | 110.34% | 104.00% | 14.04% | -0.57% |
| [debian debug](debian-media.jsonl) | ordinary | 110.12% | 37.82% | 83.10% | 23.01% | 2.08% | -2.23% |
| [wsl debug](wsl-media.jsonl) | ordinary | 62.96% | 44.63% | 73.57% | 7.21% | 0.40% | -0.55% |
| [wsl debug](wsl-media.jsonl) | passthrough | 94.10% | 92.59% | 105.77% | 93.15% | 0.40% | -2.81% |

Linux cpu 为客户端和子进程 CPU 增量，peak_kib 取累计自身和子进程峰值较大者，hub_cpu 与 hub_rss_kib 采自父测试进程，非整机增量。Windows 只有 Python 进程 CPU 和峰值工作集，不含 FFmpeg，宿主两列为空。热读从 #95 的 HP 样例转为真实 ObjectHub，在直通模式下未经过用户态数据回调。普通模式和直通的 stat 均需内核与守护线程交互，零 TTL 多段路径重复查找仍慢。两次测量的负载与调度不同，无法把差值单独归因于优化级别或解释 #95 的全部波动。

## 命令与依赖

Rust 1.97.1，两端 Koffi 2.16.4。Windows x86_64-pc-windows-msvc、Python 3.13.13、Node 24.13.0、Go 1.27.5、MinGW GCC 15.2、FFmpeg N-117043-g8707c8660d。Debian x86_64-unknown-linux-gnu、Python 3.11.2、Node 22.22.1、Go 1.19.8、GCC 12.2、FFmpeg 5.1.8。Debian 在独立 /opt 临时目录设置 RUSTUP_TOOLCHAIN=1.97.1、TMPDIR、GOCACHE、CARGO_PROFILE_DEV_DEBUG=0、CARGO_INCREMENTAL=0，复用 #96 同版本 Koffi 缓存。Windows 工作树安装 npm install --no-save --ignore-scripts koffi@2.16.4，Go 构建使用独立 GOCACHE。Debian 首次下载锁定依赖后离线执行。以下按平台选 python 或 python3，PLATFORM 取 windows-x86_64 或 linux-x86_64。

```sh
cargo build --locked --offline -p atelier-client
cargo build --locked --offline -p atelier-client --example domain
cargo test --locked --offline --no-fail-fast -- --test-threads=4
cargo build --locked --offline --release
python ci/github_distribution.py bundle "$PLATFORM"
python tests/ffi/distribution.py "$PLATFORM"
cargo fmt --all -- --check
rustfmt --edition 2024 --check src/services/objects/native.rs
python -X utf8 scripts/check_docs.py
```

- 两平台本地包的头文件比对、ownership、smoke、C/Go/Rust 编译、五语言域进程 sdk_e2e 3/3 及显式 rust_sdk_e2e 12/12 全部通过，默认无挂载。Windows 初次并行重链时运行包测试仍占用 domain.exe，出现 LNK1104，待结束后完整复跑通过。全库格式检查在已有 client/examples/domain.rs 等文件报差异，新模块及测试格式检查通过。未改动无关文件。
- Windows 全量 327 通过。Debian 使用 -j 2 跑全量，342 通过，2 失败。stale_parent_ipc_mode_is_not_inherited_by_unix_domain 控制连接超时后单测复跑通过。completed_durable_history_keeps_results_on_disk_without_live_identity_growth 在 child_links 比较失败，单测亦复现。轮换运行同一用例 16 对，ebb5c51 的 reliability-885421be7057ea91 通过 16 次，本版 reliability-f2f5f2c7e60eeb5b 通过 14 次。未启用挂载，原因待查。测试过程中也有构建和包验收负载，不据此断言失败原因。
- 试用配置另测。Windows 设 ATELIER_C4_MOUNT_ROOT 为工作树 tmp/mixed、ATELIER_C4_MODE=ntfs 后运行 cargo test --locked --offline --test sdk_e2e -- --test-threads=1，两项失败。Debian 使用独立目录和 ordinary，同命令两项通过。其余测试不继承这些宿主变量。

```sh
# Windows 默认 ntfs，Debian 定向设 C4_TEST_MODE=ordinary
cargo test --locked --offline -p atelier_kernel --lib mounted_ -- --ignored --skip mounted_media --test-threads=1 --nocapture
cargo test --locked --offline -p atelier_kernel --release --lib mounted_ -- --ignored --nocapture --test-threads=1
# Debian 单独的优化版、非优化版与直通探针
cargo test --locked --offline -p atelier_kernel --release --lib --no-run
C4_TEST_MODE=ordinary ./probe-release mounted_versions --ignored --nocapture
C4_TEST_MODE=ordinary ./probe-release mounted_media --ignored --nocapture
C4_TEST_MODE=passthrough ./probe mounted_versions --ignored --nocapture
cargo test --locked --offline --test lifecycle stale_parent_ipc_mode_is_not_inherited_by_unix_domain -- --test-threads=1
cargo test --locked --offline --test reliability completed_durable_history_keeps_results_on_disk_without_live_identity_growth -- --test-threads=1
```

probe 与 probe-release 分别为 Cargo 打印的 debug 和 release 内核库测试二进制副本。Windows 运行优化版三项。Debian 与 WSL 按上面各筛选器分开运行，Debian 进程用例使用 debug 版。WSL 在专用 ext4 临时目录复制优化版测试制品为 release，tests/ffi/python/atelier_sdk.py、client/c4/files.py、tests/cases/c4/media.py 按仓库结构放置，Debian 构建的 libatelier_client.so 放在 target/debug。#95 导出的 wsl-runtime.tar.gz 校验 SHA-256 7f2a8a83dcfba8f7234bec5190e4a41f214ee084cd245d5eac237828b1ade0e0 后解到该目录。仅使用其 Python、FFmpeg、ffprobe 及相应共享库。strace 6.1 来自 Debian apt download 和 dpkg-deb -x，未安装系统软件。

```sh
export TMPDIR="$PWD" PATH="$PWD/runtime/bin:$PATH"
export PYTHONHOME="$PWD/runtime" LD_LIBRARY_PATH="$PWD/runtime/lib"
./release mounted_ --ignored --skip mounted_media --nocapture --test-threads=1
LD_LIBRARY_PATH="$PWD/tools:$LD_LIBRARY_PATH" ./tools/strace -o release.trace -f -xx -s 160 -e trace=ioctl,writev ./release mounted_versions --ignored
./release mounted_media --ignored --nocapture
```

## 迁移及删除清单

1. 由产品仓库所有者清点使用 vfs://、可写已发布句柄、自动归档及 ESM loader 的调用点，确认旧文件名能在目标系统表示。先在隔离实例执行真实业务契约。业务域使用收到的逻辑引用和本代读取根，输出进入暂存目录，写完后显式 put。业务成功仍取决于处理器契约。
2. Windows 混合模式下现有 Python 解码要求 rb+，Node 测试显式 r+。NTFS 共享保护令前者 PermissionError、后者 EBUSY。移除保护会允许通过链接原地改写对象。保留旧模式作为默认。需要业主确定可写句柄迁移范围，或另有能隔离打开权限的驱动实证。未改写域、旧钩子和测试断言。
3. 本次删除清单为空。满足真实业务迁移和契约门槛后，候选删除项为 client/c4/files.py 和 files.cjs 中的拦截、自动归档及其专用跟踪代码，vfs-loader.mjs、vfs-hooks.mjs、vfs-shim.mjs，以及发行包、示例和测试中对应的装载步骤。保留逻辑引用、显式暂存、提交和跨域查询能力。当前仓库没有可同步的 SKILL.md，Skill 最终对齐归 #71。
4. 如需回退，停止试用宿主并取消原生配置，继续使用原持久库、原项目根和原客户端。未提交文件不自动转交。未改动 CI 矩阵和版本序列，草稿 PR 的 Linux 快检受现有工作流条件限制。
