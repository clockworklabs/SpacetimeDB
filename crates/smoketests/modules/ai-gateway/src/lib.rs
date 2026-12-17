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
