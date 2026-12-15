use std::time::Instant;

use axum::response::Response;

use crate::usage::RequestRecord;
use crate::util;

use super::error::{circuit_open_response, messages_error, no_backend_response};
use super::failover::AttemptTarget;
use super::prepare::Prepared;
use super::state::AppState;

/// Own the ledger row through retries, streaming and cancellation.
pub(super) struct RequestGuard {
    state: AppState,
    started: Instant,
    record: Option<RequestRecord>,
}

impl RequestGuard {
    pub(super) fn new(
        state: &AppState,
        request: &Prepared,
        protocol: &str,
        stream: bool,
        quirks: &[String],
    ) -> Self {
        Self {
            state: state.clone(),
            started: request.started,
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

    pub(super) fn reject_plan(mut self, exhausted: bool) -> Response {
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
        self.commit();
        response
    }

    pub(super) fn commit(mut self) {
        self.finish(false);
    }

    fn finish(&mut self, cancelled: bool) {
        if let Some(mut record) = self.record.take() {
            if cancelled {
                record.client_disconnected = true;
                record.status = 499;
                record.error_code = Some("client_disconnected".into());
            }
            record.duration_ms = self.started.elapsed().as_millis() as u64;
            self.state.finish_request(&record);
        }
    }
}

impl Drop for RequestGuard {
    fn drop(&mut self) {
        self.finish(true);
    }
}
