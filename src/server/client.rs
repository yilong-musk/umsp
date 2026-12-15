use std::sync::Arc;
use std::time::Instant;

use axum::body::Bytes;
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use serde_json::{Value, json};

use crate::adapter;
use crate::config::{Config, Provider};
use crate::envfile::EnvFile;
use crate::error::Result;
use crate::sessions::{SessionError, SessionStore};
use crate::upstream::{self, forward_request_headers, relay_response_headers};
use crate::usage::Usage;

// Proxy
/// Result of one upstream Chat Completions call.
#[derive(Debug)]
pub struct ChatOutcome {
    pub(super) lease: super::buffer::Lease,
    pub upstream_status: u16,
    pub status: u16,
    pub headers: Vec<(HeaderName, HeaderValue)>,
    pub body: Vec<u8>,
    pub usage: Option<Usage>,
    pub quirks: Vec<String>,
    pub upstream_request_id: Option<String>,
    pub duration_ms: u64,
}

/// Result of an upstream streaming call, before any byte reaches the client.
#[derive(Debug)]
pub struct ChatStream {
    pub status: u16,
    pub headers: Vec<(HeaderName, HeaderValue)>,
    pub upstream_request_id: Option<String>,
    /// Live upstream body; the caller pumps it to the client.
    pub response: reqwest::Response,
}

#[derive(Debug)]
pub enum ProxyError {
    MissingKey {
        provider: String,
        env: String,
    },
    /// Subscription session missing or refresh rejected. Same client outcome as
    /// an upstream 401: the circuit opens as `auth_failed`.
    Auth(String),
    Timeout(String),
    Network(String),
    ResponseTooLarge,
    Capacity,
}

impl ProxyError {
    pub fn code(&self) -> &'static str {
        match self {
            ProxyError::MissingKey { .. } => "upstream_key_missing",
            ProxyError::Auth(_) => "upstream_auth_failed",
            ProxyError::Timeout(_) => "upstream_timeout",
            ProxyError::Network(_) => "upstream_unreachable",
            ProxyError::ResponseTooLarge => "upstream_response_too_large",
            ProxyError::Capacity => "buffer_capacity",
        }
    }

    pub fn status(&self) -> StatusCode {
        match self {
            ProxyError::MissingKey { .. } => StatusCode::INTERNAL_SERVER_ERROR,
            ProxyError::Auth(_) | ProxyError::Network(_) => StatusCode::BAD_GATEWAY,
            ProxyError::Timeout(_) => StatusCode::GATEWAY_TIMEOUT,
            ProxyError::ResponseTooLarge => StatusCode::BAD_GATEWAY,
            ProxyError::Capacity => StatusCode::SERVICE_UNAVAILABLE,
        }
    }

    /// Message safe to show an API client: no provider ids, env names or
    /// upstream detail.
    pub fn client_message(&self) -> &'static str {
        match self {
            ProxyError::MissingKey { .. } => {
                "the gateway is missing credentials for an upstream service"
            }
            ProxyError::Auth(_) => "the gateway could not authenticate with the upstream service",
            ProxyError::Timeout(_) => "the upstream service did not respond in time",
            ProxyError::Network(_) => "the upstream service could not be reached",
            ProxyError::ResponseTooLarge => "the upstream response exceeds the byte limit",
            ProxyError::Capacity => "gateway buffer capacity exceeded",
        }
    }
}

/// Minimal upstream client shared by `serve` and `umsp call`.
pub struct Upstream {
    pub cfg: Arc<Config>,
    pub env: Arc<EnvFile>,
    pub http: reqwest::Client,
    /// Timeout-free client for SSE (see `upstream::build_stream_client`).
    pub http_stream: reqwest::Client,
    sessions: SessionStore,
}

impl Upstream {
    pub fn new(cfg: Arc<Config>, env: EnvFile, sessions_dir: &std::path::Path) -> Result<Self> {
        let http = upstream::build_http_client(&cfg)?;
        let http_stream = upstream::build_stream_client()?;
        let sessions = SessionStore::new(sessions_dir.to_path_buf(), http.clone());
        Ok(Self {
            cfg,
            env: Arc::new(env),
            http,
            http_stream,
            sessions,
        })
    }

    /// Reuse the long-lived clients owned by `AppState` instead of building
    /// (and warming) new connection pools per request.
    pub fn with_clients(
        cfg: Arc<Config>,
        env: Arc<EnvFile>,
        http: reqwest::Client,
        http_stream: reqwest::Client,
        sessions: SessionStore,
    ) -> Self {
        Self {
            cfg,
            env,
            http,
            http_stream,
            sessions,
        }
    }

    pub(crate) async fn probe(
        &self,
        provider: &Provider,
        model: &str,
        protocol: &str,
    ) -> std::result::Result<ChatOutcome, ProxyError> {
        let mut headers = HeaderMap::new();
        let ping = json!({"role": "user", "content": "ping"});
        match protocol {
            "chat" => {
                let body = json!({"model": model, "messages": [ping], "max_tokens": 1,
                    "reasoning_effort": "none", "stream": false});
                self.chat(provider, model, &body, &headers).await
            }
            "responses" => {
                let body = json!({"model": model, "input": "ping", "max_output_tokens": 16, "stream": false});
                self.responses(provider, &body, &headers).await
            }
            "messages" => {
                headers.insert(
                    "anthropic-version",
                    HeaderValue::from_static(super::DEFAULT_ANTHROPIC_VERSION),
                );
                let body =
                    json!({"model": model, "messages": [ping], "max_tokens": 1, "stream": false});
                self.messages(provider, None, &body, &headers).await
            }
            "pi" => {
                let body = json!({"model": model, "context": {
                    "messages": [{"role": "user", "content": "ping", "timestamp": 0}]},
                    "options": {"maxTokens": 1}});
                self.pi(provider, &body, &headers).await
            }
            _ => Err(ProxyError::Network("unsupported probe protocol".into())),
        }
    }

    fn api_key(&self, provider: &Provider) -> std::result::Result<String, ProxyError> {
        self.env
            .get(&provider.api_key_env)
            .ok_or_else(|| ProxyError::MissingKey {
                provider: provider.id.clone(),
                env: provider.api_key_env.clone(),
            })
    }

    async fn bearer(&self, provider: &Provider) -> std::result::Result<String, ProxyError> {
        if !provider.uses_oauth() {
            return self.api_key(provider);
        }
        self.sessions
            .access_token(&provider.id)
            .await
            .map_err(|err| match err {
                SessionError::Missing { provider, .. } => ProxyError::MissingKey {
                    provider,
                    env: "oauth session".into(),
                },
                SessionError::Refresh { .. } => ProxyError::Auth(err.to_string()),
            })
    }

    #[allow(clippy::too_many_arguments)]
    async fn send(
        &self,
        http: &reqwest::Client,
        url: &str,
        provider: &Provider,
        body: &Value,
        payload: Bytes,
        client_headers: &HeaderMap,
        accept: &'static str,
    ) -> std::result::Result<reqwest::Response, ProxyError> {
        let token = self.bearer(provider).await?;
        let response = self
            .send_with_token(
                http,
                url,
                provider,
                body,
                payload.clone(),
                client_headers,
                accept,
                &token,
            )
            .await?;
        if response.status().as_u16() == 401 && provider.uses_oauth() {
            match self.sessions.refresh_rejected(&provider.id, &token).await {
                Ok(fresh) => {
                    drop(response);
                    return self
                        .send_with_token(
                            http,
                            url,
                            provider,
                            body,
                            payload,
                            client_headers,
                            accept,
                            &fresh,
                        )
                        .await;
                }
                Err(_) => return Ok(response),
            }
        }
        Ok(response)
    }

    #[allow(clippy::too_many_arguments)]
    async fn send_with_token(
        &self,
        http: &reqwest::Client,
        url: &str,
        provider: &Provider,
        body: &Value,
        payload: Bytes,
        client_headers: &HeaderMap,
        accept: &'static str,
        token: &str,
    ) -> std::result::Result<reqwest::Response, ProxyError> {
        let adapter = adapter::for_provider(provider);
        let mut req = http
            .post(url)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .header(reqwest::header::ACCEPT, accept)
            .header(reqwest::header::AUTHORIZATION, format!("Bearer {token}"));
        let extra = adapter
            .inference_headers(provider, &self.env, body, client_headers)
            .map_err(ProxyError::Network)?;
        for (name, value) in extra {
            req = req.header(name, value);
        }
        for (name, value) in forward_request_headers(client_headers) {
            if adapter.strips_client_header(name.as_str()) {
                continue;
            }
            req = req.header(name, value);
        }
        req.body(payload).send().await.map_err(|e| {
            if e.is_timeout() {
                ProxyError::Timeout(format!("upstream request to {url} timed out: {e}"))
            } else {
                ProxyError::Network(format!("upstream request to {url} failed: {e}"))
            }
        })
    }

    /// Forward a non-streaming Chat Completions request. The body must already
    /// have `model` set to the upstream model id.
    pub async fn chat(
        &self,
        provider: &Provider,
        upstream_model: &str,
        body: &Value,
        client_headers: &HeaderMap,
    ) -> std::result::Result<ChatOutcome, ProxyError> {
        let _ = upstream_model;
        self.forward(provider, "chat", None, None, body, client_headers)
            .await
    }

    /// Forward a non-streaming OpenAI Responses request. The body must already
    /// have `model` set to the upstream model id; everything else is relayed.
    pub async fn responses(
        &self,
        provider: &Provider,
        body: &Value,
        client_headers: &HeaderMap,
    ) -> std::result::Result<ChatOutcome, ProxyError> {
        self.forward(provider, "responses", None, None, body, client_headers)
            .await
    }

    /// Forward a non-streaming Anthropic Messages request. The body
    /// must already have `model` set to the upstream model id; the client's
    /// raw query string (`?beta=true`) is relayed unchanged.
    pub async fn messages(
        &self,
        provider: &Provider,
        query: Option<&str>,
        body: &Value,
        client_headers: &HeaderMap,
    ) -> std::result::Result<ChatOutcome, ProxyError> {
        self.forward(provider, "messages", None, query, body, client_headers)
            .await
    }

    /// Collect a Pi-native (`pi-messages`) response for a buffered client
    /// request. Pi always streams; the whole SSE body is read here and the
    /// translation layer aggregates it into the client's protocol.
    pub async fn pi(
        &self,
        provider: &Provider,
        body: &Value,
        client_headers: &HeaderMap,
    ) -> std::result::Result<ChatOutcome, ProxyError> {
        let url = upstream::protocol_url(provider, "pi").ok_or_else(|| {
            ProxyError::Network(format!("provider '{}' has no pi endpoint", provider.id))
        })?;
        let started = Instant::now();
        let payload = Bytes::from(
            serde_json::to_vec(body)
                .map_err(|e| ProxyError::Network(format!("cannot serialize request: {e}")))?,
        );
        let resp = self
            .send(
                &self.http,
                &url,
                provider,
                body,
                payload,
                client_headers,
                "text/event-stream",
            )
            .await?;
        let status = resp.status().as_u16();
        // The upstream body is SSE, but a buffered client receives the
        // aggregated JSON translation, so the content type must match.
        let mut headers: Vec<_> = relay_response_headers(resp.headers())
            .into_iter()
            .filter(|(name, _)| name != axum::http::header::CONTENT_TYPE)
            .collect();
        headers.push((
            axum::http::header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        ));
        let upstream_request_id = resp
            .headers()
            .get("x-request-id")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());
        let (body_out, lease) = super::buffer::upstream_body(resp, &self.cfg.server).await?;
        let (complete, usage) = if (200..300).contains(&status) {
            crate::translate::pi_terminal_usage(&body_out)
        } else {
            (false, None)
        };
        Ok(ChatOutcome {
            lease,
            upstream_status: status,
            status: if status < 400 && !complete {
                502
            } else {
                status
            },
            headers,
            body: body_out,
            usage,
            quirks: Vec::new(),
            upstream_request_id,
            duration_ms: started.elapsed().as_millis() as u64,
        })
    }

    /// Forward Anthropic `POST /v1/messages/count_tokens`. Only
    /// providers that implement it get here — DeepSeek's Anthropic-compatible
    /// endpoint; OpenDesign 404s, so the gateway answers 501 before calling.
    pub async fn count_tokens(
        &self,
        provider: &Provider,
        body: &Value,
        client_headers: &HeaderMap,
    ) -> std::result::Result<ChatOutcome, ProxyError> {
        self.forward(
            provider,
            "messages",
            Some("count_tokens"),
            None,
            body,
            client_headers,
        )
        .await
    }

    /// Shared non-streaming path for `chat`, `responses`, `messages` and
    /// Messages `count_tokens` (`endpoint` = the trailing path segment).
    ///
    /// Chat responses are re-serialized after the OpenDesign quirks are applied
    /// (the Chat path); Responses/Messages bodies are relayed byte-for-byte and
    /// only *read* for usage.
    async fn forward(
        &self,
        provider: &Provider,
        protocol: &str,
        endpoint: Option<&str>,
        query: Option<&str>,
        body: &Value,
        client_headers: &HeaderMap,
    ) -> std::result::Result<ChatOutcome, ProxyError> {
        let url = upstream::protocol_url(provider, protocol)
            .map(|url| match endpoint {
                Some(suffix) => format!("{url}/{suffix}"),
                None => url,
            })
            .map(|url| upstream::append_query(url, query))
            .ok_or_else(|| {
                ProxyError::Network(format!(
                    "provider '{}' has no {protocol} endpoint",
                    provider.id
                ))
            })?;
        let started = Instant::now();
        let payload = Bytes::from(
            serde_json::to_vec(body)
                .map_err(|e| ProxyError::Network(format!("cannot serialize request: {e}")))?,
        );
        let resp = self
            .send(
                &self.http.clone(),
                &url,
                provider,
                body,
                payload,
                client_headers,
                "application/json",
            )
            .await?;

        let status = resp.status().as_u16();
        let mut headers = relay_response_headers(resp.headers());
        if protocol == "messages" {
            upstream::normalize_retry_after(&mut headers);
        }
        let upstream_request_id = resp
            .headers()
            .get("x-request-id")
            .or_else(|| resp.headers().get("x-ds-trace-id"))
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());
        let (raw_bytes, mut lease) = super::buffer::upstream_body(resp, &self.cfg.server).await?;
        let adapter = adapter::for_provider(provider);
        let bytes = adapter.normalize_response_bytes(raw_bytes);

        let mut quirks_applied = Vec::new();
        let mut usage = None;
        let upstream_status = status;
        let mut status = status;
        let body_out: Vec<u8> = if status < 400 {
            match serde_json::from_slice::<Value>(&bytes) {
                Ok(mut value)
                    if value.is_object()
                        && !crate::stream::is_error_payload(&value)
                        && (200..300).contains(&status) =>
                {
                    usage = if endpoint.is_some() {
                        Usage::from_count_tokens(&value)
                    } else if protocol == "responses" {
                        Usage::from_responses(&value)
                    } else if protocol == "messages" {
                        Usage::from_messages(&value)
                    } else {
                        Usage::from_chat(&value)
                    };
                    quirks_applied = adapter.patch_response(&mut value, protocol, body);
                    if !quirks_applied.is_empty() {
                        serde_json::to_vec(&value).unwrap_or(bytes)
                    } else {
                        // Only `model` may change on the way up; unpatched
                        // responses pass through byte-for-byte.
                        bytes
                    }
                }
                _ => {
                    status = 502;
                    Vec::new()
                }
            }
        } else {
            // Keep the original bytes only for internal retry decisions.
            bytes
        };

        if body_out.len() > self.cfg.server.max_response_bytes {
            return Err(ProxyError::ResponseTooLarge);
        }
        lease.cover(body_out.len(), self.cfg.server.max_buffered_bytes)?;
        Ok(ChatOutcome {
            lease,
            upstream_status,
            status,
            headers,
            body: body_out,
            usage,
            quirks: quirks_applied,
            upstream_request_id,
            duration_ms: started.elapsed().as_millis() as u64,
        })
    }

    /// Open a streaming Chat Completions request. Returns as soon as the
    /// upstream response *headers* arrive (bounded by `header_timeout`); the
    /// body is left untouched for the caller to pump byte-for-byte.
    pub async fn chat_stream(
        &self,
        provider: &Provider,
        body: &Value,
        client_headers: &HeaderMap,
        header_timeout: std::time::Duration,
    ) -> std::result::Result<ChatStream, ProxyError> {
        self.forward_stream(provider, "chat", None, body, client_headers, header_timeout)
            .await
    }

    /// Open a streaming OpenAI Responses request (`Accept: text/event-stream`).
    pub async fn responses_stream(
        &self,
        provider: &Provider,
        body: &Value,
        client_headers: &HeaderMap,
        header_timeout: std::time::Duration,
    ) -> std::result::Result<ChatStream, ProxyError> {
        self.forward_stream(
            provider,
            "responses",
            None,
            body,
            client_headers,
            header_timeout,
        )
        .await
    }

    /// Open a streaming Anthropic Messages request.
    pub async fn messages_stream(
        &self,
        provider: &Provider,
        query: Option<&str>,
        body: &Value,
        client_headers: &HeaderMap,
        header_timeout: std::time::Duration,
    ) -> std::result::Result<ChatStream, ProxyError> {
        self.forward_stream(
            provider,
            "messages",
            query,
            body,
            client_headers,
            header_timeout,
        )
        .await
    }

    /// Open a streaming `pi-messages` request (always SSE).
    pub async fn pi_stream(
        &self,
        provider: &Provider,
        body: &Value,
        client_headers: &HeaderMap,
        header_timeout: std::time::Duration,
    ) -> std::result::Result<ChatStream, ProxyError> {
        self.forward_stream(provider, "pi", None, body, client_headers, header_timeout)
            .await
    }

    async fn forward_stream(
        &self,
        provider: &Provider,
        protocol: &str,
        query: Option<&str>,
        body: &Value,
        client_headers: &HeaderMap,
        header_timeout: std::time::Duration,
    ) -> std::result::Result<ChatStream, ProxyError> {
        let url = upstream::protocol_url(provider, protocol)
            .map(|url| upstream::append_query(url, query))
            .ok_or_else(|| {
                ProxyError::Network(format!(
                    "provider '{}' has no {protocol} endpoint",
                    provider.id
                ))
            })?;
        let payload = Bytes::from(
            serde_json::to_vec(body)
                .map_err(|e| ProxyError::Network(format!("cannot serialize request: {e}")))?,
        );
        let http_stream = self.http_stream.clone();
        let resp = match tokio::time::timeout(
            header_timeout,
            self.send(
                &http_stream,
                &url,
                provider,
                body,
                payload,
                client_headers,
                "text/event-stream",
            ),
        )
        .await
        {
            Err(_) => {
                return Err(ProxyError::Timeout(format!(
                    "upstream {url} sent no response headers within {}s",
                    header_timeout.as_secs()
                )));
            }
            Ok(Err(err)) => return Err(err),
            Ok(Ok(resp)) => resp,
        };

        let status = resp.status().as_u16();
        let mut headers = relay_response_headers(resp.headers());
        if protocol == "messages" {
            upstream::normalize_retry_after(&mut headers);
        }
        let upstream_request_id = resp
            .headers()
            .get("x-request-id")
            .or_else(|| resp.headers().get("x-ds-trace-id"))
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());
        Ok(ChatStream {
            status,
            headers,
            upstream_request_id,
            response: resp,
        })
    }
}
