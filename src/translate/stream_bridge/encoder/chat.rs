use serde::Serialize;
use serde_json::{Value, json};

use crate::stream;
use crate::translate::chat::{chat_finish, chat_usage};
use crate::usage::Usage;

use super::{EncoderCommon, write_data_json};

#[derive(Default)]
pub(super) struct ChatEncoder {
    tool_open: bool,
    tool_seq: u32,
}

#[derive(Serialize)]
struct ChatChunkFrame<'a, D: Serialize> {
    id: &'a str,
    object: &'static str,
    created: i64,
    model: &'a str,
    choices: [ChatChoiceFrame<D>; 1],
}

#[derive(Serialize)]
struct ChatChoiceFrame<D: Serialize> {
    index: u32,
    delta: D,
    finish_reason: Option<&'static str>,
}

#[derive(Serialize)]
struct ChatTextDelta<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    role: Option<&'static str>,
    content: &'a str,
}

#[derive(Serialize)]
struct ChatToolArgsDelta<'a> {
    tool_calls: [ChatToolArgsItem<'a>; 1],
}

#[derive(Serialize)]
struct ChatToolArgsItem<'a> {
    index: u32,
    function: ChatToolArgsFn<'a>,
}

#[derive(Serialize)]
struct ChatToolArgsFn<'a> {
    arguments: &'a str,
}

impl ChatEncoder {
    pub(super) fn emit_reasoning(&mut self, common: &EncoderCommon, text: &str, out: &mut Vec<u8>) {
        self.tool_open = false;
        let id = format!("chatcmpl-{}", common.response_id);
        let delta = if common.saw_output {
            json!({"reasoning_content": text})
        } else {
            json!({"role": "assistant", "reasoning_content": text})
        };
        let frame = ChatChunkFrame {
            id: &id,
            object: "chat.completion.chunk",
            created: common.created,
            model: &common.model_id,
            choices: [ChatChoiceFrame {
                index: 0,
                delta,
                finish_reason: None,
            }],
        };
        write_data_json(&frame, out);
    }

    pub(super) fn emit_text(&mut self, common: &EncoderCommon, text: &str, out: &mut Vec<u8>) {
        self.tool_open = false;
        let id = format!("chatcmpl-{}", common.response_id);
        let frame = ChatChunkFrame {
            id: &id,
            object: "chat.completion.chunk",
            created: common.created,
            model: &common.model_id,
            choices: [ChatChoiceFrame {
                index: 0,
                delta: ChatTextDelta {
                    role: (!common.saw_output).then_some("assistant"),
                    content: text,
                },
                finish_reason: None,
            }],
        };
        write_data_json(&frame, out);
    }

    pub(super) fn begin_tool(
        &mut self,
        common: &EncoderCommon,
        id: &str,
        name: &str,
        out: &mut Vec<u8>,
    ) {
        self.tool_open = true;
        let index = self.tool_seq;
        self.tool_seq += 1;
        let delta = if !common.saw_output {
            json!({
                "role": "assistant",
                "tool_calls": [{
                    "index": index,
                    "id": id,
                    "type": "function",
                    "function": {"name": name, "arguments": ""},
                }],
            })
        } else {
            json!({
                "tool_calls": [{
                    "index": index,
                    "id": id,
                    "type": "function",
                    "function": {"name": name, "arguments": ""},
                }],
            })
        };
        write_chat_value_chunk(
            &common.response_id,
            common.created,
            &common.model_id,
            delta,
            None,
            None,
            out,
        );
    }

    pub(super) fn emit_args(
        &mut self,
        common: &EncoderCommon,
        arguments: &str,
        out: &mut Vec<u8>,
    ) -> bool {
        if !self.tool_open {
            return false;
        }
        let id = format!("chatcmpl-{}", common.response_id);
        let frame = ChatChunkFrame {
            id: &id,
            object: "chat.completion.chunk",
            created: common.created,
            model: &common.model_id,
            choices: [ChatChoiceFrame {
                index: 0,
                delta: ChatToolArgsDelta {
                    tool_calls: [ChatToolArgsItem {
                        index: self.tool_seq.saturating_sub(1),
                        function: ChatToolArgsFn { arguments },
                    }],
                },
                finish_reason: None,
            }],
        };
        write_data_json(&frame, out);
        true
    }

    pub(super) fn close_tool(&mut self) {
        self.tool_open = false;
    }

    pub(super) fn emit_terminal(&mut self, common: &EncoderCommon, out: &mut Vec<u8>) {
        self.tool_open = false;
        let finish = common.resolved_finish();
        write_chat_value_chunk(
            &common.response_id,
            common.created,
            &common.model_id,
            json!({}),
            Some(chat_finish(finish)),
            common.usage,
            out,
        );
        out.extend_from_slice(stream::DONE_EVENT);
    }
}

fn write_chat_value_chunk(
    id: &str,
    created: i64,
    model: &str,
    delta: Value,
    finish: Option<&str>,
    usage: Option<Usage>,
    out: &mut Vec<u8>,
) {
    let mut payload = json!({
        "id": format!("chatcmpl-{id}"),
        "object": "chat.completion.chunk",
        "created": created,
        "model": model,
        "choices": [{
            "index": 0,
            "delta": delta,
            "finish_reason": finish,
        }],
    });
    if let Some(usage) = usage {
        payload["usage"] = chat_usage(Some(usage));
    }
    write_data_json(&payload, out);
}
