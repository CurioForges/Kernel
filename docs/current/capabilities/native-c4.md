# C4 原生文件访问

## 域使用约定

监督器将每个进程代际的启动工作目录固定在自己的 C4 根。子进程继承工作目录。配置解释器、脚本、依赖、模型和外部资产时使用独立可解析的路径。域规格不再接受 `working_dir`。内核不拦截绝对路径或禁止进程主动切换目录。

1. 直接创建相对文件，例如 `clip.mp4`。可以交给未修改的 FFmpeg 和标准文件 API。普通工作文件属于 TMP。根下的 `objects` 用于访问正式对象。
2. 等写入者完成、关闭写句柄，向 `kernel.storage` 发送 `StorageObjectPut`，参数为 `{"virtual_path":"output/clip.mp4","staging_path":"clip.mp4"}`。收到 Completed 后传递返回的文件对象。关闭、改名和进程结束均不会提交。超时按[未知结果规则](../protocol/SDK_CONTRACT.md#completed-and-producer-authority)处理。
3. 用 `{"x-atelier-c4":true}` 在公开 JSON Schema 声明文件字段。接收域将字段内的 `access_path` 直接交给文件 API。内核按创建域和逻辑名生成标准相对路径。域无需解析它。普通文本、外部路径或未声明字段不参加引用校验。文件对象只含逻辑标识、访问路径和元数据。
4. 各域可用 get、list、delete 指定已有对象的 `owner`。原地编辑直接作用于现有文件。原子替换先在调用域写 TMP，再给 put 添加目标 `owner`。若目标已删除，只允许在调用域创建新对象。跨平台删除统一使用 `StorageObjectDelete`。
5. 新建、读取或写入 TMP 后重新计算寿命，默认 72 小时。内核独立线程启动时和每分钟遍历暂存树，过期才在与提交共用的锁下重新确认并回收。启动时同时覆盖退役代际和旧版暂存。正式对象不在回收树中，不设 TTL。新代不继承旧代的提交能力。

## 配置与部署

宿主变量 `ATELIER_C4_MOUNT_ROOT` 指定投影或挂载根，不改变物理存储根。只指定 `ATELIER_C4_MODE` 时视图建在项目根的 `.views`。两者均未指定时，Windows 使用 WinFsp，Unix 使用本地链接视图。Linux 生产直通需明确配置。指定直通后协商失败会报告错误，不静默切换普通模式。设置 `ATELIER_C4_TMP_DAYS` 可按整天更改寿命。宿主配置和旧目录变量均不注入受管进程。不要把挂载根设在暂存树中。

| 平台和取值 | 依赖和实际行为 |
| --- | --- |
| Linux 配置挂载根后默认 `passthrough` | 上游 [Linux 6.9 UAPI 7.40](https://github.com/torvalds/linux/blob/v6.9/include/uapi/linux/fuse.h) 起提供相应协议。实际必须具备 /dev/fuse、挂载权限、CONFIG_FUSE_PASSTHROUGH、[CAP_SYS_ADMIN 和 backing ioctl](https://github.com/torvalds/linux/blob/v6.18/Documentation/filesystems/fuse/fuse-passthrough.rst)。使用纯 Rust fuser 0.18，最大栈深 1，测试存储为 ext4。宿主权限及其对子进程的影响需要部署方评估。 |
| Linux 显式 `ordinary` | 普通 FUSE 用户态数据回调。需要可用的 FUSE 设备和挂载权限，非特权挂载需系统提供相应 helper。实测 Debian 12 内核 6.1 由 root 挂载。 |
| Windows `winfsp` | 必须具备 [WinFsp](https://winfsp.dev/rel/) 2.1 以上的 2.x 运行库和驱动。本机实测 2.2.26323、Windows 11 x64 build 26300、NTFS 挂载父目录、[FileRenameInfoEx](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/ntifs/ns-ntifs-_file_rename_information)。最低可用 Windows 版本及 ARM64 未核证。旧 ntfs 和 links 模式不再接受。 |
| Unix `links` | 符号链接兼容视图。macOS 未实测，没有 macFUSE 结果。 |

## Windows 一次性初始化

[WinFsp - Windows File System Proxy, Copyright (C) Bill Zissimopoulos](https://github.com/winfsp/winfsp)

1. 在解压的完整 Windows 包中运行 `atelier-kernel.exe --init ./demo`。若已安装，内核按系统注册位置载入对应架构的 DLL，检查版本和驱动，不重复安装。开发构建另需可供 bindgen 使用的 libclang，运行包无需 libclang。
2. 仅当未安装时，初始化从内核程序同目录读取官方签名的 `winfsp-2.2.26323.msi`，比对编入内核的 SHA-256。打包时从官方发布页取原件、匹配固定摘要并验证 Authenticode。通过系统管理员授权仅提升 Windows Installer，安装不自动重启。源码构建可预装相应运行库或把同一 MSI 放到可执行程序旁边。
3. 初始化用真实 C4 挂载做写入、读取、删除，成功后继续生成示例。普通运行只检查依赖，不下载、不安装、不切换链接替代路径。若 MSI 缺失或摘要不匹配，请重新取得完整包。授权取消或 MSI 错误时按实际错误码处理。3010 表示需要重启后再初始化。已有驱动版本不兼容或挂载失败时检查系统驱动、挂载根权限和卷支持。

## 平台边界与恢复

- Linux FUSE 每次查找从 ObjectHub 解析正式名称。零缓存有效期保证新打开重新解析，已打开的文件持有原版本。直通使用 backing 注册和 FOPEN_PASSTHROUGH。TMP 在上层目录使用 inotify 读取事件显式持久化访问时间，结合写入修改时间及打开期间的共享锁。未验证映射访问、事件队列溢出和新子目录安装监听期间的竞态。Unix 链接模式保守地将活跃代际内过期文件推迟到退役后清理。
- Windows 每代 WinFsp 挂载按打开句柄持有版本，底层文件允许删除共享。普通 Python 读句柄仍打开时可显式覆盖，旧句柄保持原内容。正式目录不能直接创建未提交文件。通过文件 API 删除正式文件时回调 ObjectHub。TMP 的实际读写回调显式将使用时间写回文件，回收以独占打开和按句柄删除保护活跃文件。未验证内存映射或系统禁用访问时间自动更新的整机配置。
- Unix 链接视图适用于协作进程。它能直接读写已有对象，但 OS 允许对投影目录执行底层改动。直接删除链接、在投影目录创建无索引名称等操作无法等价于 ObjectHub 提交或删除。不要将其当作已通过完整驱动验收的命名空间。启动时由索引重新生成投影，无法从链接反推正式对象。迁移前清点文件名大小写、设备名和文件与目录前缀冲突。
- ObjectHub 先记新索引再移动，失败报告移除或保留的索引状态。提交要求源和目标在同一卷。get 按文件实际大小和修改时间刷新元数据，list 读持久索引。进程异常退出后 TMP 仍受管理。关停宿主前等待所有域退出，核实没有遗留挂载再处理挂载目录。
- 更新前将入口脚本改成绝对路径并移除旧目录配置。恢复旧索引时忽略已持久化的旧启动目录，内核不猜测哪些命令参数指代文件。将旧引用迁移为按原创建域和逻辑名 get 的结果。移除语言钩子、ESM 装载、关闭即提交和物理路径缓存。同步更新客户端和宿主，见 [C ABI](../protocol/CLIENT_ABI.md#c4)。独立产品仓库须分别迁移和验收。
