# C4 原生文件访问

![C4 原生挂载：域本地 TMP 显式提交为正式对象，接收域使用相对路径，替换与退役时旧打开句柄保留原版本。](../figures/c4-zh.svg)

图例：橙色 TMP 与绿色正式对象区分生命周期，箭头为文件访问或提交方向。源码：[ObjectHub](../../../src/services/objects.rs)、[原生挂载](../../../src/services/objects/native.rs)、[Linux](../../../src/services/objects/native/linux.rs)、[Windows](../../../src/services/objects/native/windows.rs)、[TMP 回收](../../../src/services/objects/native/tmp.rs)。

## 域使用约定

监督器将每个进程代际的启动工作目录固定在自己的 C4 根。子进程继承工作目录。配置解释器、脚本、依赖、模型和外部资产时使用独立可解析的路径。域规格不再接受 `working_dir`。内核不拦截绝对路径或禁止进程主动切换目录。

1. 直接创建相对文件，例如 `clip.mp4`。可以交给未修改的 FFmpeg 和标准文件 API。普通工作文件属于 TMP。根下的 `objects` 用于访问正式对象。
2. 等写入者完成、关闭写句柄，向 `kernel.storage` 发送 `StorageObjectPut`，参数为 `{"virtual_path":"output/clip.mp4","staging_path":"clip.mp4"}`。收到 Completed 后传递返回的文件对象。关闭、改名和进程结束均不会提交。超时按[未知结果规则](../protocol/SDK_CONTRACT.md#completed-and-producer-authority)处理。
3. 用 `{"x-atelier-c4":true}` 在公开 JSON Schema 声明文件字段。接收域将字段内的 `access_path` 直接交给文件 API。内核按创建域和逻辑名生成标准相对路径 `objects/<owner>/<virtual_path>`。域无需解析它；该路径不是宿主真实物理路径。普通文本、外部路径或未声明字段不参加引用校验。文件对象只含逻辑标识、访问路径和元数据。
4. 各域可用 get、list、delete 指定已有对象的 `owner`。原地编辑直接作用于现有文件。原子替换先在调用域写 TMP，再给 put 添加目标 `owner`。若目标已删除，只允许在调用域创建新对象。跨平台删除统一使用 `StorageObjectDelete`。
5. 新建、读取或写入 TMP 后重新计算寿命，默认 3 天（72 小时）。内核独立线程启动时和每分钟遍历暂存树，过期才在与提交共用的锁下重新确认并回收。启动时同时覆盖退役代际和旧版暂存。正式对象不在回收树中，不设 TTL。新代不继承旧代的提交能力。

## 配置与部署

宿主变量 `ATELIER_C4_MOUNT_ROOT` 指定挂载根，运行时默认用项目根的 `.views`。`ATELIER_C4_MODE` 选择下表模式；`ATELIER_C4_TMP_DAYS` 可按整天更改 TMP 寿命。宿主配置不注入受管进程。请将挂载根设在暂存树之外。`--init` 创建实际挂载，验证写入、读取和删除，成功后生成示例。配置错误、缺少挂载依赖或权限、挂载或文件操作失败时会给出错误。

| 平台和取值 | 依赖与模式 |
| --- | --- |
| Linux x86_64 默认 `auto` | 使用真实 FUSE。若内核协商提供 FUSE_PASSTHROUGH，且实际 backing 注册成功，文件打开走直通。内核缺该能力或 backing 不支持注册时使用同一挂载的普通 FUSE 数据回调。需 /dev/fuse 和挂载权限。非特权运行需要 fusermount3。 |
| Linux x86_64 显式 `passthrough` 或 `ordinary` | `passthrough` 要求实际直通，能力协商或 backing 注册失败会报错。协议起点为 [Linux 6.9 UAPI 7.40](https://github.com/torvalds/linux/blob/v6.9/include/uapi/linux/fuse.h)，还需 CONFIG_FUSE_PASSTHROUGH、支持的 backing 文件系统与 [CAP_SYS_ADMIN](https://github.com/torvalds/linux/blob/v6.18/Documentation/filesystems/fuse/fuse-passthrough.rst)。`ordinary` 固定使用用户态数据回调。 |
| Windows x86_64 默认 `winfsp` | 必须具备 [WinFsp](https://winfsp.dev/rel/) 2.1 以上的 2.x 运行库和驱动。本机实测 2.2.26323、Windows 11 x64 build 26300、NTFS 挂载父目录和 [FileRenameInfoEx](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/ntifs/ns-ntifs-_file_rename_information)。最低可用 Windows 版本未核证。Windows ARM64 不属于适配目标。 |
| Windows x86_64 可选 `winfsp-mountmgr` | 保持 C4 原生目录挂载，通过 Windows Mount Manager 注册卷；显式设置 `ATELIER_C4_MODE=winfsp-mountmgr`；通过系统管理员已授权的 WinFsp 驱动设置或管理员启动注册卷。让 `Path.resolve()`、`canonicalize()` 等需要规范卷路径的标准 API 可用；权限不足直接报错，不隐式降级、不自动提权。无需盘符，也不改业务域相对路径。 |
| Linux ARM64 | 仅可用资源下的补充验证；实际 FUSE 能力与制品须单独核实，不阻塞正式发布。 |
| macOS 全架构、Windows ARM64 | 不属于适配、测试及发布目标，不提供当前版本安装承诺。源码中 macOS 无真实 C4 后端。 |

## Windows 一次性初始化

[WinFsp - Windows File System Proxy, Copyright (C) Bill Zissimopoulos](https://github.com/winfsp/winfsp)

1. 在解压的完整 Windows 包中运行 `atelier-kernel.exe --init ./demo`。若已安装，内核按系统注册位置载入对应架构的 DLL，检查版本和驱动，不重复安装。开发构建另需可供 bindgen 使用的 libclang，运行包无需 libclang。
2. 仅当未安装时，初始化从内核程序同目录读取官方签名的 `winfsp-2.2.26323.msi`，比对编入内核的 SHA-256。打包时从官方发布页取原件、匹配固定摘要并验证 Authenticode。通过系统管理员授权仅提升 Windows Installer，安装不自动重启。源码构建可预装相应运行库或把同一 MSI 放到可执行程序旁边。
3. 初始化用真实 C4 挂载做写入、读取、删除，成功后继续生成示例。普通运行检查依赖，只在 `--init` 请求安装。若 MSI 缺失或摘要不匹配，请重新取得完整包。授权取消或 MSI 错误时按实际错误码处理。3010 表示需要重启后再初始化。已有驱动版本不兼容或挂载失败时检查系统驱动、挂载根权限和卷支持。

可选正式卷模式使用已有 WinFsp 驱动，不改变一次性安装步骤。管理员可通过 [WinFsp 官方设置](https://github.com/winfsp/winfsp/wiki/WinFsp-Registry-Settings) 中的 `MountUseMountmgrFromFSD` 允许驱动代办正式卷注册，之后以普通权限启动内核并显式选择 `winfsp-mountmgr`，业务域沿原有普通进程启动方式运行。此设置对整机 WinFsp 生效，官方不建议普遍启用；内核不会自动修改或启用它。也可在管理员终端显式选择该模式，此时受管进程可能继承内核权限。无需此兼容性时保持默认 `winfsp`。

## 平台边界与恢复

当前源码只实现 Linux FUSE 与 Windows WinFsp 原生挂载，不存在符号链接替代模式。Windows x86_64 与原生 Debian x86_64 有候选实证；正式门禁仅双 x86_64，Linux ARM64 仅可选补测；macOS 全架构和 Windows ARM64 已移出适配、测试及发布目标。见[平台范围](../release/README.md#platform-support)。

- Linux FUSE 每次查找从 ObjectHub 解析正式名称。零缓存有效期保证新打开重新解析，已打开的文件持有原版本。域代际退役时先解除挂载名称；若仍有打开的句柄，退役不等待其关闭，既有正式文件读句柄仍持有原内容，最后引用释放后原 FUSE 会话退出。普通用户与 root 遵循相同语义。直通使用 backing 注册和 FOPEN_PASSTHROUGH。TMP 在上层目录使用 inotify 读取事件显式持久化访问时间，结合写入修改时间及打开期间的共享锁。未验证映射访问、事件队列溢出和新子目录安装监听期间的竞态。
- Windows 每代 WinFsp 挂载按打开句柄持有版本，底层文件允许删除共享。普通 Python 读句柄仍打开时可显式覆盖，旧句柄保持原内容。正式目录不能直接创建未提交文件。通过文件 API 删除正式文件时回调 ObjectHub。TMP 的实际读写回调显式将使用时间写回文件，回收以独占打开和按句柄删除保护活跃文件。未验证内存映射或系统禁用访问时间自动更新的整机配置。
- ObjectHub 先记新索引再移动，失败报告移除或保留的索引状态。提交要求源和目标在同一卷。get 按文件实际大小和修改时间刷新元数据，list 读持久索引。进程异常退出后 TMP 仍受管理。关停宿主前等待所有域退出，核实没有遗留挂载再处理挂载目录。
- 更新前将入口脚本改成绝对路径并移除旧目录配置。恢复旧索引时忽略已持久化的旧启动目录，内核不猜测哪些命令参数指代文件。将旧引用迁移为按原创建域和逻辑名 get 的结果。移除语言钩子、ESM 装载、关闭即提交和物理路径缓存。同步更新客户端和宿主，见 [C ABI](../protocol/CLIENT_ABI.md#c4)。独立产品仓库须分别迁移和验收。
