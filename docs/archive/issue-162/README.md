# #162 Windows C4 正式卷目录挂载兼容性

实现提交 `693dff5e64b8c098f56e7955cd0c0c6b1e445de1`，基线 `e9847f068da75fed5a5fe009d73202c75ea8a3ad`。用户选择保留普通挂载与可选正式卷挂载；允许验证 WinFsp 驱动原生 Mount Manager 通道，不自动修改整机设置。原生 C4 读写、身份、索引、生命周期、任何业务域进程启动机制及公开契约不变。

## 原因与改动

现役文件和 v0.1.1 独立 TMP 均能直接读写/stat，但 Python `Path.resolve` / Patchright 调用 `GetFinalPathNameByHandleW` 时，DOS 和 GUID 卷路径返回 1005，NT 设备路径及卷内路径成功；普通 NTFS 对照成功。参见 [Microsoft 文档](https://learn.microsoft.com/windows/win32/api/fileapi/nf-fileapi-getfinalpathnamebyhandlew) 与 [WinFsp #427](https://github.com/winfsp/winfsp/issues/427)。WinFsp v2.2 已支持正式目录注册；仅将宿主显式 `ATELIER_C4_MODE=winfsp-mountmgr` 的 WinFsp 挂载参数转换为其 Mount Manager 路径。普通 `winfsp` 保持原样；显式模式由原生实际挂载确定是否成功，失败报告而非偷偷降级。没有盘符、物理路径透传、辅助进程、管理员自动申请或监控补偿。Linux 不变。

## 实测

Windows 11 x86_64 build 26300，WinFsp 2.2.26323，Rust 1.97.1，Python 3.11.15/实际 Patchright，系统 Chrome。独立测试目录在可挂载的本机 NTFS（非生产）。以同一实现提交构建：

- `cargo build --locked --offline -j 4 -p atelier_kernel --bin atelier-kernel` 成功。
- `cargo test --locked --offline -j 4 -p atelier_kernel --lib --no-run` 成功。独立可挂载目录内运行同一构建测试程序：`mount_manager_uses_local_directory_prefix_only --nocapture` 1/1，Windows 普通/正式路径及 Unicode、verbatim 路径、非本地路径拒绝通过。
- 默认普通 `winfsp`：普通权限 `--init` 成功；`C4_TEST_MODE=winfsp` 的 `mounted_versions --ignored --nocapture --test-threads=1` 1/1（0.05 s）。
- 管理员授权的原生正式卷（前一实现阶段、同样挂载路径）：`--init`、`mounted_versions` 通过；实际普通权限浏览器文件输入成功。直接使用管理员的 linked token 虽可查询为普通令牌，但 `DuplicateTokenEx` 实际失败 1346；未采纳监督器降权改造。
- **最终实现 + WinFsp 驱动原生授权通道**：普通权限内核父进程 `admin=False`；临时设置 WinFsp 官方 `MountUseMountmgrFromFSD=1`，使用明确 `ATELIER_C4_MODE=winfsp-mountmgr`，`--init` exit 0，`C4_TEST_MODE=winfsp-mountmgr` 的实际 `mounted_versions` 1/1（0.06 s），覆盖 TMP 与正式对象 canonicalize、跨域读取、替换、旧打开句柄、原有访问规则。真实控制面 attach 后普通 Python 测试域 Active，实际业务消息回执 Completed；业务域及其子进程返回 `admin=false,elevated=0`，实际相对 C4 路径解析和内容读回正确。随后普通权限 Patchright + Chrome 本地 `<input type=file>` 真实读取 23 字节全文，exit 0。独立域卸载、内核退出，辅助测试进程退出，注册表恢复到原先不存在的状态。恢复后无管理员权限显式 Mount Manager 初始化准确返回 Access Denied，默认模式仍通过，验证无隐式降级。
- 普通 C4 集成 `cargo test --locked --offline -j 4 --test c4` 构建；首次在不可正常运行的原编译输出目录收到系统拒绝访问。复制同一构建测试程序到可正常运行的独立目录，首次 6/9（3 项缺少 `ATELIER_CLIENT` 指定的实际 DLL）；补充同源构建 DLL 的绝对 `ATELIER_CLIENT` 环境变量后，复跑 **9/9、0 失败，4.66 s**，无产品代码或测试预期更改。耗时仅实际测量。
- `git diff --check` 通过。Windows 是本缺陷实际责任平台，不重复无关 Linux 原生专项；常规 PR 快检仍适用。

原始证据（本机独立测试目录，未复制生产数据）：最终候选内核 SHA256 `213ab719bdd784013cc0c61cdb37862331685ab301f05325fb0ef2fb60af476f`；真实业务回执 `5cceb33bd7f16849a485cc38398e9195cc896aa9649cf8196694b3dcc6d48da2`；浏览器结果 `48d0cbfae5d05b8036b96191977d5ed56dc54b3c16b23947ea2c832ce32139ba`；临时系统配置恢复日志 `45859d8779cfb8894493b888ed8f790171fe3ffc162a47dba901645bfd5d024b`。前一轮注册表测试因只读句柄未修改值，已独立确认并纠正测试脚本；最终通过后复核原值恢复。未运行产品发布或生产更新。
