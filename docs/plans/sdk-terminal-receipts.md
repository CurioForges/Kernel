# SDK 终态回执：非法错误载荷序列化失败不得导致回执缺失（三语言诊断与一致性测试）

关联 Issue #27

## 来源与边界
2026-12-18 Gemini Hydrogen 文件订单系统黑盒实验（仅 v0.0.9 runtime/SDK）报告：processor_domain 的交易冲突错误载荷含 Python Decimal，导致回执丢失，业务侧改为合法 JSON 后恢复。此处不是要求支持 Decimal，而是保证非法载荷被明确拒绝并产生终态。以下为静态源码诊断，尚未运行最小复现；不将 SDK 未发送误称为内核路由丢包。

## 源码诊断
基线 master b45b7a79ed53ef4d51b07f103dc5093b5876703d，另核对 Python v0.0.9。

### Python：确认存在缺口
- [v0.0.9 dispatch](https://github.com/CurioForges/Kernel/blob/v0.0.9/sdk/python/atelier_sdk/__init__.py#L873-L898)
- [master dispatch](https://github.com/CurioForges/Kernel/blob/b45b7a79ed53ef4d51b07f103dc5093b5876703d/sdk/python/atelier_sdk/__init__.py#L876-L901)
- [master write](https://github.com/CurioForges/Kernel/blob/b45b7a79ed53ef4d51b07f103dc5093b5876703d/sdk/python/atelier_sdk/__init__.py#L728-L734)
DomainExecutionFailed 保存任意 payload；_dispatch 先发 received/started，随后 except DomainExecutionFailed 内 report_receipt(execution_failed,error.payload)。_write 在 IPC 写入前 json.dumps；Decimal 触发 TypeError，该异常发生在 except 内，不会被同级 except Exception 捕获。终态未发送。普通成功返回的非法载荷则在 try 内失败并进入通用异常回执。另检查 NaN/Infinity（Python 默认允许输出非标准 JSON）、循环引用等。

### Node.js：存在条件性同类风险，不等同于 Python 的直接复现
- [constructor](https://github.com/CurioForges/Kernel/blob/b45b7a79ed53ef4d51b07f103dc5093b5876703d/sdk/nodejs/index.js#L29-L34)
- [write](https://github.com/CurioForges/Kernel/blob/b45b7a79ed53ef4d51b07f103dc5093b5876703d/sdk/nodejs/index.js#L685-L691)
- [dispatch](https://github.com/CurioForges/Kernel/blob/b45b7a79ed53ef4d51b07f103dc5093b5876703d/sdk/nodejs/index.js#L782-L798)
构造 DomainExecutionFailed 时 super(JSON.stringify(payload)) 已序列化一次，直接传 BigInt/循环对象通常在构造阶段抛错并走通用 handler_exception。可是 payload 仍为原始引用；构造后修改或有状态 toJSON 可使第二次序列化失败。catch 内 reportReceipt 没有后备保护，可能逃逸。另核查 undefined/function/非有限数被 JSON.stringify 静默省略或转换的契约语义。需实测确认。

### Rust：类型层已约束，未发现同样的非法对象直接进入回执路径
- [HandlerResult / DomainExecutionFailed](https://github.com/CurioForges/Kernel/blob/b45b7a79ed53ef4d51b07f103dc5093b5876703d/sdk/rust/src/lib.rs#L25-L49)
- [report_receipt](https://github.com/CurioForges/Kernel/blob/b45b7a79ed53ef4d51b07f103dc5093b5876703d/sdk/rust/src/lib.rs#L336-L338)
- [dispatch / writer](https://github.com/CurioForges/Kernel/blob/b45b7a79ed53ef4d51b07f103dc5093b5876703d/sdk/rust/src/lib.rs#L421-L460)
HandlerResult = Result<Value, DomainExecutionFailed>，错误载荷也是 serde_json::Value。普通非 JSON 类型无法直接进入；handler panic 经 tokio::spawn JoinError 转为 execution_failed。writer 序列化失败计数并关闭 transport；dispatch 忽略 report_receipt 返回值。后两点属于传输/回执失败边界，不能据此断言存在同类序列化缺陷；需验证转换失败及 panic 路径、终态与可观测性。

## 实施与验收要求
- [ ] 从最新主分支复核以上路径，建立三语言最小复现及真实内核集成测试，先记录修复前行为。
- [ ] Python 修复非法错误载荷及非法正常返回值；Node 验证并修复二次序列化逃逸；Rust 验证类型约束和转换失败路径，不为对齐而引入无必要抽象。
- [ ] 非法载荷不得静默转换、丢弃或伪造成功；使用可序列化的标准失败载荷（错误码按现有契约确定），保留 message_id、target，明确诊断原因；不新增语言专属 wire 类型。
- [ ] 在传输可用前提下，调用方收到唯一明确 execution_failed 终态，内核账本一致，不依赖调用超时；后续合法请求正常处理。合法业务错误载荷原样保留。
- [ ] 区分序列化失败与真实 IPC 断开，不承诺断链时仍能发送回执；验证现有内核故障终态机制。
- [ ] 覆盖 Python Decimal/循环引用/非有限数，Node BigInt/循环引用/构造后变更/toJSON，Rust Value 转换错误与 handler panic；检查正常回执及错误回执。
- [ ] 三 SDK 测试与真实内核回归通过，同步当前契约文档；不修改历史版本归档，不扩大业务职责。


施工要求：从最新 master 复核源码与现有 PR，按上述验收项实施；若文档体系 PR 尚未合并，协调合并顺序并避免修改冻结历史。当前提交仅为施工计划。
