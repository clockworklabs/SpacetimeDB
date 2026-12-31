#include "spacetimedb.h"

using namespace SpacetimeDB;

SPACETIMEDB_PROCEDURE(std::string, live_chat, ProcedureContext ctx, bool tool) {
    ai::ChatRequest request{
        .model = "openai/gpt-4.1-nano",
        .messages = {ai::ChatMessage::user(tool ? "Call square with x=7." : "Count from 1 to 8. Digits and spaces only.")},
        .temperature = 0,
        .max_completion_tokens = 48,
    };
    if (tool) {
        request.tools = std::vector<ai::Tool>{{
            .name = "square",
            .parameters = Json::parse(R"({"type":"object","properties":{"x":{"type":"integer"}},"required":["x"]})"),
        }};
        request.tool_choice = ai::ToolChoice::Required();
    }
    auto opened = ctx.ai.chat_stream(request);
    if (opened.is_err()) return opened.unwrap_err().message;
    auto& stream = opened.unwrap();
    auto parts = Json::array();
    for (;;) {
        auto next = stream.next();
        if (next.is_err()) return next.unwrap_err().message;
        if (!next.unwrap()) break;
        parts.push_back(*next.unwrap());
    }
    auto result = stream.response();
    if (result.is_err()) return result.unwrap_err().message;
    const auto& reply = result.unwrap();
    Json output = {{"parts", parts}, {"text", reply.text.value_or("")}};
    if (tool) {
        if (reply.tool_calls.size() != 1) return std::string("Expected one tool call");
        const auto& call = reply.tool_calls.front();
        output = {{"id", call.id}, {"name", call.name}, {"arguments", call.arguments}};
    }
    return Json{{"energy", reply.usage.energy_tev}, {"pending", reply.usage.billing_pending},
                {"finish", reply.finish_reason}, {"output", output}}.dump();
}

SPACETIMEDB_PROCEDURE(std::string, live_embed, ProcedureContext ctx) {
    auto result = ctx.ai.embed({.model = "openai/text-embedding-3-small", .input = {"red", "blue"}, .dimensions = 8});
    if (result.is_err()) return result.unwrap_err().message;
    const auto& reply = result.unwrap();
    return Json{{"energy", reply.usage.energy_tev}, {"pending", reply.usage.billing_pending},
                {"output", reply.embeddings}}.dump();
}
