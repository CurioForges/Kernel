# #97 真实挂载收尾与验收

[业主 21:29 决定](https://github.com/CurioForges/Kernel/issues/97#issuecomment-8222454674) · [性能决定](https://github.com/CurioForges/Kernel/issues/97#issuecomment-8222404454) · [草稿 PR #103](https://github.com/CurioForges/Kernel/pull/103)

基线沿用双仓主干 `8879d036dcad0e7932fe63cd612f54b0ead32f34`。续作起点 `106846d7e46fd5e2d4dfefa204244a230c669e59`，本次实现 `83c1c98922d0a519bfb2b9bee0819877b12ea7d5`。既有 WinFsp 开发、签名 MSI、管理员安装与性能记录见[上轮验收](../winfsp/README.md)。本报告的原始输出摘录和独立 WSL 跟踪随报告提交。

## 修改与删除

- 删除 Unix 符号链接兼容视图及 `links` 模式。删除共享投影树初始化、发布时创建与回滚链接、删除对象时清理链接、退役时删除别名及活跃链接视图的 TMP 回收例外。物理暂存的链接和重解析点检查仍负责防止越界。
- Linux 无配置时使用真实 FUSE。默认 `auto` 首先协商协议能力，实际 backing 注册成功才返回 FOPEN_PASSTHROUGH。若内核未声明该能力，或当前凭据、底层文件系统或设备明确不支持 backing 注册，同一 FUSE 挂载使用普通数据回调。其他 I/O 错误继续返回。显式 `ordinary` 固定普通 FUSE，显式 `passthrough` 在能力不足时报告错误。
- Windows 默认真实 WinFsp。保留首次缺失时读取随包官方签名 MSI、摘要校验、系统管理员授权、已安装复用和正常运行仅检查依赖。模式只接受 `winfsp` 或默认值。
- 各平台共用 `--init` 的实际挂载与写读删验证。失败时不生成示例。Linux 报告路径、OS 原因以及 FUSE 设备和挂载权限要求。缺少原生实现的平台直接报告不支持。持久宿主启动读取同一配置，实际为每代受管域挂载并设置 CWD。
- ObjectHub 仍是唯一索引。显式提交、当前代际、创建域归属、已有对象跨域操作、原子替换、新旧句柄、Schema 字段校验及 TMP 三天和真实读写续期的契约沿用。未改变产品域或 SDK ABI。
- Linux 回归首轮暴露了真实挂载退役时的 `EBUSY`。FUSE 工作线程继续持有 ObjectHub，两个关闭后立即打开数据库的用例收到所有权争用。修复让回调按需借用 ObjectHub，并在退役卸载遇到已固定的目录句柄时中止该 FUSE 连接、脱离挂载路径。新增持有句柄直到退役的用例。两个原失败用例复跑 2/2。首轮另有一项内存账本计数断言失败，最终可靠性组通过，未改账本实现。
- Linux GitHub 跑法补充 FUSE 设备与 helper，Gitea 自有 runner 先核对条件。macOS 构建检查预期的不支持回执，明确省略受管域验收。现行文档删去链接模式用法，历史报告保留当时的实现及结论。[现行部署契约](../../../current/capabilities/native-c4.md)

升级时停止旧域，保留原项目根和 ObjectHub 数据库。移除曾使用的链接模式设置，也可显式指定 Linux `auto`。确认挂载根可用后执行 `--init` 并启动。无需重新导入现有正式对象。本次未删除宿主已有的业务数据或旧目录。

## 实际结果

| 环境 | 工作区 | 实际入口和 C4 专项 |
| --- | --- | --- |
| Windows 11 x64 26300，WinFsp 2.2.26323 | 329 通过，0 失败，28 忽略 | release CLI smoke 通过，已安装复用。原生挂载、回收和安装包校验 5/5。本地发行包五语言域进程 3/3、完整契约 12/12。 |
| 原生 Debian 12 x64，6.1.0-28-amd64，ext4 | 346 通过，0 失败，29 忽略 | 默认 C4 集成 9/9、FUSE 挂载 4/4、故障修复复跑 2/2。CLI smoke 通过。 |
| WSL2 CheckpointMount x64，6.18.58.1，ext4 | 单独补验 | 默认挂载 4/4，含两真实进程与未修改 FFmpeg、TMP、版本和退役。 |

[测试输出](results.txt)保留通过、失败与重跑。统计排除被父用例启动的子测试。两端 smoke 运行从 `--init` 到 `--check`，随后启动控制宿主、attach、检查 Active、实际调用、重启并恢复。Windows 续期回调计数读 8→9→10，写 7→9（包含截断），外域正式目录直接创建报错 5。Debian 无模式设置时 FUSE INIT 未声明直通，实际普通 READ/WRITE 回调非零，外域正式目录直接创建返回 EROFS。另以 nobody 通过 fusermount3 完成 Debian 初始化。

Debian 的显式直通在 6.1 返回 Unsupported。已移除的模式在 Linux 和 Windows 都被拒绝。无效挂载根返回 OS 错误 17。用私有挂载命名空间将 /dev/null 临时覆盖至该命名空间的 /dev/fuse，真实 mount() 返回 EINVAL，初始化报告依赖并拒绝生成示例。宿主设备不受影响。

WSL 同一默认模式核实真实直通。[`--init` 跟踪](init-final.txt)的 INIT 7.40、flags2 0x20、栈深 1 及 2 次 backing 登记、FOPEN_PASSTHROUGH 和关闭均匹配。[版本测试](wsl-final.txt)登记、打开响应和关闭各 33 次，各连接返回的 backing_id 一致。挂载专项用户态 READ 与 WRITE 均为零。依据见 [Linux UAPI](https://github.com/torvalds/linux/blob/v6.18/include/uapi/linux/fuse.h) 和 [backing 实现](https://github.com/torvalds/linux/blob/v6.18/fs/fuse/backing.c)。WSL 结果单列。

## 性能

原目标和逐次实测保留。21:27 业主将其作为报告指标。本轮只改真实挂载选择及正确性，未重跑性能，不将下表当成当前提交的新跑分。[WinFsp 与同源码原生 Debian 数据](../winfsp/README.md) · [前次 WSL 媒体数据](../revised/README.md)

| 已有实测 | 冷读 | fsync 写 | FFmpeg 增幅 |
| --- | ---: | ---: | ---: |
| WinFsp 三组合并 | 未测 | 78.70% | +4.77% |
| Debian 6.1 普通 FUSE | 100.49% | 96.79% | −0.17% |
| WSL 真直通 | 97.19% | 111.37% | −4.05% |

## 命令与依赖

Windows 使用 Rust 1.97.1 MSVC、Python 3.13.13、Node 24 和已安装 WinFsp。开发构建 libclang 18.1.1、Koffi 2.16.4，五语言包验证使用现有 C、Go 和 Rust 工具链。release 产物和包在工作区本地使用。

```powershell
cargo build --locked --offline -p atelier-client --example domain
cargo test --locked --offline --workspace --no-fail-fast -- --test-threads=4
cargo build --locked --offline --release
python -X utf8 scripts/smoke_runtime.py target/release/atelier-kernel.exe
cargo test --locked --offline -p atelier_kernel --lib services::objects::native:: -- --include-ignored --skip mounted_media --test-threads=1 --nocapture
python -X utf8 ci/github_distribution.py bundle windows-x86_64
python -X utf8 tests/ffi/distribution.py windows-x86_64
```

Debian 12 为原生宿主，Rust 1.97.1、Python 3.11.2、Node 22.22.1、Go 1.19.8、FFmpeg 5.1.8、/dev/fuse、fusermount3。源码以受控文件清单传送到独立 /opt 目录，核对归档中 189 个源码、测试及工作流文件与 83c1c98 对应内容一致。构建缓存与源码分离。用私有 mount namespace 复跑工作区，避免故障注入中强杀子内核在宿主命名空间遗留夹具挂载。

```sh
cargo build --locked --offline -p atelier-client
cargo build --locked --offline -p atelier-client --example domain
cargo build --locked --offline -j 3 --bin atelier-kernel
unshare --mount --propagation private env -u ATELIER_C4_MODE -u ATELIER_C4_MOUNT_ROOT python3 scripts/smoke_runtime.py target/debug/atelier-kernel
env -u ATELIER_C4_MODE -u ATELIER_C4_MOUNT_ROOT cargo test --locked --offline --test c4 -- --test-threads=2
unshare --mount --propagation private cargo test --locked --offline -j 3 -p atelier_kernel --lib mounted_ -- --ignored --skip mounted_media --test-threads=1 --nocapture
unshare --mount --propagation private cargo test --locked --offline -j 3 --test lifecycle -- diagnostics::lifecycle_receipts_and_logger_correlate_faults_after_detach environment::rolling_update_and_recovery_use_the_last_committed_spec --test-threads=1
unshare --mount --propagation private cargo test --locked --offline -j 3 --workspace --no-fail-fast -- --test-threads=4
ATELIER_C4_MODE=passthrough target/debug/atelier-kernel --init requires-direct
ATELIER_C4_MODE=links target/debug/atelier-kernel --init removed-mode
touch not-a-mount-directory
ATELIER_C4_MOUNT_ROOT="$PWD/not-a-mount-directory" target/debug/atelier-kernel --init invalid-root
```

WSL 复用 #95 的隔离运行库、strace 6.1 和当前 Debian 同源码构建制品，unset 两个 C4 宿主变量及 C4_TEST_MODE。

```sh
./probe-final mounted_ --ignored --skip mounted_media --nocapture --test-threads=1
./tools/strace -o wsl-final.trace -f -xx -s 160 -e trace=ioctl,writev ./probe-final mounted_versions --ignored
./tools/strace -o init-final.trace -f -xx -s 160 -e trace=ioctl,writev ./target/debug/atelier-kernel --init demo-final
```

此外运行 `python -X utf8 scripts/check_docs.py`、针对变更模块的 rustfmt 检查和 `git diff --check`。四个变更工作流经 PyYAML 解析。

## 未验证范围

未实跑干净 Windows 由内核首次触发 UAC 安装，HUR 实际安装和签名证据见前次报告。Windows 冷读、内存映射、长期资源趋势、Linux backing 注册错误的各个能力分支、宿主被 SIGKILL 后自动清理所有挂载、原生 Debian 真直通、ARM、macOS 实机及远程 CI 均未核证。macOS 和其他缺少后端的平台保留明确不支持结果。正式矩阵归 #52。PR 保持草稿。
