# #97 C4 原生文件访问开发说明与修订实测

> 20:47 的业主决定要求以真实 WinFsp 替换下文的 Windows NTFS 投影。后续结果见 [WinFsp 施工与双平台实测](../winfsp/README.md)。

2026-12-30 · [工单和决定](https://github.com/CurioForges/Kernel/issues/97) · [草稿 PR #103](https://github.com/CurioForges/Kernel/pull/103) · [运行和迁移契约](../../../current/capabilities/native-c4.md) · [测试输出摘录](results.txt)

**结论**　原生 Windows 和 Debian 已执行本地施工验收，工作区分别 328 和 346 项通过，均无失败。WSL 的真直通达到本次三项性能目标。Debian 6.1 不支持该直通，普通 FUSE 冷读未达标。Windows 未证明冷读、所有共享模式下的覆盖或完整命名空间等价性。保留草稿，不能据此关闭 #97。未合并、发布或部署。

## 范围与版本

- 起点 `ebb5c516c8ef8b88417be000c241f1564f060d04`。初版 `c2f17b5d4f2eb2151f4c42550d5c719f34537a82` 的[历史记录](../README.md)随 `9be51971c2671d7e18a25ecf32bedd1eeba8d67b` 归档。旧版权限、目录、环境变量与暂存方案已被业主决定取代。
- 本次实现 [ebe946b6297350ee2d43f52edf61a8db0cad9dca](https://github.com/CurioForges/Kernel/commit/ebe946b6297350ee2d43f52edf61a8db0cad9dca)。[基线交接](https://github.com/CurioForges/Kernel/pull/103#issuecomment-8219497805)将双仓 master `8879d036dcad0e7932fe63cd612f54b0ead32f34` 纳入 [847235a22bf50bda7e3e5980f9d7a28440937760](https://github.com/CurioForges/Kernel/commit/847235a22bf50bda7e3e5980f9d7a28440937760)，相对原施工头只变更 11 个 lifecycle 和 transport 测试文件。交接中的双端 21 项不计入 C4 结果。
- 下面区分合并后回归、合并前发行包和施工中优化版测量。性能数据采自修订实现形成期间，之后补了真实两域 FFmpeg 和跨域直接创建探针，并将投影逻辑名检查移到恢复入口。没有将这些样本标成合并提交重新构建的性能。报告提交 SHA 见 PR。

## 实现与职责

1. [监督器](../../../../src/supervisor/mod.rs)按域进程代际创建 [View](../../../../src/services/objects/native.rs)，在进程启动时设置 CWD，在接入时绑定域名及代际，退役解除。子进程继承 CWD。参数、解释器和执行环境仍由域配置。没有用 PID 授予发布资格，没有接管绝对路径、外部资产或模型。
2. [ObjectHub](../../../../src/services/objects.rs)保有唯一索引。普通相对文件进入本代 TMP。关闭、改名和退出都不会发布。写者结束后显式 StorageObjectPut，按账本中的调用域和代际定位源，拒绝目录穿越、链接、错代和拿正式路径作 TMP。继续复用原 ID、先建索引、同卷原子替换、失败回滚和重启恢复。get 刷新实际大小和修改时间，list 使用索引。字节不经消息。
3. 新对象只能由调用域在自身名下创建。任何域均可操作已存在对象，包括原地编辑、覆盖和删除。跨域 put 在同一把锁内判断目标存在并保留创建域。无域间 ACL。原地编辑对同一文件直接生效，需要新旧版本隔离时用 TMP 和显式 put。跨平台删除使用 StorageObjectDelete。
4. 返回 owner、virtual_path、access_path 和元数据。接收方直接打开 access_path。仅在[现有 JSON Schema 校验](../../../../src/handler_contracts.rs)中给 `{"x-atelier-c4":true}` 声明的字段核对引用和 ObjectHub 索引。注册示例只校验形状。运行时测试覆盖真实物理路径字符串、被替换的 access_path 和附加的 physical_path 被逐条拒绝并给出提示，以及同一物理路径作为普通说明文字、外部模型路径和合法引用均通过。没有遍历任意字符串猜测文件归属。
5. [TMP 回收线程](../../../../src/services/objects/native/tmp.rs)以暂存树的实际普通文件为 TMP 事实，跳过链接与重解析点。启动和每分钟独立发现过期文件，默认最后一次读写后 72 小时，宿主可设 ATELIER_C4_TMP_DAYS。与提交共锁复核截止时间及占用。正式文件已移出暂存树，未提交文件跨代、重启仍能被发现。未引入第二份文件台账或要求域续期。
6. [Linux](../../../../src/services/objects/native/linux.rs)每代挂载，目录项与属性 TTL 为零，lookup 绑定所见版本。直通登记 backing，最后一个打开引用释放后撤销。普通模式执行偏移读写。上层目录 inotify 的 IN_ACCESS 批次将读时间写回 backing，写入由 mtime 反映，避免只靠 relatime 或用户态 READ 回调。FUSE 持共享文件锁，回收需取得独占锁。[Windows](../../../../src/services/objects/native/windows.rs)从索引生成 NTFS 链接，用 FileRenameInfoEx 替换，以独占打开及句柄删除保护活跃 TMP。本机通过时间戳实测，禁用或延迟访问时间更新时缺可靠的逐次读事实。

## 验收路径

- [C4 集成](../../../../tests/cases/c4/multi_process.rs)由真实受管 Python 进程 A 和 B 分别创建、互查、读写、覆盖、另起子进程读取新版本、删除并尝试以对方名义重建。核对创建者和创建时间、独立环境、相对路径及不再注入旧目录。另有[契约拒绝和恢复](../../../../tests/cases/c4/file_object.rs)、索引写入失败和改名回滚。
- [原生测试](../../../../tests/cases/c4/native.rs)中 mounted_versions 覆盖暂存定位写、同步、改名、越界和错代拒绝、打开旧版本再覆盖、新旧句柄、8 线程、退役重启和删除。mounted_process 用实际 ABI 2、监督器、两个域、子进程和未改动的 FFmpeg 打开传来的相对路径，滚动更新后再提交，下一次未提交即退出 42，重开内核核对最后的正式内容。该短输入验证文件交付，完整转码另测。
- mounted_tmp 以同一打开句柄间隔约 1.1 秒连续读取两次，检查每一次的实际时间变化，再实际写、持有旧句柄模拟过期、关闭后模拟未过期及过期，最后提交嵌套文件并重启回收遗留 TMP。collector_recovers_abandoned_tmp_by_last_use 用 73 小时前时间和近期访问时间验证默认回收线程。没有声称等待了 72 小时。三平台实际时间和回调见 [results.txt](results.txt)。

### 合并基线与发行包

| 环境 | 847235a 工作区 | 额外原生执行 | 本地包 sdk_e2e / rust_sdk_e2e |
| --- | --- | --- | --- |
| Windows x64 | 328 通过，28 忽略，C4 9/9 | NTFS mounted 3/3 | 3/3、12/12 |
| 原生 Debian x64 | 346 通过，28 忽略，C4 9/9 | ordinary 挂载 C4 9/9、mounted 3/3 | 3/3、12/12 |
| WSL x64 补验 | Debian 构建的合并头 C4 9/9 | 直通 mounted 3/3 | 未跑 |

工作区统计剔除由套件内部另起的单测试进程，忽略项未算通过。Debian 另跑 c4、lifecycle、transport 分别 9、79、8 通过，transport 2 忽略。WSL 的 mounted 使用修订施工结束时的 debug 单测制品。两端合并前本地包均核对头文件、38 个导出、ownership、smoke、五语言直接调用和域进程，包与动态库 SHA-256 见输出摘录。合并后未重新打包。发行包覆盖默认视图，不能计为五种语言均跑过直通。

施工中 Debian 首次工作区有 9 个生命周期失败，修正依赖旧 CWD 的入口和夹具后曾有 1 项注册并发测试超时，单跑及后续整组通过。两端首次完整 SDK 套件均为 11/12，删除 Node 文件解码时同时改变了异步调用边界，引发 causal 周期验证失败。保留异步调用边界、去掉解码后 Windows 单项连续三次和两端整包复测通过。历史失败及重跑结果保留。文档检查和本次原生模块、两域用例的 rustfmt 检查通过。全仓 cargo fmt --all -- --check 仍有既有格式差异，未做全库重排。

## 真直通核证

原生 Debian 主动请求 passthrough 得到 `Unsupported / C4 FUSE_PASSTHROUGH unavailable`，该次 mounted_versions 失败。明确设置 ordinary 才跑普通 FUSE。WSL 中使用实际 ObjectHub 挂载、背后文件及 Linux 内核，以下证据仅限 WSL。

- [优化版 strace 摘录](wsl-passthrough.txt)按线程重组中断行。INIT 响应 7.40，flags2 为 0x20 即 bit 37，栈深 1。逐连接对照 0xe5/1 正返回与 OPEN 或 CREATE 末尾两个小端 u32，打开标志包含 0x80，非零 backing_id 的多重集一致。33 次登记、33 个匹配响应、33 次 0xe5/2 关闭返回 0。目录打开全零响应不计。依据见 [内核 UAPI](https://github.com/torvalds/linux/blob/v6.18/include/uapi/linux/fuse.h)。
- [合并后两域实测跟踪](wsl-domains.txt)对 multi_process 再作同样核对，实际受管域测试通过，登记、响应与关闭各 12 次。
- 优化版媒体执行中直通 62 次 BACKING_OPEN 和 62 次 BACKING_DROP，用户态 READ/WRITE 为 0/0，普通模式为 23412/1302。普通模式与直通分开计数。直通仍需处理目录、元数据和同步请求。

## 性能与分布

[负载源码](../../../../tests/cases/c4/media.py)每组每模式 6 轮，轮换顺序，读取相同已提交 backing，同盘独立写。96 MiB 顺序读写，1 MiB 块，写含 fsync、stat 和删除，随机读 3000 × 4 KiB 并校验摘要，另测 600 次 stat。Linux 冷读仅对该文件 POSIX_FADV_DONTNEED，各轮 mincore 驻留页数均为 0。没有清全局缓存或排除宿主和设备缓存。Windows 无已核证冷缓存样本。FFmpeg 输入为测试生成的 8 秒 1280×720、30 fps H.264，完整转码 libx264 medium、2 线程、faststart，计入 ffprobe、SHA-256 和删除。每轮核对 240 帧、尺寸、时长和本平台各模式摘要一致。未用外部客户素材。

读取、写入、随机读及 stat 取原生耗时中位数除以视图中位数。转码增幅取视图中位数除以原生中位数减一。冷读目标 ≥95%，同步写 ≥90%，转码增幅 ≤3%。下表链接共 360 行原始样本。Windows 合并行按每模式 18 次原始观测重算。

| 实测 | 模式 | 冷读 | 热读 | 同步写 | 随机读 | stat | 转码增幅 |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| [windows-1](windows-1.jsonl) | ntfs | 未测 | 88.32% | 101.75% | 104.43% | 8.31% | +6.19% |
| [windows-2](windows-2.jsonl) | ntfs | 未测 | 94.84% | 115.10% | 100.48% | 8.11% | -4.10% |
| [windows-3](windows-3.jsonl) | ntfs | 未测 | 94.87% | 94.28% | 93.99% | 6.63% | +2.04% |
| [debian](debian.jsonl) | ordinary | 91.77% | 34.53% | 90.42% | 30.28% | 3.97% | -0.64% |
| [wsl](wsl.jsonl) | ordinary | 72.37% | 40.05% | 74.50% | 7.33% | 0.40% | +0.54% |
| [wsl](wsl.jsonl) | passthrough | 97.19% | 99.68% | 111.37% | 92.20% | 0.35% | -4.05% |
| Windows 合并 | ntfs | 未测 | 98.80% | 112.17% | 99.82% | 7.55% | +0.88% |

- Windows 首组转码 +6.19% 未达标，后两组同一优化版重复执行。合并中位数达标不能消除首组偏差。Debian 普通模式冷读未达标。WSL 普通模式冷读与同步写未达标。WSL 直通三项中位数达标。
- #95 直通热读 74.8%、转码 +4.2%。本轮 WSL 热读原生 10.31 ms、直通 10.35 ms、普通模式 25.75 ms。直通绕开数据回调，600 次 stat 仍从约 1.17 ms 增至 338.48 ms，零 TTL 路径查找代价明显。转码原生范围 2.226–3.539 s，普通 2.234–7.565 s，直通 2.139–4.099 s。短样本存在调度波动，负数和超过 100% 不宜解释为持续加速，尚不能将与 #95 的差异归因于单一改动。
- WSL 转码客户端及子进程 CPU 中位数按原生、普通、直通依次为 6.500、6.725、6.576 秒，峰值 317536 KiB。Debian 原生和普通分别 9.884、9.919 秒，峰值 303912 KiB。Linux peak_kib 是自身和子进程累计峰值的较大者，另记录测试宿主 CPU 差和 RSS 样点。Windows 仅 Python CPU 和峰值工作集，三组峰值最高 29760 KiB，未计 FFmpeg 进程和宿主。均非整机内存差。

## 环境与复现

- Windows 11 build 26300 x86_64-pc-windows-msvc，NTFS，开发者模式，DisableLastAccess=2，Rust 1.97.1、Python 3.13.13、Node 24.13.0、Go 1.27.5、MinGW GCC 15.2、FFmpeg N-117043-g8707c8660d-20240915。工作树用 `npm install --no-save --ignore-scripts koffi@2.16.4` 和独立 GOCACHE。使用本机普通进程权限，未安装 WinFsp。
- 原生 Debian 12 x86_64-unknown-linux-gnu，6.1.0-28-amd64、ext4、root、/dev/fuse。Rust 1.97.1、Python 3.11.2、Node 22.22.1、Go 1.19.8、GCC 12.2、FFmpeg 5.1.8、同版本 Koffi 缓存。源码用 `git archive --format=tar -o tmp/run3/head.tar HEAD` 传到独立 /opt 工作目录。设置 RUSTUP_TOOLCHAIN=1.97.1、TMPDIR、GOCACHE、CARGO_PROFILE_DEV_DEBUG=0 和 CARGO_INCREMENTAL=0。首次取得锁定依赖后离线构建。
- WSL2 CheckpointMount Debian 13 x64，6.18.58.1-microsoft-standard-WSL2、CONFIG_FUSE_PASSTHROUGH=y、CAP_SYS_ADMIN、/dev/fuse、VHD 内 ext4。复用 #95 的隔离运行环境与 FFmpeg 5.1.8，复制本次 Debian 同架构测试二进制、libatelier_client.so、Python FFI 适配器及 media.py 到 WSL 临时目录。C4 集成二进制编入 Debian 的源码目录，补验时把适配器置于临时 Python 运行库并指定 ATELIER_CLIENT，在临时目录设置 TMPDIR、PYTHONHOME、PATH 与 LD_LIBRARY_PATH。未设置全机文件监控或调整系统权限。

两端按平台分别使用 python 或 python3，PLATFORM 为 windows-x86_64 或 linux-x86_64。各模式在各自环境独立执行。Windows 的 mounted 直接使用默认 NTFS，Debian 工作区命令增加 `-j 2`。输出保留在[摘录](results.txt)，省去临时目录、预检噪声和重复成功行。

```sh
cargo build --locked --offline -p atelier-client
cargo build --locked --offline -p atelier-client --example domain
cargo test --locked --offline --workspace --no-fail-fast -- --test-threads=4
cargo test --locked --offline -p atelier_kernel --lib mounted_ -- --ignored --skip mounted_media --test-threads=1 --nocapture
cargo test --release --locked --offline -p atelier_kernel --lib mounted_ -- --ignored --test-threads=1 --nocapture
cargo build --release --locked --offline
python ci/github_distribution.py bundle "$PLATFORM"
python tests/ffi/distribution.py "$PLATFORM"
rustfmt --edition 2024 --check src/services/objects/native.rs tests/cases/c4/multi_process.rs
python -X utf8 scripts/check_docs.py
```

Debian 特定命令。未设 C4_TEST_MODE 时 mounted_versions 请求真直通。普通模式的媒体和功能测试分别运行。

```sh
cargo test --locked --offline --test c4 --test lifecycle --test transport --no-fail-fast -- --test-threads=4
cargo test --locked --offline -p atelier_kernel --lib mounted_versions -- --ignored --nocapture
ATELIER_C4_MODE=ordinary cargo test --locked --offline --test c4 -- --test-threads=2
C4_TEST_MODE=ordinary cargo test --locked --offline -p atelier_kernel --lib mounted_ -- --ignored --skip mounted_media --test-threads=1 --nocapture
C4_TEST_MODE=ordinary cargo test --locked --offline --release -p atelier_kernel --lib mounted_media -- --ignored --nocapture
```

WSL 运行制品名 release 为优化版单测，finalprobe 为后续 debug 单测，c4 为合并后的集成测试。跟踪用 strace 6.1，不使用会额外解析挂载路径的 -yy。

```sh
./release mounted_ --ignored --skip mounted_media --nocapture --test-threads=1
./release mounted_media --ignored --nocapture
./finalprobe mounted_ --skip mounted_media --test-threads=1 --ignored --nocapture
./tools/strace -o release.trace -f -xx -s 160 -e trace=ioctl,writev ./release mounted_versions --ignored
export ATELIER_CLIENT=$PWD/target/debug/libatelier_client.so ATELIER_C4_MODE=passthrough
./c4 --test-threads=1
./tools/strace -o c4.trace -f -xx -s 160 -e trace=ioctl,writev ./c4 multi_process --test-threads=1
```

## 部署、迁移及删除清单

1. 保持物理根与 TMP 同卷。宿主可设 ATELIER_C4_MOUNT_ROOT 和 ATELIER_C4_MODE。Linux 配置挂载根后默认 passthrough，上游起点为内核 6.9、FUSE 7.40，还需实际内核支持、权限和 backing ioctl。采用纯 Rust fuser 0.18，不依赖 libfuse 链接。普通模式需显式选 ordinary。均未配置时为本地链接视图。启用直通后协商失败会报告，未隐式降级。Windows 选 ntfs，需要文件链接创建能力和 FileRenameInfoEx。详见[部署约束](../../../current/capabilities/native-c4.md)。
2. 切换前停止旧域并保存索引和对应物理树，清点旧逻辑名的大小写、保留名和目录前缀冲突。启动配置移除 working_dir，脚本入口改成独立可解析路径。旧持久化启动记录恢复时忽略该字段。输出用相对 TMP，写者关闭后显式提交，按 owner 和 virtual_path 重新获取历史引用。只在公开文件字段声明 x-atelier-c4，接收方直接用 access_path。回退需配套恢复旧客户端、配置、内核及匹配的存储快照。
3. ABI 2 导出签名和生成头未增加接口。atelier_new_staging_file 返回相对 TMP，atelier_put_object 显式发布，atelier_file_reference 改为获取现有对象。同步更新 ABI 自描述、协议、CLI、构建打包和 FFI 夹具。删除对外 physical_path、旧目录变量注入、基于创建者的跨域操作限制、隐式关文件发布、路径转换及文件拦截缓存。保留内部存储路径和显式 get/list/put/delete。
4. 在本仓两域原生访问和契约验证后移除 client/c4 下 files.py、files.cjs、vfs-hooks.mjs、vfs-loader.mjs、vfs-shim.mjs 及发行复制步骤。没有修改独立产品域或迁移其数据。仓库内没有 SKILL.md，最终 Skill 和文档对齐属 #71。

## 未解决与未验证

| 平台 | 当前边界 |
| --- | --- |
| Windows x64 | 本机同句柄两次读取及写入均续期。访问时间关闭或延迟未解决。允许删除共享的旧句柄验证过原子替换。Python 默认 CRT 读句柄会导致系统错误 32，验证旧内容和 TMP 保留，关句柄后重试成功。NTFS 探针可在其他域投影目录直接创建未索引名称，已在夹具内清理。ObjectHub 拒绝以他域名义创建正式对象。直接删链接也无法完成权威删除。未证 WinFsp 等价、冷读或最低 Windows 版本。 |
| Linux x64 | Debian 6.1 仅普通挂载成功，跨域直接创建返回 EROFS。需支持直通的原生内核重验。未测无特权 helper、映射读写、inotify 队列溢出、新建嵌套目录安装监听时的竞态。Unix 链接模式活跃代际的回收会推迟到退役。 |
| Windows ARM64 | 未运行。 |
| Linux ARM64 | 未运行。 |
| macOS x64 | 未运行，未交付 macFUSE 驱动实现或等价性证据。 |
| macOS arm64 | 未运行，未核证真实读续期。 |

其他未测项包括同时持写句柄提交、跨卷、磁盘耗尽、长时间 FD 和 RSS 趋势、宿主强杀后遗留挂载清理。正式平台矩阵依 #52，ARM 按可分配资源补测。独立产品迁移、发版、部署均不在此次施工中。
