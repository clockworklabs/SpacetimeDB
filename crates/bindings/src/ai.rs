use crate::http::{HttpClient, Request, StreamingBody, Timeout};
use std::time::Duration;

pub use serde_json::json;
pub use serde_json::Value as Json;
pub type JsonObject = serde_json::Map<String, Json>;

mod stream;
pub use stream::ChatStream;

const MAX_REPLY_BYTES: usize = 8 * 1024 * 1024;

/// Can't be used inside a transaction.
#[non_exhaustive]
pub struct Ai {
    http: HttpClient,
    openrouter_key: Option<String>,
}

impl Ai {
    pub(crate) fn new(http: HttpClient) -> Self {
        Self {
            http,
            openrouter_key: None,
        }
    }

    /// Calls OpenRouter directly with your own key. These calls cost no energy.
    pub fn openrouter(&self, api_key: impl Into<String>) -> Ai {
        Ai {
            http: self.http.clone(),
            openrouter_key: Some(api_key.into()),
        }
    }

    pub fn chat(&self, req: &ChatRequest) -> Result<ChatReply, AiError> {
        parse_chat_reply(self.post("chat/completions", chat_body(req)?)?)
    }

    pub fn embed(&self, req: &EmbedRequest) -> Result<EmbedReply, AiError> {
        let body = embed_body(req);
        if !body["encoding_format"].is_null() && body["encoding_format"] != "float" {
            return Err(AiError {
                code: "invalid_request".into(),
                message: "Only float embeddings are supported.".into(),
            });
        }
        parse_embed_reply(self.post("embeddings", body)?)
    }

    /// Reads text as it arrives. The stream owns the response so you can commit between reads.
    pub fn chat_stream(&self, req: &ChatRequest) -> Result<ChatStream, AiError> {
        let mut body = chat_body(req)?;
        body["stream"] = true.into();
        let request = self.request("chat/completions", body)?;
        let response = self
            .http
            .send_streaming(request)
            .map_err(|err| upstream_error(err.to_string()))?;
        let status = response.status();
        let json = response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split(';').next())
            .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("application/json"));
        let body = response.into_body();
        let direct = self.openrouter_key.is_some();
        if !status.is_success() || json {
            let mut bytes = Vec::new();
            for chunk in body {
                bytes.extend_from_slice(&chunk.map_err(|err| upstream_error(err.to_string()))?);
                if bytes.len() > 1024 * 1024 {
                    return Err(upstream_error("Response too large."));
                }
            }
            let reply: Json = serde_json::from_slice(&bytes).unwrap_or_default();
            return Err(reply_error(&reply["error"], status.as_u16(), direct));
        }
        Ok(ChatStream {
            body: Some(body),
            direct,
            pending: Vec::new(),
            output_bytes: 0,
            reply: ChatReply::default(),
        })
    }

    fn request(&self, path: &str, body: Json) -> Result<Request<String>, AiError> {
        let request = match &self.openrouter_key {
            None => Request::post(format!("https://ai.spacetime.internal/v1/{path}")),
            Some(key) => Request::post(format!("https://openrouter.ai/api/v1/{path}"))
                .header("authorization", format!("Bearer {key}"))
                .header("content-type", "application/json")
                // The longest that `ctx.http` allows.
                .extension(Timeout(Duration::from_secs(180).into())),
        };
        request.body(body.to_string()).map_err(|err| AiError {
            code: "invalid_request".into(),
            message: err.to_string(),
        })
    }

    fn post(&self, path: &str, body: Json) -> Result<Json, AiError> {
        let request = self.request(path, body)?;
        let response = self.http.send(request).map_err(|err| upstream_error(err.to_string()))?;
        let status = response.status();
        let bytes = response.into_body().into_bytes();
        if self.openrouter_key.is_some() && bytes.len() > MAX_REPLY_BYTES {
            return Err(upstream_error("Response too large."));
        }
        let reply: Json = serde_json::from_slice(&bytes).unwrap_or_default();
        let error = &reply["error"];
        if status.is_success() && error.is_null() {
            return Ok(reply);
        }
        Err(reply_error(error, status.as_u16(), self.openrouter_key.is_some()))
    }
}

fn reply_error(error: &Json, status: u16, direct: bool) -> AiError {
    let message = error["message"].as_str().unwrap_or("The AI call failed.");
    if direct {
        return openrouter_error(error["code"].as_u64().unwrap_or(status.into()), message);
    }
    AiError {
        code: error["code"].as_str().unwrap_or("upstream_error").into(),
        message: message.into(),
    }
}

#[derive(Clone, Debug, Default)]
pub struct ChatRequest {
    pub model: String,
    pub messages: Vec<ChatMessage>,
    pub temperature: Option<f64>,
    pub max_completion_tokens: Option<u32>,
    pub stop: Option<Vec<String>>,
    pub seed: Option<i64>,
    pub tools: Option<Vec<Tool>>,
    pub tool_choice: Option<ToolChoice>,
    pub response_format: Option<Json>,
    /// Other fields to send. Overrides the fields above.
    pub extra: Option<JsonObject>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    System,
    User,
    Assistant,
    Tool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Content {
    Text(String),
    /// Images and other parts.
    Parts(Vec<Json>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct ChatMessage {
    pub role: Role,
    pub content: Option<Content>,
    pub tool_calls: Vec<ToolCall>,
    pub tool_call_id: Option<String>,
}

impl ChatMessage {
    fn text(role: Role, text: impl Into<String>) -> Self {
        Self {
            role,
            content: Some(Content::Text(text.into())),
            tool_calls: Vec::new(),
            tool_call_id: None,
        }
    }
    pub fn system(text: impl Into<String>) -> Self {
        Self::text(Role::System, text)
    }
    pub fn user(text: impl Into<String>) -> Self {
        Self::text(Role::User, text)
    }
    pub fn assistant(text: impl Into<String>) -> Self {
        Self::text(Role::Assistant, text)
    }
    /// Send this back with the tool results.
    pub fn from_reply(reply: &ChatReply) -> Self {
        Self {
            role: Role::Assistant,
            content: reply.text.clone().map(Content::Text),
            tool_calls: reply.tool_calls.clone(),
            tool_call_id: None,
        }
    }
    pub fn tool_result(tool_call_id: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            tool_call_id: Some(tool_call_id.into()),
            ..Self::text(Role::Tool, text)
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Tool {
    pub name: String,
    pub description: Option<String>,
    /// JSON Schema.
    pub parameters: Json,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    /// JSON text.
    pub arguments: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ToolChoice {
    Auto,
    None,
    Required,
    Name(String),
}

#[derive(Clone, Debug, Default)]
pub struct ChatReply {
    pub text: Option<String>,
    pub tool_calls: Vec<ToolCall>,
    pub finish_reason: String,
    pub usage: ChatUsage,
    pub body: Json,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ChatUsage {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub energy_tev: f64,
    /// The gateway may debit the account later.
    pub billing_pending: bool,
}

#[derive(Clone, Debug, Default)]
pub struct EmbedRequest {
    pub model: String,
    pub input: Vec<String>,
    pub dimensions: Option<u32>,
    pub extra: Option<JsonObject>,
}

#[derive(Clone, Debug)]
pub struct EmbedReply {
    pub embeddings: Vec<Vec<f32>>,
    pub usage: EmbedUsage,
    pub body: Json,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct EmbedUsage {
    pub prompt_tokens: u64,
    pub energy_tev: f64,
    /// The gateway may debit the account later.
    pub billing_pending: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AiError {
    /// `not_enabled`, `insufficient_quota`, `rate_limit_exceeded`, `invalid_request`, `timeout`
    /// or `upstream_error`. With your own OpenRouter key, also `invalid_key`.
    pub code: String,
    pub message: String,
}

impl std::fmt::Display for AiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for AiError {}

fn upstream_error(message: impl Into<String>) -> AiError {
    AiError {
        code: "upstream_error".into(),
        message: message.into(),
    }
}

fn openrouter_error(status: u64, message: &str) -> AiError {
    let code = match status {
        400 | 404 | 413 | 422 => "invalid_request",
        401 => "invalid_key",
        402 => "insufficient_quota",
        408 | 504 => "timeout",
        429 => "rate_limit_exceeded",
        _ => "upstream_error",
    };
    AiError {
        code: code.into(),
        message: format!("OpenRouter: {message}"),
    }
}

fn without_nulls(mut object: Json) -> Json {
    let fields = object.as_object_mut().expect("callers pass an object");
    fields.retain(|_, value| !value.is_null());
    object
}

fn with_extra(mut body: Json, extra: &Option<JsonObject>) -> Json {
    for (name, value) in extra.iter().flatten() {
        body[name] = value.clone();
    }
    body
}

fn chat_body(req: &ChatRequest) -> Result<Json, AiError> {
    let tools = req.tools.as_ref().map(|tools| {
        let tools = tools.iter().map(|tool| {
            let function = json!({ "name": tool.name, "description": tool.description, "parameters": tool.parameters });
            json!({ "type": "function", "function": without_nulls(function) })
        });
        tools.collect::<Vec<_>>()
    });
    let tool_choice = req.tool_choice.as_ref().map(|choice| match choice {
        ToolChoice::Auto => json!("auto"),
        ToolChoice::None => json!("none"),
        ToolChoice::Required => json!("required"),
        ToolChoice::Name(name) => json!({ "type": "function", "function": { "name": name } }),
    });
    let body = json!({
        "model": req.model,
        "messages": req.messages.iter().map(message_json).collect::<Vec<_>>(),
        "temperature": req.temperature,
        "max_completion_tokens": req.max_completion_tokens,
        "stop": req.stop,
        "seed": req.seed,
        "tools": tools,
        "tool_choice": tool_choice,
        "response_format": req.response_format,
    });
    let body = with_extra(without_nulls(body), &req.extra);
    if body.get("stream").is_some() || (!body["n"].is_null() && body["n"].as_f64() != Some(1.0)) {
        return Err(AiError {
            code: "invalid_request".into(),
            message: "Use chat_stream for streaming and request one choice.".into(),
        });
    }
    let choice = &body["tool_choice"];
    let tools = body["tools"].as_array().into_iter().flatten();
    if (choice == "required" || choice.is_object())
        && !tools
            .filter_map(|t| t["function"]["name"].as_str())
            .any(|name| !name.trim().is_empty() && (choice == "required" || choice["function"]["name"] == name))
    {
        return Err(AiError {
            code: "invalid_request".into(),
            message: "Tool choice requires a matching tool.".into(),
        });
    }
    Ok(body)
}

fn message_json(message: &ChatMessage) -> Json {
    let role = match message.role {
        Role::System => "system",
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::Tool => "tool",
    };
    // An assistant message that only calls tools has null content.
    let content = match &message.content {
        Some(Content::Text(text)) => json!(text),
        Some(Content::Parts(parts)) => json!(parts),
        None => Json::Null,
    };
    let mut json = json!({ "role": role, "content": content });
    if !message.tool_calls.is_empty() {
        let calls = message.tool_calls.iter().map(|call| {
            json!({
                "id": call.id,
                "type": "function",
                "function": { "name": call.name, "arguments": call.arguments },
            })
        });
        json["tool_calls"] = calls.collect();
    }
    if let Some(id) = &message.tool_call_id {
        json["tool_call_id"] = json!(id);
    }
    json
}

fn embed_body(req: &EmbedRequest) -> Json {
    let body = json!({ "model": req.model, "input": req.input, "dimensions": req.dimensions });
    with_extra(without_nulls(body), &req.extra)
}

fn string(json: &Json) -> String {
    json.as_str().unwrap_or_default().to_owned()
}

fn chat_usage(usage: &Json, previous: ChatUsage) -> ChatUsage {
    ChatUsage {
        prompt_tokens: usage["prompt_tokens"].as_u64().unwrap_or(previous.prompt_tokens),
        completion_tokens: usage["completion_tokens"]
            .as_u64()
            .unwrap_or(previous.completion_tokens),
        energy_tev: usage["energy_tev"].as_f64().unwrap_or(previous.energy_tev),
        billing_pending: usage["billing_pending"].as_bool().unwrap_or(previous.billing_pending),
    }
}

impl ChatReply {
    fn has_output(&self) -> bool {
        (self.text.as_ref().is_some_and(|s| !s.is_empty()) || !self.tool_calls.is_empty())
            && self
                .tool_calls
                .iter()
                .all(|t| !t.id.is_empty() && !t.name.is_empty() && !t.arguments.is_empty())
    }
}

fn parse_chat_reply(body: Json) -> Result<ChatReply, AiError> {
    let choice = &body["choices"][0];
    let message = &choice["message"];
    if body["choices"].as_array().is_none_or(|c| c.len() != 1)
        || choice.get("index").is_some_and(|i| i.as_f64() != Some(0.0))
        || (!choice["finish_reason"].is_null()
            && choice["finish_reason"]
                .as_str()
                .is_none_or(|s| s == "error" || s.trim().is_empty()))
    {
        return Err(upstream_error("Invalid chat choice."));
    }
    let tool_calls = message["tool_calls"].as_array().into_iter().flatten();
    let usage = &body["usage"];
    let reply = ChatReply {
        text: message["content"].as_str().map(str::to_owned),
        tool_calls: tool_calls
            .map(|call| ToolCall {
                id: string(&call["id"]),
                name: string(&call["function"]["name"]),
                arguments: string(&call["function"]["arguments"]),
            })
            .collect(),
        finish_reason: string(&choice["finish_reason"]),
        usage: chat_usage(usage, ChatUsage::default()),
        body,
    };
    if !reply.has_output() {
        return Err(upstream_error("Incomplete chat reply."));
    }
    Ok(reply)
}

fn parse_embed_reply(body: Json) -> Result<EmbedReply, AiError> {
    let vector = |item: &Json| -> Option<Vec<f32>> {
        let numbers = item["embedding"].as_array().filter(|v| !v.is_empty())?.iter();
        numbers.map(|number| Some(number.as_f64()? as f32)).collect()
    };
    let embeddings = body["data"]
        .as_array()
        .filter(|data| !data.is_empty())
        .and_then(|data| data.iter().map(vector).collect())
        .ok_or_else(|| upstream_error("The provider returned no embeddings."))?;
    let usage = &body["usage"];
    Ok(EmbedReply {
        embeddings,
        usage: EmbedUsage {
            prompt_tokens: usage["prompt_tokens"].as_u64().unwrap_or(0),
            energy_tev: usage["energy_tev"].as_f64().unwrap_or(0.0),
            billing_pending: usage["billing_pending"] == true,
        },
        body,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_has_only_the_fields_set() {
        let req = ChatRequest {
            model: "a/b".into(),
            messages: vec![ChatMessage::user("hi")],
            ..Default::default()
        };
        assert_eq!(
            chat_body(&req).unwrap(),
            json!({ "model": "a/b", "messages": [{ "role": "user", "content": "hi" }] })
        );
    }

    #[test]
    fn request_carries_every_field() {
        let req = ChatRequest {
            model: "a/b".into(),
            messages: vec![ChatMessage::tool_result("c1", "{}")],
            temperature: Some(0.2),
            max_completion_tokens: Some(10),
            stop: Some(vec!["x".into()]),
            seed: Some(7),
            tools: Some(vec![Tool {
                name: "f".into(),
                description: None,
                parameters: json!({ "type": "object" }),
            }]),
            tool_choice: Some(ToolChoice::Name("f".into())),
            response_format: Some(json!({ "type": "json_object" })),
            extra: json!({ "top_p": 0.5, "seed": 8 }).as_object().cloned(),
        };
        assert_eq!(
            chat_body(&req).unwrap(),
            json!({
                "model": "a/b",
                "messages": [{ "role": "tool", "content": "{}", "tool_call_id": "c1" }],
                "temperature": 0.2,
                "max_completion_tokens": 10,
                "stop": ["x"],
                "seed": 8,
                "tools": [{ "type": "function", "function": { "name": "f", "parameters": { "type": "object" } } }],
                "tool_choice": { "type": "function", "function": { "name": "f" } },
                "response_format": { "type": "json_object" },
                "top_p": 0.5,
            })
        );
    }

    #[test]
    fn tool_calls_go_back_into_the_conversation() {
        let message = json!({ "role": "assistant", "content": null, "tool_calls": [
            { "id": "c1", "type": "function", "function": { "name": "f", "arguments": "{\"a\":1}" } }
        ] });
        let reply = parse_chat_reply(json!({
            "choices": [{ "message": message, "finish_reason": "tool_calls" }],
            "usage": { "prompt_tokens": 3, "completion_tokens": 4, "energy_tev": 0.25 },
        }))
        .unwrap();
        assert_eq!(reply.text, None);
        assert_eq!(reply.finish_reason, "tool_calls");
        assert_eq!(reply.tool_calls[0].arguments, r#"{"a":1}"#);
        assert_eq!((reply.usage.prompt_tokens, reply.usage.completion_tokens), (3, 4));
        assert_eq!(reply.usage.energy_tev, 0.25);
        assert_eq!(message_json(&ChatMessage::from_reply(&reply)), message);
    }

    #[test]
    fn reject_empty_and_failed_replies() {
        assert!(parse_chat_reply(json!({"choices":[{"message":{}}]})).is_err());
        assert!(
            parse_chat_reply(json!({"choices":[{"message":{"content":"partial"},"finish_reason":"error"}]})).is_err()
        );
    }

    #[test]
    fn embeddings_must_be_numbers() {
        let reply = parse_embed_reply(json!({
            "data": [{ "embedding": [0.5, 1] }],
            "usage": { "prompt_tokens": 2, "energy_tev": 0.01 },
        }))
        .unwrap();
        assert_eq!(reply.embeddings, [[0.5, 1.0]]);
        assert_eq!((reply.usage.prompt_tokens, reply.usage.energy_tev), (2, 0.01));
        for data in [
            json!([]),
            json!([{"embedding":[]}]),
            json!(null),
            json!([{}]),
            json!([{ "embedding": [0.5, null] }]),
        ] {
            assert!(parse_embed_reply(json!({ "data": data })).is_err());
        }
    }
}
