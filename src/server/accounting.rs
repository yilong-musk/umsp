use super::admission::BudgetSlot;
use super::log::plog;
use crate::limits::BudgetStore;
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::{mpsc, oneshot};

use axum::response::Response;

use crate::usage::RequestRecord;
use crate::util;

use super::error::{circuit_open_response, messages_error, no_backend_response};
use super::failover::AttemptTarget;
use super::prepare::Prepared;
use super::state::AppState;

struct Write {
    id: String,
    done: oneshot::Sender<()>,
}

pub(super) struct BudgetWriter {
    pub(super) store: Arc<BudgetStore>,
    tx: mpsc::Sender<Write>,
}

impl BudgetWriter {
    pub(super) fn new(dir: &std::path::Path) -> crate::error::Result<Arc<Self>> {
        let store = Arc::new(BudgetStore::load(dir));
        let writer = store.clone();
        let (tx, mut rx) = mpsc::channel::<Write>(1024);
        std::thread::Builder::new()
            .name("budget-writer".into())
            .spawn(move || {
                let mut batch = Vec::new();
                while let Some(write) = rx.blocking_recv() {
                    batch.push(write);
                    while let Ok(write) = rx.try_recv() {
                        batch.push(write);
                    }
                    let saved = writer.flush().is_ok();
                    for write in batch.drain(..) {
                        if saved {
                            let _ = write.done.send(());
                        } else {
                            plog(
                                "error",
                                "budget_persist_failed",
                                &write.id,
                                None,
                                None,
                                None,
                            );
                        }
                    }
                }
            })
            .map_err(|e| crate::error::UmspError::other("BUDGET_WRITER", e.to_string()))?;
        Ok(Arc::new(Self { store, tx }))
    }

    pub(super) fn reserve(&self, slot: BudgetSlot) -> Option<BudgetCharge> {
        Some(BudgetCharge {
            store: self.store.clone(),
            permit: self.tx.clone().try_reserve_owned().ok()?,
            _slot: slot,
        })
    }
}

pub(super) struct BudgetCharge {
    store: Arc<BudgetStore>,
    permit: mpsc::OwnedPermit<Write>,
    // Keep the reservation active even if the response body is dropped first.
    _slot: BudgetSlot,
}

impl BudgetCharge {
    fn settle(self, record: &RequestRecord) -> Option<oneshot::Receiver<()>> {
        let reported = record.total_tokens();
        let missing = record.client_disconnected
            || matches!(
                record.error_code.as_deref(),
                Some("upstream_response_too_large" | "buffer_capacity")
            )
            || (reported == 0 && record.upstream_status.is_some_and(|s| s < 400));
        if !self.store.settle_charge(
            &record.request_id,
            &record.client,
            reported,
            !record.provider.is_empty() && missing,
        ) {
            return None;
        }
        let (done, ack) = oneshot::channel();
        self.permit.send(Write {
            id: record.request_id.clone(),
            done,
        });
        Some(ack)
    }
}

/// Own the ledger row through retries, streaming and cancellation.
pub(super) struct RequestGuard {
    state: AppState,
    started: Instant,
    record: Option<RequestRecord>,
    charge: Option<BudgetCharge>,
}

impl RequestGuard {
    pub(super) fn new(
        state: &AppState,
        request: &mut Prepared,
        protocol: &str,
        stream: bool,
        quirks: &[String],
    ) -> Self {
        Self {
            state: state.clone(),
            started: request.started,
            charge: request.charge.take(),
            record: Some(RequestRecord {
                ts: util::now_rfc3339(),
                request_id: request.request_id.clone(),
                client: request.client.name.clone(),
                client_ip: Some(request.client_ip.clone()),
                protocol: protocol.into(),
                requested_model: request.model.id.clone(),
                stream,
                bytes_in: request.bytes_in,
                quirks: quirks.to_vec(),
                ..RequestRecord::default()
            }),
        }
    }

    pub(super) fn record_mut(&mut self) -> &mut RequestRecord {
        self.record.as_mut().expect("request is active")
    }

    pub(super) fn attempting(&mut self, target: &AttemptTarget, fallbacks: u32) {
        let record = self.record_mut();
        record.provider.clone_from(&target.provider.id);
        record.upstream_model.clone_from(&target.upstream);
        record.fallbacks = fallbacks;
    }

    pub(super) async fn reject_plan(mut self, exhausted: bool) -> Response {
        let record = self.record_mut();
        let response = if exhausted {
            circuit_open_response(&record.protocol, &record.request_id)
        } else if record.quirks.iter().any(|q| q == "count_tokens") {
            messages_error(
                axum::http::StatusCode::NOT_IMPLEMENTED,
                "not_supported_error",
                "not_supported_error",
                &format!(
                    "count_tokens is not supported by any backend of model '{}'",
                    record.requested_model
                ),
                &record.request_id,
            )
        } else {
            no_backend_response(
                &record.protocol,
                &record.requested_model,
                &record.request_id,
            )
        };
        record.status = response.status().as_u16();
        record.error_code = response
            .headers()
            .get("x-umsp-code")
            .and_then(|h| h.to_str().ok())
            .map(String::from);
        self.commit().await;
        response
    }

    pub(super) async fn commit(mut self) {
        if let Some(ack) = self.finish(false) {
            let _ = ack.await;
        }
    }

    fn finish(&mut self, cancelled: bool) -> Option<oneshot::Receiver<()>> {
        let mut record = self.record.take()?;
        if cancelled {
            record.client_disconnected = true;
            record.status = 499;
            record.error_code = Some("client_disconnected".into());
        }
        record.duration_ms = self.started.elapsed().as_millis() as u64;
        let ack = self.charge.take().and_then(|charge| charge.settle(&record));
        self.state.finish_request(&record);
        ack
    }
}

impl Drop for RequestGuard {
    fn drop(&mut self) {
        drop(self.finish(true));
    }
}
