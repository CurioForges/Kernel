# 回收原子事务发布者异常退出遗留的共享内存

关联 [工单 #54](https://github.com/CurioForges/Kernel/issues/54) 和 [PR #58](https://github.com/CurioForges/Kernel/pull/58)。开工时 GitHub 和 Gitea 的 `master` 同为 `e2bda3a9dafb2582c47fb9a466600a0bad5bed17`，PR 头为 `64c5654fe74b50ede8f3de06118eda41e21988b0`。

## Windows

事务模块创建页文件支持的命名映射。发布者持有命名句柄，读取者取得视图后关闭自己的临时句柄。正常退出先写入原有的零值，再释放发布者视图和句柄。强制退出由系统关闭发布者句柄，现有视图仍可读取上次发布的值，旧会话继续由控制连接判断生存。句柄全部关闭后旧名称不可打开，视图全部解除后系统释放页面。新会话从 epoch 1 开始，拒绝旧会话版本。[Windows 文件映射生命周期](https://learn.microsoft.com/en-us/windows/win32/memory/closing-a-file-mapping-object)

在原生 Windows x64（构建 26300，Rust 1.97.1 MSVC）运行 `cargo test --locked --lib transactions::tests`，9 项通过。真实子进程分别在准备中和提交后强制退出，旧读者保留 epoch 1 和 2，随后尝试打开均返回 `ERROR_FILE_NOT_FOUND`。正常退出时旧读者看到零值，随后打开同样失败。另一独立发布者始终可按自己的会话打开，新会话拒绝使用旧版本。

## Debian

在原生 Debian 12 x64（Linux 6.1.0-28，Rust 1.97.1）运行基线隔离夹具。准备中和提交后分别发送 `SIGKILL`，基线 POSIX 名称仍可打开，分别读到 epoch 1 和 2。夹具按精确名称移除了它自己创建的对象。现有私有消息只传会话 UUID，POSIX 命名共享内存不会随发布者死亡而移除名称。[Debian 共享内存名称生命周期](https://manpages.debian.org/unstable/manpages-dev/shm_open.3.en.html)

独立 OS 探针确认，无特权子进程可以通过 procfs 打开同用户父进程的 `memfd`。另一探针在发布者被强杀后仍可读取先前取得的视图，随后通过发布者描述符打开则失败。Linux 产品实现仍待确认是否接受 relay 对发布者 procfs 描述符的访问条件。

macOS 尚未实测。
