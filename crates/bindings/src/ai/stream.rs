use std::collections::BTreeMap;

use super::{chat_usage, reply_error, string, upstream_error, AiError, ChatResponse, Json, StreamingBody, ToolCall};

/// A single pass over the text of a chat completion.
pub struct ChatStream {
    pub(super) body: Option<StreamingBody>,
    pub(super) from_openrouter: bool,
    pub(super) pending: Vec<u8>,
    pub(super) tools: BTreeMap<u64, ToolCall>,
    pub(super) done: bool,
    pub(super) reply: ChatResponse,
}

impl ChatStream {
    /// Read the remaining events and return the assembled response with the last event in `body`.
    pub fn response(mut self) -> Result<ChatResponse, AiError> {
        for text in &mut self {
            text?;
        }
        if !self.done {
            return Err(upstream_error("Incomplete chat stream."));
        }
        self.reply.tool_calls = self.tools.into_values().collect();
        Ok(self.reply)
    }

    fn read_text(&mut self) -> Result<Option<String>, AiError> {
        let Some(body) = &mut self.body else { return Ok(None) };
        loop {
            let Some(end) = self.pending.windows(2).position(|pair| pair == b"\n\n") else {
                let chunk = body
                    .next()
                    .ok_or_else(|| upstream_error("Incomplete chat stream."))?
                    .map_err(|err| upstream_error(err.to_string()))?;
                self.pending.extend(chunk.iter().copied().filter(|&b| b != b'\r'));
                continue;
            };
            let event = std::str::from_utf8(&self.pending[..end]).map_err(|err| upstream_error(err.to_string()))?;
            let data = event
                .lines()
                .filter_map(|line| line.strip_prefix("data:").map(str::trim_start))
                .collect::<Vec<_>>()
                .join("\n");
            self.pending.drain(..end + 2);
            if data.is_empty() {
                continue;
            }
            if data == "[DONE]" {
                self.done = true;
                return Ok(None);
            }
            let chunk: Json = serde_json::from_str(&data).map_err(|err| upstream_error(err.to_string()))?;
            if !chunk["error"].is_null() {
                return Err(reply_error(&chunk["error"], 502, self.from_openrouter));
            }
            self.reply.usage = chat_usage(&chunk["usage"], self.reply.usage);
            let choice = &chunk["choices"][0];
            if let Some(reason) = choice["finish_reason"].as_str() {
                self.reply.finish_reason = reason.to_owned();
            }
            let delta = &choice["delta"];
            for part in delta["tool_calls"].as_array().into_iter().flatten() {
                let call = self
                    .tools
                    .entry(part["index"].as_u64().unwrap_or(0))
                    .or_insert_with(|| ToolCall {
                        id: String::new(),
                        name: String::new(),
                        arguments: String::new(),
                    });
                let function = &part["function"];
                if call.id.is_empty() {
                    call.id = string(&part["id"]);
                }
                if call.name.is_empty() {
                    call.name = string(&function["name"]);
                }
                call.arguments
                    .push_str(function["arguments"].as_str().unwrap_or_default());
            }
            let text = string(&delta["content"]);
            self.reply.body = chunk;
            if !text.is_empty() {
                self.reply.text.get_or_insert_default().push_str(&text);
                return Ok(Some(text));
            }
        }
    }
}

impl Iterator for ChatStream {
    type Item = Result<String, AiError>;

    fn next(&mut self) -> Option<Self::Item> {
        let result = self.read_text();
        if !matches!(result, Ok(Some(_))) {
            self.body = None;
        }
        result.transpose()
    }
}
