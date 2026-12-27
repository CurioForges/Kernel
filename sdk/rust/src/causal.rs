use super::*;
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Weak,
};

tokio::task_local! {
    static HANDLER_SCOPE: CausalContext;
}

struct HandlerScope {
    domain: Weak<Inner>,
    message_id: String,
    active: AtomicBool,
    next_period: AtomicU64,
}

struct Period {
    id: u64,
    active: AtomicBool,
}

/// An explicitly captured handler context for a separately spawned Tokio task.
#[derive(Clone)]
pub struct CausalContext {
    handler: Arc<HandlerScope>,
    period: Option<Arc<Period>>,
}

impl CausalContext {
    /// Execute a future with this context. Capturing does not extend the handler's lifetime.
    pub async fn run<F: Future>(&self, future: F) -> F::Output {
        HANDLER_SCOPE.scope(self.clone(), future).await
    }

    fn belongs_to(&self, domain: &AtelierDomain) -> bool {
        self.handler.domain.ptr_eq(&Arc::downgrade(&domain.0))
    }

    fn is_active(&self) -> bool {
        self.handler.active.load(Ordering::Acquire)
    }
}

struct HandlerGuard(Arc<HandlerScope>);

impl Drop for HandlerGuard {
    fn drop(&mut self) {
        self.0.active.store(false, Ordering::Release);
    }
}

struct PeriodGuard {
    context: CausalContext,
    domain: AtelierDomain,
    period: Arc<Period>,
}

impl Drop for PeriodGuard {
    fn drop(&mut self) {
        if self.period.active.swap(false, Ordering::AcqRel) {
            self.domain.try_scope_event(
                "period_finish", &self.context.handler.message_id,
                json!({"period_instance":self.period.id,"status":if std::thread::panicking() {"failed"} else {"cancelled"}}),
            );
        }
    }
}

impl AtelierDomain {
    pub(crate) fn causal_context(&self) -> Value {
        HANDLER_SCOPE
            .try_with(|context| {
                if !context.belongs_to(self) {
                    return json!({"root":true});
                }
                let mut value = json!({"message_id":context.handler.message_id});
                if !context.is_active() {
                    value["expired"] = json!(true);
                } else if let Some(period) = context
                    .period
                    .as_ref()
                    .filter(|period| period.active.load(Ordering::Acquire))
                {
                    value["period_instance"] = json!(period.id);
                }
                value
            })
            .unwrap_or_else(|_| json!({"root":true}))
    }

    /// Capture an active handler context for explicit propagation to another task.
    pub fn capture_context(&self) -> Option<CausalContext> {
        HANDLER_SCOPE
            .try_with(|context| {
                (context.belongs_to(self) && context.is_active()).then(|| context.clone())
            })
            .ok()
            .flatten()
    }

    /// Observe one direct handler period while polling a future.
    pub async fn period<F: Future<Output = HandlerResult>>(
        &self,
        name: &str,
        future: F,
    ) -> HandlerResult {
        let context = self
            .capture_context()
            .filter(|context| context.period.is_none())
            .ok_or_else(|| DomainExecutionFailed(json!({"error":"no_direct_handler_scope"})))?;
        if name.is_empty()
            || !name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
        {
            return Err(DomainExecutionFailed(
                json!({"error":"invalid_period_name"}),
            ));
        }
        let id = context.handler.next_period.fetch_add(1, Ordering::Relaxed);
        let period = Arc::new(Period {
            id,
            active: AtomicBool::new(true),
        });
        let scoped = CausalContext {
            handler: context.handler.clone(),
            period: Some(period.clone()),
        };
        let _guard = PeriodGuard {
            context,
            domain: self.clone(),
            period: period.clone(),
        };
        self.scope_event(
            "period_start",
            &scoped.handler.message_id,
            json!({"period_instance":id,"name":name}),
        )
        .await;
        let result = scoped.run(future).await;
        let status = if result.is_ok() {
            "completed"
        } else {
            "failed"
        };
        self.scope_event(
            "period_finish",
            &scoped.handler.message_id,
            json!({"period_instance":id,"status":status}),
        )
        .await;
        period.active.store(false, Ordering::Release);
        result
    }

    fn scope_frame(event: &str, message_id: &str, mut fields: Value) -> Outbound {
        fields["event"] = json!(event);
        fields["message_id"] = json!(message_id);
        Outbound {
            frame: OutboundFrame::Json(json!({"frame_type":"log","record":{},"context":fields})),
            written: None,
        }
    }

    async fn scope_event(&self, event: &str, id: &str, fields: Value) {
        if let Ok(permit) = self.write_permit(None).await {
            permit.send(Self::scope_frame(event, id, fields));
        }
    }

    fn try_scope_event(&self, event: &str, id: &str, fields: Value) {
        let writer = self.0.state.lock().unwrap().writer.clone();
        if writer.is_some_and(|writer| {
            writer
                .try_send(Self::scope_frame(event, id, fields))
                .is_err()
        }) {
            self.0.state.lock().unwrap().stats.dropped_frames += 1;
        }
    }

    pub(crate) async fn run_handler(
        &self,
        handler: Handler,
        message: Message,
    ) -> std::result::Result<HandlerResult, tokio::task::JoinError> {
        let context = CausalContext {
            handler: Arc::new(HandlerScope {
                domain: Arc::downgrade(&self.0),
                message_id: message.message_id.clone(),
                active: AtomicBool::new(true),
                next_period: AtomicU64::new(1),
            }),
            period: None,
        };
        let execution = context.clone();
        let domain = self.clone();
        let joined = tokio::spawn(async move {
            let _guard = HandlerGuard(execution.handler.clone());
            domain
                .scope_event("handler_enter", &execution.handler.message_id, json!({}))
                .await;
            execution.run(async move { handler(message).await }).await
        })
        .await;
        let status = match &joined {
            Ok(Ok(_)) => "completed",
            Err(error) if error.is_cancelled() => "cancelled",
            _ => "failed",
        };
        self.scope_event(
            "handler_exit",
            &context.handler.message_id,
            json!({"status":status}),
        )
        .await;
        joined
    }
}
