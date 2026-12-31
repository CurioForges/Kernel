//! 可靠性：崩溃窗口、原子提交、恢复与所有权、对抗性审计。

#[path = "cases/handler_fixture.rs"]
mod handler_fixture;

#[path = "cases/reliability/ledger.rs"]
mod ledger;
#[path = "cases/reliability/regressions.rs"]
mod regressions;
#[path = "cases/reliability/adversarial.rs"]
mod adversarial;
#[path = "cases/reliability/storage_indexes.rs"]
mod storage_indexes;

#[path = "cases/reliability/wal_checkpoint.rs"]
mod wal_checkpoint;

#[path = "cases/receipt_fixture.rs"]
mod receipt_fixture;

#[path = "cases/preflight_fixture.rs"]
mod preflight_fixture;
