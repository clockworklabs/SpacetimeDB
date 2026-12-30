use spacetimedb::ai::{json, ChatMessage, ChatRequest, EmbedRequest, Tool, ToolChoice};
use spacetimedb::{procedure, ProcedureContext};

#[procedure]
pub fn chat(ctx: &mut ProcedureContext) -> String {
    let req = ChatRequest {
        model: "fake/model".into(),
        messages: vec![ChatMessage::user("hi")],
        ..Default::default()
    };
    match ctx.ai.chat(&req) {
        Ok(reply) => reply.text.unwrap_or_default(),
        Err(err) => err.to_string(),
    }
}

use spacetimedb::Table;

#[spacetimedb::table(accessor = writes, public)]
pub struct Write {
    pub marker: String,
}

#[spacetimedb::reducer]
pub fn fresh(ctx: &spacetimedb::ReducerContext) {
    ctx.db.writes().insert(Write { marker: "fresh".into() });
}

#[procedure]
pub fn stream(ctx: &mut ProcedureContext) {
    let mut stream = ctx
        .ai
        .chat_stream(&ChatRequest {
            model: "fake/model".into(),
            messages: vec![ChatMessage::user("hi")],
            ..Default::default()
        })
        .unwrap();
    assert_eq!(stream.next().unwrap().unwrap(), "first");
    ctx.with_tx(|tx| {
        tx.db.writes().insert(Write { marker: "first".into() });
    });
    let _ = stream.reply();
    ctx.with_tx(|tx| {
        tx.db.writes().insert(Write { marker: "old".into() });
    });
}

#[procedure]
pub fn complete(ctx: &mut ProcedureContext) -> String {
    let mut chat = ctx
        .ai
        .chat_stream(&ChatRequest {
            model: "fake/model".into(),
            messages: vec![ChatMessage::user("hi")],
            tools: Some(vec![Tool {
                name: "get".into(),
                description: None,
                parameters: json!({"type": "object"}),
            }]),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(chat.next().unwrap().unwrap(), "first");
    let reply = chat.reply().unwrap();
    assert_eq!(reply.text.as_deref(), Some("first second"));
    assert_eq!(reply.tool_calls[0].arguments, "{}");
    assert_eq!(reply.usage.energy_tev, 10.0);
    assert!(!reply.usage.billing_pending);
    reply.finish_reason
}

#[procedure]
pub fn live_chat(ctx: &mut ProcedureContext, tool: bool) -> String {
    let prompt = if tool {
        "Call square with x=7."
    } else {
        "Count from 1 to 8. Digits and spaces only."
    };
    let mut chat = ctx
        .ai
        .chat_stream(&ChatRequest {
            model: "openai/gpt-4.1-nano".into(),
            messages: vec![ChatMessage::user(prompt)],
            temperature: Some(0.0),
            max_completion_tokens: Some(48),
            tools: tool.then(|| {
                vec![Tool {
                    name: "square".into(),
                    description: None,
                    parameters: json!({"type":"object","properties":{"x":{"type":"integer"}},"required":["x"]}),
                }]
            }),
            tool_choice: tool.then_some(ToolChoice::Required),
            ..Default::default()
        })
        .unwrap();
    let parts = chat.by_ref().collect::<Result<Vec<_>, _>>().unwrap();
    let reply = chat.reply().unwrap();
    let output = if tool {
        let [call] = reply.tool_calls.as_slice() else {
            panic!("Expected one tool call")
        };
        json!({"id": call.id, "name": call.name, "arguments": call.arguments})
    } else {
        json!({"parts": parts, "text": reply.text})
    };
    json!({
        "energy": reply.usage.energy_tev,
        "pending": reply.usage.billing_pending,
        "finish": reply.finish_reason,
        "output": output
    })
    .to_string()
}

#[procedure]
pub fn live_embed(ctx: &mut ProcedureContext) -> String {
    let reply = ctx
        .ai
        .embed(&EmbedRequest {
            model: "openai/text-embedding-3-small".into(),
            input: vec!["red".into(), "blue".into()],
            dimensions: Some(8),
            ..Default::default()
        })
        .unwrap();
    json!({
        "energy": reply.usage.energy_tev,
        "pending": reply.usage.billing_pending,
        "output": reply.embeddings
    })
    .to_string()
}
