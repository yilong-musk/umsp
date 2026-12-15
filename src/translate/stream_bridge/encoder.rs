mod chat;
mod messages;
mod pi;
mod responses;

use serde::Serialize;

use crate::stream;
use crate::translate::Proto;
use crate::usage::Usage;

use super::StreamEvent;
use chat::ChatEncoder;
use messages::MessagesEncoder;
use pi::PiEncoder;
use responses::ResponsesEncoder;

struct EncoderCommon {
    model_id: String,
    response_id: String,
    created: i64,
    usage: Option<Usage>,
    finish: Option<&'static str>,
    tools_seen: u32,
    saw_output: bool,
    end: Option<stream::StreamEnd>,
}

impl EncoderCommon {
    fn new(model_id: &str) -> Self {
        Self {
            model_id: model_id.to_string(),
            response_id: "umsp".into(),
            created: crate::util::now_utc().as_second(),
            usage: None,
            finish: None,
            tools_seen: 0,
            saw_output: false,
            end: None,
        }
    }

    /// Resolve the effective finish reason at terminal time. Tool-bearing turns
    /// that an upstream closed with plain `"stop"` still report `"tool_calls"`.
    fn resolved_finish(&self) -> &'static str {
        let has_tools = self.tools_seen > 0;
        match self.finish {
            Some("stop") | None if has_tools => "tool_calls",
            Some(finish) => finish,
            None => "stop",
        }
    }
}

pub(super) struct StreamEncoder {
    common: EncoderCommon,
    target: TargetEncoder,
}

enum TargetEncoder {
    Chat(ChatEncoder),
    Responses(ResponsesEncoder),
    Messages(MessagesEncoder),
    Pi(PiEncoder),
}

impl StreamEncoder {
    pub(super) fn new(from: Proto, to: Proto, model_id: &str, emit_event_lines: bool) -> Self {
        let target = match to {
            Proto::Chat => TargetEncoder::Chat(ChatEncoder::default()),
            Proto::Responses => TargetEncoder::Responses(ResponsesEncoder::new(
                emit_event_lines,
                from == Proto::Messages,
            )),
            Proto::Messages => TargetEncoder::Messages(MessagesEncoder::default()),
            Proto::Pi => TargetEncoder::Pi(PiEncoder::default()),
        };
        Self {
            common: EncoderCommon::new(model_id),
            target,
        }
    }

    pub(super) fn target(&self) -> Proto {
        match self.target {
            TargetEncoder::Chat(_) => Proto::Chat,
            TargetEncoder::Responses(_) => Proto::Responses,
            TargetEncoder::Messages(_) => Proto::Messages,
            TargetEncoder::Pi(_) => Proto::Pi,
        }
    }

    pub(super) fn done(&self) -> bool {
        self.common.end.is_some()
    }

    pub(super) fn failed(&self) -> bool {
        self.common.end == Some(stream::StreamEnd::Failed)
    }

    pub(super) fn saw_output(&self) -> bool {
        self.common.saw_output
    }

    pub(super) fn encode(&mut self, event: StreamEvent, out: &mut Vec<u8>) {
        if self.common.end.is_some() {
            return;
        }
        match event {
            StreamEvent::ResponseId(id) => self.common.response_id = id,
            StreamEvent::Usage(usage) => self.common.usage = Some(usage),
            StreamEvent::Finish(reason) => self.common.finish = Some(reason),
            StreamEvent::ThinkingStart => match &mut self.target {
                TargetEncoder::Pi(enc) => enc.begin_thinking(&self.common, out),
                TargetEncoder::Messages(enc) => enc.begin_thinking(&self.common, out),
                TargetEncoder::Responses(enc) => enc.begin_reasoning(&self.common, out),
                _ => {}
            },
            StreamEvent::ThinkingDelta(text) => {
                if text.is_empty() {
                    return;
                }
                match &mut self.target {
                    TargetEncoder::Pi(enc) => enc.emit_thinking(&self.common, &text, out),
                    TargetEncoder::Messages(enc) => enc.emit_thinking(&self.common, &text, out),
                    TargetEncoder::Chat(enc) => enc.emit_reasoning(&self.common, &text, out),
                    TargetEncoder::Responses(enc) => enc.emit_reasoning(&self.common, &text, out),
                }
                self.common.saw_output = true;
            }
            StreamEvent::ThinkingEnd { content, signature } => {
                match &mut self.target {
                    TargetEncoder::Pi(enc) => {
                        enc.end_thinking(&self.common, &content, &signature, out)
                    }
                    TargetEncoder::Messages(enc) => {
                        enc.end_thinking(&self.common, &content, &signature, out)
                    }
                    TargetEncoder::Responses(enc) => {
                        enc.close_reasoning(&content, signature.as_deref(), out)
                    }
                    TargetEncoder::Chat(_) => {}
                }
                self.common.saw_output = true;
            }
            StreamEvent::TextDelta(text) => {
                if text.is_empty() {
                    return;
                }
                match &mut self.target {
                    TargetEncoder::Chat(enc) => enc.emit_text(&self.common, &text, out),
                    TargetEncoder::Responses(enc) => enc.emit_text(&self.common, &text, out),
                    TargetEncoder::Messages(enc) => enc.emit_text(&self.common, &text, out),
                    TargetEncoder::Pi(enc) => enc.emit_text(&self.common, &text, out),
                }
                self.common.saw_output = true;
            }
            StreamEvent::ToolStart { id, name } => {
                self.common.tools_seen += 1;
                match &mut self.target {
                    TargetEncoder::Chat(enc) => enc.begin_tool(&self.common, &id, &name, out),
                    TargetEncoder::Responses(enc) => enc.begin_tool(&self.common, &id, &name, out),
                    TargetEncoder::Messages(enc) => enc.begin_tool(&self.common, &id, &name, out),
                    TargetEncoder::Pi(enc) => enc.begin_tool(&self.common, &id, &name, out),
                }
                self.common.saw_output = true;
            }
            StreamEvent::ToolArgs(args) => {
                if args.is_empty() {
                    return;
                }
                let emitted = match &mut self.target {
                    TargetEncoder::Chat(enc) => enc.emit_args(&self.common, &args, out),
                    TargetEncoder::Responses(enc) => enc.emit_args(&args, out),
                    TargetEncoder::Messages(enc) => enc.emit_args(&args, out),
                    TargetEncoder::Pi(enc) => enc.emit_args(&args, out),
                };
                if emitted {
                    self.common.saw_output = true;
                }
            }
            StreamEvent::ToolEnd => match &mut self.target {
                TargetEncoder::Chat(enc) => enc.close_tool(),
                TargetEncoder::Responses(enc) => enc.close_tool(out),
                TargetEncoder::Messages(enc) => enc.close_tool(out),
                TargetEncoder::Pi(enc) => enc.close_tool(out),
            },
            StreamEvent::Terminal => {
                match &mut self.target {
                    TargetEncoder::Chat(enc) => enc.emit_terminal(&self.common, out),
                    TargetEncoder::Responses(enc) => enc.emit_terminal(&self.common, out),
                    TargetEncoder::Messages(enc) => enc.emit_terminal(&self.common, out),
                    TargetEncoder::Pi(enc) => enc.emit_terminal(&self.common, out),
                }
                self.common.end = Some(stream::StreamEnd::Complete);
                self.common.saw_output = true;
            }
            StreamEvent::Error => {
                self.emit_error(stream::STREAM_FAILURE, out);
            }
        }
    }

    pub(super) fn emit_error(&mut self, message: &str, out: &mut Vec<u8>) {
        if self.done() {
            return;
        }
        self.common.end = Some(stream::StreamEnd::Failed);
        match &mut self.target {
            TargetEncoder::Messages(_) => {
                out.extend_from_slice(&stream::messages_error_event(message));
            }
            TargetEncoder::Responses(enc) => {
                let payload = stream::responses_error_payload(message);
                enc.write_value_event("error", payload, out);
            }
            TargetEncoder::Chat(_) => {
                out.extend_from_slice(&stream::error_event(message));
            }
            TargetEncoder::Pi(enc) => enc.emit_error(&self.common, message, out),
        }
    }
}

fn write_data_json<T: Serialize>(payload: &T, out: &mut Vec<u8>) {
    out.extend_from_slice(b"data: ");
    if serde_json::to_writer(&mut *out, payload).is_err() {
        out.extend_from_slice(b"{}");
    }
    out.extend_from_slice(b"\n\n");
}

fn write_sse_json<T: Serialize>(
    event: &str,
    payload: &T,
    with_event_line: bool,
    out: &mut Vec<u8>,
) {
    if with_event_line {
        out.extend_from_slice(b"event: ");
        out.extend_from_slice(event.as_bytes());
        out.push(b'\n');
    }
    write_data_json(payload, out);
}
