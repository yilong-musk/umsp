//! Streaming cross-protocol bridge built around an explicit [`StreamEvent`] IR.
//!
//! Pipeline:
//!   raw upstream bytes -> `sse::EventFramer` -> `StreamDecoder` -> `StreamEvent`
//!                      -> `StreamEncoder` (Chat / Responses / Messages) -> bytes
//!
//! Keeping decoding and encoding decoupled avoids N*N branching, makes each
//! side independently testable, and writes hot-path delta frames directly into
//! `&mut Vec<u8>` without intermediate `serde_json::Value` clones.

mod decoder;
mod encoder;

use crate::sse::{EventFramer, MAX_EVENT_BYTES};
use crate::stream;
use crate::usage::Usage;

use super::Proto;
use decoder::StreamDecoder;
use encoder::StreamEncoder;

/// Canonical streaming event passed from [`StreamDecoder`] to [`StreamEncoder`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum StreamEvent {
    ResponseId(String),
    ThinkingStart,
    ThinkingDelta(String),
    ThinkingEnd {
        content: String,
        signature: Option<String>,
    },
    TextDelta(String),
    ToolStart {
        id: String,
        name: String,
    },
    ToolArgs(String),
    ToolEnd,
    Usage(Usage),
    Finish(&'static str),
    Terminal,
    Error,
}

/// Turns an upstream SSE byte stream into the client's protocol.
///
/// Used only for a mismatched attempt. Passthrough streams keep the native
/// observers in [`crate::stream`].
pub struct StreamBridge {
    framer: EventFramer,
    decoder: StreamDecoder,
    encoder: StreamEncoder,
    events: Vec<StreamEvent>,
}

impl StreamBridge {
    pub fn new(
        from: &str,
        to: &str,
        model_id: &str,
        emit_event_lines: bool,
    ) -> Result<Self, String> {
        let from = Proto::parse(from)?;
        let to = Proto::parse(to)?;
        Ok(Self {
            framer: EventFramer::new(MAX_EVENT_BYTES),
            decoder: StreamDecoder::new(from),
            encoder: StreamEncoder::new(from, to, model_id, emit_event_lines),
            events: Vec::new(),
        })
    }

    /// Feed one upstream chunk. Returns `true` the first time content reaches
    /// the client, which the pump records as time to first byte.
    pub fn push(&mut self, chunk: &[u8], out: &mut Vec<u8>) -> bool {
        if self.encoder.done() {
            return false;
        }
        let before = out.len();
        let events = &mut self.events;
        let decoder = &mut self.decoder;
        let encoder = &mut self.encoder;
        let framed = self.framer.push(chunk, |sse| {
            if encoder.done() {
                return;
            }
            decoder.decode(sse, events);
            for event in events.drain(..) {
                encoder.encode(event, out);
                if encoder.done() {
                    break;
                }
            }
        });
        if encoder.done() {
            // Release the final tool batch before a downstream write can stall.
            *events = Vec::new();
        }
        if framed.is_err() {
            let bytes = self.error_event("upstream sent an oversized stream event");
            out.extend_from_slice(&bytes);
            return true;
        }
        out.len() > before && self.encoder.saw_output()
    }

    /// Parse a trailing event that arrived without a blank line, then give
    /// Chat/Responses clients a terminal event when the upstream closed cleanly.
    /// Messages never gets a synthesized `message_stop` (the pump sends an
    /// error event instead).
    pub fn finish(&mut self, out: &mut Vec<u8>) {
        if self.encoder.done() {
            return;
        }
        let mut events = std::mem::take(&mut self.events);
        let decoder = &mut self.decoder;
        let encoder = &mut self.encoder;
        let framed = self.framer.finish(|sse| {
            if encoder.done() {
                return;
            }
            events.clear();
            decoder.decode(sse, &mut events);
            for event in events.drain(..) {
                encoder.encode(event, out);
                if encoder.done() {
                    break;
                }
            }
        });
        if framed.is_err() {
            let bytes = self.error_event("upstream sent an oversized stream event");
            out.extend_from_slice(&bytes);
            return;
        }
        if !self.encoder.done() {
            // Pi defines a stream without `done`/`error` as an error. Chat and
            // Responses would otherwise synthesize a successful terminal here.
            if self.decoder.from == Proto::Messages {
                out.extend_from_slice(&self.error_event(stream::STREAM_FAILURE));
                return;
            }
            if self.decoder.from == Proto::Pi {
                let bytes = self.error_event("upstream pi stream ended without done/error");
                out.extend_from_slice(&bytes);
                return;
            }
            if self.encoder.target() != Proto::Messages {
                events.clear();
                self.decoder.flush_pending_tools(&mut events);
                events.push(StreamEvent::Terminal);
                for event in events {
                    self.encoder.encode(event, out);
                }
            }
        }
    }

    pub fn done(&self) -> bool {
        self.encoder.done()
    }

    pub(crate) fn failed(&self) -> bool {
        self.encoder.failed()
    }

    pub fn usage(&self) -> Option<Usage> {
        self.decoder.usage()
    }

    pub fn keepalive(&self) -> &'static [u8] {
        if self.encoder.target() == Proto::Messages {
            stream::MESSAGES_PING_EVENT
        } else {
            stream::KEEPALIVE_EVENT
        }
    }

    pub fn error_event(&mut self, message: &str) -> Vec<u8> {
        let mut out = Vec::new();
        self.encoder.emit_error(message, &mut out);
        out
    }
}
