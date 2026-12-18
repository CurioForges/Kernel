# SDK 安装与自描述 CLI 独立模块（实施计划，架构决策已确认）
## 已确认目标
- 内核提供 sdk install <python|node|rust>、sdk <language> --help、sdk status；默认当前目录，允许显式项目路径，不向上搜索 SDK 或回退全局 SDK。
- SDK 自身提供原生帮助与可执行 Help，直接由实际公开接口签名、类型及源码注释派生；内核只定位、调用、转发，不存储 SDK API 副本，不靠发布工作流同步。统一文本/JSON 查询、目录、方法、版本、错误语义；不启动内核、域或数据库。
- 使用官方语言工具，不自研依赖解析；无需 PyPI/npm/crates.io 注册 Atelier 包，继续使用官方版本化分发产物。
## 当前源码基线
master 的 src/main.rs 已有 discovery_cli/control_cli 独立模块，新增 sdk_cli 模块（可按需拆分 adapter、distribution、toolchain、project），在启动运行时之前分派。sdk/python/pyproject.toml: atelier-sdk，Python >=3.8，无依赖，动态版本，尚无 scripts；sdk/nodejs/package.json: 0.0.9，Node >=18，index.js/index.d.ts，无 bin；sdk/rust/Cargo.toml: 0.0.9，edition 2021，serde/serde_json/tokio/uuid，未声明 rust-version。不能把 edition 当最低编译器版本。实施前核对现有 AST、发布产物、版本文档及并行 PR，复用已有能力。
## 模块边界与流程
1. 解析目标语言、项目路径、SDK/运行时版本及授权参数；规范化目标目录，检查项目配置与现有 SDK；status/help 只读，不自动联网或安装。
2. 优先复用兼容的当前项目环境和已有工具链；工具链与项目依赖分离。明确指定路径优先；不得静默升级、重建环境、修改系统 PATH 或向父项目安装。原生工具可能发现父 workspace，必须确认实际目标；workspace 操作需显式授权。
3. 缺失工具链时自动安装官方工具链，安装前明确提醒用户将安装的工具、版本、来源和位置；sdk install 即授权用户级安装，无需额外确认，不自动提权。uv 官方独立发行包；Node/npm 从 nodejs.org 官方发行包解压；Rust 从官方 rustup 安装器获取，检查系统链接器。不得自动提权。用户级缓存可共享，项目依赖隔离。
4. Python：默认 .venv，复用现有环境；uv 管理解释器及安装。已有 uv 项目使用其项目约束/锁文件，普通 venv 使用显式解释器的 uv pip install；不强制迁移项目。新项目采用 uv 项目模式。Node：当前 package.json/node_modules，缺失 manifest 才初始化；显式项目根，npm 安装固定版本 tgz；严格执行 engines，保留锁文件。Rust：当前 Cargo.toml，缺失才初始化（--bin）；使用固定 Git commit/tag 或本地版本化 SDK 源码包添加依赖，保留 Cargo.lock；Rust SDK Help 必须与实际解析的 SDK 版本一致，不允许全局同名程序冒充。Rust 依赖仍可能访问 crates.io。
5. SDK 默认版本与当前内核版本对应；显式版本须满足实际兼容契约，若尚无兼容声明则不得猜测。语言最低版本来自 SDK 原生元数据，新环境默认自动解析对应官方最近稳定版（非预发行），允许显式指定版本；已有兼容环境优先，不静默升级。先读取可信发布元数据，再检查实际包元数据；不维护第二份手写兼容表。
6. 版本化发布地址、校验摘要及平台架构来自可信官方发布信息；固定版本，不使用可变 latest 作为项目锁定来源。下载临时文件，校验完整性及来源，安全解压，失败不覆盖已有安装。无 shell 字符串拼接；以参数数组调用明确的可执行文件，限制路径、超时、输出并处理取消。安装前展示将执行的操作及网络来源；仅执行明确的官方工具链安装及原生包管理操作，不自动运行无关项目代码。
7. 安装后通过原生工具确认实际解析版本、路径、Help 入口；重复安装同版本幂等，已有不同版本明确报告并要求显式变更。原生工具失败保留退出码和诊断，说明已发生的变更，不承诺无法保证的事务回滚。
## Help 协议
Python module/console script、Node bin、Rust 配套 CLI；公开签名、默认值、返回结构、异常与触发条件、约束、示例均由 SDK 源码原生声明提供，必要的生成数据为派生物。SDK help 不连接运行时。内核转发 stdout/stderr/退出码，JSON 模式不污染 stdout；status 返回项目路径、实际工具链、SDK 版本及 Help 可用性。缺失提示 sdk install <language>；版本不符或执行失败不静默回退。AST 是 SDK 内部实现手段，不由内核解析三语言。
## 正式架构决策（用户已确认）
1. 缺失工具链自动安装并显示提醒；用户级专用目录，不修改 PATH，不自动提权。sdk install 本身授权此操作；status/help 不安装。
2. 新环境默认查询官方最近稳定版（排除预发行），允许指定版本；已有兼容环境优先复用，不因最新版本而升级。若最新稳定版不满足 SDK 或项目约束，明确诊断并选择满足约束的稳定版（显式指定不兼容则报错）。Rust 最低版本须实测并声明。官方稳定版解析失败不得猜测。
3. Python 空目录采用 uv 项目模式（pyproject/uv.lock），已有普通 venv 不迁移；Node 缺 manifest 才 npm init；Rust 空目录 cargo init --bin，已有项目不重建。
4. Rust Help 采用同一 SDK 源码派生的单一预编译可执行文件（每目标平台一个对应二进制，安装到项目仅一个文件），不分发独立帮助文档、JSON、索引或其他帮助数据文件。Rustdoc 与 CLI Help 均从真实源码签名/类型/注释派生；生成中间数据仅存在于构建过程，不作为第二份人工事实源。Help 二进制内嵌 SDK 版本及源码身份，安装与查询时核对 Cargo 实际解析依赖身份；不匹配明确报错，不回退。实现可复用现有 AST 能力，需核对 re-export、泛型、cfg、类型及文档提取覆盖；不得以手写第二份帮助替代。单文件指 Help 交付物，不限制 SDK 库源码本身。
5. SDK 分发渠道采用仓库中独立、可编辑的 JSON 文件作为唯一配置源；内核编译时直接嵌入（例如 include_str!），不手写重复 URL 常量，不依赖发版同步。建议记录版本化 URL 模板、平台/架构映射、校验元数据位置、镜像顺序及离线策略；初始官方来源可为 GitHub Releases。修改 JSON 后重新编译生效，不意味着已发布二进制可远程热更新；不内嵌 SDK Help 内容。具体 schema 与文件路径由施工者按现有结构确定。
6. 非标准环境仅显式 --env/--project；不自动搜索父目录或全局 SDK，不隐式复用外部激活环境。
## 实施批次
A. 独立 CLI 分派、参数与错误契约、只读 status；B. 三 SDK 原生 Help/CLI 及 AST 同源；C. 官方工具链适配与版本检测；D. 三语言项目安装适配及发布产物定位；E. 跨平台端到端验收、当前版本文档与 quickstart。按上述正式决策施工，不改 IPC/存储/监督运行时语义。
## 验收
Windows/Linux/macOS x64/arm64（实际支持矩阵以发行产物为准）：空目录、已有兼容/不兼容环境、非标准显式路径、父级 workspace、缺失工具链、有/无授权、版本锁定、重复安装、版本冲突、离线、下载损坏、权限不足、取消、原生工具失败、Rust 链接器缺失；验证不修改父项目/全局环境、不启动内核；三个 SDK 原生 Help 与内核转发同源且实际版本一致，文本/JSON、方法查询、错误退出码正确。使用真实发布产物独立验收，不仅运行 SDK 自带测试。
