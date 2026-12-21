# 回收原子事务发布者异常退出遗留的共享内存

关联 [工单 #54](https://github.com/CurioForges/Kernel/issues/54) 和 [PR #58](https://github.com/CurioForges/Kernel/pull/58)。开工时 GitHub 和 Gitea 的 `master` 同为 `e2bda3a9dafb2582c47fb9a466600a0bad5bed17`，PR 头为 `64c5654fe74b50ede8f3de06118eda41e21988b0`。

## Windows

事务模块创建页文件支持的命名映射。发布者持有命名句柄，读取者取得视图后关闭自己的临时句柄。正常退出先写入原有的零值，再释放发布者视图和句柄。强制退出由系统关闭发布者句柄，现有视图仍可读取上次发布的值，旧会话继续由控制连接判断生存。句柄全部关闭后旧名称不可打开，视图全部解除后系统释放页面。新会话从 epoch 1 开始，拒绝旧会话版本。[Windows 文件映射生命周期](https://learn.microsoft.com/en-us/windows/win32/memory/closing-a-file-mapping-object)

在原生 Windows x64（构建 26300，Rust 1.97.1 MSVC）运行 `cargo test --locked --lib transactions::tests`，9 项通过。真实子进程分别在准备中和提交后强制退出，旧读者保留 epoch 1 和 2，随后尝试打开均返回 `ERROR_FILE_NOT_FOUND`。正常退出时旧读者看到零值，随后打开同样失败。另一独立发布者始终可按自己的会话打开，新会话拒绝使用旧版本。

## Linux

事务模块用 `memfd` 创建匿名映射。内核和 relay 原有的私有 stdin 通道在 Linux 上使用继承的 Unix 顺序包套接字。提供发布字的 Prepare 和 Join 请求把描述符作为同一数据包的 `SCM_RIGHTS` 辅助数据传给 relay。读取者取得只读视图后关闭收到的描述符，发布者在会话期间保留自己的描述符，以便 relay 故障重建。应答仍走原有 stdout，控制端断开仍让 relay 退出。[Unix 套接字与描述符传递](https://man7.org/linux/man-pages/man7/unix.7.html)

正常关闭先发布零值。发布者被强杀时，系统关闭其描述符，已建立的只读视图在自己解除映射前仍能读取最后发布值。旧会话的 UUID 无法用来重新打开匿名对象，新内核从独立会话的 epoch 1 开始。映射随最后一个引用释放，整个交接过程无需 procfs。既有版本产生的命名遗留对象没有明确的当前归属，升级过程不会清理它们。[匿名文件生命周期](https://man7.org/linux/man-pages/man2/memfd_create.2.html)

原生 Debian 12 x64（Linux 6.1.0-28，Rust 1.97.1）的基线对照在 Prepare 中和提交后分别发送 `SIGKILL`，两次均能按旧 POSIX 名称重开，分别读到 epoch 1 和 2。夹具按精确名称移除了自己创建的对象。[Debian 共享内存名称生命周期](https://manpages.debian.org/unstable/manpages-dev/shm_open.3.en.html)

原生 Debian 定向验收使用以下入口。

- `cargo test --locked --lib transactions::tests` 覆盖 Prepare 中强杀、提交后强杀和正常关闭。原有视图分别读到 epoch 1、epoch 2 和关闭值，失去发布者的通道无法交付新描述符。另一独立发布者仍能打开同一会话的新视图，新发布者拒绝旧版本。
- `cargo test --locked --lib tx06_publisher_exit_releases_product_relays` 使用实际内核更新和真实 relay 子进程。等两个 relay 安装候选后强杀，两个公开端口在强杀前都仍连到旧代。提交后强杀前两个端口都连到新代。两次强杀和正常退出均使两个 relay 释放公开端口。
- `cargo test --locked --test lifecycle ports::` 覆盖实际 Python 和 Node 双端口。旧连接留在旧代，更新后的新连接进入新代，故障 relay 重建后通过 Join 取得当前映射。

Windows x64 全量回归通过。最终候选另跑了事务夹具 9 项和 Python、Node 双端口用例 2 项，均通过。

## 其他平台

macOS 仍使用既有 POSIX 命名映射。强制退出后的名称遗留缺口仍存在，macOS 未实测。
