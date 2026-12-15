use serde::Serialize;
use serde_json::json;

use crate::translate::messages::{messages_stop, messages_usage};

use super::{EncoderCommon, write_sse_json};

#[derive(Default)]
pub(super) struct MessagesEncoder {
    started: bool,
    text_open: bool,
    thinking_open: bool,
    thinking_buffer: String,
    tool_open: bool,
    block_index: u32,
}

#[derive(Serialize)]
struct MessagesTextDeltaFrame<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    index: u32,
    delta: MessagesTextDelta<'a>,
}

#[derive(Serialize)]
struct MessagesTextDelta<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    text: &'a str,
}

#[derive(Serialize)]
struct MessagesInputJsonDeltaFrame<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    index: u32,
    delta: MessagesInputJsonDelta<'a>,
}

#[derive(Serialize)]
struct MessagesInputJsonDelta<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    partial_json: &'a str,
}

impl MessagesEncoder {
    fn ensure_started(&mut self, common: &EncoderCommon, out: &mut Vec<u8>) {
        if self.started {
            return;
        }
        self.started = true;
        let usage = messages_usage(common.usage);
        write_sse_json(
            "message_start",
            &json!({
                "type": "message_start",
                "message": {
                    "id": format!("msg_{}", common.response_id),
                    "type": "message",
                    "role": "assistant",
                    "model": common.model_id,
                    "content": [],
                    "stop_reason": null,
                    "stop_sequence": null,
                    "usage": usage,
                },
            }),
            true,
            out,
        );
    }

    pub(super) fn begin_thinking(&mut self, common: &EncoderCommon, out: &mut Vec<u8>) {
        self.ensure_started(common, out);
        self.close_text(out);
        self.close_tool(out);
        if self.thinking_open {
            return;
        }
        self.thinking_open = true;
        write_sse_json(
            "content_block_start",
            &json!({
                "type": "content_block_start",
                "index": self.block_index,
                "content_block": {"type": "thinking", "thinking": ""},
            }),
            true,
            out,
        );
    }

    pub(super) fn emit_thinking(&mut self, common: &EncoderCommon, text: &str, out: &mut Vec<u8>) {
        self.begin_thinking(common, out);
        self.thinking_buffer.push_str(text);
        write_sse_json(
            "content_block_delta",
            &json!({
                "type": "content_block_delta",
                "index": self.block_index,
                "delta": {"type": "thinking_delta", "thinking": text},
            }),
            true,
            out,
        );
    }

    pub(super) fn end_thinking(
        &mut self,
        common: &EncoderCommon,
        content: &str,
        signature: &Option<String>,
        out: &mut Vec<u8>,
    ) {
        self.begin_thinking(common, out);
        if self.thinking_buffer.is_empty() && !content.is_empty() {
            self.thinking_buffer.push_str(content);
            write_sse_json(
                "content_block_delta",
                &json!({
                    "type": "content_block_delta",
                    "index": self.block_index,
                    "delta": {"type": "thinking_delta", "thinking": content},
                }),
                true,
                out,
            );
        }
        if let Some(signature) = signature {
            write_sse_json(
                "content_block_delta",
                &json!({
                    "type": "content_block_delta",
                    "index": self.block_index,
                    "delta": {"type": "signature_delta", "signature": signature},
                }),
                true,
                out,
            );
        }
        write_sse_json(
            "content_block_stop",
            &json!({"type": "content_block_stop", "index": self.block_index}),
            true,
            out,
        );
        self.thinking_open = false;
        self.thinking_buffer.clear();
        self.block_index += 1;
    }

    pub(super) fn emit_text(&mut self, common: &EncoderCommon, text: &str, out: &mut Vec<u8>) {
        self.ensure_started(common, out);
        self.close_tool(out);
        self.close_thinking(out);
        if !self.text_open {
            write_sse_json(
                "content_block_start",
                &json!({
                    "type": "content_block_start",
                    "index": self.block_index,
                    "content_block": {"type": "text", "text": ""},
                }),
                true,
                out,
            );
            self.text_open = true;
        }
        let frame = MessagesTextDeltaFrame {
            kind: "content_block_delta",
            index: self.block_index,
            delta: MessagesTextDelta {
                kind: "text_delta",
                text,
            },
        };
        write_sse_json("content_block_delta", &frame, true, out);
    }

    pub(super) fn begin_tool(
        &mut self,
        common: &EncoderCommon,
        id: &str,
        name: &str,
        out: &mut Vec<u8>,
    ) {
        self.ensure_started(common, out);
        self.close_text(out);
        self.close_thinking(out);
        self.close_tool(out);
        self.tool_open = true;
        write_sse_json(
            "content_block_start",
            &json!({
                "type": "content_block_start",
                "index": self.block_index,
                "content_block": {
                    "type": "tool_use",
                    "id": id,
                    "name": name,
                    "input": {},
                },
            }),
            true,
            out,
        );
    }

    pub(super) fn emit_args(&mut self, arguments: &str, out: &mut Vec<u8>) -> bool {
        if !self.tool_open {
            return false;
        }
        let frame = MessagesInputJsonDeltaFrame {
            kind: "content_block_delta",
            index: self.block_index,
            delta: MessagesInputJsonDelta {
                kind: "input_json_delta",
                partial_json: arguments,
            },
        };
        write_sse_json("content_block_delta", &frame, true, out);
        true
    }

    fn close_thinking(&mut self, out: &mut Vec<u8>) {
        if !self.thinking_open {
            return;
        }
        self.thinking_open = false;
        self.thinking_buffer.clear();
        write_sse_json(
            "content_block_stop",
            &json!({"type": "content_block_stop", "index": self.block_index}),
            true,
            out,
        );
        self.block_index += 1;
    }

    fn close_text(&mut self, out: &mut Vec<u8>) {
        if !self.text_open {
            return;
        }
        self.text_open = false;
        write_sse_json(
            "content_block_stop",
            &json!({"type": "content_block_stop", "index": self.block_index}),
            true,
            out,
        );
        self.block_index += 1;
    }

    pub(super) fn close_tool(&mut self, out: &mut Vec<u8>) {
        if !self.tool_open {
            return;
        }
        self.tool_open = false;
        write_sse_json(
            "content_block_stop",
            &json!({"type": "content_block_stop", "index": self.block_index}),
            true,
            out,
        );
        self.block_index += 1;
    }

    pub(super) fn emit_terminal(&mut self, common: &EncoderCommon, out: &mut Vec<u8>) {
        self.ensure_started(common, out);
        self.close_text(out);
        self.close_thinking(out);
        self.close_tool(out);
        let stop = messages_stop(common.resolved_finish());
        let usage = messages_usage(common.usage);
        write_sse_json(
            "message_delta",
            &json!({
                "type": "message_delta",
                "delta": {"stop_reason": stop, "stop_sequence": null},
                "usage": {"output_tokens": usage["output_tokens"]},
            }),
            true,
            out,
        );
        write_sse_json("message_stop", &json!({"type": "message_stop"}), true, out);
    }
}
