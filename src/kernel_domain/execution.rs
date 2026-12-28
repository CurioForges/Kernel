use std::collections::HashMap;
use std::sync::{Arc, Weak};
use std::thread;

use parking_lot::{Condvar, Mutex};

use crate::core::protocol::*;

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
pub(super) struct ResourceOrder {
    caller_generation: u64,
    target: &'static str,
}

impl ResourceOrder {
    pub(super) fn for_message(caller_generation: u64, message: &KernelMessage) -> Option<Self> {
        let target = match routed_target(&message.target, &message.message_type) {
            KERNEL_REGISTRY_TARGET => KERNEL_REGISTRY_TARGET,
            KERNEL_STORAGE_TARGET => KERNEL_STORAGE_TARGET,
            KERNEL_LOGGER_TARGET => KERNEL_LOGGER_TARGET,
            KERNEL_TELEMETRY_TARGET | KERNEL_NOTIFY_TARGET => KERNEL_NOTIFY_TARGET,
            KERNEL_OBSERVER_TARGET => KERNEL_OBSERVER_TARGET,
            KERNEL_EVENTS_TARGET => KERNEL_EVENTS_TARGET,
            // Runtime reads are independent. Supervisor already owns order at
            // the managed domain's lifecycle operation boundary.
            _ => return None,
        };
        Some(Self {
            caller_generation,
            target,
        })
    }
}

#[derive(Default)]
struct State {
    active: usize,
    last: HashMap<ResourceOrder, Weak<Turn>>,
}

#[derive(Default)]
struct Turn {
    finished: Mutex<bool>,
    wake: Condvar,
}

impl Turn {
    fn wait(&self) {
        let mut finished = self.finished.lock();
        while !*finished {
            self.wake.wait(&mut finished);
        }
    }

    fn finish(&self) {
        *self.finished.lock() = true;
        self.wake.notify_one();
    }
}

#[derive(Default)]
pub(super) struct Executions {
    state: Mutex<State>,
    idle: Condvar,
}

impl Executions {
    pub(super) fn spawn(
        self: &Arc<Self>,
        order: Option<ResourceOrder>,
        execute: impl FnOnce() + Send + 'static,
    ) -> std::io::Result<()> {
        // The receiver admits tasks independently. Related tasks remember the
        // one predecessor whose outcome must precede their own resource action.
        let mut state = self.state.lock();
        let previous = order.and_then(|key| state.last.get(&key).and_then(Weak::upgrade));
        let turn = order.map(|key| (key, Arc::new(Turn::default())));
        let owner = self.clone();
        let execution_turn = turn.clone();
        thread::Builder::new()
            .name("kernel-domain-handler".into())
            .spawn(move || {
                let _execution = Execution {
                    owner,
                    turn: execution_turn,
                };
                if let Some(previous) = previous {
                    previous.wait();
                }
                execute();
            })?;
        state.active += 1;
        if let Some((key, turn)) = turn {
            state.last.insert(key, Arc::downgrade(&turn));
        }
        Ok(())
    }

    pub(super) fn wait(&self) {
        let mut state = self.state.lock();
        while state.active != 0 {
            self.idle.wait(&mut state);
        }
    }
}

struct Execution {
    owner: Arc<Executions>,
    turn: Option<(ResourceOrder, Arc<Turn>)>,
}

impl Drop for Execution {
    fn drop(&mut self) {
        let mut state = self.owner.state.lock();
        if let Some((key, turn)) = &self.turn {
            turn.finish();
            if state
                .last
                .get(key)
                .is_some_and(|last| Weak::as_ptr(last) == Arc::as_ptr(turn))
            {
                state.last.remove(key);
            }
        }
        state.active -= 1;
        if state.active == 0 {
            self.owner.idle.notify_one();
        }
    }
}
