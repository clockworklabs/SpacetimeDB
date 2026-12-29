#ifndef SPACETIMEDB_AI_H
#define SPACETIMEDB_AI_H

#include <cstdint>
#include <optional>
#include <string>
#include <utility>
#include <vector>

#include "spacetimedb/bsatn/result.h"
#include "spacetimedb/http.h"
#include "spacetimedb/json.h"

namespace SpacetimeDB {
namespace ai {

struct AiError {
    /// `not_enabled`, `insufficient_quota`, `rate_limit_exceeded`, `invalid_request`, `timeout`
    /// or `upstream_error`. With your own OpenRouter key, also `invalid_key`.
    std::string code{};
    std::string message{};
};

template <typename T>
using AiResult = Result<T, AiError>;

struct ToolCall {
    std::string id{};
    std::string name{};
    /// JSON text.
    std::string arguments{};
};

struct ChatUsage {
    uint64_t prompt_tokens = 0;
    uint64_t completion_tokens = 0;
    double energy_tev = 0;
    bool billing_pending = false;
};

struct ChatReply {
    std::optional<std::string> text{};
    std::vector<ToolCall> tool_calls{};
    std::string finish_reason{};
    ChatUsage usage;
    Json body{};
};

enum class Role { System, User, Assistant, Tool };

struct ChatMessage {
    Role role = Role::User;
    std::optional<std::string> content{};
    /// Images and other parts. Sent instead of `content`.
    std::optional<Json> parts{};
    std::vector<ToolCall> tool_calls{};
    std::optional<std::string> tool_call_id{};

    static ChatMessage system(std::string text) { return {.role = Role::System, .content = std::move(text)}; }
    static ChatMessage user(std::string text) { return {.role = Role::User, .content = std::move(text)}; }
    static ChatMessage assistant(std::string text) { return {.role = Role::Assistant, .content = std::move(text)}; }
    /// Send this back with the tool results.
    static ChatMessage from_reply(const ChatReply& reply) {
        return {.role = Role::Assistant, .content = reply.text, .tool_calls = reply.tool_calls};
    }
    static ChatMessage tool_result(std::string tool_call_id, std::string text) {
        return {.role = Role::Tool, .content = std::move(text), .tool_call_id = std::move(tool_call_id)};
    }
};

struct Tool {
    std::string name{};
    std::optional<std::string> description{};
    /// JSON Schema.
    Json parameters{};
};

struct ToolChoice {
    std::string value{};
    bool is_name = false;

    static ToolChoice Auto() { return {"auto"}; }
    static ToolChoice None() { return {"none"}; }
    static ToolChoice Required() { return {"required"}; }
    static ToolChoice Name(std::string name) { return {std::move(name), true}; }
};

struct ChatRequest {
    std::string model{};
    std::vector<ChatMessage> messages{};
    std::optional<double> temperature{};
    std::optional<uint32_t> max_completion_tokens{};
    std::optional<std::vector<std::string>> stop{};
    std::optional<int64_t> seed{};
    std::optional<std::vector<Tool>> tools{};
    std::optional<ToolChoice> tool_choice{};
    std::optional<Json> response_format{};
    /// Other fields to send. Overrides the fields above.
    std::optional<Json> extra{};
};

struct EmbedRequest {
    std::string model{};
    std::vector<std::string> input{};
    std::optional<uint32_t> dimensions{};
    std::optional<Json> extra{};
};

struct EmbedUsage {
    uint64_t prompt_tokens = 0;
    double energy_tev = 0;
    bool billing_pending = false;
};

struct EmbedReply {
    std::vector<std::vector<float>> embeddings{};
    EmbedUsage usage;
    Json body{};
};

namespace detail {

inline AiError upstream_error(std::string message) { return {"upstream_error", std::move(message)}; }

template <typename T>
void set_if(Json& object, const char* key, const std::optional<T>& value) {
    if (value) object.set(key, *value);
}

template <typename T, typename F>
Json array_of(const std::vector<T>& values, F to_json) {
    std::vector<Json> items;
    for (const auto& value : values) items.push_back(to_json(value));
    return Json::array(std::move(items));
}

inline Json strings(const std::vector<std::string>& values) {
    return array_of(values, [](const std::string& value) { return Json(value); });
}

inline void add_extra(Json& body, const std::optional<Json>& extra) {
    if (!extra) return;
    for (const auto& [name, value] : extra->members()) body.set(name, value);
}

inline Json message_json(const ChatMessage& message) {
    static const char* const roles[] = {"system", "user", "assistant", "tool"};
    Json content = message.parts ? *message.parts : message.content ? Json(*message.content) : Json();
    Json json = Json::object({{"role", roles[static_cast<int>(message.role)]}, {"content", content}});
    if (!message.tool_calls.empty()) {
        json.set("tool_calls", array_of(message.tool_calls, [](const ToolCall& call) {
                     Json function = Json::object({{"name", call.name}, {"arguments", call.arguments}});
                     return Json::object({{"id", call.id}, {"type", "function"}, {"function", function}});
                 }));
    }
    set_if(json, "tool_call_id", message.tool_call_id);
    return json;
}

inline Json chat_body(const ChatRequest& request) {
    Json body = Json::object({{"model", request.model}, {"messages", array_of(request.messages, message_json)}});
    set_if(body, "temperature", request.temperature);
    set_if(body, "max_completion_tokens", request.max_completion_tokens);
    if (request.stop) body.set("stop", strings(*request.stop));
    set_if(body, "seed", request.seed);
    if (request.tools) {
        body.set("tools", array_of(*request.tools, [](const Tool& tool) {
                     Json function = Json::object({{"name", tool.name}, {"parameters", tool.parameters}});
                     set_if(function, "description", tool.description);
                     return Json::object({{"type", "function"}, {"function", function}});
                 }));
    }
    if (const auto& choice = request.tool_choice) {
        Json function = Json::object({{"name", choice->value}});
        body.set("tool_choice",
                 choice->is_name ? Json::object({{"type", "function"}, {"function", function}}) : Json(choice->value));
    }
    set_if(body, "response_format", request.response_format);
    add_extra(body, request.extra);
    return body;
}

inline Json embed_body(const EmbedRequest& request) {
    Json body = Json::object({{"model", request.model}, {"input", strings(request.input)}});
    set_if(body, "dimensions", request.dimensions);
    add_extra(body, request.extra);
    return body;
}

inline double usage(const Json& body, const char* name) { return body["usage"][name].as_number().value_or(0); }

inline uint64_t token_count(const Json& body, const char* name) {
    double count = usage(body, name);
    return count > 0 && count < 1e18 ? static_cast<uint64_t>(count) : 0;
}

inline AiResult<ChatReply> parse_chat_reply(Json body) {
    const auto& choices = body["choices"].items();
    if (choices.empty() || !choices[0]["message"].is_object()) {
        return AiResult<ChatReply>::err(upstream_error("The provider returned no message."));
    }
    const Json& message = choices[0]["message"];
    ChatReply reply{
        .text = message["content"].as_string(),
        .finish_reason = choices[0]["finish_reason"].as_string().value_or(""),
        .usage = {token_count(body, "prompt_tokens"), token_count(body, "completion_tokens"),
                  usage(body, "energy_tev"), body["usage"]["billing_pending"].is_true()},
    };
    for (const auto& call : message["tool_calls"].items()) {
        reply.tool_calls.push_back({call["id"].as_string().value_or(""),
                                    call["function"]["name"].as_string().value_or(""),
                                    call["function"]["arguments"].as_string().value_or("")});
    }
    reply.body = std::move(body);
    return AiResult<ChatReply>::ok(std::move(reply));
}

inline AiResult<EmbedReply> parse_embed_reply(Json body) {
    auto error = AiResult<EmbedReply>::err(upstream_error("The provider returned no embeddings."));
    if (!body["data"].is_array()) return error;
    EmbedReply reply{.usage = {token_count(body, "prompt_tokens"), usage(body, "energy_tev"), body["usage"]["billing_pending"].is_true()}};
    for (const auto& item : body["data"].items()) {
        if (!item["embedding"].is_array()) return error;
        std::vector<float> embedding;
        for (const auto& value : item["embedding"].items()) {
            auto number = value.as_number();
            if (!number) return error;
            embedding.push_back(static_cast<float>(*number));
        }
        reply.embeddings.push_back(std::move(embedding));
    }
    reply.body = std::move(body);
    return AiResult<EmbedReply>::ok(std::move(reply));
}

/// `openrouter_key` is set for calls that go directly to OpenRouter.
inline HttpRequest make_request(const std::string& path, const Json& body,
                                const std::optional<std::string>& openrouter_key) {
    HttpRequest request;
    request.uri = "https://ai.spacetime.internal/v1/" + path;
    request.method = HttpMethod::post();
    request.body = HttpBody::from_string(body.dump());
    if (openrouter_key) {
        request.uri = "https://openrouter.ai/api/v1/" + path;
        request.headers = {{"authorization", "Bearer " + *openrouter_key}, {"content-type", "application/json"}};
        // The longest that `ctx.http` allows.
        request.timeout = TimeDuration::from_millis(180'000);
    }
    return request;
}

inline std::string openrouter_error_code(double status) {
    if (status == 400 || status == 404 || status == 413 || status == 422) return "invalid_request";
    if (status == 401) return "invalid_key";
    if (status == 402) return "insufficient_quota";
    if (status == 408 || status == 504) return "timeout";
    if (status == 429) return "rate_limit_exceeded";
    return "upstream_error";
}

inline AiResult<Json> parse_response(const HttpResponse& response, bool from_openrouter) {
    Json reply = Json::parse(response.body.to_string_utf8_lossy()).value_or(Json());
    const Json& error = reply["error"];
    if (response.status_code >= 200 && response.status_code < 300 && !error.is_object()) {
        return AiResult<Json>::ok(std::move(reply));
    }
    std::string message = error["message"].as_string().value_or("The AI call failed.");
    if (from_openrouter) {
        // OpenRouter can report an error in a 200 reply. Its code is then the real status.
        double status = error["code"].as_number().value_or(response.status_code);
        return AiResult<Json>::err({openrouter_error_code(status), "OpenRouter: " + message});
    }
    return AiResult<Json>::err({error["code"].as_string().value_or("upstream_error"), message});
}

}  // namespace detail

class Ai {
public:
    /// Calls OpenRouter directly with your own key. These calls cost no energy.
    Ai openrouter(std::string api_key) const {
        Ai ai;
        ai.openrouter_key_ = std::move(api_key);
        return ai;
    }

    AiResult<ChatReply> chat(const ChatRequest& request) {
        auto reply = post("chat/completions", detail::chat_body(request));
        return reply.is_ok() ? detail::parse_chat_reply(std::move(reply.unwrap()))
                             : AiResult<ChatReply>::err(reply.unwrap_err());
    }
    AiResult<EmbedReply> embed(const EmbedRequest& request) {
        auto reply = post("embeddings", detail::embed_body(request));
        return reply.is_ok() ? detail::parse_embed_reply(std::move(reply.unwrap()))
                             : AiResult<EmbedReply>::err(reply.unwrap_err());
    }

private:
    HttpClient http_;
    std::optional<std::string> openrouter_key_;

    AiResult<Json> post(const std::string& path, const Json& body) {
        auto response = http_.send(detail::make_request(path, body, openrouter_key_));
        if (!response.is_ok()) return AiResult<Json>::err(detail::upstream_error(response.error()));
        return detail::parse_response(response.value(), openrouter_key_.has_value());
    }
};

}  // namespace ai
}  // namespace SpacetimeDB

#endif  // SPACETIMEDB_AI_H
