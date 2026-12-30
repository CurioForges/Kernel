# C4 原生路径试用

[工单 #97](https://github.com/CurioForges/Kernel/issues/97) 尚未通过全部验收。默认不启用。只在独立测试实例试用。Windows 仍使用 Python 或 Node 旧钩子的实例应保持默认配置。

## 配置与部署

在持久化宿主进程环境指定 `ATELIER_C4_MOUNT_ROOT` 为独立的本地目录。无需把挂载根写进域配置。内核在此创建唯一视图目录，保留原工程存储位置。用宿主变量 `ATELIER_C4_MODE` 选择实现。

| 平台和取值 | 依赖和实际行为 |
| --- | --- |
| Linux 默认 `passthrough` | 上游 [Linux 6.9 UAPI 7.40](https://github.com/torvalds/linux/blob/v6.9/include/uapi/linux/fuse.h) 起提供相应协议。实际必须具备 /dev/fuse、挂载权限、CONFIG_FUSE_PASSTHROUGH、[CAP_SYS_ADMIN 和 backing ioctl](https://github.com/torvalds/linux/blob/v6.18/Documentation/filesystems/fuse/fuse-passthrough.rst)。使用纯 Rust fuser 0.18，最大栈深 1，测试存储为 ext4。宿主权限及其对子进程的影响需要部署方评估。 |
| Linux 显式 `ordinary` | 普通 FUSE 用户态数据回调。需要可用的 FUSE 设备和挂载权限，非特权挂载需系统提供相应 helper。实测 Debian 12 内核 6.1 由 root 挂载。 |
| Windows 默认 `ntfs` | 本地 NTFS、[创建文件符号链接的权限或开发者模式](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-createsymboliclinkw)、支持 [FileRenameInfoEx 的 POSIX 替换](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/ntifs/ns-ntifs-_file_rename_information)。无需 WinFsp。实测 Windows 11 x64 build 26300，更早系统的最低可用版本未经确认。 |
| macOS | 当前无原生后端。保持默认配置使用既有 C4。 |

宿主未设置根目录时，使用原有 C4。启用后若挂载失败会报告进程启动错误，直通协商失败不会切换到普通 FUSE。对象打开或登记失败通过文件系统返回错误。退出试用时先停止测试宿主，移除两个宿主变量后重启，继续使用同一持久索引和工程目录。

## 域和第三方库

- 在本代进程中从 `ATELIER_C4_OBJECTS` 取得读取根。对合法的 C4 引用，按 `<读取根>/<owner>/<virtual_path>` 打开现有对象。使用能直接表示成相对文件名的逻辑路径，例如 `out/clip.mp4`。不拼接用户输入的绝对路径、父目录或盘符。保留大小写、分隔符、保留名、文件兼任父目录等与目标文件系统冲突的工程应继续使用原接口。
- 用 `ATELIER_C4_STAGE` 下的单个文件名作为输出路径，可保留扩展名。标准库、FFmpeg 及其子进程可以重复打开、寻址、同步、改名和删除暂存文件。只有调用域能通过该代端点发布本代输出。完成写入、等待子进程成功并关闭所有写句柄后，用 [atelier_put_object](../protocol/CLIENT_ABI.md#c4) 或 StorageObjectPut 提交逻辑路径和本机暂存路径。关闭、进程退出、重命名都不提交。结果未知时先按[既有回执规则](../protocol/SDK_CONTRACT.md#completed-and-producer-authority)处理。
- 覆盖使用相同逻辑路径重新提交。读取句柄保留打开时版本。已发布对象的查询、列表和删除仍调用 StorageObjectGet、StorageObjectList 和 StorageObjectDelete，遵守现有跨域 owner 规则。没有已提交对象改名操作。不要修改或删除 Windows 的投影链接。
- 跨域只发送原有逻辑引用。不要传本地路径或内部 ID。模型权重、外部素材、依赖及运行环境沿用原生路径。只将软件生成的媒体和附属文件置入 C4。

## 边界与恢复

视图不构成同一 OS 账户进程之间的安全沙箱。Linux 各代独立挂载，Windows 共享按索引生成的宿主只读视图并分配独立暂存目录。授权由消息端点和代际决定，PID 和路径不授予提交权。Windows 每个已投影文件占用一个共享读句柄以禁止原地写。这与旧 Python 的 rb+ 和 Node 的 r+ 冲突，旧钩子混用实测失败。

正常退役卸载 Linux 视图，清理空的代际暂存目录。残留输出保留在工程 .staging 下对应域的 .atelier-native 子目录中，不会自动提交给下一代。需要恢复时由原域确认内容后重新暂存并显式提交。宿主突然终止可能留下断开的挂载或投影目录，管理员须确认实例已停止并辨认原挂载点后再卸载。重启只从已有 ObjectHub 索引恢复，绝不从投影树导入对象。
