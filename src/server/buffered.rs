use std::time::Instant;

use axum::body::Body;
use axum::http::StatusCode;
use axum::response::Response;

use super::accounting::RequestGuard;
use super::error::{
    Protocol, circuit_open_response, client_response_headers, gateway_error,
    mapped_upstream_status, protocol_gateway_error, upstream_failure_response,
};
use super::failover::{
    AttemptLoop, AttemptResult, AttemptsOutcome, attempt_candidates, note_circuit_error,
    note_circuit_result, run_attempts,
};
use super::log::plog;
use super::prepare::Prepared;
use super::state::AppState;

/// Which non-streaming upstream call a handler is making.
///
/// `MessagesCountTokens` rides the Messages protocol but has its own endpoint
/// (`/v1/messages/count_tokens`) and its own usage shape.
#[derive(Debug, Clone)]
pub(super) enum NonStreamCall {
    Chat,
    Responses,
    Messages { query: Option<String> },
    MessagesCountTokens,
}

impl NonStreamCall {
    /// Ledger `protocol` value: count_tokens is a Messages-protocol call.
    pub(super) fn protocol(&self) -> Protocol {
        match self {
            NonStreamCall::Chat => Protocol::Chat,
            NonStreamCall::Responses => Protocol::Responses,
            NonStreamCall::Messages { .. } | NonStreamCall::MessagesCountTokens => {
                Protocol::Messages
            }
        }
    }

    pub(super) fn query(&self) -> Option<&str> {
        match self {
            NonStreamCall::Messages { query } => query.as_deref(),
            _ => None,
        }
    }

    /// Ledger quirk label for calls that are not one of the three entry points.
    pub(super) fn quirk(&self) -> Option<&'static str> {
        match self {
            NonStreamCall::MessagesCountTokens => Some("count_tokens"),
            _ => None,
        }
    }
}

/// Shared non-streaming proxy path: one upstream call, one ledger row.
///
/// A provider that speaks the client protocol relays the body. A mismatch
/// translates the successful body back into the client's protocol.
pub(super) async fn proxy_non_stream(
    state: AppState,
    mut prepared: Prepared,
    request_quirks: Vec<String>,
    call: NonStreamCall,
) -> Response {
    let protocol_kind = call.protocol();
    let protocol = protocol_kind.as_str();
    let count_tokens = matches!(call, NonStreamCall::MessagesCountTokens);
    let mut request_quirks = request_quirks;
    if let Some(quirk) = call.quirk() {
        request_quirks.push(quirk.to_string());
    }
    let mut guard = RequestGuard::new(&state, &mut prepared, protocol, false, &request_quirks);
    let Prepared {
        input_lease: _input_lease,
        cfg,
        client,
        request_id,
        model,
        payload,
        client_headers,
        ..
    } = prepared;
    let up = state.upstream();
    let candidates = attempt_candidates(
        &cfg,
        &model,
        protocol,
        count_tokens,
        &state.catalog_snapshot(),
    );
    let AttemptsOutcome {
        conversation,
        last,
        translation_error,
        exhausted,
        ..
    } = run_attempts(
        AttemptLoop {
            state: &state,
            model_id: &model.id,
            protocol: protocol_kind,
            request_id: &request_id,
            client_name: &client.name,
            payload: &payload,
            client_headers: &client_headers,
            request_quirks: &request_quirks,
            use_pin: !count_tokens,
            translate_buffered_response: true,
        },
        &candidates,
        &mut guard,
        |target, attempt_body, attempt_headers, probe_gen| {
            let state = &state;
            let up = &up;
            let call = &call;
            async move {
                let attempt_started = Instant::now();
                let outcome = if count_tokens {
                    up.count_tokens(&target.provider, &attempt_body, &attempt_headers)
                        .await
                } else {
                    match target.upstream_protocol.as_str() {
                        "responses" => {
                            up.responses(&target.provider, &attempt_body, &attempt_headers)
                                .await
                        }
                        "messages" => {
                            let query = (protocol_kind == Protocol::Messages)
                                .then(|| call.query())
                                .flatten();
                            up.messages(&target.provider, query, &attempt_body, &attempt_headers)
                                .await
                        }
                        "pi" => {
                            up.pi(&target.provider, &attempt_body, &attempt_headers)
                                .await
                        }
                        _ => {
                            up.chat(
                                &target.provider,
                                &target.upstream,
                                &attempt_body,
                                &attempt_headers,
                            )
                            .await
                        }
                    }
                };
                match outcome {
                    Ok(outcome) => {
                        state.note_health(
                            &target.provider.id,
                            outcome.status,
                            outcome.duration_ms,
                            (outcome.status >= 400).then(|| format!("http_{}", outcome.status)),
                        );
                        note_circuit_result(state, &target, outcome.status, probe_gen);
                        AttemptResult::Response(outcome)
                    }
                    Err(
                        err @ (super::client::ProxyError::Capacity
                        | super::client::ProxyError::ResponseTooLarge),
                    ) => AttemptResult::Error(err),
                    Err(err) => {
                        state.note_health(
                            &target.provider.id,
                            None,
                            attempt_started.elapsed().as_millis() as u64,
                            Some(err.code().to_string()),
                        );
                        note_circuit_error(state, &target, &err);
                        AttemptResult::Error(err)
                    }
                }
            }
        },
    )
    .await;
    let Some((result, target, _inflight)) = last else {
        return guard.reject_plan(exhausted).await;
    };
    let record = guard.record_mut();
    match result {
        AttemptResult::Response(outcome) | AttemptResult::Failure(outcome) => {
            if translation_error.is_some() {
                record.status = StatusCode::BAD_GATEWAY.as_u16();
                record.upstream_status = Some(outcome.upstream_status);
                record.error_code = Some("translation_failed".to_string());
                guard.commit().await;
                return protocol_gateway_error(
                    protocol,
                    StatusCode::BAD_GATEWAY,
                    "translation_failed",
                    "the upstream response could not be translated",
                    &request_id,
                );
            }
            record.status = mapped_upstream_status(outcome.status);
            record.upstream_status = Some(outcome.upstream_status);
            record.bytes_out = outcome.body.len() as u64;
            record.upstream_request_id = outcome.upstream_request_id.clone();
            record.quirks.extend(outcome.quirks.iter().cloned());
            if let Some(usage) = outcome.usage {
                record.prompt_tokens = usage.input_tokens;
                record.completion_tokens = usage.output_tokens;
                record.cached_tokens = usage.cached_tokens;
                record.cache_creation_tokens = usage.cache_creation_tokens;
                record.reasoning_tokens = usage.reasoning_tokens;
            } else if outcome.status < 400 && (protocol == "responses" || protocol == "messages") {
                // Responses / Messages only: never estimate tokens, record that
                // we looked and the upstream did not report usage.
                record.quirks.push("usage_missing".to_string());
            }
            if outcome.status >= 400 {
                record.error_code = Some(format!("upstream_{}", outcome.status));
            }
            guard.commit().await;

            if let Some(key) = conversation.as_deref().filter(|_| outcome.status < 400) {
                crate::reasoning::remember_carry_from_response(
                    protocol,
                    &outcome.body,
                    key,
                    &target.provider.id,
                );
            }

            if outcome.status >= 400 {
                return upstream_failure_response(protocol, outcome.status, &request_id);
            }

            let mut builder = Response::builder().status(outcome.status);
            for (name, value) in client_response_headers(&outcome.headers) {
                builder = builder.header(name, value);
            }
            builder
                .header("x-umsp-request-id", &request_id)
                .body(Body::from(outcome.lease.into_bytes(outcome.body)))
                .unwrap_or_else(|_| {
                    gateway_error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "response_build_failed",
                        "failed to build response",
                        &request_id,
                    )
                })
        }
        AttemptResult::Error(err) => {
            let (status, code, message) = (err.status(), err.code(), err.client_message());
            record.status = status.as_u16();
            record.error_code = Some(code.to_string());
            guard.commit().await;
            plog(
                "warn",
                "upstream_error",
                &request_id,
                Some(&client.name),
                Some(&target.provider.id),
                Some(code),
            );
            protocol_gateway_error(protocol, status, code, message, &request_id)
        }
        AttemptResult::CircuitOpen { reason } => {
            record.status = StatusCode::SERVICE_UNAVAILABLE.as_u16();
            record.error_code = Some("provider_circuit_open".to_string());
            guard.commit().await;
            plog(
                "warn",
                "circuit_open_reject",
                &request_id,
                Some(&client.name),
                Some(&target.provider.id),
                reason.as_deref().or(Some("provider_circuit_open")),
            );
            circuit_open_response(protocol, &request_id)
        }
        AttemptResult::Untranslatable { message } => {
            record.status = StatusCode::BAD_REQUEST.as_u16();
            record.error_code = Some("translation_failed".to_string());
            guard.commit().await;
            protocol_gateway_error(
                protocol,
                StatusCode::BAD_REQUEST,
                "translation_failed",
                &message,
                &request_id,
            )
        }
        AttemptResult::Stream(_) => unreachable!("non-streaming path cannot produce a stream"),
    }
}
