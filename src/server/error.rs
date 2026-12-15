use axum::body::Body;
use axum::http::{HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::json;

use super::client::ProxyError;

/// Client-facing API protocol served by the gateway.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Protocol {
    Chat,
    Responses,
    Messages,
    Pi,
}

impl Protocol {
    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Responses => "responses",
            Self::Messages => "messages",
            Self::Pi => "pi",
        }
    }
}

/// Compact error value returned from request preparation and rendered into the
/// caller's protocol error shape via `IntoResponse`.
#[derive(Debug)]
pub(super) struct GatewayError {
    pub(super) protocol: Protocol,
    pub(super) status: StatusCode,
    pub(super) code: &'static str,
    pub(super) message: String,
    pub(super) request_id: String,
}

impl IntoResponse for GatewayError {
    fn into_response(self) -> Response {
        protocol_gateway_error(
            self.protocol.as_str(),
            self.status,
            self.code,
            &self.message,
            &self.request_id,
        )
    }
}

pub(super) fn error_type_for(status: StatusCode) -> &'static str {
    match status.as_u16() {
        401 => "authentication_error",
        403 => "permission_error",
        404 => "not_found_error",
        413 => "invalid_request_error",
        429 => "rate_limit_error",
        // A protocol/feature the gateway does not speak yet is the caller's
        // mistake to correct (e.g. retry with "stream": false), not a server fault.
        501 => "invalid_request_error",
        500..=599 => "server_error",
        _ => "invalid_request_error",
    }
}

/// Gateway-originated error in OpenAI's native shape, plus `X-UMSP-Code`.
pub fn gateway_error(status: StatusCode, code: &str, message: &str, request_id: &str) -> Response {
    let payload = json!({
        "error": {
            "message": message,
            "type": error_type_for(status),
            "code": code,
            "param": null
        }
    });
    let body = serde_json::to_vec(&payload).unwrap_or_default();
    let mut resp = Response::builder()
        .status(status)
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .header("x-umsp-request-id", request_id)
        .header("x-umsp-code", code)
        .body(Body::from(body))
        .expect("valid response");
    if status == StatusCode::METHOD_NOT_ALLOWED {
        resp.headers_mut()
            .insert(axum::http::header::ALLOW, HeaderValue::from_static("POST"));
    }
    resp
}

/// Anthropic Messages error shape: `{"type":"error","error":{"type","message"}}`.
///
/// `error_type` is an Anthropic error type (`not_supported_error`,
/// `authentication_error`, ...). `code` becomes `X-UMSP-Code` for scripts.
pub fn messages_error(
    status: StatusCode,
    error_type: &str,
    code: &str,
    message: &str,
    request_id: &str,
) -> Response {
    let payload = json!({
        "type": "error",
        "error": {"type": error_type, "message": message}
    });
    let body = serde_json::to_vec(&payload).unwrap_or_default();
    Response::builder()
        .status(status)
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .header("x-umsp-request-id", request_id)
        .header("x-umsp-code", code)
        .body(Body::from(body))
        .expect("valid response")
}

pub(super) fn messages_error_type(status: StatusCode) -> &'static str {
    match status.as_u16() {
        401 => "authentication_error",
        403 => "permission_error",
        404 => "not_found_error",
        429 => "rate_limit_error",
        501 => "not_supported_error",
        500..=599 => "api_error",
        _ => "invalid_request_error",
    }
}

/// A gateway-originated error in the protocol's native shape: OpenAI for
/// Chat/Responses, Anthropic for Messages.
pub fn protocol_gateway_error(
    protocol: &str,
    status: StatusCode,
    code: &str,
    message: &str,
    request_id: &str,
) -> Response {
    if protocol == "messages" {
        messages_error(
            status,
            messages_error_type(status),
            code,
            message,
            request_id,
        )
    } else {
        gateway_error(status, code, message, request_id)
    }
}

/// 400 when the logical model exists but no backend can serve this protocol.
pub(super) fn no_backend_response(protocol: &str, model_id: &str, request_id: &str) -> Response {
    protocol_gateway_error(
        protocol,
        StatusCode::BAD_REQUEST,
        "no_backend_for_protocol",
        &format!("model '{model_id}' has no usable backend"),
        request_id,
    )
}

/// Protocol-native 503 for a circuit-open provider without a usable fallback.
pub(super) fn circuit_open_response(protocol: &str, request_id: &str) -> Response {
    protocol_gateway_error(
        protocol,
        StatusCode::SERVICE_UNAVAILABLE,
        "temporarily_unavailable",
        "the requested model is temporarily unavailable; retry after the cooldown",
        request_id,
    )
}

// Client-facing surface: provider identity never leaves the gateway
/// Upstream headers a client may see.
///
/// Only representation metadata and the neutral `retry-after` survive; vendor
/// `server`/trace/cookie headers would reveal which upstream served the call.
pub(super) fn client_response_headers(
    headers: &[(HeaderName, HeaderValue)],
) -> Vec<(HeaderName, HeaderValue)> {
    headers
        .iter()
        .filter(|(name, _)| matches!(name.as_str(), "content-type" | "retry-after"))
        .cloned()
        .collect()
}

/// Status the client sees for an upstream failure. Client-caused 4xx keep their
/// status; authentication, quota and server failures become gateway errors so a
/// caller never mistakes an upstream problem for its own.
pub(super) fn mapped_upstream_status(status: u16) -> u16 {
    match status {
        300..=399 | 401..=403 | 426 | 500..=599 => 502,
        other => other,
    }
}

pub(super) fn upstream_failure_response(protocol: &str, status: u16, request_id: &str) -> Response {
    if status == 426 {
        return protocol_gateway_error(
            protocol,
            StatusCode::BAD_GATEWAY,
            "upstream_client_outdated",
            "the upstream service requires a newer gateway client version",
            request_id,
        );
    }
    if (400..500).contains(&status) && !matches!(status, 401..=403 | 429) {
        return protocol_gateway_error(
            protocol,
            StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_REQUEST),
            "upstream_rejected",
            "the upstream service rejected the request",
            request_id,
        );
    }

    let client_status =
        StatusCode::from_u16(mapped_upstream_status(status)).unwrap_or(StatusCode::BAD_GATEWAY);
    let (status, code, message) = match status {
        429 => (
            client_status,
            "rate_limited",
            "the upstream service is rate limiting requests; retry later",
        ),
        401 | 403 => (
            client_status,
            "upstream_auth_failed",
            "the gateway could not authenticate with the upstream service",
        ),
        402 => (
            client_status,
            "upstream_quota_exhausted",
            "the upstream service reported an exhausted quota",
        ),
        _ => (
            client_status,
            "upstream_error",
            "the upstream service failed to handle the request",
        ),
    };
    protocol_gateway_error(protocol, status, code, message, request_id)
}

impl IntoResponse for ProxyError {
    fn into_response(self) -> Response {
        let status = self.status();
        gateway_error(status, self.code(), self.client_message(), "-")
    }
}
