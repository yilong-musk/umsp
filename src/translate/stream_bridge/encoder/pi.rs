use serde_json::{Value, json};

use crate::usage::Usage;

use super::{EncoderCommon, write_data_json};

#[derive(Default)]
pub(super) struct PiEncoder {
    started: bool,
    next_index: u64,
    open: PiBlock,
}

#[derive(Default)]
enum PiBlock {
    #[default]
    None,
    Text {
        index: u64,
        buffer: String,
    },
    Thinking {
        index: u64,
        buffer: String,
        signature: Option<String>,
    },
    Tool {
        index: u64,
        id: String,
        name: String,
        arguments: String,
    },
}

impl PiEncoder {
    fn ensure_started(&mut self, out: &mut Vec<u8>) {
        if self.started {
            return;
        }
        self.started = true;
        write_data_json(&json!({"type": "start"}), out);
    }

    fn begin_text(&mut self, out: &mut Vec<u8>) {
        self.close_open(out);
        self.ensure_started(out);
        let index = self.next_index;
        self.next_index += 1;
        write_data_json(&json!({"type": "text_start", "contentIndex": index}), out);
        self.open = PiBlock::Text {
            index,
            buffer: String::new(),
        };
    }

    pub(super) fn emit_text(&mut self, _common: &EncoderCommon, text: &str, out: &mut Vec<u8>) {
        if !matches!(self.open, PiBlock::Text { .. }) {
            self.begin_text(out);
        }
        if let PiBlock::Text { index, buffer } = &mut self.open {
            buffer.push_str(text);
            write_data_json(
                &json!({"type": "text_delta", "contentIndex": *index, "delta": text}),
                out,
            );
        }
    }

    pub(super) fn begin_thinking(&mut self, _common: &EncoderCommon, out: &mut Vec<u8>) {
        self.close_open(out);
        self.ensure_started(out);
        let index = self.next_index;
        self.next_index += 1;
        write_data_json(
            &json!({"type": "thinking_start", "contentIndex": index}),
            out,
        );
        self.open = PiBlock::Thinking {
            index,
            buffer: String::new(),
            signature: None,
        };
    }

    pub(super) fn emit_thinking(&mut self, common: &EncoderCommon, text: &str, out: &mut Vec<u8>) {
        if !matches!(self.open, PiBlock::Thinking { .. }) {
            self.begin_thinking(common, out);
        }
        if let PiBlock::Thinking { index, buffer, .. } = &mut self.open {
            buffer.push_str(text);
            write_data_json(
                &json!({"type": "thinking_delta", "contentIndex": *index, "delta": text}),
                out,
            );
        }
    }

    pub(super) fn end_thinking(
        &mut self,
        common: &EncoderCommon,
        content: &str,
        signature: &Option<String>,
        out: &mut Vec<u8>,
    ) {
        if !matches!(self.open, PiBlock::Thinking { .. }) {
            self.begin_thinking(common, out);
        }
        if let PiBlock::Thinking {
            index,
            buffer,
            signature: stored,
        } = &mut self.open
        {
            if buffer.is_empty() {
                buffer.push_str(content);
            }
            if signature.is_some() {
                *stored = signature.clone();
            }
            let mut event = json!({
                "type": "thinking_end",
                "contentIndex": *index,
                "content": buffer,
            });
            if let Some(signature) = stored {
                event["contentSignature"] = json!(signature);
            }
            write_data_json(&event, out);
            self.open = PiBlock::None;
        }
    }

    pub(super) fn begin_tool(
        &mut self,
        _common: &EncoderCommon,
        id: &str,
        name: &str,
        out: &mut Vec<u8>,
    ) {
        self.close_open(out);
        self.ensure_started(out);
        let index = self.next_index;
        self.next_index += 1;
        write_data_json(
            &json!({
                "type": "toolcall_start",
                "contentIndex": index,
                "id": id,
                "toolName": name,
            }),
            out,
        );
        self.open = PiBlock::Tool {
            index,
            id: id.to_string(),
            name: name.to_string(),
            arguments: String::new(),
        };
    }

    pub(super) fn emit_args(&mut self, arguments: &str, out: &mut Vec<u8>) -> bool {
        let PiBlock::Tool {
            index,
            arguments: buf,
            ..
        } = &mut self.open
        else {
            return false;
        };
        buf.push_str(arguments);
        write_data_json(
            &json!({"type": "toolcall_delta", "contentIndex": *index, "delta": arguments}),
            out,
        );
        true
    }

    pub(super) fn close_tool(&mut self, out: &mut Vec<u8>) {
        let PiBlock::Tool {
            index,
            id,
            name,
            arguments,
        } = std::mem::take(&mut self.open)
        else {
            return;
        };
        let (arguments, error) = match serde_json::from_str::<Value>(&arguments) {
            Ok(value @ Value::Object(_)) => (value, None),
            _ => (json!({}), Some(arguments)),
        };
        let mut tool_call = json!({
            "type": "toolCall",
            "id": id,
            "name": name,
            "arguments": arguments,
        });
        if let Some(error) = error {
            tool_call["argumentsError"] = json!(error);
        }
        write_data_json(
            &json!({
                "type": "toolcall_end",
                "contentIndex": index,
                "toolCall": tool_call,
            }),
            out,
        );
    }

    fn close_open(&mut self, out: &mut Vec<u8>) {
        match std::mem::take(&mut self.open) {
            PiBlock::Text { index, buffer } => {
                write_data_json(
                    &json!({
                        "type": "text_end",
                        "contentIndex": index,
                        "content": buffer,
                    }),
                    out,
                );
            }
            PiBlock::Thinking {
                index,
                buffer,
                signature,
            } => {
                let mut event = json!({
                    "type": "thinking_end",
                    "contentIndex": index,
                    "content": buffer,
                });
                if let Some(signature) = signature {
                    event["contentSignature"] = json!(signature);
                }
                write_data_json(&event, out);
            }
            PiBlock::Tool {
                index,
                id,
                name,
                arguments,
            } => {
                let (arguments, error) = match serde_json::from_str::<Value>(&arguments) {
                    Ok(value @ Value::Object(_)) => (value, None),
                    _ => (json!({}), Some(arguments)),
                };
                let mut tool_call = json!({
                    "type": "toolCall",
                    "id": id,
                    "name": name,
                    "arguments": arguments,
                });
                if let Some(error) = error {
                    tool_call["argumentsError"] = json!(error);
                }
                write_data_json(
                    &json!({
                        "type": "toolcall_end",
                        "contentIndex": index,
                        "toolCall": tool_call,
                    }),
                    out,
                );
            }
            PiBlock::None => {}
        }
    }

    pub(super) fn emit_terminal(&mut self, common: &EncoderCommon, out: &mut Vec<u8>) {
        self.close_open(out);
        self.ensure_started(out);
        let mut event = json!({
            "type": "done",
            "reason": pi_finish(common.resolved_finish()),
            "usage": pi_usage(common.usage),
        });
        if common.response_id != "umsp" {
            event["responseId"] = json!(common.response_id);
        }
        event["responseModel"] = json!(common.model_id);
        write_data_json(&event, out);
    }

    pub(super) fn emit_error(&mut self, common: &EncoderCommon, message: &str, out: &mut Vec<u8>) {
        self.close_open(out);
        self.ensure_started(out);
        write_data_json(
            &json!({
                "type": "error",
                "reason": "error",
                "usage": pi_usage(common.usage),
                "errorMessage": message,
                "responseModel": common.model_id,
            }),
            out,
        );
    }
}

fn pi_finish(finish: &str) -> &'static str {
    match finish {
        "length" => "length",
        "tool_calls" => "toolUse",
        _ => "stop",
    }
}

fn pi_usage(usage: Option<Usage>) -> Value {
    let usage = usage.unwrap_or_default();
    let cache_read = usage.cached_tokens;
    let cache_write = usage.cache_creation_tokens;
    let input = usage
        .input_tokens
        .saturating_sub(cache_read)
        .saturating_sub(cache_write);
    json!({
        "input": input,
        "output": usage.output_tokens,
        "cacheRead": cache_read,
        "cacheWrite": cache_write,
        "totalTokens": usage.total_tokens,
        "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0},
    })
}
