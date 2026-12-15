use std::collections::BTreeMap;

use serde_json::Value;

use crate::sse::SseEvent;
use crate::stream;
use crate::translate::canon::{json_string, map_finish, text_of};
use crate::translate::{Proto, decode_claude_envelope, pi};
use crate::usage::{MessagesUsageFields, Usage};

use super::StreamEvent;

#[derive(Default)]
struct PendingTool {
    id: String,
    name: String,
    arguments: String,
}

pub(super) struct StreamDecoder {
    pub(super) from: Proto,
    usage: Option<Usage>,
    messages_usage: MessagesUsageFields,
    /// Chat upstreams interleave parallel tool calls by `index`; buffer them
    /// and flush in index order at the terminal so Messages/Responses blocks
    /// stay contiguous.
    pending_tools: BTreeMap<u64, PendingTool>,
    next_tool_seq: u32,
    /// Tracks whether Responses already emitted text deltas so `.done`
    /// fallbacks do not duplicate streamed text.
    responses_text_seen: bool,
    /// Tracks whether a Responses reasoning summary streamed any delta.
    responses_thinking_seen: bool,
    /// Active Responses function call `(call_id, streamed_arguments)` used to
    /// emit only the missing suffix on `response.output_item.done`.
    responses_open_tool: Option<(String, String)>,
    /// Index of the currently open Messages `tool_use` content block, if any.
    messages_open_tool_index: Option<u64>,
    /// Open Messages thinking block: index, accumulated text, signature.
    messages_thinking_index: Option<u64>,
    messages_thinking_text: String,
    messages_thinking_signature: Option<String>,
    /// Pi `text_*` blocks track whether deltas were emitted, so `text_end`
    /// only fills in a block whose deltas were entirely omitted.
    pi_text_seen: BTreeMap<u64, bool>,
    /// Open Pi tool call: `(content index, id, name, arguments so far)`.
    pi_open_tool: Option<(u64, String, String, String)>,
}

impl StreamDecoder {
    pub(super) fn new(from: Proto) -> Self {
        Self {
            from,
            usage: None,
            messages_usage: MessagesUsageFields::default(),
            pending_tools: BTreeMap::new(),
            next_tool_seq: 0,
            responses_text_seen: false,
            responses_thinking_seen: false,
            responses_open_tool: None,
            messages_open_tool_index: None,
            messages_thinking_index: None,
            messages_thinking_text: String::new(),
            messages_thinking_signature: None,
            pi_text_seen: BTreeMap::new(),
            pi_open_tool: None,
        }
    }

    pub(super) fn usage(&self) -> Option<Usage> {
        self.usage
    }

    pub(super) fn decode(&mut self, event: SseEvent, out: &mut Vec<StreamEvent>) {
        if event.data.trim() == "[DONE]"
            && matches!(self.from, Proto::Chat | Proto::Responses)
            && !stream::is_error_kind(event.name.as_deref())
        {
            self.flush_pending_tools(out);
            out.push(StreamEvent::Terminal);
            return;
        }
        let Ok(mut value) = serde_json::from_str::<Value>(&event.data) else {
            if !event.data.trim().is_empty() || stream::is_error_kind(event.name.as_deref()) {
                out.push(StreamEvent::Error);
            }
            return;
        };
        if let Some(usage) = self.note_usage(&value) {
            out.push(StreamEvent::Usage(usage));
        }
        if stream::is_error_kind(event.name.as_deref()) || stream::is_error_payload(&value) {
            out.push(StreamEvent::Error);
            return;
        }
        // Pi tool-call events carry an `id` at the top level; treating it as a
        // response id would rename the client response after a tool call.
        if self.from != Proto::Pi
            && let Some(id) = extract_response_id(&value)
        {
            out.push(StreamEvent::ResponseId(id));
        }
        let kind = event
            .name
            .as_deref()
            .or_else(|| value.get("type").and_then(Value::as_str))
            .unwrap_or("");
        match self.from {
            Proto::Chat => self.decode_chat(&mut value, out),
            Proto::Responses => self.decode_responses(kind, &value, out),
            Proto::Messages => self.decode_messages(kind, &value, out),
            Proto::Pi => self.decode_pi(kind, &value, out),
        }
    }

    fn note_usage(&mut self, value: &Value) -> Option<Usage> {
        match self.from {
            Proto::Messages => {
                let mut changed = false;
                if let Some(u) = value
                    .get("message")
                    .and_then(|message| message.get("usage"))
                {
                    self.messages_usage.merge(MessagesUsageFields::parse(u));
                    changed = true;
                }
                if let Some(u) = value.get("usage") {
                    self.messages_usage.merge(MessagesUsageFields::parse(u));
                    changed = true;
                }
                if changed {
                    self.usage = self.messages_usage.to_usage();
                    self.usage
                } else {
                    None
                }
            }
            Proto::Chat => {
                let found = Usage::from_chat(value)?;
                let merged = self.usage.map_or(found, |old| merge_usage(old, found));
                self.usage = Some(merged);
                Some(merged)
            }
            Proto::Responses => {
                let found = Usage::from_responses(value)?;
                let merged = self.usage.map_or(found, |old| merge_usage(old, found));
                self.usage = Some(merged);
                Some(merged)
            }
            Proto::Pi => {
                // Only the terminal `done`/`error` event carries usage.
                if !matches!(
                    value.get("type").and_then(Value::as_str),
                    Some("done" | "error")
                ) {
                    return None;
                }
                let found = pi::usage_of(value.get("usage")?)?;
                let merged = self.usage.map_or(found, |old| merge_usage(old, found));
                self.usage = Some(merged);
                Some(merged)
            }
        }
    }

    fn decode_chat(&mut self, value: &mut Value, out: &mut Vec<StreamEvent>) {
        let choice = match value.get_mut("choices") {
            Some(Value::Array(choices)) => choices.first_mut(),
            Some(Value::Object(choices)) => choices.get_mut("0"),
            _ => None,
        };
        let Some(choice) = choice.and_then(Value::as_object_mut) else {
            return;
        };
        if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str) {
            out.push(StreamEvent::Finish(map_finish(reason, false)));
        }
        let Some(delta) = choice.get_mut("delta").and_then(Value::as_object_mut) else {
            return;
        };
        let mut take_text = |key: &str| match delta.get_mut(key) {
            Some(Value::String(text)) if !text.is_empty() => Some(std::mem::take(text)),
            _ => None,
        };
        if let Some(text) = take_text("content") {
            out.push(StreamEvent::TextDelta(text));
        }
        if let Some(text) = take_text("reasoning").or_else(|| take_text("reasoning_content")) {
            out.push(StreamEvent::ThinkingDelta(text));
        }
        if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
            for call in calls {
                self.record_chat_tool(call);
            }
        }
    }

    fn record_chat_tool(&mut self, call: &Value) {
        let Some(call) = call.as_object() else {
            return;
        };
        let index = call.get("index").and_then(Value::as_u64).unwrap_or(0);
        let entry = self.pending_tools.entry(index).or_default();
        if let Some(id) = call
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
        {
            entry.id = id.to_string();
        }
        if let Some(function) = call.get("function").and_then(Value::as_object) {
            if let Some(name) = function
                .get("name")
                .and_then(Value::as_str)
                .filter(|name| !name.is_empty())
            {
                entry.name = name.to_string();
            }
            if let Some(arguments) = function
                .get("arguments")
                .and_then(Value::as_str)
                .filter(|arguments| !arguments.is_empty())
            {
                entry.arguments.push_str(arguments);
            }
        }
    }

    pub(super) fn flush_pending_tools(&mut self, out: &mut Vec<StreamEvent>) {
        if self.from != Proto::Chat {
            return;
        }
        let pending = std::mem::take(&mut self.pending_tools);
        for (_, tool) in pending {
            if tool.name.is_empty() {
                continue;
            }
            let seq = self.next_tool_seq;
            self.next_tool_seq += 1;
            let id = if tool.id.is_empty() {
                format!("call_{seq}")
            } else {
                tool.id
            };
            out.push(StreamEvent::ToolStart {
                id,
                name: tool.name,
            });
            if !tool.arguments.is_empty() {
                out.push(StreamEvent::ToolArgs(tool.arguments));
            }
            out.push(StreamEvent::ToolEnd);
        }
    }

    fn decode_responses(&mut self, kind: &str, value: &Value, out: &mut Vec<StreamEvent>) {
        match kind {
            "response.output_text.delta" => {
                if let Some(delta) = value
                    .get("delta")
                    .and_then(Value::as_str)
                    .filter(|d| !d.is_empty())
                {
                    self.responses_text_seen = true;
                    out.push(StreamEvent::TextDelta(delta.to_string()));
                }
            }
            "response.reasoning_summary_text.delta" | "response.reasoning_text.delta" => {
                if let Some(delta) = value
                    .get("delta")
                    .and_then(Value::as_str)
                    .filter(|d| !d.is_empty())
                {
                    self.responses_thinking_seen = true;
                    out.push(StreamEvent::ThinkingDelta(delta.to_string()));
                }
            }
            "response.output_text.done" => {
                if !self.responses_text_seen
                    && let Some(text) = value
                        .get("text")
                        .and_then(Value::as_str)
                        .filter(|t| !t.is_empty())
                {
                    self.responses_text_seen = true;
                    out.push(StreamEvent::TextDelta(text.to_string()));
                }
            }
            "response.output_item.added" => {
                if let Some(item) = value.get("item").and_then(Value::as_object)
                    && item.get("type").and_then(Value::as_str) == Some("function_call")
                {
                    let id = item
                        .get("call_id")
                        .or_else(|| item.get("id"))
                        .and_then(Value::as_str)
                        .unwrap_or("call_unknown")
                        .to_string();
                    let name = item
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("function")
                        .to_string();
                    self.responses_open_tool = Some((id.clone(), String::new()));
                    out.push(StreamEvent::ToolStart { id, name });
                }
            }
            "response.function_call_arguments.delta" => {
                if let Some(delta) = value
                    .get("delta")
                    .and_then(Value::as_str)
                    .filter(|d| !d.is_empty())
                {
                    if let Some((_, buf)) = self.responses_open_tool.as_mut() {
                        buf.push_str(delta);
                    }
                    out.push(StreamEvent::ToolArgs(delta.to_string()));
                }
            }
            "response.output_item.done" => self.decode_responses_item_done(value, out),
            "response.completed" => out.push(StreamEvent::Terminal),
            "response.incomplete" => {
                let reason = value
                    .pointer("/response/incomplete_details/reason")
                    .and_then(Value::as_str);
                out.push(StreamEvent::Finish(if reason == Some("content_filter") {
                    "content_filter"
                } else {
                    "length"
                }));
                out.push(StreamEvent::Terminal);
            }
            _ => {}
        }
    }

    fn decode_responses_item_done(&mut self, value: &Value, out: &mut Vec<StreamEvent>) {
        let Some(item) = value.get("item").and_then(Value::as_object) else {
            return;
        };
        match item.get("type").and_then(Value::as_str) {
            Some("message") => {
                if !self.responses_text_seen {
                    let text = text_of(item.get("content"));
                    if !text.is_empty() {
                        self.responses_text_seen = true;
                        out.push(StreamEvent::TextDelta(text));
                    }
                }
                // Reset so a subsequent message item (e.g. text -> tool -> text)
                // can still fall back to `.done` if its deltas were omitted.
                self.responses_text_seen = false;
            }
            Some("function_call") => {
                let arguments = json_string(item.get("arguments"));
                let call_id = item
                    .get("call_id")
                    .or_else(|| item.get("id"))
                    .and_then(Value::as_str);
                let matched = self
                    .responses_open_tool
                    .as_ref()
                    .is_some_and(|(open_id, _)| call_id == Some(open_id.as_str()));
                if matched {
                    if let Some((_, streamed)) = self.responses_open_tool.take()
                        && let Some(rest) = arguments.strip_prefix(&streamed)
                        && !rest.is_empty()
                    {
                        out.push(StreamEvent::ToolArgs(rest.to_string()));
                    }
                    out.push(StreamEvent::ToolEnd);
                } else if !arguments.is_empty() || item.get("name").is_some() {
                    out.push(StreamEvent::ToolStart {
                        id: call_id.unwrap_or("call_unknown").to_string(),
                        name: item
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("function")
                            .to_string(),
                    });
                    if !arguments.is_empty() {
                        out.push(StreamEvent::ToolArgs(arguments));
                    }
                    out.push(StreamEvent::ToolEnd);
                }
            }
            Some("reasoning") => {
                if !self.responses_thinking_seen {
                    let summary = text_of(item.get("summary"));
                    if !summary.is_empty() {
                        out.push(StreamEvent::ThinkingDelta(summary));
                    }
                }
                let signature = item
                    .get("encrypted_content")
                    .and_then(Value::as_str)
                    .and_then(decode_claude_envelope)
                    .and_then(|blocks| blocks.into_iter().find_map(|block| block.signature));
                out.push(StreamEvent::ThinkingEnd {
                    content: String::new(),
                    signature,
                });
                self.responses_thinking_seen = false;
            }
            _ => {}
        }
    }

    fn decode_messages(&mut self, kind: &str, value: &Value, out: &mut Vec<StreamEvent>) {
        match kind {
            "content_block_start" => {
                let Some(block) = value.get("content_block").and_then(Value::as_object) else {
                    return;
                };
                match block.get("type").and_then(Value::as_str) {
                    Some("thinking") => {
                        self.messages_thinking_index = value.get("index").and_then(Value::as_u64);
                        self.messages_thinking_text.clear();
                        self.messages_thinking_signature = None;
                        out.push(StreamEvent::ThinkingStart);
                    }
                    Some("redacted_thinking") => {
                        self.messages_thinking_index = value.get("index").and_then(Value::as_u64);
                        self.messages_thinking_text.clear();
                        self.messages_thinking_signature = block
                            .get("data")
                            .and_then(Value::as_str)
                            .map(str::to_string);
                        out.push(StreamEvent::ThinkingStart);
                    }
                    Some("tool_use") => {
                        self.messages_open_tool_index = value.get("index").and_then(Value::as_u64);
                        out.push(StreamEvent::ToolStart {
                            id: block
                                .get("id")
                                .and_then(Value::as_str)
                                .unwrap_or("toolu_unknown")
                                .to_string(),
                            name: block
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or("function")
                                .to_string(),
                        });
                    }
                    _ => {}
                }
            }
            "content_block_delta" => {
                let Some(delta) = value.get("delta").and_then(Value::as_object) else {
                    return;
                };
                match delta.get("type").and_then(Value::as_str) {
                    Some("text_delta") => {
                        if let Some(text) = delta
                            .get("text")
                            .and_then(Value::as_str)
                            .filter(|t| !t.is_empty())
                        {
                            out.push(StreamEvent::TextDelta(text.to_string()));
                        }
                    }
                    Some("input_json_delta") => {
                        if let Some(partial) = delta
                            .get("partial_json")
                            .and_then(Value::as_str)
                            .filter(|p| !p.is_empty())
                        {
                            out.push(StreamEvent::ToolArgs(partial.to_string()));
                        }
                    }
                    Some("thinking_delta") => {
                        if let Some(text) = delta
                            .get("thinking")
                            .and_then(Value::as_str)
                            .filter(|text| !text.is_empty())
                        {
                            self.messages_thinking_text.push_str(text);
                            out.push(StreamEvent::ThinkingDelta(text.to_string()));
                        }
                    }
                    Some("signature_delta") => {
                        if let Some(signature) = delta
                            .get("signature")
                            .and_then(Value::as_str)
                            .filter(|signature| !signature.is_empty())
                        {
                            self.messages_thinking_signature = Some(signature.to_string());
                        }
                    }
                    _ => {}
                }
            }
            "content_block_stop" => {
                let index = value.get("index").and_then(Value::as_u64);
                if self.messages_thinking_index.is_some() && self.messages_thinking_index == index {
                    self.messages_thinking_index = None;
                    out.push(StreamEvent::ThinkingEnd {
                        content: std::mem::take(&mut self.messages_thinking_text),
                        signature: self.messages_thinking_signature.take(),
                    });
                }
                if self.messages_open_tool_index.is_some() && self.messages_open_tool_index == index
                {
                    self.messages_open_tool_index = None;
                    out.push(StreamEvent::ToolEnd);
                }
            }
            "message_delta" => {
                if let Some(reason) = value.pointer("/delta/stop_reason").and_then(Value::as_str) {
                    out.push(StreamEvent::Finish(map_finish(reason, false)));
                }
            }
            "message_stop" => out.push(StreamEvent::Terminal),
            _ => {}
        }
    }

    /// Decode the Pi assistant-message event stream into the same canonical
    /// events the Chat/Responses/Messages decoders produce.
    fn decode_pi(&mut self, kind: &str, value: &Value, out: &mut Vec<StreamEvent>) {
        let content_index = value
            .get("contentIndex")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        match kind {
            "thinking_start" => {
                out.push(StreamEvent::ThinkingStart);
                self.pi_text_seen.insert(content_index, false);
            }
            "thinking_delta" => {
                if let Some(delta) = value
                    .get("delta")
                    .and_then(Value::as_str)
                    .filter(|delta| !delta.is_empty())
                {
                    out.push(StreamEvent::ThinkingDelta(delta.to_string()));
                }
            }
            "thinking_end" => {
                let content = value
                    .get("content")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let signature = value
                    .get("contentSignature")
                    .and_then(Value::as_str)
                    .filter(|signature| !signature.is_empty())
                    .map(str::to_string);
                out.push(StreamEvent::ThinkingEnd { content, signature });
            }
            "text_start" => {
                self.pi_text_seen.insert(content_index, false);
            }
            "text_delta" => {
                if let Some(delta) = value
                    .get("delta")
                    .and_then(Value::as_str)
                    .filter(|delta| !delta.is_empty())
                {
                    self.pi_text_seen.insert(content_index, true);
                    out.push(StreamEvent::TextDelta(delta.to_string()));
                }
            }
            "text_end" => {
                let seen = self
                    .pi_text_seen
                    .get(&content_index)
                    .copied()
                    .unwrap_or(false);
                if !seen
                    && let Some(content) = value
                        .get("content")
                        .and_then(Value::as_str)
                        .filter(|content| !content.is_empty())
                {
                    out.push(StreamEvent::TextDelta(content.to_string()));
                }
                self.pi_text_seen.remove(&content_index);
            }
            "toolcall_start" => {
                if let (Some(id), Some(name)) = (
                    value.get("id").and_then(Value::as_str),
                    value.get("toolName").and_then(Value::as_str),
                ) {
                    // Close a tool that never saw its terminal event so the
                    // encoder's single open-tool slot is not overwritten.
                    if self.pi_open_tool.take().is_some() {
                        out.push(StreamEvent::ToolEnd);
                    }
                    self.pi_open_tool = Some((
                        content_index,
                        id.to_string(),
                        name.to_string(),
                        String::new(),
                    ));
                    out.push(StreamEvent::ToolStart {
                        id: id.to_string(),
                        name: name.to_string(),
                    });
                }
            }
            "toolcall_delta" => {
                if let Some(delta) = value
                    .get("delta")
                    .and_then(Value::as_str)
                    .filter(|delta| !delta.is_empty())
                {
                    if let Some((_, _, _, arguments)) = &mut self.pi_open_tool {
                        arguments.push_str(delta);
                    }
                    out.push(StreamEvent::ToolArgs(delta.to_string()));
                }
            }
            "toolcall_end" => {
                let full = value
                    .get("toolCall")
                    .and_then(|call| call.get("arguments"))
                    .map(|arguments| match arguments {
                        Value::String(text) => text.clone(),
                        other => serde_json::to_string(other).unwrap_or_else(|_| "{}".into()),
                    });
                if let Some((index, _, _, streamed)) = self.pi_open_tool.take() {
                    if index == content_index
                        && let Some(full) = full
                    {
                        // `toolcall_end` is authoritative; emit only the
                        // suffix the deltas did not already cover.
                        if let Some(rest) = full.strip_prefix(streamed.as_str())
                            && !rest.is_empty()
                        {
                            out.push(StreamEvent::ToolArgs(rest.to_string()));
                        }
                    }
                    // Close the open block even if the indexes disagree; an
                    // encoder only has one open tool slot.
                    out.push(StreamEvent::ToolEnd);
                } else if let Some(call) = value.get("toolCall") {
                    // Some backends only send the terminal event.
                    let id = call
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or("call_unknown");
                    let name = call.get("name").and_then(Value::as_str).unwrap_or("tool");
                    out.push(StreamEvent::ToolStart {
                        id: id.to_string(),
                        name: name.to_string(),
                    });
                    if let Some(full) = full.filter(|full| !full.is_empty()) {
                        out.push(StreamEvent::ToolArgs(full));
                    }
                    out.push(StreamEvent::ToolEnd);
                }
            }
            "done" => {
                if let Some(id) = value
                    .get("responseId")
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty())
                {
                    out.push(StreamEvent::ResponseId(id.to_string()));
                }
                out.push(StreamEvent::Finish(map_finish(
                    value
                        .get("reason")
                        .and_then(Value::as_str)
                        .unwrap_or("stop"),
                    false,
                )));
                out.push(StreamEvent::Terminal);
            }
            _ => {}
        }
    }
}

fn extract_response_id(value: &Value) -> Option<String> {
    value
        .get("id")
        .or_else(|| value.get("response")?.get("id"))
        .or_else(|| value.get("message")?.get("id"))
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .map(str::to_string)
}

fn merge_usage(old: Usage, new: Usage) -> Usage {
    let mut merged = Usage {
        input_tokens: if new.input_tokens > 0 {
            new.input_tokens
        } else {
            old.input_tokens
        },
        output_tokens: if new.output_tokens > 0 {
            new.output_tokens
        } else {
            old.output_tokens
        },
        cached_tokens: new.cached_tokens.max(old.cached_tokens),
        reasoning_tokens: new.reasoning_tokens.max(old.reasoning_tokens),
        cache_creation_tokens: new.cache_creation_tokens.max(old.cache_creation_tokens),
        total_tokens: 0,
    };
    // `total` is always derived: a `message_delta` only carries output, so
    // keeping the max of partial totals would understate the final count.
    merged.total_tokens = merged.input_tokens + merged.output_tokens;
    merged
}
