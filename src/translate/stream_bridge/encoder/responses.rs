use serde::Serialize;
use serde_json::{Value, json};

use crate::translate::claude_envelope;
use crate::translate::responses::responses_usage;
use crate::usage::Usage;

use super::{EncoderCommon, write_sse_json};

pub(super) struct ResponsesEncoder {
    emit_event_lines: bool,
    allow_claude_envelope: bool,
    started: bool,
    seq: u64,
    reasoning_open: bool,
    reasoning_item_id: String,
    reasoning_output_index: u32,
    reasoning_buf: String,
    text_open: bool,
    text_buf: String,
    text_item_id: String,
    tool_open: bool,
    tool_id: String,
    tool_name: String,
    tool_item_id: String,
    args_buf: String,
    output_index: u32,
    item_seq: u32,
    output_items: Vec<Value>,
}

#[derive(Serialize)]
struct ResponsesTextDeltaFrame<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    item_id: &'a str,
    output_index: u32,
    content_index: u32,
    delta: &'a str,
    logprobs: [(); 0],
    sequence_number: u64,
}

#[derive(Serialize)]
struct ResponsesToolArgsDeltaFrame<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    item_id: &'a str,
    output_index: u32,
    delta: &'a str,
    sequence_number: u64,
}

impl ResponsesEncoder {
    pub(super) fn begin_reasoning(&mut self, common: &EncoderCommon, out: &mut Vec<u8>) {
        self.ensure_started(common, out);
        if self.reasoning_open {
            return;
        }
        self.close_text(out);
        self.close_tool(out);
        self.reasoning_open = true;
        self.reasoning_buf.clear();
        self.reasoning_output_index = self.output_index;
        self.item_seq += 1;
        self.reasoning_item_id = format!("rs_{}_{}", common.response_id, self.item_seq);
        let item_id = self.reasoning_item_id.clone();
        self.write_value_event(
            "response.output_item.added",
            json!({
                "type": "response.output_item.added",
                "output_index": self.reasoning_output_index,
                "item": {
                    "type": "reasoning",
                    "id": item_id,
                    "summary": [],
                },
            }),
            out,
        );
    }

    pub(super) fn emit_reasoning(&mut self, common: &EncoderCommon, text: &str, out: &mut Vec<u8>) {
        self.begin_reasoning(common, out);
        self.reasoning_buf.push_str(text);
        let seq = self.next_seq();
        self.write_value_event(
            "response.reasoning_summary_text.delta",
            json!({
                "type": "response.reasoning_summary_text.delta",
                "item_id": self.reasoning_item_id,
                "output_index": self.reasoning_output_index,
                "summary_index": 0,
                "delta": text,
                "sequence_number": seq,
            }),
            out,
        );
    }

    pub(super) fn close_reasoning(
        &mut self,
        content: &str,
        signature: Option<&str>,
        out: &mut Vec<u8>,
    ) {
        if !self.reasoning_open {
            return;
        }
        self.reasoning_open = false;
        if !content.is_empty() {
            self.reasoning_buf = content.to_string();
        }
        let text = std::mem::take(&mut self.reasoning_buf);
        let seq = self.next_seq();
        self.write_value_event(
            "response.reasoning_summary_text.done",
            json!({
                "type": "response.reasoning_summary_text.done",
                "item_id": self.reasoning_item_id,
                "output_index": self.reasoning_output_index,
                "summary_index": 0,
                "text": text,
                "sequence_number": seq,
            }),
            out,
        );
        let mut item = json!({
            "type": "reasoning",
            "id": self.reasoning_item_id,
            "summary": [{"type": "summary_text", "text": text}],
        });
        if let Some(signature) = signature.filter(|_| self.allow_claude_envelope) {
            let blocks = [crate::translate::canon::ThinkingBlock {
                text: text.clone(),
                signature: Some(signature.to_string()),
                redacted: false,
            }];
            if let Some(envelope) = claude_envelope(&blocks) {
                item["encrypted_content"] = json!(envelope);
            }
        }
        self.write_value_event(
            "response.output_item.done",
            json!({
                "type": "response.output_item.done",
                "output_index": self.reasoning_output_index,
                "item": item,
            }),
            out,
        );
        self.output_items.push(item);
        self.output_index += 1;
    }

    pub(super) fn new(emit_event_lines: bool, allow_claude_envelope: bool) -> Self {
        Self {
            emit_event_lines,
            allow_claude_envelope,
            started: false,
            seq: 0,
            reasoning_open: false,
            reasoning_item_id: String::new(),
            reasoning_output_index: 0,
            reasoning_buf: String::new(),
            text_open: false,
            text_buf: String::new(),
            text_item_id: String::new(),
            tool_open: false,
            tool_id: String::new(),
            tool_name: String::new(),
            tool_item_id: String::new(),
            args_buf: String::new(),
            output_index: 0,
            item_seq: 0,
            output_items: Vec::new(),
        }
    }

    fn ensure_started(&mut self, common: &EncoderCommon, out: &mut Vec<u8>) {
        if self.started {
            return;
        }
        self.started = true;
        let response = responses_envelope(common, "in_progress", Vec::new(), None);
        self.write_value_event(
            "response.created",
            json!({"type": "response.created", "response": response}),
            out,
        );
    }

    pub(super) fn emit_text(&mut self, common: &EncoderCommon, text: &str, out: &mut Vec<u8>) {
        self.ensure_started(common, out);
        self.close_reasoning("", None, out);
        self.close_tool(out);
        if !self.text_open {
            self.text_open = true;
            self.text_buf.clear();
            self.item_seq += 1;
            self.text_item_id = format!("msg_{}_{}", common.response_id, self.item_seq);
            let item_id = self.text_item_id.clone();
            self.write_value_event(
                "response.output_item.added",
                json!({
                    "type": "response.output_item.added",
                    "output_index": self.output_index,
                    "item": {
                        "type": "message",
                        "id": item_id,
                        "role": "assistant",
                        "status": "in_progress",
                        "content": [],
                    },
                }),
                out,
            );
            self.write_value_event(
                "response.content_part.added",
                json!({
                    "type": "response.content_part.added",
                    "item_id": self.text_item_id,
                    "output_index": self.output_index,
                    "content_index": 0,
                    "part": {"type": "output_text", "text": "", "annotations": []},
                }),
                out,
            );
        }
        let seq = self.next_seq();
        let frame = ResponsesTextDeltaFrame {
            kind: "response.output_text.delta",
            item_id: &self.text_item_id,
            output_index: self.output_index,
            content_index: 0,
            delta: text,
            logprobs: [],
            sequence_number: seq,
        };
        write_sse_json(
            "response.output_text.delta",
            &frame,
            self.emit_event_lines,
            out,
        );
        self.text_buf.push_str(text);
    }

    pub(super) fn begin_tool(
        &mut self,
        common: &EncoderCommon,
        id: &str,
        name: &str,
        out: &mut Vec<u8>,
    ) {
        self.ensure_started(common, out);
        self.close_reasoning("", None, out);
        self.close_text(out);
        self.close_tool(out);
        self.tool_id = id.to_string();
        self.tool_name = name.to_string();
        self.args_buf.clear();
        self.tool_open = true;
        self.item_seq += 1;
        self.tool_item_id = format!("fc_{}_{}", common.response_id, self.item_seq);
        self.write_value_event(
            "response.output_item.added",
            json!({
                "type": "response.output_item.added",
                "output_index": self.output_index,
                "item": {
                    "type": "function_call",
                    "id": self.tool_item_id,
                    "call_id": self.tool_id,
                    "name": self.tool_name,
                    "arguments": "",
                    "status": "in_progress",
                },
            }),
            out,
        );
    }

    pub(super) fn emit_args(&mut self, arguments: &str, out: &mut Vec<u8>) -> bool {
        if !self.tool_open {
            return false;
        }
        self.args_buf.push_str(arguments);
        let seq = self.next_seq();
        let frame = ResponsesToolArgsDeltaFrame {
            kind: "response.function_call_arguments.delta",
            item_id: &self.tool_item_id,
            output_index: self.output_index,
            delta: arguments,
            sequence_number: seq,
        };
        write_sse_json(
            "response.function_call_arguments.delta",
            &frame,
            self.emit_event_lines,
            out,
        );
        true
    }

    fn close_text(&mut self, out: &mut Vec<u8>) {
        if !self.text_open {
            return;
        }
        self.text_open = false;
        let item_id = self.text_item_id.clone();
        let text = std::mem::take(&mut self.text_buf);
        self.write_value_event(
            "response.output_text.done",
            json!({
                "type": "response.output_text.done",
                "item_id": item_id,
                "output_index": self.output_index,
                "content_index": 0,
                "text": text,
                "logprobs": [],
            }),
            out,
        );
        let item = json!({
            "type": "message",
            "id": item_id,
            "role": "assistant",
            "status": "completed",
            "content": [{"type": "output_text", "text": text, "annotations": []}],
        });
        self.write_value_event(
            "response.output_item.done",
            json!({
                "type": "response.output_item.done",
                "output_index": self.output_index,
                "item": item,
            }),
            out,
        );
        self.output_items.push(item);
        self.output_index += 1;
    }

    pub(super) fn close_tool(&mut self, out: &mut Vec<u8>) {
        if !self.tool_open {
            return;
        }
        self.tool_open = false;
        let arguments = std::mem::take(&mut self.args_buf);
        self.write_value_event(
            "response.function_call_arguments.done",
            json!({
                "type": "response.function_call_arguments.done",
                "item_id": self.tool_item_id,
                "output_index": self.output_index,
                "name": self.tool_name,
                "arguments": arguments,
            }),
            out,
        );
        let item = json!({
            "type": "function_call",
            "id": self.tool_item_id,
            "call_id": self.tool_id,
            "name": self.tool_name,
            "arguments": arguments,
            "status": "completed",
        });
        self.write_value_event(
            "response.output_item.done",
            json!({
                "type": "response.output_item.done",
                "output_index": self.output_index,
                "item": item,
            }),
            out,
        );
        self.output_items.push(item);
        self.output_index += 1;
    }

    pub(super) fn emit_terminal(&mut self, common: &EncoderCommon, out: &mut Vec<u8>) {
        self.ensure_started(common, out);
        self.close_reasoning("", None, out);
        self.close_text(out);
        self.close_tool(out);
        let finish = common.resolved_finish();
        let status = if finish == "length" || finish == "content_filter" {
            "incomplete"
        } else {
            "completed"
        };
        let output = std::mem::take(&mut self.output_items);
        let mut response = responses_envelope(common, status, output, common.usage);
        if status == "incomplete" {
            let reason = if finish == "length" {
                "max_output_tokens"
            } else {
                "content_filter"
            };
            response["incomplete_details"] = json!({"reason": reason});
        }
        // The Responses wire protocol ends an incomplete response with
        // `response.incomplete`; SDK clients dispatch on the event type.
        let event = if status == "incomplete" {
            "response.incomplete"
        } else {
            "response.completed"
        };
        self.write_value_event(event, json!({"type": event, "response": response}), out);
    }

    fn next_seq(&mut self) -> u64 {
        let seq = self.seq;
        self.seq += 1;
        seq
    }

    pub(super) fn write_value_event(&mut self, event: &str, mut payload: Value, out: &mut Vec<u8>) {
        let seq = self.next_seq();
        if let Some(obj) = payload.as_object_mut() {
            obj.insert("sequence_number".into(), json!(seq));
        }
        write_sse_json(event, &payload, self.emit_event_lines, out);
    }
}

fn responses_envelope(
    common: &EncoderCommon,
    status: &str,
    output: Vec<Value>,
    usage: Option<Usage>,
) -> Value {
    json!({
        "id": format!("resp_{}", common.response_id),
        "object": "response",
        "created_at": common.created,
        "status": status,
        "model": common.model_id,
        "output": output,
        "parallel_tool_calls": false,
        "tool_choice": "auto",
        "tools": [],
        "usage": responses_usage(usage),
    })
}
