//! Model calls from procedures: `ctx.ai.chat` and `ctx.ai.embed`.
//!
//! Requests go to the reserved address `https://ai.spacetime.internal/v1`, which the host
//! sends to the Spacetime AI gateway, or straight to a provider with the developer's own key.

use crate::http::{HttpClient, Request, Timeout};
use spacetimedb_lib::{TimeDuration, Timestamp};

/// Builds a [`Json`] value from JSON syntax.
pub use serde_json::json;
/// Any JSON value.
pub use serde_json::Value as Json;
/// A JSON object.
pub type JsonObject = serde_json::Map<String, Json>;

const GATEWAY_BASE_URL: &str = "https://ai.spacetime.internal/v1";
const MAX_RETRIES: u32 = 2;
/// Longer than any ceiling; the host clamps it to its request-timeout ceiling.
const REQUEST_TIMEOUT_SECS: i64 = 24 * 60 * 60;

/// Model calls. Access it through the `ai` field of the [`ProcedureContext`](crate::ProcedureContext).
#[non_exhaustive]
pub struct Ai {
    http: HttpClient,
}

impl Ai {
    pub(crate) fn host() -> Self {
        Self {
            http: HttpClient::host(),
        }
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
    /// Any other field the provider accepts, sent as is.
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
    /// A list of content parts, such as images.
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
    /// The assistant turn of a reply, including its tool calls, to send back with the tool results.
    pub fn from_reply(reply: &ChatReply) -> Self {
        Self {
            role: Role::Assistant,
            content: reply.text.clone().map(Content::Text),
            tool_calls: reply.tool_calls.clone(),
            tool_call_id: None,
        }
    }
    /// The result of a tool call.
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
    /// A JSON Schema for the arguments.
    pub parameters: Json,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    /// The arguments as JSON text, as the model wrote them.
    pub arguments: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ToolChoice {
    Auto,
    None,
    Required,
    /// Call this tool.
    Name(String),
}

#[derive(Clone, Debug)]
pub struct ChatReply {
    pub text: Option<String>,
    pub tool_calls: Vec<ToolCall>,
    pub finish_reason: String,
    pub usage: ChatUsage,
    /// The provider's whole reply.
    pub body: Json,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ChatUsage {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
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
}

/// Sends the call straight to a provider with the developer's own key, instead of through the gateway.
/// `model` must then be the provider's own model name.
#[derive(Clone, Debug)]
pub struct OwnKey {
    pub base_url: String,
    pub api_key: String,
}

/// A refused or failed call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AiError {
    pub code: String,
    pub message: String,
}

impl std::fmt::Display for AiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for AiError {}

impl Ai {
    pub fn chat(&self, req: &ChatRequest) -> Result<ChatReply, AiError> {
        self.chat_inner(req, None)
    }
    pub fn chat_with_key(&self, req: &ChatRequest, key: &OwnKey) -> Result<ChatReply, AiError> {
        self.chat_inner(req, Some(key))
    }
    pub fn embed(&self, req: &EmbedRequest) -> Result<EmbedReply, AiError> {
        self.embed_inner(req, None)
    }
    pub fn embed_with_key(&self, req: &EmbedRequest, key: &OwnKey) -> Result<EmbedReply, AiError> {
        self.embed_inner(req, Some(key))
    }

    fn chat_inner(&self, req: &ChatRequest, key: Option<&OwnKey>) -> Result<ChatReply, AiError> {
        let body = self.call("/chat/completions", chat_request_json(req), key)?;
        parse_chat_reply(body)
    }

    fn embed_inner(&self, req: &EmbedRequest, key: Option<&OwnKey>) -> Result<EmbedReply, AiError> {
        let mut obj = JsonObject::new();
        obj.insert("model".into(), req.model.clone().into());
        obj.insert("input".into(), req.input.clone().into());
        if let Some(d) = req.dimensions {
            obj.insert("dimensions".into(), d.into());
        }
        merge_extra(&mut obj, &req.extra);
        let body = self.call("/embeddings", Json::Object(obj), key)?;
        let embeddings = body
            .get("data")
            .and_then(Json::as_array)
            .ok_or_else(|| bad_reply("no data"))?
            .iter()
            .map(|d| {
                d.get("embedding")
                    .and_then(Json::as_array)
                    .map(|v| v.iter().filter_map(Json::as_f64).map(|x| x as f32).collect())
                    .ok_or_else(|| bad_reply("no embedding"))
            })
            .collect::<Result<_, _>>()?;
        let prompt_tokens = body.pointer("/usage/prompt_tokens").and_then(Json::as_u64).unwrap_or(0);
        Ok(EmbedReply {
            embeddings,
            usage: EmbedUsage { prompt_tokens },
            body,
        })
    }

    /// Sends one call, retrying a retryable failure up to [`MAX_RETRIES`] times with backoff.
    fn call(&self, path: &str, body: Json, key: Option<&OwnKey>) -> Result<Json, AiError> {
        let base = key.map_or(GATEWAY_BASE_URL, |k| k.base_url.trim_end_matches('/'));
        let body = body.to_string();
        let mut attempt = 0;
        loop {
            let mut builder = Request::builder()
                .method("POST")
                .uri(format!("{base}{path}"))
                .header("content-type", "application/json")
                .extension(Timeout(TimeDuration::from_micros(REQUEST_TIMEOUT_SECS * 1_000_000)));
            if let Some(k) = key {
                builder = builder.header("authorization", format!("Bearer {}", k.api_key));
            }
            let request = builder.body(body.clone()).map_err(|e| AiError {
                code: "invalid_request".into(),
                message: e.to_string(),
            })?;
            let (err, retryable, retry_after) = match self.http.send(request) {
                Ok(response) => {
                    let (parts, reply) = response.into_parts();
                    let status = parts.status.as_u16();
                    let reply: Json = serde_json::from_slice(&reply.into_bytes()).unwrap_or(Json::Null);
                    if (200..300).contains(&status) {
                        return Ok(reply);
                    }
                    let retry_after = parts
                        .headers
                        .get("retry-after")
                        .and_then(|v| v.to_str().ok())
                        .and_then(|v| v.trim().parse::<u64>().ok());
                    let err = error_from_reply(status, &reply);
                    (err.clone(), is_retryable(status, &err), retry_after)
                }
                // A dropped connection or other transport failure.
                Err(e) => (
                    AiError {
                        code: "upstream_error".into(),
                        message: e.to_string(),
                    },
                    true,
                    None,
                ),
            };
            if attempt >= MAX_RETRIES || !retryable {
                return Err(err);
            }
            attempt += 1;
            // Exponential backoff from half a second, or the provider's `retry-after`, capped at 8 seconds.
            let wait_ms = retry_after.map_or(500 << (attempt - 1), |s| s * 1000).min(8000);
            sleep_ms(wait_ms);
        }
    }
}

/// Like the OpenAI library: retry 408, 409, 429 and 5xx. Unlike it, don't retry `timeout`,
/// because a call that used the whole ceiling would likely time out again,
/// or `insufficient_quota`, which OpenAI sends with status 429.
fn is_retryable(status: u16, err: &AiError) -> bool {
    let retryable_status = matches!(status, 408 | 409 | 429 | 500..);
    retryable_status && err.code != "timeout" && err.code != "insufficient_quota"
}

#[cfg(target_arch = "wasm32")]
fn sleep_ms(ms: u64) {
    let now = spacetimedb_bindings_sys::procedure::sleep_until(0);
    let wake = Timestamp::from_micros_since_unix_epoch(now) + TimeDuration::from_micros(ms as i64 * 1000);
    spacetimedb_bindings_sys::procedure::sleep_until(wake.to_micros_since_unix_epoch());
}

#[cfg(not(target_arch = "wasm32"))]
fn sleep_ms(ms: u64) {
    let _ = Timestamp::UNIX_EPOCH;
    std::thread::sleep(std::time::Duration::from_millis(ms));
}

fn bad_reply(what: &str) -> AiError {
    AiError {
        code: "upstream_error".into(),
        message: format!("The provider's reply could not be read: {what}."),
    }
}

/// Maps an error reply to an [`AiError`].
///
/// The host and the gateway send string codes. OpenRouter and other providers may send
/// a numeric code or none, so those map by status.
fn error_from_reply(status: u16, reply: &Json) -> AiError {
    const KNOWN: [&str; 6] = [
        "not_enabled",
        "insufficient_quota",
        "rate_limit_exceeded",
        "invalid_request",
        "timeout",
        "upstream_error",
    ];
    // Google's compatibility endpoint wraps the error in a one-element array.
    let reply = match reply {
        Json::Array(items) if items.len() == 1 => &items[0],
        other => other,
    };
    let message = reply
        .pointer("/error/message")
        .and_then(Json::as_str)
        .unwrap_or("The call failed.")
        .to_owned();
    let given = reply.pointer("/error/code").and_then(Json::as_str);
    let code = match given {
        Some(c) if KNOWN.contains(&c) => c,
        _ => match status {
            402 => "insufficient_quota",
            408 => "timeout",
            400 | 404 | 413 | 422 => "invalid_request",
            429 => "rate_limit_exceeded",
            // 409 and 5xx are worth another attempt; they still report as upstream_error.
            _ => "upstream_error",
        },
    };
    AiError {
        code: code.to_owned(),
        message,
    }
}

fn merge_extra(obj: &mut JsonObject, extra: &Option<JsonObject>) {
    if let Some(extra) = extra {
        for (k, v) in extra {
            obj.insert(k.clone(), v.clone());
        }
    }
}

fn role_str(role: Role) -> &'static str {
    match role {
        Role::System => "system",
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::Tool => "tool",
    }
}

fn tool_call_json(c: &ToolCall) -> Json {
    serde_json::json!({ "id": c.id, "type": "function", "function": { "name": c.name, "arguments": c.arguments } })
}

fn chat_request_json(req: &ChatRequest) -> Json {
    let mut obj = JsonObject::new();
    obj.insert("model".into(), req.model.clone().into());
    let messages = req
        .messages
        .iter()
        .map(|m| {
            let mut o = JsonObject::new();
            o.insert("role".into(), role_str(m.role).into());
            o.insert(
                "content".into(),
                match &m.content {
                    Some(Content::Text(t)) => t.clone().into(),
                    Some(Content::Parts(p)) => Json::Array(p.clone()),
                    None => Json::Null,
                },
            );
            if !m.tool_calls.is_empty() {
                o.insert(
                    "tool_calls".into(),
                    Json::Array(m.tool_calls.iter().map(tool_call_json).collect()),
                );
            }
            if let Some(id) = &m.tool_call_id {
                o.insert("tool_call_id".into(), id.clone().into());
            }
            Json::Object(o)
        })
        .collect();
    obj.insert("messages".into(), Json::Array(messages));
    if let Some(t) = req.temperature {
        obj.insert("temperature".into(), t.into());
    }
    if let Some(m) = req.max_completion_tokens {
        obj.insert("max_completion_tokens".into(), m.into());
    }
    if let Some(s) = &req.stop {
        obj.insert("stop".into(), s.clone().into());
    }
    if let Some(s) = req.seed {
        obj.insert("seed".into(), s.into());
    }
    if let Some(tools) = &req.tools {
        let tools = tools
            .iter()
            .map(|t| {
                let mut f = JsonObject::new();
                f.insert("name".into(), t.name.clone().into());
                if let Some(d) = &t.description {
                    f.insert("description".into(), d.clone().into());
                }
                f.insert("parameters".into(), t.parameters.clone());
                serde_json::json!({ "type": "function", "function": f })
            })
            .collect();
        obj.insert("tools".into(), Json::Array(tools));
    }
    if let Some(choice) = &req.tool_choice {
        obj.insert(
            "tool_choice".into(),
            match choice {
                ToolChoice::Auto => "auto".into(),
                ToolChoice::None => "none".into(),
                ToolChoice::Required => "required".into(),
                ToolChoice::Name(n) => serde_json::json!({ "type": "function", "function": { "name": n } }),
            },
        );
    }
    if let Some(f) = &req.response_format {
        obj.insert("response_format".into(), f.clone());
    }
    merge_extra(&mut obj, &req.extra);
    Json::Object(obj)
}

fn parse_chat_reply(body: Json) -> Result<ChatReply, AiError> {
    let choice = body.pointer("/choices/0").ok_or_else(|| bad_reply("no choices"))?;
    let message = choice.get("message").ok_or_else(|| bad_reply("no message"))?;
    let text = message.get("content").and_then(Json::as_str).map(str::to_owned);
    let tool_calls = message
        .get("tool_calls")
        .and_then(Json::as_array)
        .map(|calls| {
            calls
                .iter()
                .map(|c| ToolCall {
                    id: c.get("id").and_then(Json::as_str).unwrap_or_default().to_owned(),
                    name: c
                        .pointer("/function/name")
                        .and_then(Json::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    arguments: c
                        .pointer("/function/arguments")
                        .and_then(Json::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                })
                .collect()
        })
        .unwrap_or_default();
    let finish_reason = choice
        .get("finish_reason")
        .and_then(Json::as_str)
        .unwrap_or_default()
        .to_owned();
    let usage = ChatUsage {
        prompt_tokens: body.pointer("/usage/prompt_tokens").and_then(Json::as_u64).unwrap_or(0),
        completion_tokens: body
            .pointer("/usage/completion_tokens")
            .and_then(Json::as_u64)
            .unwrap_or(0),
    };
    Ok(ChatReply {
        text,
        tool_calls,
        finish_reason,
        usage,
        body,
    })
}
