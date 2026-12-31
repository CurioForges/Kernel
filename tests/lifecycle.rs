//! 域生命周期：拉起 / 注册 / 四阶段 / 停止 / 重启 / 滚动更新 / 环境隔离 / 端口 / 诊断。

#[path = "cases/handler_fixture.rs"]
mod handler_fixture;

#[path = "cases/lifecycle/integration.rs"]
mod integration;
#[path = "cases/lifecycle/invocation.rs"]
mod invocation;
#[path = "cases/lifecycle/environment.rs"]
mod environment;
#[path = "cases/lifecycle/state_observation.rs"]
mod state_observation;
#[path = "cases/lifecycle/ports.rs"]
mod ports;
#[path = "cases/lifecycle/diagnostics.rs"]
mod diagnostics;
#[path = "cases/lifecycle/constitution.rs"]
mod constitution;
#[path = "cases/lifecycle/process_tree.rs"]
mod process_tree;
#[path = "cases/lifecycle/control_detach.rs"]
mod control_detach;
#[path = "cases/lifecycle/registration.rs"]
mod registration;
#[path = "cases/lifecycle/message_waiting.rs"]
mod message_waiting;
#[cfg(windows)]
#[path = "cases/lifecycle/shutdown.rs"]
mod shutdown;
#[cfg(target_os = "linux")]
#[path = "cases/lifecycle/parent_death.rs"]
mod parent_death;

#[path = "cases/lifecycle/preflight.rs"]
mod preflight;

#[path = "cases/receipt_fixture.rs"]
mod receipt_fixture;

#[path = "cases/preflight_fixture.rs"]
mod preflight_fixture;

#[cfg(target_os = "linux")]
#[path = "cases/lifecycle/native_resource_limit.rs"]
mod native_resource_limit;
#[cfg(windows)]
#[path = "cases/lifecycle/native_windows_limits.rs"]
mod native_windows_limits;
