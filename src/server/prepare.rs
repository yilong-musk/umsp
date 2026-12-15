use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Instant;

use axum::extract::{ConnectInfo, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::Response;
use serde_json::Value;

use crate::config::{Client, Config, Model};
use crate::keys;
use crate::usage::RequestRecord;
use crate::util;

use super::admission::BudgetSlot;
use super::error::{GatewayError, Protocol, gateway_error, messages_error};
use super::log::plog;
use super::state::AppState;

#[derive(Clone)]
pub(super) struct AuthedClient(pub(super) Client);

/// Effective source IP resolved at auth time; carried into the ledger row.
#[derive(Clone)]
pub(super) struct ClientIp(pub(super) String);

pub(super) async fn auth_middleware(
    State(state): State<AppState>,
    mut req: Request,
    next: Next,
) -> Response {
    let state = state.snapshot();
    let presented = keys::extract_presented_key(req.headers());
    let cfg = state.cfg();
    let matched = presented.and_then(|key| keys::authenticate(&cfg.clients, &key).cloned());
    match matched {
        Some(client) => {
            if client.is_expired(chrono::Utc::now()) {
                let request_id = util::new_request_id();
                plog(
                    "warn",
                    "client_key_expired",
                    &request_id,
                    Some(&client.name),
                    None,
                    Some("key_expired"),
                );
                return auth_error(
                    req.uri().path(),
                    StatusCode::UNAUTHORIZED,
                    "authentication_error",
                    "key_expired",
                    "this key has expired; ask the gateway admin to extend or replace it",
                    &request_id,
                );
            }
            // Ledger attribution only: the effective source IP never gates a
            // request.
            let peer = req
                .extensions()
                .get::<ConnectInfo<SocketAddr>>()
                .map(|c| c.0.ip());
            let xff = req
                .headers()
                .get("x-forwarded-for")
                .and_then(|v| v.to_str().ok());
            let ip = crate::util::effective_client_ip(peer, xff).to_string();
            req.extensions_mut().insert(state);
            req.extensions_mut().insert(AuthedClient(client));
            req.extensions_mut().insert(ClientIp(ip));
            next.run(req).await
        }
        None => {
            let request_id = util::new_request_id();
            let message =
                "missing or invalid API key (send Authorization: Bearer <key> or x-api-key)";
            let is_messages = req.uri().path().starts_with("/v1/messages");
            let mut resp = if is_messages {
                messages_error(
                    StatusCode::UNAUTHORIZED,
                    "authentication_error",
                    "unauthorized",
                    message,
                    &request_id,
                )
            } else {
                gateway_error(
                    StatusCode::UNAUTHORIZED,
                    "unauthorized",
                    message,
                    &request_id,
                )
            };
            resp.headers_mut().insert(
                "www-authenticate",
                HeaderValue::from_static("Bearer realm=\"umsp\""),
            );
            resp
        }
    }
}

/// Apply the same per-choice limit to the request that admission reserves.
fn apply_output_cap(protocol: Protocol, payload: &mut Value, model_max: u64) -> Option<u64> {
    let count = |v: &Value| v.as_u64().filter(|n| *n > 0);
    let choices = match (protocol, payload.get("n")) {
        (Protocol::Chat, Some(n)) => count(n)?,
        _ => 1,
    };
    let fields = match protocol {
        Protocol::Pi => {
            let options = payload
                .as_object_mut()?
                .entry("options")
                .or_insert_with(|| serde_json::json!({}));
            options.as_object_mut()?
        }
        _ => payload.as_object_mut()?,
    };
    let keys: &[&str] = match protocol {
        Protocol::Chat => &["max_tokens", "max_completion_tokens"],
        Protocol::Responses => &["max_output_tokens"],
        Protocol::Messages => &["max_tokens"],
        Protocol::Pi => &["maxTokens"],
    };
    let mut cap = 0;
    for &key in keys {
        if let Some(value) = fields.get_mut(key) {
            let requested = count(value)?;
            let effective = if model_max == 0 {
                requested
            } else {
                requested.min(model_max)
            };
            *value = Value::from(effective);
            cap = cap.max(effective);
        }
    }
    if cap == 0 {
        if model_max == 0 {
            return None;
        }
        fields.insert(keys[0].to_string(), Value::from(model_max));
        cap = model_max;
    }
    cap.checked_mul(choices)
}

/// A client-facing rejection from the auth layer, in the caller's protocol
/// shape: Anthropic's envelope on `/v1/messages*`, the gateway's elsewhere.
pub(super) fn auth_error(
    path: &str,
    status: StatusCode,
    messages_type: &str,
    code: &str,
    message: &str,
    request_id: &str,
) -> Response {
    if path.starts_with("/v1/messages") {
        messages_error(status, messages_type, code, message, request_id)
    } else {
        gateway_error(status, code, message, request_id)
    }
}

/// Everything a protocol handler needs after auth, body parsing and routing.
pub(super) struct Prepared {
    pub(super) input_lease: super::buffer::Lease,
    pub(super) charge: Option<super::accounting::BudgetCharge>,
    pub(super) cfg: Arc<Config>,
    pub(super) client: Client,
    /// Effective source IP resolved by the auth layer (ledger attribution only).
    pub(super) client_ip: String,
    pub(super) request_id: String,
    pub(super) started: Instant,
    pub(super) bytes_in: u64,
    pub(super) payload: Value,
    pub(super) model: Model,
    pub(super) client_headers: HeaderMap,
    /// Raw client query string (`?beta=true` on Messages); relayed upstream.
    pub(super) query: Option<String>,
}

/// Auth, body limit, JSON parse, model resolution, allowlist and protocol check.
///
/// Shared by `/v1/chat/completions`, `/v1/responses`, and `/v1/messages` so the
/// entry points cannot drift apart. On failure the error carries the rendered
/// status/code/message and a ledger row has already been written.
pub(super) async fn prepare_request(
    state: &AppState,
    req: Request,
    protocol: Protocol,
) -> std::result::Result<Prepared, GatewayError> {
    let protocol_name = protocol.as_str();
    let request_id = util::new_request_id();
    let started = Instant::now();
    let client = match req.extensions().get::<AuthedClient>() {
        Some(c) => c.0.clone(),
        None => {
            return Err(GatewayError {
                protocol,
                status: StatusCode::UNAUTHORIZED,
                code: "unauthorized",
                message: "missing or invalid API key".to_string(),
                request_id,
            });
        }
    };
    // Resolved by the auth layer; the fallback only fires for in-process
    // callers that bypass the middleware (tests).
    let req_ip = req
        .extensions()
        .get::<ClientIp>()
        .map(|c| c.0.clone())
        .unwrap_or_else(|| "127.0.0.1".to_string());

    let budget_slot = req.extensions().get::<BudgetSlot>().cloned();

    let cfg = state.cfg();
    let (parts, body) = req.into_parts();
    let query = parts.uri.query().map(|q| q.to_string());
    let max_body = cfg.server.max_body_bytes;

    let reject = |status: StatusCode,
                  code: &'static str,
                  requested_model: &str,
                  bytes_in: u64,
                  message: String|
     -> GatewayError {
        log_gateway_error(
            state,
            &cfg,
            &request_id,
            &client.name,
            protocol_name,
            requested_model,
            "",
            status,
            code,
            bytes_in,
            started.elapsed().as_millis() as u64,
            false,
        );
        GatewayError {
            protocol,
            status,
            code,
            message,
            request_id: request_id.clone(),
        }
    };

    if let Some(len) = parts
        .headers
        .get(axum::http::header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<usize>().ok())
    {
        if len > max_body {
            return Err(reject(
                StatusCode::PAYLOAD_TOO_LARGE,
                "request_too_large",
                "",
                len as u64,
                format!("request body {len} bytes exceeds the {max_body} byte limit"),
            ));
        }
    }

    use super::buffer::{ReadError, collect};
    let read = collect(
        body.into_data_stream(),
        max_body,
        cfg.server.max_buffered_bytes,
    );
    let timeout = std::time::Duration::from_secs(cfg.server.body_read_timeout_s);
    let (bytes, input_lease) = match tokio::time::timeout(timeout, read).await {
        Ok(Ok(body)) => body,
        Err(_) => {
            return Err(reject(
                StatusCode::REQUEST_TIMEOUT,
                "request_timeout",
                "",
                0,
                "request body read timed out".into(),
            ));
        }
        Ok(Err(ReadError::TooLarge)) => {
            return Err(reject(
                StatusCode::PAYLOAD_TOO_LARGE,
                "request_too_large",
                "",
                0,
                "request body exceeds byte limit".into(),
            ));
        }
        Ok(Err(ReadError::Capacity)) => {
            return Err(reject(
                StatusCode::SERVICE_UNAVAILABLE,
                "buffer_capacity",
                "",
                0,
                "gateway buffer capacity exceeded".into(),
            ));
        }
        Ok(Err(ReadError::Read(err))) => {
            let (status, code) = body_read_failure(&err.to_string());
            return Err(reject(status, code, "", 0, err.to_string()));
        }
    };
    let bytes_in = bytes.len() as u64;

    let mut payload: Value = match serde_json::from_slice(&bytes) {
        Ok(value) => value,
        Err(err) => {
            return Err(reject(
                StatusCode::BAD_REQUEST,
                "invalid_json",
                "",
                bytes_in,
                format!("request body is not valid JSON: {err}"),
            ));
        }
    };

    drop(bytes);
    let requested_model = payload
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();

    // A hard gateway rule, checked before routing so a bad status cannot leak
    // through for an unknown model: both upstreams are unreliable
    // for `previous_response_id` (OD 400s on a fake id, DS silently ignores it
    // and loses context), so the client must send the full input history.
    if protocol == Protocol::Responses
        && payload
            .get("previous_response_id")
            .is_some_and(|value| !value.is_null())
    {
        return Err(reject(
            StatusCode::BAD_REQUEST,
            "unsupported_parameter",
            &requested_model,
            bytes_in,
            "previous_response_id is not supported by this gateway; send the full input history"
                .to_string(),
        ));
    }

    if requested_model.is_empty() {
        return Err(reject(
            StatusCode::BAD_REQUEST,
            "missing_model",
            "",
            bytes_in,
            "request body must contain a 'model' field".to_string(),
        ));
    }

    let Some(model) = state.runtime().resolve(&requested_model).cloned() else {
        return Err(reject(
            StatusCode::NOT_FOUND,
            "model_not_found",
            &requested_model,
            bytes_in,
            format!("unknown model '{requested_model}'"),
        ));
    };

    if !util::any_glob_match(&client.allowed_models, &model.id) {
        return Err(reject(
            StatusCode::FORBIDDEN,
            "model_not_allowed",
            &requested_model,
            bytes_in,
            format!(
                "client '{}' is not allowed to use model '{}'",
                client.name, model.id
            ),
        ));
    }

    if !client.allowed_protocols.iter().any(|p| p == protocol_name) {
        return Err(reject(
            StatusCode::FORBIDDEN,
            "protocol_not_allowed",
            &requested_model,
            bytes_in,
            format!(
                "client '{}' is not allowed to use the {protocol_name} protocol",
                client.name
            ),
        ));
    }

    // Token budget: reserve the output the call may produce. Only model-call routes
    // carry a slot (count_tokens is free and never reserves).
    let mut charge = None;
    if let (Some(budget), Some(slot)) = (client.budget_tokens, budget_slot) {
        let Some(amount) = apply_output_cap(protocol, &mut payload, model.max_completion_tokens)
        else {
            return Err(reject(
                StatusCode::BAD_REQUEST,
                "output_limit_required",
                &requested_model,
                bytes_in,
                "specify positive integer output limits and a valid choice count".into(),
            ));
        };
        let rt = state.runtime();
        charge = Some(rt.budgets.reserve(slot.clone()).ok_or_else(|| {
            reject(
                StatusCode::SERVICE_UNAVAILABLE,
                "budget_unavailable",
                &requested_model,
                bytes_in,
                "token usage writer is busy".into(),
            )
        })?);
        match rt
            .budgets
            .store
            .try_reserve(&client.name, budget, amount, &request_id)
        {
            Ok(reservation) => slot.fill(reservation),
            Err(denied @ crate::limits::BudgetDenied::Unavailable) => {
                return Err(reject(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "budget_unavailable",
                    &requested_model,
                    bytes_in,
                    denied.message(),
                ));
            }
            Err(denied) => {
                return Err(reject(
                    StatusCode::FORBIDDEN,
                    "budget_exhausted",
                    &requested_model,
                    bytes_in,
                    denied.message(),
                ));
            }
        }
    }

    Ok(Prepared {
        input_lease,
        charge,
        cfg,
        client,
        client_ip: req_ip,
        request_id,
        started,
        bytes_in,
        payload,
        model,
        client_headers: parts.headers,
        query,
    })
}

#[allow(clippy::too_many_arguments)]
pub(super) fn log_gateway_error(
    state: &AppState,
    _cfg: &Config,
    request_id: &str,
    client: &str,
    protocol: &str,
    requested_model: &str,
    provider: &str,
    status: StatusCode,
    code: &str,
    bytes_in: u64,
    duration_ms: u64,
    stream: bool,
) {
    // Pre-routing failures never reach an upstream, so there is no upstream
    // model to record.
    let upstream_model = String::new();
    let record = RequestRecord {
        ts: util::now_rfc3339(),
        request_id: request_id.to_string(),
        client: client.to_string(),
        client_ip: None,
        protocol: protocol.to_string(),
        requested_model: requested_model.to_string(),
        provider: provider.to_string(),
        upstream_model,
        status: status.as_u16(),
        upstream_status: None,
        upstream_body: None,
        prompt_tokens: 0,
        completion_tokens: 0,
        cached_tokens: 0,
        cache_creation_tokens: 0,
        reasoning_tokens: 0,
        ttft_ms: None,
        duration_ms,
        bytes_in,
        bytes_out: 0,
        stream,
        error_code: Some(code.to_string()),
        upstream_request_id: None,
        client_disconnected: false,
        quirks: Vec::new(),
        fallbacks: 0,
    };
    state.finish_request(&record);
}

/// Why a failed request-body read is reported the way it is.
///
/// Only the body limit is a bad request: the client sent more than it declared
/// or more than the gateway accepts. Anything else means the connection went
/// away mid-upload (a proxy cancelling the request, a reset, a stall past the
/// read deadline), so the ledger should blame a disconnect, not the payload.
/// 499 is nginx's "client closed request"; `http` has no constant for it.
fn client_closed_request() -> StatusCode {
    StatusCode::from_u16(499).expect("499 is a valid status code")
}

fn body_read_failure(message: &str) -> (StatusCode, &'static str) {
    if message.to_ascii_lowercase().contains("length limit") {
        (StatusCode::PAYLOAD_TOO_LARGE, "request_too_large")
    } else {
        (client_closed_request(), "client_disconnected")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_body_read_failure_names_the_side_at_fault() {
        assert_eq!(
            body_read_failure("length limit exceeded"),
            (StatusCode::PAYLOAD_TOO_LARGE, "request_too_large")
        );
        for message in [
            "connection reset by peer",
            "error reading a body from connection",
            "operation timed out",
        ] {
            assert_eq!(
                body_read_failure(message),
                (client_closed_request(), "client_disconnected"),
                "{message}"
            );
        }
    }

    #[test]
    fn output_cap_uses_the_field_the_model_default_and_n() {
        let chat = |mut body: Value| apply_output_cap(Protocol::Chat, &mut body, 1000);
        assert_eq!(
            chat(json!({"max_tokens": 20, "max_completion_tokens": 99})),
            Some(99)
        );
        assert_eq!(chat(json!({"max_tokens": 30, "n": 3})), Some(90));
        assert_eq!(chat(json!({"max_tokens": 10.2})), None);
        assert_eq!(chat(json!({"max_tokens": -5})), None);
        assert_eq!(chat(json!({"max_tokens": "64"})), None);
        assert_eq!(chat(json!({"n": 0})), None);
        let mut body = json!({"max_output_tokens": 5000, "n": 4});
        assert_eq!(
            apply_output_cap(Protocol::Responses, &mut body, 1000),
            Some(1000)
        );
        assert_eq!(body["max_output_tokens"], 1000);
        assert_eq!(
            apply_output_cap(Protocol::Messages, &mut json!({"max_tokens": 64}), 0),
            Some(64)
        );
        let mut uncapped = json!({"messages": [{"role":"user","content":"hello"}]});
        assert_eq!(apply_output_cap(Protocol::Chat, &mut uncapped, 0), None);
        assert_eq!(
            apply_output_cap(Protocol::Chat, &mut uncapped, 1000),
            Some(1000)
        );
        let translated =
            crate::translate::translate_request(&uncapped, "chat", "messages").unwrap();
        assert_eq!(translated.body["max_tokens"], 1000);
    }
}
