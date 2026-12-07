//! Model calls from procedures: `ctx.ai.chat` and `ctx.ai.embed`.
//!
//! Requests go to the reserved address `https://ai.spacetime.internal/v1`, which the host
//! sends to the Spacetime AI gateway. `ctx.ai.openrouter(key)` sends them straight to OpenRouter
//! with the developer's own key instead.

use crate::http::{HttpClient, Request, Timeout};
use spacetimedb_lib::TimeDuration;

/// Builds a [`Json`] value from JSON syntax.
pub use serde_json::json;
/// Any JSON value.
pub use serde_json::Value as Json;
/// A JSON object.
pub type JsonObject = serde_json::Map<String, Json>;

const GATEWAY_BASE_URL: &str = "https://ai.spacetime.internal/v1";
const OPENROUTER_BASE_URL: &str = "https://openrouter.ai/api/v1";
/// Longer than any ceiling; the host clamps it to its request-timeout ceiling.
const REQUEST_TIMEOUT_SECS: i64 = 24 * 60 * 60;

/// Model calls. Access it through the `ai` field of the [`ProcedureContext`](crate::ProcedureContext).
#[non_exhaustive]
pub struct Ai {
    http: HttpClient,
}

impl Ai {
    pub(crate) fn host() -> Self {
        Self::with_http(HttpClient::host())
    }

    pub(crate) fn with_http(http: HttpClient) -> Self {
        Self { http }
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
    /// The energy the call was charged, in TeV. Zero for calls made with the developer's own key.
    pub energy_tev: f64,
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
    /// The energy the call was charged, in TeV. Zero for calls made with the developer's own key.
    pub energy_tev: f64,
}

/// Calls OpenRouter straight with the developer's own key, instead of through the gateway.
/// Get one with [`Ai::openrouter`].
pub struct OpenRouter<'a> {
    ai: &'a Ai,
    api_key: String,
}

impl OpenRouter<'_> {
    pub fn chat(&self, req: &ChatRequest) -> Result<ChatReply, AiError> {
        self.ai.chat_inner(req, Some(&self.api_key)).map_err(from_openrouter)
    }
    pub fn embed(&self, req: &EmbedRequest) -> Result<EmbedReply, AiError> {
        self.ai.embed_inner(req, Some(&self.api_key)).map_err(from_openrouter)
    }
}

/// Marks the error, so an empty OpenRouter balance isn't mistaken for a Spacetime cap.
fn from_openrouter(error: AiError) -> AiError {
    AiError {
        message: format!("OpenRouter: {}", error.message),
        ..error
    }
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
    pub fn embed(&self, req: &EmbedRequest) -> Result<EmbedReply, AiError> {
        self.embed_inner(req, None)
    }
    /// Calls OpenRouter straight with the developer's own key. Read the key from `ctx.env`.
    pub fn openrouter(&self, api_key: impl Into<String>) -> OpenRouter<'_> {
        OpenRouter {
            ai: self,
            api_key: api_key.into(),
        }
    }

    fn chat_inner(&self, req: &ChatRequest, key: Option<&str>) -> Result<ChatReply, AiError> {
        if asks_for_stream(&req.extra) {
            return Err(AiError {
                code: "invalid_request".into(),
                message: "Streamed replies aren't supported.".into(),
            });
        }
        let body = self.call("/chat/completions", chat_request_json(req), key)?;
        parse_chat_reply(body)
    }

    fn embed_inner(&self, req: &EmbedRequest, key: Option<&str>) -> Result<EmbedReply, AiError> {
        let body = self.call("/embeddings", embed_request_json(req), key)?;
        parse_embed_reply(body)
    }

    /// Sends one call, without retrying. With `key`, it goes straight to OpenRouter.
    fn call(&self, path: &str, body: Json, key: Option<&str>) -> Result<Json, AiError> {
        let base = if key.is_some() {
            OPENROUTER_BASE_URL
        } else {
            GATEWAY_BASE_URL
        };
        let mut builder = Request::builder()
            .method("POST")
            .uri(format!("{base}{path}"))
            .header("content-type", "application/json")
            .extension(Timeout(TimeDuration::from_micros(REQUEST_TIMEOUT_SECS * 1_000_000)));
        if let Some(k) = key {
            builder = builder.header("authorization", format!("Bearer {k}"));
        }
        let request = builder.body(body.to_string()).map_err(|e| AiError {
            code: "invalid_request".into(),
            message: e.to_string(),
        })?;
        match self.http.send(request) {
            Ok(response) => {
                let (parts, reply) = response.into_parts();
                let status = parts.status.as_u16();
                let reply: Json = serde_json::from_slice(&reply.into_bytes()).unwrap_or(Json::Null);
                if (200..300).contains(&status) {
                    Ok(reply)
                } else {
                    Err(error_from_reply(status, &reply, key.is_some()))
                }
            }
            // A dropped connection or other transport failure.
            Err(e) => Err(AiError {
                code: "upstream_error".into(),
                message: e.to_string(),
            }),
        }
    }
}

/// The energy the gateway charged, which it puts in the reply's usage.
fn energy_tev(body: &Json) -> f64 {
    body.pointer("/usage/energy_tev").and_then(Json::as_f64).unwrap_or(0.0)
}

fn bad_reply(what: &str) -> AiError {
    AiError {
        code: "upstream_error".into(),
        message: format!("The provider's reply could not be read: {what}."),
    }
}

/// Maps an error reply to an [`AiError`].
///
/// The host and the gateway send string codes. OpenRouter sends a numeric code, so its
/// errors map by status.
fn error_from_reply(status: u16, reply: &Json, openrouter: bool) -> AiError {
    const KNOWN: [&str; 6] = [
        "not_enabled",
        "insufficient_quota",
        "rate_limit_exceeded",
        "invalid_request",
        "timeout",
        "upstream_error",
    ];
    let message = reply
        .pointer("/error/message")
        .and_then(Json::as_str)
        .unwrap_or("The call failed.")
        .to_owned();
    let given = reply.pointer("/error/code").and_then(Json::as_str);
    let code = match given {
        Some(c) if KNOWN.contains(&c) => c,
        _ => match status {
            401 if openrouter => "invalid_key",
            402 => "insufficient_quota",
            408 => "timeout",
            400 | 404 | 413 | 422 => "invalid_request",
            429 => "rate_limit_exceeded",
            _ => "upstream_error",
        },
    };
    AiError {
        code: code.to_owned(),
        message,
    }
}

fn asks_for_stream(extra: &Option<JsonObject>) -> bool {
    extra.as_ref().and_then(|e| e.get("stream")) == Some(&Json::Bool(true))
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

fn embed_request_json(req: &EmbedRequest) -> Json {
    let mut obj = JsonObject::new();
    obj.insert("model".into(), req.model.clone().into());
    obj.insert("input".into(), req.input.clone().into());
    if let Some(d) = req.dimensions {
        obj.insert("dimensions".into(), d.into());
    }
    merge_extra(&mut obj, &req.extra);
    Json::Object(obj)
}

fn parse_embed_reply(body: Json) -> Result<EmbedReply, AiError> {
    let embeddings = body
        .get("data")
        .and_then(Json::as_array)
        .ok_or_else(|| bad_reply("no data"))?
        .iter()
        .map(|d| {
            d.get("embedding")
                .and_then(Json::as_array)
                .and_then(|v| v.iter().map(|x| x.as_f64().map(|x| x as f32)).collect())
                .ok_or_else(|| bad_reply("an embedding is not a list of numbers"))
        })
        .collect::<Result<_, _>>()?;
    let usage = EmbedUsage {
        prompt_tokens: body.pointer("/usage/prompt_tokens").and_then(Json::as_u64).unwrap_or(0),
        energy_tev: energy_tev(&body),
    };
    Ok(EmbedReply {
        embeddings,
        usage,
        body,
    })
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
        energy_tev: energy_tev(&body),
    };
    Ok(ChatReply {
        text,
        tool_calls,
        finish_reason,
        usage,
        body,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn chat_request_has_only_the_fields_given() {
        let req = ChatRequest {
            model: "a/b".into(),
            messages: vec![ChatMessage::system("s"), ChatMessage::user("u")],
            ..Default::default()
        };
        assert_eq!(
            chat_request_json(&req),
            json!({ "model": "a/b", "messages": [
                { "role": "system", "content": "s" },
                { "role": "user", "content": "u" },
            ] })
        );
    }

    #[test]
    fn chat_request_carries_tools_options_and_extra() {
        let mut extra = JsonObject::new();
        extra.insert("top_p".into(), json!(0.5));
        let req = ChatRequest {
            model: "a/b".into(),
            messages: vec![ChatMessage::tool_result("call_1", "{}")],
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
            extra: Some(extra),
        };
        assert_eq!(
            chat_request_json(&req),
            json!({
                "model": "a/b",
                "messages": [{ "role": "tool", "content": "{}", "tool_call_id": "call_1" }],
                "temperature": 0.2,
                "max_completion_tokens": 10,
                "stop": ["x"],
                "seed": 7,
                "tools": [{ "type": "function", "function": { "name": "f", "parameters": { "type": "object" } } }],
                "tool_choice": { "type": "function", "function": { "name": "f" } },
                "response_format": { "type": "json_object" },
                "top_p": 0.5,
            })
        );
    }

    #[test]
    fn chat_reply_reads_text_tool_calls_and_energy() {
        let reply = parse_chat_reply(json!({
            "choices": [{ "message": { "content": null, "tool_calls": [
                { "id": "c1", "type": "function", "function": { "name": "f", "arguments": "{\"a\":1}" } }
            ] }, "finish_reason": "tool_calls" }],
            "usage": { "prompt_tokens": 3, "completion_tokens": 4, "energy_tev": 0.25 },
        }))
        .unwrap();
        assert_eq!(reply.text, None);
        assert_eq!(reply.finish_reason, "tool_calls");
        assert_eq!(reply.tool_calls.len(), 1);
        assert_eq!(reply.tool_calls[0].name, "f");
        assert_eq!(reply.tool_calls[0].arguments, r#"{"a":1}"#);
        assert_eq!((reply.usage.prompt_tokens, reply.usage.completion_tokens), (3, 4));
        assert_eq!(reply.usage.energy_tev, 0.25);

        // A reply from the developer's own provider has no energy.
        let own = parse_chat_reply(json!({ "choices": [{ "message": { "content": "hi" } }] })).unwrap();
        assert_eq!(own.text.as_deref(), Some("hi"));
        assert_eq!(own.usage.energy_tev, 0.0);

        assert_eq!(parse_chat_reply(json!({})).unwrap_err().code, "upstream_error");
    }

    #[test]
    fn a_reply_goes_back_into_the_conversation() {
        let reply = parse_chat_reply(json!({ "choices": [{ "message": { "content": null, "tool_calls": [
            { "id": "c1", "function": { "name": "f", "arguments": "{}" } }
        ] } }] }))
        .unwrap();
        let req = ChatRequest {
            model: "a/b".into(),
            messages: vec![ChatMessage::from_reply(&reply)],
            ..Default::default()
        };
        assert_eq!(
            chat_request_json(&req)["messages"][0],
            json!({ "role": "assistant", "content": null, "tool_calls": [
                { "id": "c1", "type": "function", "function": { "name": "f", "arguments": "{}" } }
            ] })
        );
    }

    #[test]
    fn embeddings_round_trip() {
        let req = EmbedRequest {
            model: "e/m".into(),
            input: vec!["a".into(), "b".into()],
            dimensions: Some(2),
            extra: None,
        };
        assert_eq!(
            embed_request_json(&req),
            json!({ "model": "e/m", "input": ["a", "b"], "dimensions": 2 })
        );
        let reply = parse_embed_reply(json!({
            "data": [{ "embedding": [0.5, 1.0] }, { "embedding": [0.0, -1.0] }],
            "usage": { "prompt_tokens": 2, "energy_tev": 0.01 },
        }))
        .unwrap();
        assert_eq!(reply.embeddings, vec![vec![0.5, 1.0], vec![0.0, -1.0]]);
        assert_eq!(reply.usage.prompt_tokens, 2);
        assert_eq!(reply.usage.energy_tev, 0.01);
        assert_eq!(parse_embed_reply(json!({})).unwrap_err().code, "upstream_error");
        for embedding in [json!(null), json!([0.5, "1"]), json!([0.5, null])] {
            let error = parse_embed_reply(json!({ "data": [{ "embedding": embedding }] })).unwrap_err();
            assert_eq!(error.code, "upstream_error");
            assert!(
                error.message.contains("an embedding is not a list of numbers"),
                "{error}"
            );
        }
    }

    #[test]
    fn errors_keep_our_codes_and_map_others_by_status() {
        let ours = json!({ "error": { "code": "insufficient_quota", "message": "cap" } });
        assert_eq!(error_from_reply(402, &ours, false).code, "insufficient_quota");
        assert_eq!(error_from_reply(402, &ours, false).message, "cap");

        let numeric = json!({ "error": { "code": 429, "message": "slow down" } });
        assert_eq!(error_from_reply(429, &numeric, true).code, "rate_limit_exceeded");

        for (status, code) in [(408, "timeout"), (413, "invalid_request"), (500, "upstream_error")] {
            assert_eq!(error_from_reply(status, &Json::Null, false).code, code);
        }
        assert_eq!(error_from_reply(503, &Json::Null, false).message, "The call failed.");
    }

    #[test]
    fn a_refused_key_is_invalid_key_only_from_openrouter() {
        let gateway = json!({ "error": { "code": "invalid_token", "message": "bad token" } });
        assert_eq!(error_from_reply(401, &gateway, false).code, "upstream_error");
        assert_eq!(error_from_reply(401, &Json::Null, true).code, "invalid_key");
        // OpenRouter also sends 403 for a prompt its moderation flagged.
        assert_eq!(error_from_reply(403, &Json::Null, true).code, "upstream_error");
    }

    #[test]
    fn only_stream_true_is_refused() {
        let with = |v: Json| Some(JsonObject::from_iter([("stream".to_owned(), v)]));
        assert!(asks_for_stream(&with(json!(true))));
        assert!(!asks_for_stream(&with(json!(false))));
        assert!(!asks_for_stream(&None));
    }
}
