# WinFsp 同步写入分层定位

2026-12-30，HUR Windows 11 x64、WinFsp 2.2.26323、NTFS，目标实现 `bfc6954041574ff14cc40a861b363dece65d8114`。这是隔离实验，不改正式运行时代码，不碰生产文件。

## 实验方法及可复现性

沿用真实 `mounted_media` Rust 测试所创建的 ObjectHub/WinFsp 挂载、相同 96 MiB 合成字节及相同物理磁盘。第一轮使用此前已有的 release 测试二进制 `atelier_kernel-e447a576f17c969d.exe`，SHA256 `3ED7543559C38A0726B603B28BA6D9E57370749642E219FD1233C4BBC68DB000`，把本目录 `write_phase_probe.py` 另存为隔离工作目录的 `tests/cases/c4/media.py`，从该目录执行 `...exe mounted_media --ignored --nocapture`。二进制不改、源码不改，实际挂载，1 MiB/64 KiB/4 MiB 三种粒度，每种五模式 × 六轮交错顺序，共90条。

第二轮使用 `git archive bfc6954` 解包另一工作目录，在测试专用编译下应用 `test-only-callback-instrumentation.patch`、同样替换实验脚本，`cargo test --locked --offline --release -p atelier_kernel --lib mounted_media -- --ignored --nocapture`；独立目标目录，真实驱动相同。计时仅加入 `#[cfg(test)]` 的计数/Instant，close 输出每个目标句柄累计值。另有90客户端样本及36实际 WinFsp 写回调句柄记录。两轮均真实测试 PASS，96 MiB 长度检查；最终同一正式对象通过原生物理句柄和挂载访问 SHA256 一致 `1371536e9bd256121566cb110e6c4fb45706a2d946c0d991ef13fa2088acc920`。

控制：native 创建 TMP 等同普通文件，winfsp 通过实际挂载创建 TMP，native-meta 在每次原生写入后直接使用 SetFileTime/GetFileInformationByHandle，native-published 与 winfsp-published 对同一合成正式对象原地写入（没有 TMP touch）。所有模式按轮交错、每次调用同等数据、每文件一个 fsync，不改变用户数据，不人为改变系统缓存或配置。

## 结果

未加插桩的1 MiB原生/WinFsp整条文件生命周期中位数77.91/88.08ms；逐对增量写入 +10.91ms、fsync +1.23ms、写后 stat +7.79ms、创建 +1.15ms、关闭 +0.53ms、删除 -9.29ms。64 KiB 时写入逐对增量 +66.68ms，fsync +2.66ms；4 MiB 写入逐对 +6.97ms。原 benchmark 的 write 指标包含创建→写入→fsync→close→stat→删除，并非 fsync 独立性能。逐对中位数不应直接相加当作整轮中位数。

插桩轮每 96 MiB TMP 的中位数（ms）：

| 粒度 | 实际回调 | seek_write | touch | h.info | 外部写入残差 | 端到端写入 | 底层 sync_all | flush 外部残差 | stat |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 MiB | 96 | 32.319 | 2.121 | 0.519 | 9.297 | 44.919 | 41.925 | 0.081 | 8.876 |
| 64 KiB | 1536 | 38.282 | 21.304 | 6.343 | 33.585 | 99.514 | 31.763 | 0.051 | 9.010 |
| 4 MiB | 24 | 30.419 | 0.707 | 0.162 | 6.166 | 37.301 | 34.609 | 0.071 | 8.051 |

正式对象在64 KiB 时 touch仅0.042ms、h.info 6.412ms、外部残差32.048ms、总写入68.985ms；原生人工时间与 metadata 查询同粒度时间18.901/6.728ms，支持 TMP 额外元数据写入的因果解释。底层 sync_all 与客户端 fsync 的差额扣除 flush h.info 后小于0.1ms，不是主瓶颈。回调外残差包括WinFsp/OS请求与调度、Python调用及计时开销等，不能全归为单一函数。未对 stat 内部子过程独立插桩，暂不判定其具体原因。

优化目标：减少每次请求的重复元数据访问与不必要的往返；保留准确 TMP 最新读写时间、活跃句柄保护、正式对象权威、原子替换和持久性，不降低同步语义；不要求业务域为了测试修改其标准文件操作。尚未实施产品性能优化，待下一施工窗口。

## 原始证据

- [无插桩客户端时序数据](phases.jsonl)
- [插桩客户端时序数据](profile-client.jsonl)
- [真实回调分解](callbacks.jsonl)
- [实验脚本](write_phase_probe.py)
- [仅测试插桩差异](test-only-callback-instrumentation.patch)
