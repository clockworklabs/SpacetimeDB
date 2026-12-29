use spacetimedb::ai::{ChatMessage, ChatRequest};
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
