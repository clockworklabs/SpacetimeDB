use spacetimedb::ai::{ChatMessage, ChatRequest};
use spacetimedb::{procedure, ProcedureContext};

/// Sends one chat request to the reserved AI address and reports the reply or the error.
#[procedure]
pub fn chat(ctx: &mut ProcedureContext, model: String) -> String {
    let req = ChatRequest {
        model,
        messages: vec![ChatMessage::user("hi")],
        ..Default::default()
    };
    match ctx.ai.chat(&req) {
        Ok(reply) => format!(
            "text={} energy_tev={}",
            reply.text.unwrap_or_default(),
            reply.usage.energy_tev
        ),
        Err(e) => format!("error {}: {}", e.code, e.message),
    }
}
