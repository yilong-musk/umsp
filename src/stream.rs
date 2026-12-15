//! Inspect whole SSE events before forwarding them to clients.
//! Successful native frames retain their original bytes and line endings.

use serde_json::json;

use crate::sse::{self, LineFramer, LinePiece, MAX_EVENT_BYTES, MAX_OBSERVER_LINE_BYTES};
use crate::usage::Usage;

/// SSE comment sent while the upstream is quiet.
pub const KEEPALIVE_EVENT: &[u8] = b": keep-alive\n\n";

/// Anthropic keepalive: a real `ping` event, not a comment.
pub const MESSAGES_PING_EVENT: &[u8] = b"event: ping\ndata: {\"type\":\"ping\"}\n\n";

/// Terminal event of an OpenAI Chat Completions stream.
pub const DONE_EVENT: &[u8] = b"data: [DONE]\n\n";

/// Build a protocol-native Chat error event for a stream that broke after the
/// 200 was already sent.
pub fn error_event(message: &str) -> Vec<u8> {
    let payload = json!({
        "error": {
            "message": message,
            "type": "upstream_error",
            "code": "upstream_stream_error"
        }
    });
    let body = serde_json::to_string(&payload).unwrap_or_default();
    format!("data: {body}\n\n").into_bytes()
}

/// Payload of a Responses stream `error` event. The Responses wire protocol
/// defines it flat (`type`, `code`, `message`, `param`, `sequence_number`),
/// unlike the nested Chat and Anthropic shapes. The caller adds
/// `sequence_number`.
pub fn responses_error_payload(message: &str) -> serde_json::Value {
    json!({
        "type": "error",
        "code": "upstream_stream_error",
        "message": message,
        "param": null
    })
}

/// Build a protocol-native Responses error event for a stream that broke after
/// the 200 was already sent: `event: error` + the flat
/// payload, numbered after the last upstream event when it carried one.
pub fn responses_error_event(message: &str, sequence_number: Option<u64>) -> Vec<u8> {
    let mut payload = responses_error_payload(message);
    if let (Some(seq), Some(obj)) = (sequence_number, payload.as_object_mut()) {
        obj.insert("sequence_number".into(), json!(seq));
    }
    let body = serde_json::to_string(&payload).unwrap_or_default();
    format!("event: error\ndata: {body}\n\n").into_bytes()
}

/// Build a protocol-native Anthropic error event for a stream that broke after
/// the 200 was already sent. `message_stop` is never faked.
pub fn messages_error_event(message: &str) -> Vec<u8> {
    let payload = json!({
        "type": "error",
        "error": {
            "type": "upstream_error",
            "message": message
        }
    });
    let body = serde_json::to_string(&payload).unwrap_or_default();
    format!("event: error\ndata: {body}\n\n").into_bytes()
}

/// Build a Pi-native error event for a stream that broke after the 200 was
/// already sent. Pi events are data-only and carry an explicit `reason`.
pub fn pi_error_event(message: &str) -> Vec<u8> {
    let payload = json!({
        "type": "error",
        "reason": "error",
        "usage": {
            "input": 0,
            "output": 0,
            "cacheRead": 0,
            "cacheWrite": 0,
            "totalTokens": 0,
            "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0}
        },
        "errorMessage": message
    });
    let body = serde_json::to_string(&payload).unwrap_or_default();
    format!("data: {body}\n\n").into_bytes()
}

/// Incremental SSE observer for Chat Completions streams.
#[derive(Debug)]
pub struct SseScanner {
    framer: LineFramer,
    saw_data: bool,
    /// Upstream sent `data: [DONE]`.
    pub done: bool,
    /// Last `usage` object seen on a `data:` event.
    pub usage: Option<Usage>,
}

impl Default for SseScanner {
    fn default() -> Self {
        Self {
            framer: LineFramer::new(MAX_OBSERVER_LINE_BYTES),
            saw_data: false,
            done: false,
            usage: None,
        }
    }
}

impl SseScanner {
    /// Feed one raw chunk. Returns `true` exactly once: on the first chunk that
    /// carries a JSON `data:` event (the caller uses that moment as TTFT).
    pub fn feed(&mut self, chunk: &[u8]) -> bool {
        let mut first_data = false;
        let saw_data = &mut self.saw_data;
        let done = &mut self.done;
        let usage = &mut self.usage;
        self.framer.push(chunk, |piece| {
            if let LinePiece::Line(line) = piece {
                if handle_chat_line(line, *saw_data, done, usage) && !*saw_data {
                    *saw_data = true;
                    first_data = true;
                }
            }
        });
        first_data
    }
}

fn handle_chat_line(
    line: &[u8],
    saw_data: bool,
    done: &mut bool,
    usage: &mut Option<Usage>,
) -> bool {
    let content = sse::trim_eol(line);
    let Some((b"data", val)) = sse::parse_field(content) else {
        return false;
    };
    let payload = trim_ascii(val);
    if payload.is_empty() {
        return false;
    }
    if payload == b"[DONE]" {
        *done = true;
        return false;
    }
    // After TTFT is recorded, only events mentioning `"usage"` (or a JSON
    // unicode escape that could spell it) can update scanner state.
    if saw_data && !contains_bytes(payload, b"\"usage\"") && !contains_bytes(payload, b"\\u") {
        return true;
    }
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(payload) else {
        return false;
    };
    if let Some(found) = Usage::from_chat(&value) {
        *usage = Some(found);
    }
    true
}

/// OpenAI Responses stream patcher.
///
/// OpenDesign only sends `data:` lines, while the Responses SSE spec pairs each
/// event with an `event: <type>` line. This patcher inserts the missing line in
/// front of a `data:` payload that carries a `type`, and observes usage and the
/// terminal `[DONE]` for the ledger. Everything else passes through untouched.
#[derive(Debug)]
pub struct ResponsesPatcher {
    emit_event_lines: bool,
    framer: LineFramer,
    /// Seen an `event:` line in the current event block (reset by a blank line).
    saw_event_line: bool,
    saw_data: bool,
    /// Upstream sent `data: [DONE]`.
    pub done: bool,
    /// Last `usage` object seen (non-streaming shape or `response.completed`).
    pub usage: Option<Usage>,
    /// Highest upstream `sequence_number`, so a synthesized error event
    /// continues the numbering.
    pub last_sequence: Option<u64>,
}

impl ResponsesPatcher {
    pub fn new(emit_event_lines: bool) -> Self {
        Self {
            emit_event_lines,
            framer: LineFramer::new(MAX_EVENT_BYTES),
            saw_event_line: false,
            saw_data: false,
            done: false,
            usage: None,
            last_sequence: None,
        }
    }

    /// Feed one raw upstream chunk. Appends the bytes to send to `out` and
    /// returns `true` exactly once: on the first JSON `data:` event (TTFT).
    pub fn feed(&mut self, chunk: &[u8], out: &mut Vec<u8>) -> bool {
        let mut first_data = false;
        let emit_event_lines = self.emit_event_lines;
        let saw_event_line = &mut self.saw_event_line;
        let saw_data = &mut self.saw_data;
        let done = &mut self.done;
        let usage = &mut self.usage;
        let last_sequence = &mut self.last_sequence;
        self.framer.push(chunk, |piece| match piece {
            LinePiece::Line(line) => {
                if handle_responses_line(
                    line,
                    emit_event_lines,
                    saw_event_line,
                    *saw_data,
                    done,
                    usage,
                    last_sequence,
                    out,
                ) && !*saw_data
                {
                    *saw_data = true;
                    first_data = true;
                }
            }
            LinePiece::Overflow(overflow) => {
                *saw_event_line = false;
                out.extend_from_slice(overflow);
            }
            LinePiece::Partial(_) => {}
        });
        first_data
    }

    /// Flush a trailing partial line (upstream closed mid-line) verbatim.
    pub fn finish(&mut self, out: &mut Vec<u8>) {
        let emit_event_lines = self.emit_event_lines;
        let saw_event_line = &mut self.saw_event_line;
        let saw_data = &mut self.saw_data;
        let done = &mut self.done;
        let usage = &mut self.usage;
        let last_sequence = &mut self.last_sequence;
        self.framer.finish(|piece| match piece {
            LinePiece::Line(line) => {
                if handle_responses_line(
                    line,
                    emit_event_lines,
                    saw_event_line,
                    *saw_data,
                    done,
                    usage,
                    last_sequence,
                    out,
                ) && !*saw_data
                {
                    *saw_data = true;
                }
            }
            LinePiece::Partial(partial) | LinePiece::Overflow(partial) => {
                out.extend_from_slice(partial);
            }
        });
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_responses_line(
    line: &[u8],
    emit_event_lines: bool,
    saw_event_line: &mut bool,
    saw_data: bool,
    done: &mut bool,
    usage: &mut Option<Usage>,
    last_sequence: &mut Option<u64>,
    out: &mut Vec<u8>,
) -> bool {
    let content = sse::trim_eol(line);
    if content.is_empty() {
        *saw_event_line = false;
        out.extend_from_slice(line);
        return false;
    }
    let Some((field, val)) = sse::parse_field(content) else {
        out.extend_from_slice(line);
        return false;
    };
    if field == b"event" {
        *saw_event_line = true;
        out.extend_from_slice(line);
        return false;
    }
    if field != b"data" {
        out.extend_from_slice(line);
        return false;
    }
    let payload = trim_ascii(val);
    if payload.is_empty() {
        out.extend_from_slice(line);
        return false;
    }
    if payload == b"[DONE]" {
        *done = true;
        out.extend_from_slice(line);
        return false;
    }
    let needs_event_line = emit_event_lines && !*saw_event_line;
    if saw_data
        && !needs_event_line
        && !contains_bytes(payload, b"\"usage\"")
        && !contains_bytes(payload, b"\"sequence_number\"")
        && !contains_bytes(payload, b"\\u")
    {
        out.extend_from_slice(line);
        return true;
    }
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(payload) else {
        out.extend_from_slice(line);
        return false;
    };
    if needs_event_line {
        if let Some(kind) = value.get("type").and_then(|v| v.as_str()) {
            // Event names are ASCII tokens; refuse to synthesize anything else.
            let printable = !kind.is_empty()
                && kind
                    .bytes()
                    .all(|b| b.is_ascii_graphic() || b == b' ' || b == b'.' || b == b'_');
            if printable {
                out.extend_from_slice(b"event: ");
                out.extend_from_slice(kind.as_bytes());
                out.push(b'\n');
            }
        }
    }
    if let Some(found) = Usage::from_responses(&value) {
        *usage = Some(found);
    }
    if let Some(seq) = value.get("sequence_number").and_then(|v| v.as_u64()) {
        *last_sequence = Some(last_sequence.map_or(seq, |last| last.max(seq)));
    }
    out.extend_from_slice(line);
    true
}

/// Anthropic Messages stream observer.
///
/// Bytes are forwarded verbatim — Anthropic SSE already carries `event:` lines,
/// and the gateway never rewrites, reorders or synthesizes protocol events. The
/// observer only reads a copy to learn: TTFT (first `data:` event), usage
/// (`message_start.message.usage` + `message_delta.usage`), and whether the
/// stream reached a terminal event (`message_stop`, or an upstream `error`).
#[derive(Debug)]
pub struct MessagesPatcher {
    framer: LineFramer,
    saw_data: bool,
    /// Upstream sent `message_stop` or a terminal `error` event.
    pub done: bool,
    usage: crate::usage::MessagesUsageFields,
}

impl Default for MessagesPatcher {
    fn default() -> Self {
        Self {
            framer: LineFramer::new(MAX_OBSERVER_LINE_BYTES),
            saw_data: false,
            done: false,
            usage: crate::usage::MessagesUsageFields::default(),
        }
    }
}

impl MessagesPatcher {
    /// Feed one raw upstream chunk. Returns `true` exactly once: on the first
    /// JSON `data:` event (TTFT).
    pub fn feed(&mut self, chunk: &[u8]) -> bool {
        let mut first_data = false;
        let saw_data = &mut self.saw_data;
        let done = &mut self.done;
        let usage = &mut self.usage;
        self.framer.push(chunk, |piece| {
            if let LinePiece::Line(line) = piece {
                if handle_messages_line(line, *saw_data, done, usage) && !*saw_data {
                    *saw_data = true;
                    first_data = true;
                }
            }
        });
        first_data
    }

    pub fn usage(&self) -> Option<Usage> {
        self.usage.to_usage()
    }
}

fn handle_messages_line(
    line: &[u8],
    saw_data: bool,
    done: &mut bool,
    usage: &mut crate::usage::MessagesUsageFields,
) -> bool {
    let content = sse::trim_eol(line);
    let Some((b"data", val)) = sse::parse_field(content) else {
        return false;
    };
    let payload = trim_ascii(val);
    if payload.is_empty() {
        return false;
    }
    // After TTFT is recorded, skip parsing hot content_block_* delta lines
    // that cannot carry message lifecycle or error events.
    if saw_data
        && !contains_bytes(payload, b"message_")
        && !contains_bytes(payload, b"error")
        && !contains_bytes(payload, b"\\u")
    {
        return true;
    }
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(payload) else {
        return false;
    };
    match value.get("type").and_then(|v| v.as_str()) {
        Some("message_start") => {
            if let Some(found) = value.pointer("/message/usage") {
                usage.merge(crate::usage::MessagesUsageFields::parse(found));
            }
        }
        Some("message_delta") => {
            if let Some(found) = value.get("usage") {
                usage.merge(crate::usage::MessagesUsageFields::parse(found));
            }
        }
        Some("message_stop") => *done = true,
        // An upstream `error` event terminates the stream; its body was
        // already forwarded verbatim, so the gateway adds nothing.
        Some("error") => *done = true,
        _ => {}
    }
    true
}

/// Side observer for a Pi-native (`pi-messages`) SSE stream. Bytes are
/// forwarded verbatim; only the terminal event and usage are read.
#[derive(Debug)]
pub struct PiPatcher {
    framer: LineFramer,
    saw_data: bool,
    pub done: bool,
    pub usage: Option<Usage>,
}

impl Default for PiPatcher {
    fn default() -> Self {
        Self {
            framer: LineFramer::new(MAX_OBSERVER_LINE_BYTES),
            saw_data: false,
            done: false,
            usage: None,
        }
    }
}

impl PiPatcher {
    pub fn feed(&mut self, chunk: &[u8]) -> bool {
        let mut first_data = false;
        let saw_data = &mut self.saw_data;
        let done = &mut self.done;
        let usage = &mut self.usage;
        self.framer.push(chunk, |piece| {
            let LinePiece::Line(line) = piece else {
                return;
            };
            let content = sse::trim_eol(line);
            let Some((b"data", val)) = sse::parse_field(content) else {
                return;
            };
            let payload = trim_ascii(val);
            if payload.is_empty() {
                return;
            }
            if let Ok(value) = serde_json::from_slice::<serde_json::Value>(payload) {
                if let Some("done" | "error") = value.get("type").and_then(|v| v.as_str()) {
                    *done = true;
                    if let Some(found) = value.get("usage") {
                        *usage = crate::translate::pi_usage_of(found);
                    }
                }
            }
            if !*saw_data {
                *saw_data = true;
                first_data = true;
            }
        });
        first_data
    }
}

pub(crate) const STREAM_FAILURE: &str = "upstream stream failed";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StreamEnd {
    Complete,
    Failed,
    TimedOut,
    Disconnected,
}

pub(crate) fn is_error_kind(kind: Option<&str>) -> bool {
    matches!(
        kind,
        Some("error" | "response.failed" | "response.error" | "response.cancelled")
    )
}

pub(crate) fn is_error_payload(value: &serde_json::Value) -> bool {
    is_error_kind(value["type"].as_str())
        || !value["error"].is_null()
        || !value["response"]["error"].is_null()
        || !value["errorMessage"].is_null()
        || [
            value["status"].as_str(),
            value["response"]["status"].as_str(),
        ]
        .iter()
        .any(|s| matches!(s, Some("failed" | "cancelled" | "error")))
}

#[derive(Debug)]
enum Native {
    Chat,
    Responses { emit: bool, sequence: Option<u64> },
    Messages(crate::usage::MessagesUsageFields),
    Pi,
}

#[derive(Debug)]
pub struct Observer {
    lines: LineFramer,
    state: NativeStream,
}

#[derive(Debug)]
struct NativeStream {
    protocol: Native,
    event: sse::EventAcc,
    raw: Vec<u8>,
    saw_data: bool,
    end: Option<StreamEnd>,
    usage: Option<Usage>,
}

impl Observer {
    fn new(protocol: Native) -> Self {
        Self {
            lines: LineFramer::new(MAX_EVENT_BYTES),
            state: NativeStream {
                protocol,
                event: sse::EventAcc::default(),
                raw: Vec::new(),
                saw_data: false,
                end: None,
                usage: None,
            },
        }
    }

    pub fn chat() -> Self {
        Self::new(Native::Chat)
    }

    pub fn responses(emit: bool) -> Self {
        Self::new(Native::Responses {
            emit,
            sequence: None,
        })
    }

    pub fn messages() -> Self {
        Self::new(Native::Messages(Default::default()))
    }

    pub fn pi() -> Self {
        Self::new(Native::Pi)
    }

    pub fn transform(&mut self, chunk: &[u8], out: &mut Vec<u8>) -> bool {
        let saw_data = self.state.saw_data;
        self.lines.push(chunk, |piece| self.state.push(piece, out));
        !saw_data && self.state.saw_data
    }

    pub fn finish(&mut self, out: &mut Vec<u8>) {
        self.lines.finish(|piece| self.state.push(piece, out));
        if !self.done() && !self.state.raw.is_empty() {
            if !self.state.raw.ends_with(b"\n") {
                self.state.raw.push(b'\n');
            }
            self.state.push(LinePiece::Line(b"\n"), out);
        }
    }

    pub fn done(&self) -> bool {
        self.state.end.is_some()
    }

    pub(crate) fn failed(&self) -> bool {
        self.state.end == Some(StreamEnd::Failed)
    }

    pub fn usage(&self) -> Option<Usage> {
        self.state.usage
    }

    pub fn keepalive(&self) -> &'static [u8] {
        match self.state.protocol {
            Native::Messages(_) => MESSAGES_PING_EVENT,
            _ => KEEPALIVE_EVENT,
        }
    }

    pub fn error_event(&self, message: &str) -> Vec<u8> {
        self.state.protocol.error_event(message)
    }
}

impl Native {
    fn error_event(&self, message: &str) -> Vec<u8> {
        match self {
            Self::Chat => error_event(message),
            Self::Responses { sequence, .. } => {
                responses_error_event(message, sequence.map(|n| n.saturating_add(1)))
            }
            Self::Messages(_) => messages_error_event(message),
            Self::Pi => pi_error_event(message),
        }
    }
}

impl NativeStream {
    fn push(&mut self, piece: LinePiece<'_>, out: &mut Vec<u8>) {
        if self.end.is_some() {
            return;
        }
        let line = match piece {
            LinePiece::Line(line) | LinePiece::Partial(line)
                if line.len() + self.raw.len() <= MAX_EVENT_BYTES =>
            {
                line
            }
            _ => {
                self.fail(out);
                return;
            }
        };
        let line = line.strip_prefix(b"\xef\xbb\xbf").unwrap_or(line);
        let content = sse::trim_eol(line);
        if let Some((field, _)) = sse::parse_field(content) {
            if !matches!(field, b"event" | b"data" | b"id" | b"retry") {
                self.fail(out);
                return;
            }
        }
        self.raw.extend_from_slice(line);
        let mut event = None;
        self.event
            .feed_line(line, MAX_EVENT_BYTES, &mut |frame| event = Some(frame));
        if !content.is_empty() {
            return;
        }
        if let Some(event) = event {
            self.inspect(event, out);
        }
        if self.end != Some(StreamEnd::Failed) {
            out.extend_from_slice(&self.raw);
        }
        self.raw.clear();
    }

    fn fail(&mut self, out: &mut Vec<u8>) {
        self.end = Some(StreamEnd::Failed);
        out.extend_from_slice(&self.protocol.error_event(STREAM_FAILURE));
    }

    fn inspect(&mut self, event: sse::SseEvent, out: &mut Vec<u8>) {
        let name = event.name.as_deref();
        if event.data.trim() == "[DONE]"
            && !is_error_kind(name)
            && matches!(self.protocol, Native::Chat | Native::Responses { .. })
        {
            self.end = Some(StreamEnd::Complete);
            return;
        }
        if event.data.is_empty() && !is_error_kind(name) {
            return;
        }
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&event.data) else {
            self.fail(out);
            return;
        };
        self.saw_data = true;
        let kind = value["type"].as_str().or(name);
        self.usage = match self.protocol {
            Native::Pi => crate::translate::pi_usage_of(&value["usage"]),
            Native::Chat => Usage::from_chat(&value),
            Native::Responses { .. } => Usage::from_responses(&value),
            Native::Messages(_) => None,
        }
        .or(self.usage);
        if is_error_kind(name) || is_error_payload(&value) {
            self.fail(out);
            return;
        }
        match &mut self.protocol {
            Native::Chat => {}
            Native::Responses { emit, sequence } => {
                *sequence = (*sequence).max(value["sequence_number"].as_u64());
                if *emit && name.is_none() {
                    if let Some(kind) = kind.filter(|s| {
                        !s.is_empty() && s.bytes().all(|b| b.is_ascii_graphic() || b == b' ')
                    }) {
                        out.extend_from_slice(b"event: ");
                        out.extend_from_slice(kind.as_bytes());
                        out.push(b'\n');
                    }
                }
                if matches!(kind, Some("response.completed" | "response.incomplete")) {
                    self.raw.extend_from_slice(DONE_EVENT);
                    self.end = Some(StreamEnd::Complete);
                }
            }
            Native::Messages(fields) => {
                match kind {
                    Some("message_start") => fields.merge(
                        crate::usage::MessagesUsageFields::parse(&value["message"]["usage"]),
                    ),
                    Some("message_delta") => {
                        fields.merge(crate::usage::MessagesUsageFields::parse(&value["usage"]))
                    }
                    Some("message_stop") => self.end = Some(StreamEnd::Complete),
                    _ => {}
                }
                self.usage = fields.to_usage();
            }
            Native::Pi => {
                if kind == Some("done") {
                    self.end = Some(StreamEnd::Complete);
                }
            }
        }
    }
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    haystack.windows(needle.len()).any(|w| w == needle)
}

fn trim_ascii(mut bytes: &[u8]) -> &[u8] {
    while let [b' ' | b'\t' | b'\n' | b'\r', rest @ ..] = bytes {
        bytes = rest;
    }
    while let [rest @ .., b' ' | b'\t' | b'\n' | b'\r'] = bytes {
        bytes = rest;
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_done_and_usage() {
        let mut scanner = SseScanner::default();
        // First JSON event is the TTFT moment.
        assert!(
            scanner.feed(b"data: {\"id\":\"\",\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n")
        );
        assert!(scanner.usage.is_none());
        assert!(!scanner.feed(
            b"data: {\"choices\":[],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":4,\"prompt_tokens_details\":{\"cached_tokens\":1},\"completion_tokens_details\":{\"reasoning_tokens\":2}}}\n\n",
        ));
        let usage = scanner.usage.unwrap();
        assert_eq!(usage.input_tokens, 3);
        assert_eq!(usage.output_tokens, 4);
        assert_eq!(usage.cached_tokens, 1);
        assert_eq!(usage.reasoning_tokens, 2);
        assert!(!scanner.done);
        scanner.feed(b"data: [DONE]\n\n");
        assert!(scanner.done);
    }

    #[test]
    fn done_split_across_chunks() {
        let mut scanner = SseScanner::default();
        scanner.feed(b"data: {\"choices\":[]}\n\ndata: [DO");
        assert!(!scanner.done);
        scanner.feed(b"NE]\n\n");
        assert!(scanner.done);
    }

    #[test]
    fn comments_and_empty_deltas_do_not_count_as_data() {
        let mut scanner = SseScanner::default();
        assert!(!scanner.feed(b": keep-alive\n\n"));
        // An empty-delta chunk is still a JSON event -> it is the first data
        // event we see (TTFT), even though it carries no content.
        assert!(scanner.feed(b"data: {\"id\":\"\",\"choices\":[{\"index\":0,\"delta\":{}}]}\n\n"));
        // A second data event is not "first" any more.
        assert!(!scanner.feed(
            b"data: {\"id\":\"\",\"choices\":[{\"index\":0,\"delta\":{\"reasoning\":\"x\"}}]}\n\n"
        ));
    }

    #[test]
    fn multibyte_character_split_across_chunks() {
        let mut scanner = SseScanner::default();
        let event = "data: {\"choices\":[{\"delta\":{\"content\":\"€\"}}],\"usage\":null}\n\n";
        let bytes = event.as_bytes();
        // Split inside the 3-byte UTF-8 sequence of the euro sign.
        let cut = bytes
            .windows(3)
            .position(|w| w == "€".as_bytes())
            .expect("event contains the character");
        let (head, tail) = bytes.split_at(cut + 1);
        assert!(!scanner.feed(head));
        assert!(
            scanner.feed(tail),
            "a split UTF-8 char must not lose the event"
        );
    }

    #[test]
    fn usage_null_is_ignored() {
        let mut scanner = SseScanner::default();
        scanner.feed(b"data: {\"choices\":[],\"usage\":null}\n\n");
        assert!(scanner.usage.is_none());
    }

    #[test]
    fn error_event_is_native_chat_shape() {
        let event = error_event("boom");
        let text = String::from_utf8(event).unwrap();
        assert!(text.starts_with("data: "));
        assert!(text.ends_with("\n\n"));
        let payload: serde_json::Value =
            serde_json::from_str(text.trim_start_matches("data: ").trim()).unwrap();
        assert_eq!(payload["error"]["type"], "upstream_error");
        assert_eq!(payload["error"]["code"], "upstream_stream_error");
        assert_eq!(payload["error"]["message"], "boom");
    }

    const RESPONSES_DATA_ONLY: &str = concat!(
        "data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_1\"}}\n\n",
        "data: {\"type\":\"response.in_progress\",\"response\":{\"id\":\"resp_1\"}}\n\n",
        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"hi\"}\n\n",
        "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":11,\"output_tokens\":22,\"input_tokens_details\":{\"cached_tokens\":3},\"output_tokens_details\":{\"reasoning_tokens\":5}}}}\n\n",
        "data: [DONE]\n\n",
    );

    fn patch_all(chunks: &[&[u8]], emit: bool) -> (Vec<u8>, ResponsesPatcher) {
        let mut patcher = ResponsesPatcher::new(emit);
        let mut out = Vec::new();
        for chunk in chunks {
            patcher.feed(chunk, &mut out);
        }
        patcher.finish(&mut out);
        (out, patcher)
    }

    #[test]
    fn responses_patcher_inserts_missing_event_lines() {
        let (out, patcher) = patch_all(&[RESPONSES_DATA_ONLY.as_bytes()], true);
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("event: response.created\ndata: {\"type\":\"response.created\""));
        assert!(text.contains("event: response.in_progress\n"));
        assert!(text.contains("event: response.output_text.delta\n"));
        assert!(text.contains("event: response.completed\n"));
        // [DONE] has no `type` and must never gain an event line.
        assert!(text.ends_with("data: [DONE]\n\n"));
        assert!(!text.contains("event: [DONE]"));
        assert!(patcher.done);

        let usage = patcher.usage.expect("usage from response.completed");
        assert_eq!(usage.input_tokens, 11);
        assert_eq!(usage.output_tokens, 22);
        assert_eq!(usage.cached_tokens, 3);
        assert_eq!(usage.reasoning_tokens, 5);
    }

    #[test]
    fn responses_patcher_preserves_existing_event_lines() {
        let upstream = concat!(
            "event: response.created\n",
            "data: {\"type\":\"response.created\"}\n\n",
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"hi\"}\n\n",
            "data: [DONE]\n\n",
        );
        let (out, _) = patch_all(&[upstream.as_bytes()], true);
        let text = String::from_utf8(out).unwrap();
        // The existing event line is kept once; only the bare data event gains one.
        assert_eq!(text.matches("event: response.created").count(), 1);
        assert_eq!(text.matches("event: response.output_text.delta").count(), 1);
        assert_eq!(
            text,
            concat!(
                "event: response.created\n",
                "data: {\"type\":\"response.created\"}\n\n",
                "event: response.output_text.delta\n",
                "data: {\"type\":\"response.output_text.delta\",\"delta\":\"hi\"}\n\n",
                "data: [DONE]\n\n",
            )
        );
    }

    #[test]
    fn responses_patcher_disabled_is_byte_identical() {
        let (out, patcher) = patch_all(&[RESPONSES_DATA_ONLY.as_bytes()], false);
        assert_eq!(out, RESPONSES_DATA_ONLY.as_bytes());
        assert!(patcher.done);
        assert!(patcher.usage.is_some());
    }

    #[test]
    fn responses_patcher_handles_lines_split_across_chunks() {
        let mut patcher = ResponsesPatcher::new(true);
        let mut out = Vec::new();
        let bytes = RESPONSES_DATA_ONLY.as_bytes();
        // Cut inside the first JSON payload and inside `[DONE]`.
        let mut first = 0;
        for cut in [17usize, 19, bytes.len() - 6] {
            let mut end = cut.min(bytes.len());
            while end > first && !RESPONSES_DATA_ONLY.is_char_boundary(end) {
                end -= 1;
            }
            patcher.feed(&bytes[first..end], &mut out);
            first = end;
        }
        patcher.feed(&bytes[first..], &mut out);
        patcher.finish(&mut out);
        let text = String::from_utf8(out).unwrap();
        assert!(text.starts_with("event: response.created\ndata: "));
        assert!(text.ends_with("data: [DONE]\n\n"));
        assert_eq!(text.matches("event: ").count(), 4);
        assert!(patcher.done);
    }

    #[test]
    fn responses_patcher_leaves_untyped_data_and_comments_alone() {
        let upstream = concat!(
            ": keep-alive\n\n",
            "data: {\"no_type\":true}\n\n",
            "data: not-json\n\n",
            "data: [DONE]\n\n",
        );
        let (out, _) = patch_all(&[upstream.as_bytes()], true);
        assert_eq!(String::from_utf8(out).unwrap(), upstream);
    }

    #[test]
    fn responses_observer_error_event_is_native_shape() {
        let observer = Observer::responses(true);
        let text = String::from_utf8(observer.error_event("boom")).unwrap();
        assert!(text.starts_with("event: error\ndata: "));
        let payload: serde_json::Value =
            serde_json::from_str(text.lines().nth(1).unwrap().trim_start_matches("data: "))
                .unwrap();
        // Flat, as the Responses wire protocol defines the `error` event.
        assert_eq!(payload["type"], "error");
        assert_eq!(payload["code"], "upstream_stream_error");
        assert_eq!(payload["message"], "boom");
        assert!(payload["param"].is_null());
        assert!(payload.get("error").is_none());
        assert!(
            payload.get("sequence_number").is_none(),
            "no upstream numbering"
        );
    }

    #[test]
    fn responses_observer_error_event_continues_upstream_numbering() {
        let mut observer = Observer::responses(true);
        let mut out = Vec::new();
        observer.transform(
            b"data: {\"type\":\"response.created\",\"sequence_number\":0}\n\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"hi\",\"sequence_number\":4}\n\n",
            &mut out,
        );
        let text = String::from_utf8(observer.error_event("boom")).unwrap();
        let payload: serde_json::Value =
            serde_json::from_str(text.lines().nth(1).unwrap().trim_start_matches("data: "))
                .unwrap();
        assert_eq!(payload["sequence_number"], 5);
    }

    #[test]
    fn chat_observer_still_forwards_verbatim() {
        let mut observer = Observer::chat();
        let mut out = Vec::new();
        assert!(observer.transform(b"data: {\"choices\":[]}\n\n", &mut out));
        assert_eq!(out, b"data: {\"choices\":[]}\n\n");
        assert!(!observer.done());
        observer.finish(&mut out);
        assert_eq!(out.len(), 22);
    }

    const MESSAGES_SSE: &str = concat!(
        "event: message_start\n",
        "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[],\"model\":\"m\",\"usage\":{\"input_tokens\":21,\"output_tokens\":1,\"cache_read_input_tokens\":4,\"cache_creation\":{\"ephemeral_5m_input_tokens\":3}}}}\n\n",
        "event: ping\n",
        "data: {\"type\":\"ping\"}\n\n",
        "event: content_block_start\n",
        "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\",\"thinking\":\"\"}}\n\n",
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"why\"}}\n\n",
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"signature_delta\",\"signature\":\"sig\"}}\n\n",
        "event: content_block_stop\n",
        "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
        "event: content_block_start\n",
        "data: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_1\",\"name\":\"Bash\",\"input\":{}}}\n\n",
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"cmd\\\":\"}}\n\n",
        "event: content_block_stop\n",
        "data: {\"type\":\"content_block_stop\",\"index\":1}\n\n",
        "event: message_delta\n",
        "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":17}}\n\n",
        "event: message_stop\n",
        "data: {\"type\":\"message_stop\"}\n\n",
    );

    #[test]
    fn messages_observer_forwards_verbatim_and_reads_usage() {
        let mut observer = Observer::messages();
        let mut out = Vec::new();
        // Split mid-event to prove the byte stream is untouched.
        let bytes = MESSAGES_SSE.as_bytes();
        let cut = MESSAGES_SSE.find("event: ping").expect("fixture has ping") + 5;
        assert!(observer.transform(&bytes[..cut], &mut out));
        assert!(!observer.transform(&bytes[cut..], &mut out));
        assert_eq!(out, bytes, "Messages SSE must be forwarded verbatim");
        assert!(observer.done());
        let usage = observer.usage().expect("usage from message_start/delta");
        assert_eq!(usage.input_tokens, 28);
        assert_eq!(usage.output_tokens, 17);
        assert_eq!(usage.cached_tokens, 4);
        assert_eq!(usage.cache_creation_tokens, 3);
    }

    #[test]
    fn messages_observer_reports_truncation_without_message_stop() {
        let mut observer = Observer::messages();
        let mut out = Vec::new();
        observer.transform(
            b"event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":5}}}\n\n",
            &mut out,
        );
        assert!(!observer.done(), "no message_stop yet");
    }

    #[test]
    fn native_errors_are_terminal_across_chunk_boundaries() {
        for (mut observer, frame) in [
            (
                Observer::chat(),
                "data: {\"error\":\r\ndata: {\"message\":\"private\"}}\r\n\r\n",
            ),
            (
                Observer::responses(true),
                "event: response.failed\ndata: {\"message\":\"private\"}\n\n",
            ),
            (
                Observer::pi(),
                "data: {\"type\":\"error\",\"errorMessage\":\"private\"}\n\n",
            ),
        ] {
            let mut out = Vec::new();
            for chunk in frame.as_bytes().chunks(3) {
                observer.transform(chunk, &mut out);
            }
            observer.transform(b"data: {\"type\":\"done\"}\n\n", &mut out);
            observer.finish(&mut out);
            assert!(observer.failed());
            assert_eq!(out, observer.error_event(STREAM_FAILURE));
        }
    }

    #[test]
    fn messages_observer_marks_upstream_error_terminal() {
        let mut observer = Observer::messages();
        let mut out = Vec::new();
        let error = b"event: error\ndata: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"Overloaded\"}}\n\n";
        assert!(observer.transform(error, &mut out));
        assert!(observer.failed());
        assert_eq!(out, messages_error_event(STREAM_FAILURE));
        assert!(observer.done(), "upstream error event ends the stream");
    }

    #[test]
    fn messages_keepalive_is_a_ping_event_and_error_is_anthropic_shaped() {
        let observer = Observer::messages();
        assert_eq!(
            observer.keepalive(),
            b"event: ping\ndata: {\"type\":\"ping\"}\n\n"
        );
        let text = String::from_utf8(observer.error_event("boom")).unwrap();
        assert!(text.starts_with("event: error\ndata: "));
        let payload: serde_json::Value =
            serde_json::from_str(text.lines().nth(1).unwrap().trim_start_matches("data: "))
                .unwrap();
        assert_eq!(payload["type"], "error");
        assert_eq!(payload["error"]["type"], "upstream_error");
        assert_eq!(payload["error"]["message"], "boom");
    }
}
