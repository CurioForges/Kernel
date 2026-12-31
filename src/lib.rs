pub mod core;
#[cfg(test)]
extern crate self as atelier_kernel;
#[cfg(test)]
#[path = "../tests/cases/receipt_fixture.rs"]
mod receipt_fixture;
pub mod diag;
pub mod edge;
pub mod services;
pub mod frontend;
pub mod router;
mod kernel_domain;
mod handler_contracts;
pub mod handler_discovery;
#[cfg(test)]
#[path = "../tests/cases/handler_fixture.rs"]
mod handler_fixture;
pub mod supervisor;
mod preflight;
mod transactions;

use std::path::Path;
use std::sync::Arc;

use parking_lot::Mutex;

pub use diag::discipline::{ConstitutionReport, ConstitutionViolation, check_constitution, check_constitution_with_db};
pub use frontend::interactive::InteractiveFrontendDomain;
pub use services::ledger::{DeliveryRecord, KernelLedger, ReceiptTransition};
pub use services::objects::{DeleteOutcome, FileObject, GetOutcome, ObjectHub};
pub use core::protocol::{LogFramePayload, LogRecord, ProgressState};
pub use services::logs::logging::{KernelLogHub, LogPage, LogQuery, LogStore};
pub use services::observer::KernelObserver;
pub use core::protocol::{
    ContractStatus, DeliveryPolicy, DomainStatus, DomainToKernelFrame, HandlerDescriptor,
    InboundReceipt, KERNEL_EVENTS_TARGET, KERNEL_LOGGER_TARGET, KERNEL_NOTIFY_TARGET, KERNEL_OBSERVER_TARGET,
    KERNEL_REGISTRY_TARGET, KERNEL_RUNTIME_TARGET, KERNEL_STORAGE_TARGET, KERNEL_SUPERVISOR_TARGET,
    KERNEL_TELEMETRY_TARGET, KernelMessage, KernelToDomainFrame, MSG_DELIVERY_DURABLE,
    MSG_DELIVERY_EPHEMERAL, MSG_DELIVERY_VOLATILE, MSG_QUERY_DOMAIN_ASSEMBLY, MSG_QUERY_HANDLERS,
    MSG_QUERY_LOGS, MSG_QUERY_OBSERVER, MSG_QUERY_PROGRESS, MSG_QUERY_RUNTIME,
    MSG_REGISTER_HANDLERS, MSG_RESTART_DOMAIN, MSG_START_DOMAIN, MSG_STOP_DOMAIN,
    MSG_SUBSCRIBE_DOMAIN_EVENTS, MSG_SYSTEM_DOMAIN_EVENT, MSG_UNSUBSCRIBE_DOMAIN_EVENTS,
    MSG_STORAGE_ASSOCIATION_QUERY,
    MSG_STORAGE_DELETE, MSG_STORAGE_INSERT, MSG_STORAGE_OBJECT_COMMIT, MSG_STORAGE_OBJECT_DELETE,
    MSG_STORAGE_OBJECT_GET, MSG_STORAGE_OBJECT_LIST, MSG_STORAGE_OBJECT_PUT, MSG_STORAGE_QUERY,
    MSG_STORAGE_UPDATE,
    MSG_SUBSCRIBE_LOGS, MSG_SUBSCRIBE_NOTIFY, MSG_SUBSCRIBE_OBSERVER, MSG_SUBSCRIBE_TELEMETRY,
    MSG_SYSTEM_LOG_EVENT, MSG_SYSTEM_NOTIFY_EVENT, MSG_SYSTEM_OBSERVER_EVENT,
    MSG_SYSTEM_TELEMETRY_EVENT, MSG_UNREGISTER_HANDLERS, MSG_UNSUBSCRIBE_LOGS,
    MSG_UNSUBSCRIBE_NOTIFY, MSG_UNSUBSCRIBE_OBSERVER, MSG_UNSUBSCRIBE_TELEMETRY, MSG_UPDATE_DOMAIN,
    MessageReceipt, ObservationEvent, OutboundMessage,
};
pub use router::{CandidateEntry, DrainingEntry, KernelRouter};
pub use services::storage::{DomainStorageEngine, StorageError, StoredRecord};
pub use services::storage::associations::AssociationWarning;
pub use supervisor::DomainSupervisor;
pub use supervisor::client::DomainPipeClient;
pub use supervisor::config::{
    DomainProcessSpec, DomainUpdateResult, SupervisorError,
};

/// Top-level Atelier Kernel host combining:
/// 1. Domain Supervisor (OS child process `Stdio` pipe lifecycle & physical identity binding)
/// 2. Kernel Router (`<domain>.<handler>` routing & `TargetInvalid` pre-send interception)
/// 3. Kernel Ledger (Kernel-generated `message_id` & three-level idempotent delivery)
/// 4. Kernel Observer (Dedicated real-time message lifecycle observation)
/// 5. Domain Storage Engine (Per-domain SQLite table creation & message-driven CRUD)
/// 6. Kernel Logger & LogStore (Structured multi-state logging, ephemeral progress & SQLite hub_logs)
pub struct AtelierKernel {
    _tmp: services::objects::native::tmp::Collector,
    kernel_domain: kernel_domain::KernelDomain,
    observer: Arc<KernelObserver>,
    storage: Arc<DomainStorageEngine>,
    logger: Arc<KernelLogHub>,
    router: Arc<KernelRouter>,
    supervisor: Arc<DomainSupervisor>,
    object_hub: Arc<Mutex<ObjectHub>>,
    // Drop the ledger (and its owner) after the other persistent components.
    ledger: Arc<KernelLedger>,
}

impl AtelierKernel {
    /// Creates a new Atelier Kernel backed by an in-memory SQLite database.
    pub fn new_in_memory() -> Result<Self, StorageError> {
        let ledger = Arc::new(KernelLedger::open_with_db(None)?);
        let storage = Arc::new(DomainStorageEngine::new_in_memory()?);
        let logger = Arc::new(KernelLogHub::new(None)?);
        let project_root = std::env::temp_dir()
            .join(format!("atelier-files-{}", uuid::Uuid::new_v4()));
        let object_hub = Arc::new(Mutex::new(ObjectHub::new(project_root.clone())));
        Self::from_components(ledger, storage, logger, object_hub, None)
    }

    /// Creates a new Atelier Kernel backed by a persistent SQLite database file.
    pub fn open_with_db(db_path: impl AsRef<Path>) -> Result<Self, StorageError> {
        Self::open_with_optional_root(db_path, None)
    }

    /// Same as [`open_with_db`], but uses an explicit C4 project root
    /// (all domain files live under `<project_root>/<domain>/`).
    pub fn open_with_db_and_root(
        db_path: impl AsRef<Path>,
        project_root: impl AsRef<Path>,
    ) -> Result<Self, StorageError> {
        Self::open_with_optional_root(db_path, Some(project_root.as_ref().to_path_buf()))
    }

    fn open_with_optional_root(
        db_path: impl AsRef<Path>,
        project_root: Option<std::path::PathBuf>,
    ) -> Result<Self, StorageError> {
        let kernel = Self::open_persistent(db_path.as_ref(), project_root, None)?;
        kernel.restore_domains()?;
        Ok(kernel)
    }

    #[doc(hidden)]
    pub fn open_cli_host(
        db_path: impl AsRef<Path>,
        project_root: impl AsRef<Path>,
    ) -> Result<Self, StorageError> {
        Self::open_persistent(
            db_path.as_ref(),
            Some(project_root.as_ref().to_owned()),
            std::env::current_exe().ok(),
        )
    }

    #[doc(hidden)]
    pub fn run_preflight_fixture(mode: &str) -> Result<(), Box<dyn std::error::Error>> {
        preflight::fixture(mode)
    }

    #[doc(hidden)]
    pub fn restore_domains(&self) -> Result<(), StorageError> {
        self.supervisor.recover_assembly()
    }

    fn open_persistent(
        db_path: &Path,
        project_root: Option<std::path::PathBuf>,
        fixture_program: Option<std::path::PathBuf>,
    ) -> Result<Self, StorageError> {
        preflight::prerequisites(db_path, project_root.as_deref(), fixture_program)?;
        let kernel = Self::open_file_components(db_path, project_root.clone(), true)?;
        kernel.object_hub.lock().configure_native()?;
        let db = kernel
            .ledger
            .database_path()
            .expect("file-backed database path");
        let db_dir = db.parent().unwrap_or(Path::new("."));
        preflight::runtime(db_dir, project_root.as_deref().unwrap_or(db_dir));
        kernel.storage.begin_association_cycle()?;
        Ok(kernel)
    }

    fn open_file_components(
        db_path: &Path,
        project_root: Option<std::path::PathBuf>,
        live: bool,
    ) -> Result<Self, StorageError> {
        let open = || KernelLedger::open_sharded(db_path);
        let ledger = Arc::new(preflight::initialize(live, "ledger", db_path, open)?);
        let path = ledger.database_path().expect("file-backed database path");
        let storage = Arc::new(preflight::initialize(live, "storage", &path, || {
            DomainStorageEngine::open_file_with_owner(&path, ledger.database_owner())
        })?);
        let logger = Arc::new(preflight::initialize(live, "logger", &path, || {
            KernelLogHub::new_with_owner(Some(&path), ledger.database_owner())
        })?);
        // 未显式给项目根时默认取数据库所在目录（db_path 默认 ./data/atelier_kernel.db → ./data）。
        let project_root = project_root.unwrap_or_else(|| {
            path.parent()
                .map(|p| p.to_path_buf())
                .unwrap_or_else(|| std::path::PathBuf::from("."))
        });
        let object_hub = Arc::new(Mutex::new(preflight::initialize(live, "objects", &path, || {
            ObjectHub::with_db_and_owner(
                project_root.clone(),
                ledger.db_conn.as_ref().unwrap().clone(),
                ledger.database_owner(),
            )
        })?));
        {
            let conn = ledger.db_conn.as_ref().unwrap().lock();
            let owner = ledger.database_owner();
            let _writer = services::database::acquire_writer(owner.as_deref());
            services::storage::associations::protect_host(&conn)?;
        }
        let assembly = preflight::initialize(live, "assembly", &path, || {
            supervisor::assembly::AssemblyStore::open(&path, ledger.database_owner())
        })?;
        Self::from_components(ledger, storage, logger, object_hub, Some(assembly))
    }

    fn from_components(
        ledger: Arc<KernelLedger>,
        storage: Arc<DomainStorageEngine>,
        logger: Arc<KernelLogHub>,
        object_hub: Arc<Mutex<ObjectHub>>,
        assembly: Option<supervisor::assembly::AssemblyStore>,
    ) -> Result<Self, StorageError> {
        let observer = Arc::new(KernelObserver::default());
        let router = Arc::new(KernelRouter::new(
            Arc::clone(&ledger),
            Arc::clone(&observer),
            Arc::clone(&storage),
            Arc::clone(&logger),
            Arc::clone(&object_hub),
        ));
        storage.attach_association_router(Arc::downgrade(&router));
        let kernel_domain = kernel_domain::KernelDomain::assemble(router.clone(), object_hub.clone())?;
        let supervisor = Arc::new(DomainSupervisor::with_assembly(Arc::clone(&router), assembly));
        router.set_supervisor(Arc::downgrade(&supervisor));

        let storage_gc = Arc::downgrade(&storage);
        let ledger_gc = Arc::downgrade(&ledger);
        Ok(Self {
            _tmp: services::objects::native::tmp::Collector::start_with(&object_hub, move || {
                let now = core::protocol::now_millis();
                if let Some(storage) = storage_gc.upgrade() && let Err(error) = storage.collect_expired(now) {
                    eprintln!("business TMP collection: {error}");
                }
                if let Some(ledger) = ledger_gc.upgrade() && let Err(error) = ledger.collect_expired(now) {
                    eprintln!("receipt history collection: {error}");
                }
            })?,
            kernel_domain,
            observer,
            storage,
            logger,
            router,
            supervisor,
            object_hub,
            ledger,
        })
    }

    pub fn ledger(&self) -> &Arc<KernelLedger> {
        &self.ledger
    }

    pub fn object_hub(&self) -> &Arc<Mutex<ObjectHub>> {
        &self.object_hub
    }

    pub fn observer(&self) -> &Arc<KernelObserver> {
        &self.observer
    }

    pub fn storage(&self) -> &Arc<DomainStorageEngine> {
        &self.storage
    }

    pub fn logger(&self) -> &Arc<KernelLogHub> {
        &self.logger
    }

    pub fn router(&self) -> &Arc<KernelRouter> {
        &self.router
    }

    pub fn supervisor(&self) -> &Arc<DomainSupervisor> {
        &self.supervisor
    }

    /// Spawns an external language-agnostic OS child process Domain connected via `Stdio` pipes.
    pub fn spawn_process_domain(&self, spec: DomainProcessSpec) -> Result<u32, SupervisorError> {
        self.supervisor.spawn_process_domain(spec)
    }

    /// Attaches an in-process Domain endpoint bound to `domain_id`.
    pub fn attach_domain(&self, domain_id: &str) -> DomainPipeClient {
        self.supervisor.attach_in_process_domain(domain_id)
    }
}

impl Drop for AtelierKernel {
    fn drop(&mut self) {
        // Signal while this host still owns its supervisor, independent of background Arcs.
        self.supervisor.shutdown();
        self.router.finish_shutdown();
        self.kernel_domain.finish();
        self.ledger.finish_persistence();
    }
}


#[cfg(test)]
#[path = "../tests/cases/transport/payload.rs"]
mod payload_tests;
