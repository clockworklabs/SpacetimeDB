use super::{chat_usage, reply_error, upstream_error, AiError, ChatReply, Json, StreamingBody, ToolCall};

/// A single pass over the text of a chat completion.
pub struct ChatStream {
    pub(super) body: Option<StreamingBody>,
    pub(super) direct: bool,
    pub(super) pending: Vec<u8>,
    pub(super) output_bytes: usize,
    pub(super) reply: ChatReply,
}

impl ChatStream {
    /// Read the remaining events and return the assembled reply with the last event in `body`.
    pub fn reply(mut self) -> Result<ChatReply, AiError> {
        for text in &mut self {
            text?;
        }
        if self.reply.finish_reason.is_empty() {
            return Err(upstream_error("Incomplete chat stream."));
        }
        Ok(self.reply)
    }

    fn read_text(&mut self) -> Result<Option<String>, AiError> {
        let Some(body) = &mut self.body else { return Ok(None) };
        loop {
            let end = self.pending.windows(2).position(|pair| pair == b"\n\n");
            if end.unwrap_or_else(|| self.pending.len() - usize::from(self.pending.ends_with(b"\n"))) > 1024 * 1024 {
                return Err(upstream_error("Chat event too large."));
            }
            let Some(end) = end else {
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
                if self.reply.finish_reason.is_empty() || !self.reply.has_output() {
                    return Err(upstream_error("Incomplete chat stream."));
                }
                return Ok(None);
            }
            let chunk: Json = serde_json::from_str(&data).map_err(|err| upstream_error(err.to_string()))?;
            let choice = &chunk["choices"][0];
            if !chunk["error"].is_null() || choice["finish_reason"] == "error" {
                return Err(reply_error(&chunk["error"], 502, self.direct));
            }
            let choices = chunk["choices"]
                .as_array()
                .ok_or_else(|| upstream_error("Missing chat choices."))?;
            if choices.len() > 1
                || (!choices.is_empty() && !choice.is_object())
                || choice.get("index").is_some_and(|i| i.as_f64() != Some(0.0))
                || (!choice["finish_reason"].is_null()
                    && choice["finish_reason"].as_str().is_none_or(|s| s.trim().is_empty()))
            {
                return Err(upstream_error("Invalid chat choice."));
            }
            let delta = &choice["delta"];
            // OpenRouter repeats the finish reason in its final usage event.
            if !choices.is_empty() && !self.reply.finish_reason.is_empty() {
                let usage = &chunk["usage"];
                if choice["finish_reason"] != self.reply.finish_reason
                    || !(usage["cost"].is_number()
                        || usage["prompt_tokens"].is_number()
                        || usage["completion_tokens"].is_number())
                    || delta["content"] != ""
                    || !delta
                        .as_object()
                        .is_some_and(|d| d.keys().all(|k| matches!(k.as_str(), "content" | "role")))
                {
                    return Err(upstream_error("Unexpected choice after finish."));
                }
            }
            if let Some(reason) = choice["finish_reason"].as_str() {
                self.reply.finish_reason = reason.to_owned();
            }
            if chunk["usage"].is_object() {
                self.reply.usage = chat_usage(&chunk["usage"], self.reply.usage);
            }
            for part in delta["tool_calls"].as_array().into_iter().flatten() {
                let index = part["index"]
                    .as_u64()
                    .and_then(|i| usize::try_from(i).ok())
                    .ok_or_else(|| upstream_error("Missing tool call index."))?;
                if index == self.reply.tool_calls.len() {
                    self.reply.tool_calls.push(ToolCall {
                        id: String::new(),
                        name: String::new(),
                        arguments: String::new(),
                    });
                }
                let call = self
                    .reply
                    .tool_calls
                    .get_mut(index)
                    .ok_or_else(|| upstream_error("Invalid tool call index."))?;
                for (field, value) in [(&mut call.id, &part["id"]), (&mut call.name, &part["function"]["name"])] {
                    if let Some(value) = value.as_str().filter(|s| !s.is_empty()) {
                        if field.is_empty() {
                            self.output_bytes += value.len();
                            field.push_str(value);
                        } else if field != value {
                            return Err(upstream_error("Tool call ID or name changed."));
                        }
                    }
                }
                let arguments = part["function"]["arguments"].as_str().unwrap_or_default();
                self.output_bytes += arguments.len();
                call.arguments.push_str(arguments);
            }
            let text = delta["content"].as_str().unwrap_or_default();
            self.output_bytes += text.len();
            if self.output_bytes > super::MAX_REPLY_BYTES {
                return Err(upstream_error("Chat output too large."));
            }
            let text = text.to_owned();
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
            if result.is_err() {
                self.reply.finish_reason.clear();
            }
        }
        result.transpose()
    }
}
