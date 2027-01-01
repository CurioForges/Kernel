# #153 Windows C4 文件身份交付记录

本次修复了不同文件被标准库误判为同一文件的问题。原子替换时，如果同一个 WinFsp 挂载仍持有旧打开句柄，新打开句柄的系统文件编号仍可能来自旧版本。该并存版本编号探针未通过；业主于 2027-01-01 21:14（UTC+8）明确接受此 WinFsp 平台边界，准予继续收尾，其余功能验收保持原始证据。[工单 #153](https://github.com/CurioForges/Kernel/issues/153) · [业主确认](https://github.com/CurioForges/Kernel/issues/153#issuecomment-8279965403) · [PR #156](https://github.com/CurioForges/Kernel/pull/156)

- 主干基线 `422f73aa100b2f2db55f06e34003c1ec738e3dad`
- 草稿启动提交 `f43a97054517c752b52fbc4ad9dc6c8f59f9d14d`
- 实现及回归 `815778f6904b1d76f73e24750372c17b7657a0cc`

## 实现

Windows C4 从实际 NTFS 文件句柄用一次 `GetFileInformationByHandle` 取得文件属性、大小、时间和 64 位文件编号，并将该编号写入 WinFsp `FileInfo.index_number`。打开后的文件信息继续取自该打开实例持有的底层句柄。正式 C4 UUID、原子发布流程、公开 ABI、可读访问路径及 Linux 机制沿用现有实现。虚拟目录仍沿用现有目录元数据。[Windows 后端](../../../src/services/objects/native/windows.rs) · [Win32 文件信息](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/ns-fileapi-by_handle_file_information)

## Windows 原生验收

Windows 11 x86_64 build 26300，NTFS，WinFsp 2.2.26323（`ada6de1`），Rust 1.97.1 MSVC，libclang 18.1.1，Python 3.11.15，FFmpeg N-117043-g8707c8660d-20240915。WinFsp 测试制品在本机临时目录执行。直接运行工作区内的测试制品时，挂载曾返回 `STATUS_CANCELLED`。将同构建的测试制品复制到本机临时目录后，原生挂载正常。测试的临时数据使用 checkout 的 `target/issue153-temp`。

| 用例 | 实测结果 |
| --- | --- |
| 原始 Windows 后端 + `mounted_windows_file_identity` | 两个 TMP 的大小分别为 22 和 0 字节，`(st_dev, st_ino)` 同为 `(0, 0)`，Python `shutil.copyfile` 抛出 `SameFileError`。两个正式文件也报告 `(0, 0)`。 |
| 修复后 `mounted_windows_file_identity` | 两个 TMP 和两个正式文件的 `st_ino` 均不同且非零。`samefile` 正确区分两个实际 TMP 文件。同一 TMP 或正式路径用相对和绝对形式访问时，`samefile` 返回真。同一文件复制仍抛出 `SameFileError`，两个 TMP 文件间复制成功且内容一致。 |
| 修复后 `mounted_process` | 真实受管 Python 域调用官方 C ABI `atelier_new_staging_file` 创建空 `.part` 文件，标准 `copyfile` 复制后提交正式对象。跨域 FFmpeg 读取、再次发布及异常退出回归通过。 |
| 修复后 `mounted_versions` 及其他原生回归 | 旧打开句柄保留旧内容，从相同可读路径重开取得新内容，正式对象物理 UUID 路径连续。并发读取、正式文件删除、TMP 回收、大小写和 Unicode 路径通过。共 8 项通过，6.42 秒。 |
| 同挂载同路径、旧句柄和新句柄同时打开时的文件编号 | 未通过。旧句柄替换前后均报告 `1688849863056816`，新句柄也报告 `1688849863056816`。新底层 NTFS 文件报告 `1970324839767475`。在 `mounted_versions` 中于替换前记录 `old` 的 `GetFileInformationByHandle` 高低位，在 `drop(old)` 前以相同 API 读取 `old`、重新打开的 `alias` 和 `new.physical_path`，即可复现。 |

WinFsp 2.2 按名称查找并复用仍打开的内核文件节点。初次创建该节点时从 `Open` 回调记录编号，Windows 句柄查询随后读取节点上的编号。新打开实例获取正确的底层文件句柄及内容，但用户态回调提供的新编号不会替换同名旧节点的编号。WinFsp 的文件变更通知清除元数据缓存，文件节点仍存在。业主最终确认接受这一并存版本边界，不修改原子替换、正式 C4 UUID、可读路径或引入第二份身份管理。[最终验收决定](https://github.com/CurioForges/Kernel/issues/153#issuecomment-8281799322) · [WinFsp 节点复用及通知](https://github.com/winfsp/winfsp/blob/ada6de1/src/sys/file.c) · [打开时记录编号](https://github.com/winfsp/winfsp/blob/ada6de1/src/sys/create.c) · [查询时读取编号](https://github.com/winfsp/winfsp/blob/ada6de1/src/sys/fileinfo.c)

## 命令

从指定 checkout 运行，设置 `LIBCLANG_PATH`、`C4_TEST_MODE=winfsp`、`ATELIER_C4_MODE=winfsp`、`TMP`、`TEMP`，并把 Python 3.11 加到 `PATH`。下列 `$nativeTests` 是将 Cargo 输出的 `atelier_kernel-*.exe` 复制到本机临时目录后的路径。工作区测试和 release 构建的 `CARGO_TARGET_DIR` 指向本机临时目录，`ATELIER_CLIENT` 指向该目录下的 debug 客户端 DLL。

```powershell
npm install --no-save --no-package-lock --ignore-scripts --no-audit --no-fund koffi@2.16.4
cargo build --locked -p atelier-client
cargo test --locked -p atelier_kernel --lib --no-run
& $nativeTests mounted_windows_file_identity --ignored --nocapture
& $nativeTests 'services::objects::native::' --include-ignored --skip mounted_media --test-threads=1 --nocapture
cargo test --locked --no-fail-fast -- --test-threads=4
cargo build --locked --release
& "$env:CARGO_TARGET_DIR/release/atelier-kernel.exe" --init $isolatedVariant
cargo fmt --check
rustfmt --edition 2024 --check src/services/objects/native/windows.rs
python -X utf8 scripts/check_docs.py
git diff --check
```

debug 客户端和 Windows release 构建通过。release 内核 `--init` 在隔离目录成功完成原生挂载、写入、读取和删除并生成示例。Windows 工作区常规测试 359 通过、0 失败、34 忽略，未重复计入测试内部启动的子用例。修改的 Windows 后端格式检查、文档检查和 Git 空白检查通过。`cargo fmt --check` 仍报告主干已有的格式差异，包括 `client/build.rs` 和 `client/examples/domain.rs`。

未执行 Linux 回归、跨平台性能实验、`mounted_media` 性能比较、发布包和其他 Windows 版本验收。耗时仅作记录。
