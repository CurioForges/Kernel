//! Hosts the kernel's business handlers on an ordinary domain endpoint.
mod events;
mod logging;
mod observation;
mod processes;
mod registry;
mod runtime;
mod signals;
mod storage;

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc::RecvTimeoutError,
};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use parking_lot::{Condvar, Mutex};
use serde_json::{Value, json};

use crate::core::protocol::*;
use crate::handler_contracts;
use crate::handler_discovery;
use crate::router::KernelRouter;
use crate::services::outbox;
use crate::{DomainPipeClient, ObjectHub, StorageError};

type Outcome = (ContractStatus, Option<Value>);

struct Invocation<'a> {
    message: &'a KernelMessage,
    generation: u64,
}

struct KernelHandlers {
    router: Arc<KernelRouter>,
    objects: Arc<Mutex<ObjectHub>>,
}

impl KernelHandlers {
    fn execute(&self, invocation: &Invocation<'_>) -> Outcome {
        let msg = invocation.message;
        match routed_target(&msg.target, &msg.message_type) {
            KERNEL_REGISTRY_TARGET => self.registry(invocation),
            KERNEL_STORAGE_TARGET => self.storage(invocation),
            KERNEL_LOGGER_TARGET => self.logger(invocation),
            KERNEL_TELEMETRY_TARGET => self.telemetry(invocation),
            KERNEL_NOTIFY_TARGET => self.notify(invocation),
            KERNEL_RUNTIME_TARGET => self.runtime(invocation),
            KERNEL_EVENTS_TARGET => self.events(invocation),
            KERNEL_OBSERVER_TARGET => self.observer(invocation),
            KERNEL_SUPERVISOR_TARGET => self.supervisor(invocation),
            _ => (
                ContractStatus::ExecutionFailed,
                Some(json!({"error":"handler_unavailable"})),
            ),
        }
    }
}

#[derive(Default)]
struct Executions {
    active: Mutex<usize>,
    idle: Condvar,
}

impl Executions {
    fn begin(self: &Arc<Self>) -> Execution {
        *self.active.lock() += 1;
        Execution(self.clone())
    }

    fn wait(&self) {
        let mut active = self.active.lock();
        while *active != 0 {
            self.idle.wait(&mut active);
        }
    }
}

struct Execution(Arc<Executions>);

impl Drop for Execution {
    fn drop(&mut self) {
        let mut active = self.0.active.lock();
        *active -= 1;
        if *active == 0 {
            self.0.idle.notify_one();
        }
    }
}

pub(crate) struct KernelDomain {
    closing: Arc<AtomicBool>,
    receiver: Option<JoinHandle<()>>,
}

impl KernelDomain {
    pub(crate) fn assemble(
        router: Arc<KernelRouter>,
        objects: Arc<Mutex<ObjectHub>>,
    ) -> Result<Self, StorageError> {
        let definitions = handler_discovery::builtin_handler_definitions();
        let contracts =
            handler_contracts::compile(KERNEL_DOMAIN_ID, &definitions).map_err(|error| {
                std::io::Error::other(format!("invalid native handler contract: {error}"))
            })?;
        router.storage().ensure_domain_table(KERNEL_DOMAIN_ID)?;
        let (tx, rx) = outbox::channel(router.ledger().db_conn.as_ref().unwrap().clone());
        let generation = router.attach_builtin_pipe(tx);
        router
            .register_handlers_for_generation(KERNEL_DOMAIN_ID, generation, contracts)
            .map_err(std::io::Error::other)?;
        let client = Arc::new(DomainPipeClient::new(
            KERNEL_DOMAIN_ID.into(),
            generation,
            router.clone(),
            Mutex::new(rx),
        ));
        let handlers = Arc::new(KernelHandlers { router, objects });
        let closing = Arc::new(AtomicBool::new(false));
        let stop = closing.clone();
        let receiver = thread::Builder::new()
            .name("kernel-domain-receiver".into())
            .spawn(move || receive(client, handlers, stop))?;
        Ok(Self {
            closing,
            receiver: Some(receiver),
        })
    }

    pub(crate) fn finish(&mut self) {
        self.closing.store(true, Ordering::Release);
        if let Some(receiver) = self.receiver.take() {
            let _ = receiver.join();
        }
    }
}

impl Drop for KernelDomain {
    fn drop(&mut self) {
        self.finish();
    }
}

fn receive(client: Arc<DomainPipeClient>, handlers: Arc<KernelHandlers>, closing: Arc<AtomicBool>) {
    let executions = Arc::new(Executions::default());
    let received =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            loop {
                match client.recv_frame_timeout(Duration::from_millis(25)) {
                    Ok(KernelToDomainFrame::Deliver(msg)) => {
                        if !client.report_execution(
                            &msg.message_id,
                            &msg.target,
                            ContractStatus::Received,
                            None,
                        ) {
                            continue;
                        }
                        let worker_client = client.clone();
                        let worker_handlers = handlers.clone();
                        let execution = executions.begin();
                        let id = msg.message_id.clone();
                        let target = msg.target.clone();
                        let task = thread::Builder::new()
                            .name("kernel-domain-handler".into())
                            .spawn(move || {
                                let _execution = execution;
                                if !worker_client.report_execution(
                                    &msg.message_id,
                                    &msg.target,
                                    ContractStatus::Started,
                                    None,
                                ) {
                                    return;
                                }
                                let (status, data) =
                                    worker_client.execute_handler(&msg.message_id, || {
                                        let generation = worker_handlers
                                            .router
                                            .ledger()
                                            .source_instance(&msg.message_id)
                                            .unwrap_or_default();
                                        worker_handlers.execute(&Invocation {
                                            message: &msg,
                                            generation,
                                        })
                                    });
                                worker_client.report_execution(
                                    &msg.message_id,
                                    &msg.target,
                                    status,
                                    data,
                                );
                            });
                        if let Err(error) = task {
                            client.report_execution(id, target, ContractStatus::ExecutionFailed,
                        Some(json!({"error":"resource_exhausted","reason":error.to_string()})));
                        }
                    }
                    Ok(_) => {}
                    Err(RecvTimeoutError::Timeout) if closing.load(Ordering::Acquire) => {
                        break true;
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => break false,
                }
            }
        }));
    let generation = Some(client.instance_id());
    if !matches!(received, Ok(true)) {
        handlers.router.mark_domain_faulted_for_instance(
            KERNEL_DOMAIN_ID,
            generation,
            "kernel domain receiver failed",
        );
    }
    executions.wait();
    if matches!(received, Ok(true)) {
        handlers.router.mark_domain_stopped_for_instance(
            KERNEL_DOMAIN_ID,
            generation,
            "kernel host stopped",
        );
    }
}
