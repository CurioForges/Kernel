# #97 WinFsp 原生挂载施工与验收记录

> 后续已按业主 21:29 决定移除 Unix 链接兼容视图，见[真实挂载收尾与复验](../native-only/README.md)。下面保留本轮的历史实现和实测。

2026-12-30 · [原工单](https://github.com/CurioForges/Kernel/issues/97) · [PR103](https://github.com/CurioForges/Kernel/pull/103) · [20:47 业主最新决策](https://github.com/CurioForges/Kernel/issues/97#issuecomment-8221339934) · [公开使用契约](../../../current/capabilities/native-c4.md)

**当前状态（施工收尾，尚未完成正式验收）**：6.3 已完成真实 WinFsp 实现并本地提交 `bfc6954041574ff14cc40a861b363dece65d8114`（树 `1e79287ebd1489b2bd263aff79b031a325458d90`），父提交 `82adac4`，基线含双主干 `8879d036`。21:11 额度中断，Dot 接手续验与证据保全，不更改产品源码。按业主21:13决定，下一恢复窗口可用6.2收尾。21:27同头Debian复验完成，性能已按业主决定降为报告项。保留草稿，不合并、发布或部署。

## 实际实现及删除清单

- Windows 使用真正 WinFsp 每代目录挂载，不再接受 Windows `ntfs` 或 `links` 投影。各语言与 FFmpeg 走标准文件 API，访问正式对象从 ObjectHub 唯一索引解析，打开的 backing handle 固定旧版本；真实跨域查询、读取、修改、覆盖和删除，禁止在正式投影目录直接新建未提交文件，TMP 显式提交与创建者归属不变。已安装驱动复用，缺失时 `--init` 使用随发行包的固定摘要、官方签名 MSI，经系统管理员授权安装并验证真实挂载。正常启动检查依赖，不自动安装。开发库依赖仅针对构建，Windows 发布包包含官方 MSI。
- `src/services/objects/native/windows.rs` 新增真实 WinFsp `FileSystemContext` 实现；`native.rs` 归约 Windows 的共享链接路径，Linux/Windows 共用 ObjectHub 正式对象查找和列举。消除 Windows 旧投影模式并保留既有跨语言 C4 钩子删除，未恢复旧 SDK/专用文件路径变量。保留 Linux FUSE/普通模式以及文档明确注明不等价的 Unix 链接兼容模式；后者不能作为完整 VFS 验收。macOS 尚无真实挂载证据；正式使用模式仍须按原工单验证。
- 更新 `ci/winfsp.json`、Windows 构建/打包工作流、`ci/github_distribution.py`、第三方许可、用户初始化/部署说明和针对性测试。未改独立业务域，不另建文件服务。

## 安装与真实行为

官方 WinFsp 2.2.26323 MSI SHA256 `36CE01F9EEDBBE6842B7FB4BEDC79D7D4F71983E8ACEB6877B46A07B331C7E19`，Authenticode Valid，发布者 NAVIMATICS LLC。业主授权 Dot 在 HUR 系统正常提升仅 Windows Installer、安装 Core + Developer，退出码0，不重启；WinFsp.Launcher Running，系统 DLL `2.2.26323.ada6de1`，头文件和 import lib 存在。安装原始日志与测试原件本地保留。

实际 Windows release 包执行 `--init` 两次，均明确复用已安装驱动，真实挂载/写/读/删、带空格的挂载根、无剩余挂载通过；旧 `ntfs` 模式拒绝，`--check` 通过。未安装 MSI 或摘要错误的独立测试通过。**内核本身从无驱动到管理员安装成功的完整分支没有在干净 Windows 上端到端执行**，不能将 Dot 的实际安装冒充这项测试；未重卸载生产主机驱动。

## 平台证据与命令

详细摘要见 [results.txt](results.txt)；Windows 构建与测试使用 Windows x64、Rust 1.97.1。Windows 工作区实际329通过、28忽略、0失败（嵌套测试夹具不重复计数）；真实 WinFsp 专项5/5、发行包五语言域进程3/3及完整契约套件12/12成功。命令：`cargo build --locked --offline -p atelier-client --example domain`；`cargo test --locked --offline --workspace --no-fail-fast -- --test-threads=4`；`cargo test --locked --offline -p atelier_kernel --lib services::objects::native:: -- --include-ignored --skip mounted_media --test-threads=1 --nocapture`；`cargo build --release --offline --locked`；`python -X utf8 ci/github_distribution.py bundle windows-x86_64`；`python -X utf8 tests/ffi/distribution.py windows-x86_64`。包 MSI 的实际 SHA 与签名二次核对。开发测试使用 libclang、本机 Python 3.13/Node24/Go及 cgo 工具链。最终 Windows tracked 产品/测试源码176/176与提交内容 CRLF 归一化后相等。

原生 Debian12 x64（6.1.0-28-amd64）、Rust1.97.1，施工过程中全量346/28忽略、0失败，ordinary integration9/9、mounted3/3，媒体对照1/1；WSL 6.18 实际真直通 mounted3/3、额外 strace1/1、backing注册/关闭及用户态 READ=0 WRITE=0，详见 [WSL 直通证据](wsl-passthrough.txt)。WSL独立记录，不代替原生Linux。Dot在补验时核实 Debian早期测试目录169/176源文件同最终提交，七个差异主要是格式、Windows 条件编译及媒体测量脚本；保留这些原证据而不冒充最终相同源码。已另行以 `git archive bfc6954` 建同头原生 Debian 独立副本，进行完整工作区、显式普通 FUSE 功能、mounted 专项及媒体补验。**21:27 最终同源码复验完成**。真实 archive commit `bfc6954041574ff14cc40a861b363dece65d8114`，原生 Debian 6.1.0-28-amd64：工作区346/28忽略/0失败，显式 `ATELIER_C4_MODE=ordinary` C4 integration 9/9，显式 `C4_TEST_MODE=ordinary` mounted 3/3、release media 1/1，均无失败。挂载报告明确 passthrough=false 并有真实 READ/WRITE 及 TMP 续期记录。命令：`cargo build --locked --offline -j 3 -p atelier-client --example domain`；`cargo test --locked --offline --workspace --no-fail-fast -j 3 -- --test-threads=3`；`ATELIER_C4_MODE=ordinary cargo test --locked --offline -j 3 --test c4 -- --test-threads=2`；`C4_TEST_MODE=ordinary cargo test --locked --offline -j 3 -p atelier_kernel --lib mounted_ -- --ignored --skip mounted_media --nocapture --test-threads=1`；`C4_TEST_MODE=ordinary cargo test --locked --offline --release -j 3 -p atelier_kernel --lib mounted_media -- --ignored --nocapture`。原始摘要与[最终媒体数据](debian-final.jsonl)已保留。

## 实测性能

96MiB 读写、相同真实合成媒体、每轮原生/挂载交错；冷读目标≥95%、同步写≥90%、完整转码增幅≤3%按原工单陈述。Windows三轮[原始记录1](windows-1.jsonl)、[2](windows-2.jsonl)、[3](windows-3.jsonl)，合计180样本；整组按各模式18个观测的耗时中位数比计算：

| 平台/模式 | 冷读 | 热读 | 同步写入整体 | 随机读 | stat | FFmpeg耗时变化 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Windows WinFsp | 未测 | 35.00% | 78.70% | 22.87% | 1.15% | +4.765% |
| Debian ordinary（预终稿） | 98.93% | 43.43% | 95.29% | 33.60% | 4.50% | +0.63% |
| Debian ordinary（最终同源码） | 100.49% | 38.37% | 96.79% | 33.46% | 4.60% | −0.17% |

WinFsp三轮同步写80.27%/81.93%/79.32%，转码−2.47%/+0.52%/+7.68%；组合目标未达，不归一化为通过。Windows第一轮 CPU 只覆盖 Python，随后两轮计入 FFmpeg 子进程及 hub 数据；三轮同输出 SHA256 `57810794520fe8841fef8eff7ebd01d9f1bbcc961752196d05b6eb40b33baf9a`。后两轮 FFmpeg 样本 CPU 中位数约4.98–5.34s，WinFsp约5.20–5.27s，子进程峰值约291MiB（约298000 KiB），采样hub工作集约12MiB，不能推断内存长期趋势。Debian早期[真实原始72样本](debian-pre-final.jsonl)，非同头最终复验；业主认为6.1普通FUSE差异为可用环境边界，不要求更新生产机或把普通模式当真直通。

### 新增 Dot 独立性能定位

[写入分层实验：原始时序、回调插桩、脚本及证据](write-profile/README.md)。180客户端样本、36真实回调句柄，均隔离合成数据。96MiB 1MiB粒度96次回调，WinFsp底层写32.3ms、TMP时间更新2.1ms、h.info 0.5ms、写入回调外残差9.3ms；底层同步41.9ms，额外flush路径约0.08ms。64KiB粒度1536次，TMP时间更新21.3ms、元数据6.3ms、回调外残差33.6ms。原测试同步写整体还包含stat及创建删除；stat独立增加约8–10ms。主要瓶颈不是实际fsync。没有通过关闭生命周期更新作弊，没有修改正式生产源码。用户要求记录真实耗时，不用性能超时判功能失败；原始性能目标与差异如实体现，是否调整验收目标由业主决定。

## 剩余工作与边界

1. 同头原生 Debian 补验通过；继续独立架构复审。Windows已安装复用、正常启动检查实际通过；干净系统首次 `--init` 安装成功/拒绝、实际 Windows ARM64/macOS 未完整验证。WSL真实证据不代替原生Linux，Linux普通模式只作环境兼容。Windows真正冷读的可控测量尚未完成；性能优化已不再作为施工要求。未验证内存映射访问及整机禁用atime更新等条件，不把明确的未验证项算PASS。
2. 真实功能验收与性能目标分别审查。Windows实际同步写/完整转码未达原目标，不能以测试全绿掩盖。[21:27 业主正式决定](https://github.com/CurioForges/Kernel/issues/97#issuecomment-8222404454)接受当前性能，原目标、差异与原始数据作为报告项，不再阻隔合并，不增加优化机制。不要为削减耗时而破坏 TMP 时间、ObjectHub、原子性或增加业务域职责。独立产品域迁移、正式矩阵及发布不在本次单轮验收。
3. 保留当前PR草稿，后续正式交付检查、独立架构复审、Ready快检以及业主合并授权仍需完成。
