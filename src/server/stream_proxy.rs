use std::time::{Duration, Instant};

use axum::body::{Body, Bytes};
use axum::http::StatusCode;
use axum::response::Response;

use super::accounting::RequestGuard;
use crate::stream;
use crate::usage::Usage;

use super::client::{ChatOutcome, ChatStream};
use super::error::{
    Protocol, circuit_open_response, gateway_error, mapped_upstream_status, protocol_gateway_error,
    upstream_failure_response,
};
use super::failover::{
    AttemptLoop, AttemptResult, AttemptsOutcome, attempt_candidates, note_circuit_error,
    note_circuit_result, run_attempts,
};
use super::log::{plog, plog_health, plog_route};
use super::prepare::Prepared;
use super::state::AppState;
use crate::sse::{self, LineFramer, LinePiece};

/// Which protocol a streaming proxy is carrying, and how its bytes are shaped.
#[derive(Clone, Copy, Debug)]
pub(super) enum StreamProtocol {
    Chat,
    Responses { emit_event_lines: bool },
    Messages,
    Pi,
}

impl StreamProtocol {
    pub(super) fn protocol(self) -> Protocol {
        match self {
            StreamProtocol::Chat => Protocol::Chat,
            StreamProtocol::Responses { .. } => Protocol::Responses,
            StreamProtocol::Messages => Protocol::Messages,
            StreamProtocol::Pi => Protocol::Pi,
        }
    }

    pub(super) fn name(self) -> &'static str {
        self.protocol().as_str()
    }

    pub(super) fn observer(self) -> stream::Observer {
        match self {
            StreamProtocol::Chat => stream::Observer::chat(),
            StreamProtocol::Responses { emit_event_lines } => {
                stream::Observer::responses(emit_event_lines)
            }
            StreamProtocol::Messages => stream::Observer::messages(),
            StreamProtocol::Pi => stream::Observer::pi(),
        }
    }
}

/// Streaming proxy for Chat Completions / Responses / Messages: open the
/// upstream stream, then hand the live body to `pump_stream` and an
/// unaggregated byte stream to the client.
pub(super) async fn proxy_stream(
    state: AppState,
    mut prepared: Prepared,
    request_quirks: Vec<String>,
    protocol: StreamProtocol,
) -> Response {
    let mut guard = RequestGuard::new(
        &state,
        &mut prepared,
        protocol.name(),
        true,
        &request_quirks,
    );
    let Prepared {
        input_lease: _input_lease,
        cfg,
        client,
        request_id,
        started,
        model,
        payload,
        client_headers,
        query,
        ..
    } = prepared;
    let up = state.upstream();
    let header_timeout = Duration::from_secs(cfg.server.stream_header_timeout_s.max(1));
    let protocol_kind = protocol.protocol();
    let protocol_name = protocol.name();

    let candidates = attempt_candidates(
        &cfg,
        &model,
        protocol_name,
        false,
        &state.catalog_snapshot(),
    );
    // A retry is only possible before any byte reaches the client, so
    // everything up to the `200` below is safe.
    let AttemptsOutcome {
        conversation,
        stream_probe,
        last,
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
            use_pin: true,
            translate_buffered_response: false,
        },
        &candidates,
        &mut guard,
        |target, attempt_body, attempt_headers, probe_gen| {
            let state = &state;
            let up = &up;
            let query = &query;
            async move {
                let attempt_started = Instant::now();
                let upstream_query = if target.upstream_protocol == "messages" {
                    query.as_deref()
                } else {
                    None
                };
                let opened = match target.upstream_protocol.as_str() {
                    "responses" => {
                        up.responses_stream(
                            &target.provider,
                            &attempt_body,
                            &attempt_headers,
                            header_timeout,
                        )
                        .await
                    }
                    "messages" => {
                        up.messages_stream(
                            &target.provider,
                            upstream_query,
                            &attempt_body,
                            &attempt_headers,
                            header_timeout,
                        )
                        .await
                    }
                    "pi" => {
                        up.pi_stream(
                            &target.provider,
                            &attempt_body,
                            &attempt_headers,
                            header_timeout,
                        )
                        .await
                    }
                    _ => {
                        up.chat_stream(
                            &target.provider,
                            &attempt_body,
                            &attempt_headers,
                            header_timeout,
                        )
                        .await
                    }
                };
                match opened {
                    Ok(stream) => {
                        let json = stream
                            .response
                            .headers()
                            .get("content-type")
                            .and_then(|h| h.to_str().ok())
                            .is_some_and(|h| {
                                h.split(';').next().is_some_and(|t| {
                                    t.trim().eq_ignore_ascii_case("application/json")
                                })
                            });
                        if (200..300).contains(&stream.status) && !json {
                            return AttemptResult::Stream(stream);
                        }
                        let ChatStream {
                            status: upstream_status,
                            headers,
                            upstream_request_id,
                            response,
                        } = stream;
                        let status = if upstream_status < 400 {
                            502
                        } else {
                            upstream_status
                        };
                        note_circuit_result(state, &target, status, probe_gen);
                        state.note_health(
                            &target.provider.id,
                            status,
                            attempt_started.elapsed().as_millis() as u64,
                            Some(format!("http_{status}")),
                        );
                        let (body, lease) = tokio::time::timeout(
                            Duration::from_secs(10),
                            super::buffer::upstream_body(response, &up.cfg.server),
                        )
                        .await
                        .ok()
                        .and_then(Result::ok)
                        .unwrap_or_default();
                        AttemptResult::Failure(ChatOutcome {
                            status,
                            upstream_status,
                            headers,
                            body,
                            lease,
                            usage: None,
                            quirks: Vec::new(),
                            upstream_request_id,
                            duration_ms: attempt_started.elapsed().as_millis() as u64,
                        })
                    }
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

    let Some((result, target, inflight)) = last else {
        return guard.reject_plan(exhausted).await;
    };

    let stream = match result {
        AttemptResult::Stream(stream) => stream,
        AttemptResult::Error(err) => {
            let (status, code, message) = (err.status(), err.code(), err.client_message());
            {
                let record = guard.record_mut();
                record.status = status.as_u16();
                record.error_code = Some(code.to_string());
            }
            guard.commit().await;
            plog(
                "warn",
                "upstream_error",
                &request_id,
                Some(&client.name),
                Some(&target.provider.id),
                Some(code),
            );
            return protocol_gateway_error(protocol_name, status, code, message, &request_id);
        }
        AttemptResult::CircuitOpen { reason } => {
            {
                let record = guard.record_mut();
                record.status = StatusCode::SERVICE_UNAVAILABLE.as_u16();
                record.error_code = Some("provider_circuit_open".to_string());
            }
            guard.commit().await;
            plog(
                "warn",
                "circuit_open_reject",
                &request_id,
                Some(&client.name),
                Some(&target.provider.id),
                reason.as_deref().or(Some("provider_circuit_open")),
            );
            return circuit_open_response(protocol_name, &request_id);
        }
        AttemptResult::Untranslatable { message } => {
            {
                let record = guard.record_mut();
                record.status = StatusCode::BAD_REQUEST.as_u16();
                record.error_code = Some("translation_failed".to_string());
            }
            guard.commit().await;
            return protocol_gateway_error(
                protocol_name,
                StatusCode::BAD_REQUEST,
                "translation_failed",
                &message,
                &request_id,
            );
        }
        AttemptResult::Failure(outcome) => {
            let record = guard.record_mut();
            record.status = mapped_upstream_status(outcome.status);
            record.upstream_status = Some(outcome.upstream_status);
            record.upstream_request_id = outcome.upstream_request_id;
            record.error_code = Some(format!("upstream_{}", outcome.status));
            guard.commit().await;
            return upstream_failure_response(protocol_name, outcome.status, &request_id);
        }
        AttemptResult::Response(_) => {
            unreachable!("streaming path cannot produce a buffered response")
        }
    };

    let status = stream.status;

    {
        let record = guard.record_mut();
        record.status = status;
        record.upstream_status = Some(status);
        record.upstream_request_id = stream.upstream_request_id;
    }
    let (tx, rx) = tokio::sync::mpsc::channel::<std::result::Result<Bytes, std::io::Error>>(32);
    let body_stream = futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    });

    let bridge = if target.upstream_protocol == protocol_name {
        None
    } else {
        Some(
            crate::translate::StreamBridge::new(
                &target.upstream_protocol,
                protocol_name,
                &target.model.id,
                matches!(
                    protocol,
                    StreamProtocol::Responses {
                        emit_event_lines: true
                    }
                ),
            )
            .expect("client and upstream protocols are chat, responses, or messages"),
        )
    };
    let inflight = inflight.expect("a live stream holds the in-flight gauge");
    // From here on the pump owns the record and writes it when the stream ends.
    tokio::spawn(pump_stream(
        state.clone(),
        target.provider.id.clone(),
        conversation,
        stream.response,
        tx,
        guard,
        started,
        Duration::from_secs(cfg.server.stream_idle_timeout_s.max(1)),
        Duration::from_secs(cfg.server.stream_keepalive_s.max(1)),
        protocol,
        bridge,
        stream_probe,
        inflight,
    ));

    // Framing is ours and no upstream header reaches the client: vendor trace
    // ids and cookies would tell a caller which provider served the request.
    let builder =
        Response::builder().status(StatusCode::from_u16(status).unwrap_or(StatusCode::OK));
    builder
        .header(axum::http::header::CONTENT_TYPE, "text/event-stream")
        .header(axum::http::header::CACHE_CONTROL, "no-cache")
        .header("x-accel-buffering", "no")
        .header("x-umsp-request-id", &request_id)
        .body(Body::from_stream(body_stream))
        .unwrap_or_else(|_| {
            gateway_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "response_build_failed",
                "failed to build response",
                &request_id,
            )
        })
}

/// Forward upstream SSE bytes to the client while observing a copy for the
/// ledger.
///
/// Bytes are forwarded verbatim except for the Responses `event:` lines
/// OpenDesign omits. Keep-alive comments fill silence, idle gaps end the
/// stream with a protocol-native error, and a client disconnect cancels the
/// upstream request. See `docs/protocols.md` for the full streaming rules.
pub(super) enum PumpObserver {
    Native(Box<stream::Observer>),
    Bridge(Box<crate::translate::StreamBridge>),
}

impl PumpObserver {
    pub(super) fn transform(&mut self, chunk: &[u8], out: &mut Vec<u8>) -> bool {
        match self {
            Self::Native(observer) => observer.transform(chunk, out),
            Self::Bridge(bridge) => bridge.push(chunk, out),
        }
    }

    pub(super) fn finish(&mut self, out: &mut Vec<u8>) {
        match self {
            Self::Native(observer) => observer.finish(out),
            Self::Bridge(bridge) => bridge.finish(out),
        }
    }

    pub(super) fn done(&self) -> bool {
        match self {
            Self::Native(observer) => observer.done(),
            Self::Bridge(bridge) => bridge.done(),
        }
    }

    fn failed(&self) -> bool {
        match self {
            Self::Native(observer) => observer.failed(),
            Self::Bridge(bridge) => bridge.failed(),
        }
    }

    pub(super) fn usage(&self) -> Option<Usage> {
        match self {
            Self::Native(observer) => observer.usage(),
            Self::Bridge(bridge) => bridge.usage(),
        }
    }

    pub(super) fn keepalive(&self) -> &'static [u8] {
        match self {
            Self::Native(observer) => observer.keepalive(),
            Self::Bridge(bridge) => bridge.keepalive(),
        }
    }

    pub(super) fn error_event(&mut self, message: &str) -> Vec<u8> {
        match self {
            Self::Native(observer) => observer.error_event(message),
            Self::Bridge(bridge) => bridge.error_event(message),
        }
    }
}

/// Collect enough of a Chat SSE stream to remember the assistant reasoning by
/// tool call id. The client may drop `reasoning_content`, so the next request
/// only carries the ids.
struct ChatCarry {
    lines: LineFramer,
    text: String,
    calls: Vec<String>,
    incomplete: bool,
}

impl ChatCarry {
    fn new() -> Self {
        Self {
            lines: LineFramer::new(sse::MAX_OBSERVER_LINE_BYTES),
            text: String::new(),
            calls: Vec::new(),
            incomplete: false,
        }
    }

    fn push(&mut self, bytes: &[u8]) {
        if self.incomplete {
            return;
        }
        self.lines.push(bytes, |piece| {
            let LinePiece::Line(line) = piece else {
                self.incomplete = true;
                return;
            };
            let Some((b"data", payload)) = sse::parse_field(sse::trim_eol(line)) else {
                return;
            };
            let Ok(payload) = std::str::from_utf8(payload) else {
                return;
            };
            // Escaped JSON keys can spell either field without a literal match.
            if !payload.contains('\\')
                && !payload.contains("\"reasoning_content\"")
                && !payload.contains("\"tool_calls\"")
            {
                return;
            }
            let Ok(value) = serde_json::from_str::<serde_json::Value>(payload) else {
                return;
            };
            let Some(choice) = value
                .get("choices")
                .and_then(serde_json::Value::as_array)
                .and_then(|choices| choices.first())
            else {
                return;
            };
            for key in ["delta", "message"] {
                let Some(message) = choice.get(key) else {
                    continue;
                };
                if let Some(text) = message
                    .get("reasoning_content")
                    .and_then(serde_json::Value::as_str)
                {
                    if self.text.len() + text.len() > sse::MAX_EVENT_BYTES {
                        self.incomplete = true;
                        return;
                    }
                    self.text.push_str(text);
                }
                for call in message
                    .get("tool_calls")
                    .and_then(serde_json::Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    if let Some(id) = call.get("id").and_then(serde_json::Value::as_str)
                        && !self.calls.iter().any(|known| known == id)
                    {
                        if self.calls.len() >= 128 || id.len() > 1024 {
                            self.incomplete = true;
                            return;
                        }
                        self.calls.push(id.to_string());
                    }
                }
            }
        });
    }

    fn remember(self, conversation: &str, provider: &str) {
        if !self.incomplete && !self.text.is_empty() && !self.calls.is_empty() {
            crate::reasoning::remember_carry_text(conversation, provider, &self.calls, &self.text);
        }
    }
}

type Downstream = tokio::sync::mpsc::Sender<std::io::Result<Bytes>>;

async fn deliver(tx: &Downstream, data: Bytes, timeout: Duration) -> Result<(), &'static str> {
    tokio::time::timeout(timeout, tx.send(Ok(data)))
        .await
        .map_err(|_| "downstream_write_timeout")?
        .map_err(|_| "client_disconnected")
}

async fn deliver_buffer(
    tx: &Downstream,
    data: Vec<u8>,
    limit: usize,
    timeout: Duration,
) -> Result<(), &'static str> {
    let mut lease = super::buffer::Lease::default();
    lease
        .cover(data.len(), limit)
        .map_err(|_| "buffer_capacity")?;
    deliver(tx, lease.into_bytes(data), timeout).await
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn pump_stream(
    state: AppState,
    provider_id: String,
    conversation: Option<String>,
    resp: reqwest::Response,
    tx: Downstream,
    mut guard: RequestGuard,
    started: Instant,
    idle: Duration,
    keepalive: Duration,
    protocol: StreamProtocol,
    bridge: Option<crate::translate::StreamBridge>,
    probe: Option<crate::circuit::ProbeGuard>,
    // Held for the whole stream so `umsp_inflight_requests` counts it.
    _inflight: crate::metrics::Inflight,
) {
    use futures_util::StreamExt;
    use stream::StreamEnd;

    let record = guard.record_mut();
    let config = state.cfg();
    let timeout = Duration::from_secs(config.server.stream_write_timeout_s);
    let budget = config.server.max_buffered_bytes;
    let mut delivery_error = None;
    let mut upstream = resp.bytes_stream();
    let mut observer = match bridge {
        Some(bridge) => PumpObserver::Bridge(Box::new(bridge)),
        None => PumpObserver::Native(Box::new(protocol.observer())),
    };
    let keepalive_frame = observer.keepalive();
    let mut carry =
        (conversation.is_some() && matches!(protocol, StreamProtocol::Chat)).then(ChatCarry::new);
    let mut bytes_out: u64 = 0;
    let mut tail = Vec::new();
    let openai = matches!(
        protocol,
        StreamProtocol::Chat | StreamProtocol::Responses { .. }
    );
    let mut ka_deadline = tokio::time::Instant::now() + keepalive;
    // The idle deadline only moves when upstream bytes arrive. Keepalive
    // frames are gateway-generated and must not extend it, otherwise a silent
    // upstream would be kept open forever.
    let mut idle_deadline = tokio::time::Instant::now() + idle;

    let end = loop {
        tokio::select! {
            biased;
            _ = tx.closed() => break StreamEnd::Disconnected,
            _ = tokio::time::sleep_until(ka_deadline) => {
                if let Err(code) = deliver(&tx, Bytes::from_static(keepalive_frame), timeout).await {
                    delivery_error = Some(code);
                    break StreamEnd::Disconnected;
                }
                bytes_out += keepalive_frame.len() as u64;
                ka_deadline = tokio::time::Instant::now() + keepalive;
            }
            item = upstream.next() => {
                match item {
                    None => {
                        observer.finish(&mut tail);
                        if observer.failed() || (!openai && !observer.done()) {
                            break StreamEnd::Failed;
                        }
                        break StreamEnd::Complete;
                    }
                    Some(Err(_)) => break StreamEnd::Failed,
                    Some(Ok(chunk)) => {
                        idle_deadline = tokio::time::Instant::now() + idle;
                        let mut out = Vec::with_capacity(chunk.len() + 32);
                        if observer.transform(&chunk, &mut out) && record.ttft_ms.is_none() {
                            record.ttft_ms = Some(started.elapsed().as_millis() as u64);
                        }
                        let len = out.len() as u64;
                        if let Some(carry) = &mut carry {
                            carry.push(&out);
                        }
                        if !out.is_empty()
                            && let Err(code) = deliver_buffer(&tx, out, budget, timeout).await
                        {
                            delivery_error = Some(code);
                            break StreamEnd::Disconnected;
                        }
                        bytes_out += len;
                        ka_deadline = tokio::time::Instant::now() + keepalive;
                        if observer.done() {
                            break if observer.failed() { StreamEnd::Failed } else { StreamEnd::Complete };
                        }
                    }
                }
            }
            _ = tokio::time::sleep_until(idle_deadline) => break StreamEnd::TimedOut,
        }
    };

    let mut disconnected = end == StreamEnd::Disconnected;
    let failure = match end {
        StreamEnd::TimedOut => Some(("upstream_stream_timeout", "upstream stream idle timeout")),
        StreamEnd::Failed => Some((
            "upstream_stream_error",
            "upstream stream terminated before completion",
        )),
        StreamEnd::Disconnected if observer.failed() => {
            Some(("upstream_stream_error", stream::STREAM_FAILURE))
        }
        StreamEnd::Complete | StreamEnd::Disconnected => None,
    };
    if let Some((code, message)) = failure {
        state.metrics().note_upstream_error(&record.provider, code);
        record.error_code = Some(code.to_string());
        if !observer.failed() {
            tail.extend_from_slice(&observer.error_event(message));
        }
    }
    if !disconnected && openai && (failure.is_some() || !observer.done()) {
        tail.extend_from_slice(stream::DONE_EVENT);
    }
    if !tail.is_empty() && !disconnected {
        let len = tail.len() as u64;
        if let Some(carry) = &mut carry {
            carry.push(&tail);
        }
        match deliver_buffer(&tx, tail, budget, timeout.min(Duration::from_secs(5))).await {
            Ok(()) => bytes_out += len,
            Err(code) => {
                delivery_error = Some(code);
                disconnected = true;
            }
        }
    }

    // A stream that failed after its 200 is evidence against the provider:
    // count it toward the circuit and drop the five-hour pin so the next
    // request can select again. A clean end is the stream's success. A client
    // disconnect says nothing about the provider and records neither.
    if !disconnected || failure.is_some() {
        state.note_health(
            &provider_id,
            record.status,
            started.elapsed().as_millis() as u64,
            record.error_code.clone(),
        );
        match record.error_code.clone() {
            Some(code) => {
                if state.circuits().record_failure(&provider_id, &code) {
                    plog_health("circuit_open", &provider_id, &record.upstream_model, &code);
                }
                if state.forget_route(&record.requested_model, &provider_id) {
                    plog_route("route_unpin", &record.requested_model, &provider_id, &code);
                }
                if let Some(key) = conversation.as_deref() {
                    state.forget_conversation(key, &provider_id);
                }
            }
            None => {
                let closed = match &probe {
                    Some(guard) => state
                        .circuits()
                        .record_probe_success(&provider_id, guard.generation()),
                    None => state.circuits().record_success(&provider_id),
                };
                if closed.is_some() {
                    plog_health(
                        "circuit_close",
                        &provider_id,
                        &record.upstream_model,
                        "success",
                    );
                }
                super::failover::note_route_success(&state, &record.requested_model, &provider_id);
                if let Some(key) = conversation.as_deref() {
                    state.note_conversation(key, &provider_id);
                    if let Some(carry) = carry.take() {
                        carry.remember(key, &provider_id);
                    }
                }
            }
        }
    }

    record.client_disconnected = disconnected;
    record.bytes_out = bytes_out;
    match observer.usage() {
        Some(usage) => {
            record.prompt_tokens = usage.input_tokens;
            record.completion_tokens = usage.output_tokens;
            record.cached_tokens = usage.cached_tokens;
            record.cache_creation_tokens = usage.cache_creation_tokens;
            record.reasoning_tokens = usage.reasoning_tokens;
        }
        None if record.error_code.is_none() && !disconnected => {
            record.quirks.push("usage_missing".to_string());
        }
        None => {}
    }

    if let Some(code) = record.error_code.clone() {
        plog(
            "warn",
            "upstream_stream_error",
            &record.request_id,
            Some(&record.client),
            Some(&provider_id),
            Some(&code),
        );
    }
    if disconnected {
        if let Some(code) = delivery_error {
            record.error_code.get_or_insert_with(|| code.into());
        }
        plog(
            "info",
            delivery_error.unwrap_or("client_disconnected"),
            &record.request_id,
            Some(&record.client),
            Some(&provider_id),
            None,
        );
    }
    guard.commit().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn carry_handles_escaped_keys_among_plain_deltas() {
        let mut carry = ChatCarry::new();
        carry.push(
            concat!(
                "data: {\"choices\":[{\"delta\":{\"content\":\"text\"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"reasoning\\u005fcontent\":\"think\"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"tool\\u005fcalls\":[{\"id\":\"a\"}]}}]}\n\n",
                "data: {\"choices\":[{\"message\":{\"tool_calls\":[{\"id\":\"b\"}]}}]}\n\n",
                "data: [DONE]\n\n",
            )
            .as_bytes(),
        );
        assert_eq!(carry.text, "think");
        assert_eq!(carry.calls, ["a", "b"]);
    }

    #[test]
    fn carry_decodes_complete_utf8_lines_only() {
        let mut carry = ChatCarry::new();
        let frame = "data:{\"choices\":[{\"delta\":{\"reasoning_content\":\"\u{e9}\"}}]}\r\n";
        for byte in frame.as_bytes() {
            carry.push(&[*byte]);
        }
        assert_eq!(carry.text, "\u{e9}");
        carry.push(&vec![b'x'; sse::MAX_OBSERVER_LINE_BYTES + 1]);
        assert!(carry.incomplete);
    }

    #[tokio::test]
    async fn a_full_downstream_queue_has_a_deadline() {
        let (tx, _rx) = tokio::sync::mpsc::channel(1);
        tx.try_send(Ok(Bytes::new())).unwrap();
        assert_eq!(
            deliver(&tx, Bytes::new(), Duration::from_millis(1)).await,
            Err("downstream_write_timeout")
        );
    }
}
