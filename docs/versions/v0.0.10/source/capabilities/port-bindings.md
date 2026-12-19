# 内核托管的域端口绑定

公开端口属于域与内核的绑定，不属于某个域进程代际。现有 kernel_boot.json 仍是唯一启动装配入口；未声明 ports 的域行为保持兼容。

```json
{"domain_id":"web","command":"node","args":["server.mjs"],"working_dir":"./domains/web",
 "ports":[{"name":"http","listen":"0.0.0.0:8790"}]}
```

每个绑定由内核自动启动一个薄转发子进程（同一 atelier-kernel 可执行文件的内部模式），只双向转发TCP字节，不解析HTTP、业务消息或业务数据。公开端口不随域换代变化。内核给每代进程分配独立的环回内部端点。三套 SDK 都提供 `{host, port}` 绑定映射，Python/Node 使用 `bindings` 属性，Rust 使用 `bindings()`。应用须在 [启动钩子](../protocol/SDK_CONTRACT.md#application-startup-handshake) 中完成监听后再报告就绪；只注册处理器不足以切换代际。

更新时旧实例继续接收请求，候选初始化失败不修改入口。成功后转发目标切换，已建立连接仍留在旧实例；内核后台按连接计数排空并回收旧实例，最多等待30秒。SSE/WebSocket在此期限后可能断开，由客户端重连；不会把连接内容或会话状态自动迁移到新进程。UpdateDomain回复可通过旧HTTP连接正常返回，不等待该请求自己的连接排空。

转发进程失败由内核自动恢复到当前后端。转发进程退出时已有连接不能保留。内核退出时控制管道EOF使转发子进程退出，释放公开端口；显式停止业务域仅撤销后端目标，公开监听由内核继续持有。端口暂时无后端时关闭新连接。

绑定名称和公开地址在一次代码滚动更新中固定。修改/增删一个运行域的公开端口绑定需要单独迁移，当前返回明确错误并保留原域；普通代码、环境变量、内部端点更新不受此约束。首次从域直接占用公开端口切换到内核托管，需要一次宿主重启以释放旧监听。新版绑定需要新版SDK；旧SDK不会报告应用就绪，候选因此拒绝提交。

跨域业务通信仍严格使用内核IPC消息契约，不能用内部TCP端点绕过域边界。ATELIER_PORT_BINDINGS、ATELIER_MANAGED_READY为内核保留环境变量，启动配置不允许伪造。

`kernel.runtime` 的 `QueryRuntime` 和 `QueryDomainAssembly` 在进程条目中保留配置字段 `process.ports`，并以 `process.active_managed_ports` 显示当前代际已切换的转发绑定。每项包括绑定名 `name`、Kernel 管理的服务监听入口 `service_listen` 和业务进程内部环回绑定 `internal_bind`。尚未切换后端或已经停止的绑定不出现在该列表中。该列表描述内核的转发目标，不探测监听的可达性，也不包含操作系统配置的额外转发。

验证：Python/Node真实双端口、延迟启动、原始启动错误回传、候选失败保留旧PID和入口、旧连接排空、转发进程崩溃恢复、主机关闭释放端口；真实Web隔离自更新连续18次健康探测0失败，stop/restart权限403。这些历史实验不代表 v0.0.9 文档改动重新执行了各平台验证；当前发行见[发行说明](../release/README.md)。

Rust SDK 的集成测试覆盖延迟就绪、公开入口稳定、旧连接排空和候选失败回滚。具体结果以对应 Rust SDK CI 为准。
