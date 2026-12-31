#ifndef SPACETIMEDB_AI_H
#define SPACETIMEDB_AI_H

#include <cstdint>
#include <map>
#include <optional>
#include <string>
#include <utility>
#include <vector>

#include "spacetimedb/bsatn/result.h"
#include "spacetimedb/http.h"
#include "spacetimedb/third_party/nlohmann/json.hpp"

namespace SpacetimeDB {
using Json = nlohmann::ordered_json;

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

struct ChatResponse {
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
    static ChatMessage from_response(const ChatResponse& response) {
        return {.role = Role::Assistant, .content = response.text, .tool_calls = response.tool_calls};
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

struct EmbedResponse {
    std::vector<std::vector<float>> embeddings{};
    EmbedUsage usage;
    Json body{};
};

namespace detail {

inline AiError upstream_error(std::string message) { return {"upstream_error", std::move(message)}; }

// Wasm modules have exceptions disabled. Invalid provider data must return an error.
inline Json parse_json(std::string_view text) {
    bool too_deep = false;
    auto result = Json::parse(text, [&](int depth, Json::parse_event_t, Json&) {
        if (depth >= 32) too_deep = true;
        return !too_deep;
    }, false);
    return too_deep || result.is_discarded() ? Json() : std::move(result);
}

inline const Json& field(const Json& object, const char* key) {
    static const Json missing;
    auto it = object.find(key);
    return it == object.end() ? missing : *it;
}

inline std::optional<std::string> text(const Json& value) {
    if (auto str = value.get_ptr<const std::string*>()) return *str;
    return std::nullopt;
}

inline double number(const Json& value, double fallback = 0) {
    return value.is_number() ? value.get<double>() : fallback;
}

template <typename T>
void set_if(Json& object, const char* key, const std::optional<T>& value) {
    if (value) object[key] = *value;
}

inline Json message_json(const ChatMessage& message) {
    static const char* const roles[] = {"system", "user", "assistant", "tool"};
    Json json = {{"role", roles[static_cast<int>(message.role)]},
                 {"content", message.parts ? *message.parts : message.content ? Json(*message.content) : Json()}};
    for (const auto& call : message.tool_calls) {
        json["tool_calls"].push_back({{"id", call.id}, {"type", "function"},
                                      {"function", {{"name", call.name}, {"arguments", call.arguments}}}});
    }
    set_if(json, "tool_call_id", message.tool_call_id);
    return json;
}

inline Json chat_body(const ChatRequest& request) {
    Json body = {{"model", request.model}, {"messages", Json::array()}};
    for (const auto& message : request.messages) body["messages"].push_back(message_json(message));
    set_if(body, "temperature", request.temperature);
    set_if(body, "max_completion_tokens", request.max_completion_tokens);
    set_if(body, "stop", request.stop);
    set_if(body, "seed", request.seed);
    if (request.tools) {
        body["tools"] = Json::array();
        for (const auto& tool : *request.tools) {
            Json function = {{"name", tool.name}, {"parameters", tool.parameters}};
            set_if(function, "description", tool.description);
            body["tools"].push_back({{"type", "function"}, {"function", std::move(function)}});
        }
    }
    if (const auto& choice = request.tool_choice) {
        body["tool_choice"] = choice->is_name ? Json{{"type", "function"}, {"function", {{"name", choice->value}}}}
                                              : Json(choice->value);
    }
    set_if(body, "response_format", request.response_format);
    if (request.extra && request.extra->is_object()) body.update(*request.extra);
    return body;
}

inline Json embed_body(const EmbedRequest& request) {
    Json body = {{"model", request.model}, {"input", request.input}};
    set_if(body, "dimensions", request.dimensions);
    if (request.extra && request.extra->is_object()) body.update(*request.extra);
    return body;
}

inline uint64_t token_count(const Json& value) {
    double count = number(value);
    return count > 0 && count < 1e18 ? static_cast<uint64_t>(count) : 0;
}

inline ChatUsage chat_usage(const Json& body, ChatUsage previous = {}) {
    const auto& fields = field(body, "usage");
    if (auto& v = field(fields, "prompt_tokens"); !v.is_null()) previous.prompt_tokens = token_count(v);
    if (auto& v = field(fields, "completion_tokens"); !v.is_null()) previous.completion_tokens = token_count(v);
    if (auto& v = field(fields, "energy_tev"); !v.is_null()) previous.energy_tev = number(v);
    if (auto& v = field(fields, "billing_pending"); !v.is_null()) previous.billing_pending = v == true;
    return previous;
}

inline AiResult<ChatResponse> parse_chat_response(Json body) {
    const auto& choices = field(body, "choices");
    if (!choices.is_array() || choices.empty() || !field(choices.front(), "message").is_object()) {
        return AiResult<ChatResponse>::err(upstream_error("The provider returned no message."));
    }
    const auto& choice = choices.front();
    const auto& message = field(choice, "message");
    ChatResponse reply{
        .text = text(field(message, "content")),
        .finish_reason = text(field(choice, "finish_reason")).value_or(""),
        .usage = chat_usage(body),
    };
    for (const auto& call : field(message, "tool_calls")) {
        const auto& function = field(call, "function");
        reply.tool_calls.push_back({text(field(call, "id")).value_or(""),
                                    text(field(function, "name")).value_or(""),
                                    text(field(function, "arguments")).value_or("")});
    }
    reply.body = std::move(body);
    return AiResult<ChatResponse>::ok(std::move(reply));
}

inline AiResult<EmbedResponse> parse_embed_response(Json body) {
    auto error = AiResult<EmbedResponse>::err(upstream_error("The provider returned no embeddings."));
    const auto& data = field(body, "data");
    if (!data.is_array()) return error;
    auto usage = chat_usage(body);
    EmbedResponse reply{.usage = {usage.prompt_tokens, usage.energy_tev, usage.billing_pending}};
    for (const auto& item : data) {
        const auto& values = field(item, "embedding");
        if (!values.is_array()) return error;
        std::vector<float> embedding;
        for (const auto& value : values) {
            if (!value.is_number()) return error;
            embedding.push_back(value.get<float>());
        }
        reply.embeddings.push_back(std::move(embedding));
    }
    reply.body = std::move(body);
    return AiResult<EmbedResponse>::ok(std::move(reply));
}

/// `openrouter_key` is set for calls that go directly to OpenRouter.
inline HttpRequest make_request(const std::string& path, const Json& body,
                                const std::optional<std::string>& openrouter_key) {
    HttpRequest request;
    request.uri = "https://ai.spacetime.internal/v1/" + path;
    request.method = HttpMethod::post();
    request.body = HttpBody::from_string(body.dump(-1, ' ', false, Json::error_handler_t::replace));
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

inline AiError reply_error(const Json& error, uint16_t status_code, bool from_openrouter) {
    std::string message = text(field(error, "message")).value_or("The AI call failed.");
    if (from_openrouter) {
        // OpenRouter can report an error in a 200 reply. Its code is then the real status.
        double status = number(field(error, "code"), status_code);
        return {openrouter_error_code(status), "OpenRouter: " + message};
    }
    return {text(field(error, "code")).value_or("upstream_error"), message};
}

inline AiResult<Json> parse_response(const HttpResponse& response, bool from_openrouter) {
    Json reply = parse_json(response.body.to_string_utf8_lossy());
    const Json& error = field(reply, "error");
    if (response.status_code >= 200 && response.status_code < 300 && reply.is_object() && error.is_null()) {
        return AiResult<Json>::ok(std::move(reply));
    }
    return AiResult<Json>::err(reply_error(error, response.status_code, from_openrouter));
}

inline std::optional<AiError> check_options(const Json& body) {
    if (body.contains("stream")) return AiError{"invalid_request", "Use chat_stream to stream a reply."};
    return std::nullopt;
}

}  // namespace detail

/// Closing the stream stops reads. The gateway can still charge for a completed call.
class ChatStream {
    HttpStream stream_;
    bool from_openrouter_ = false;
    bool done_ = false;
    std::map<uint64_t, ToolCall> tools_;
    std::string pending_;
    ChatResponse reply_;
    using Next = AiResult<std::optional<std::string>>;

    Next fail(AiError error) {
        close();
        return Next::err(std::move(error));
    }

    // Join the data fields in one server-sent event and skip comments.
    static std::string event_data(std::string_view event) {
        std::string data;
        while (!event.empty()) {
            auto end = event.find('\n');
            auto line = event.substr(0, end);
            if (line.starts_with("data:")) {
                line.remove_prefix(5);
                while (!line.empty() && line.front() == ' ') line.remove_prefix(1);
                if (!data.empty()) data += '\n';
                data += line;
            }
            if (end == std::string_view::npos) break;
            event.remove_prefix(end + 1);
        }
        return data;
    }

public:
    ChatStream() = default;
    ChatStream(HttpStream stream, bool from_openrouter)
        : stream_(std::move(stream)), from_openrouter_(from_openrouter) {}

    void close() {
        pending_.clear();
        stream_.close();
    }

    /// Return the next text fragment or std::nullopt when the reply is complete.
    Next next() {
        while (!done_) {
            auto end = pending_.find("\n\n");
            if (end == std::string::npos) {
                auto chunk = stream_.read();
                if (!chunk.is_ok()) return fail(detail::upstream_error(chunk.error()));
                if (chunk.value().empty()) return fail(detail::upstream_error("Incomplete chat stream."));
                for (auto byte : chunk.value()) {
                    if (byte != '\r') pending_ += static_cast<char>(byte);
                }
                continue;
            }
            auto data = event_data(std::string_view(pending_).substr(0, end));
            pending_.erase(0, end + 2);
            if (data.empty()) continue;
            if (data == "[DONE]") {
                for (auto& [index, call] : tools_) reply_.tool_calls.push_back(std::move(call));
                done_ = true;
                close();
                break;
            }
            reply_.body = detail::parse_json(data);
            const auto& chunk = reply_.body;
            using detail::field;
            if (!chunk.is_object()) return fail(detail::upstream_error("Invalid chat event."));
            if (const auto& error = field(chunk, "error"); !error.is_null())
                return fail(detail::reply_error(error, 502, from_openrouter_));
            reply_.usage = detail::chat_usage(chunk, reply_.usage);
            const auto& choices = field(chunk, "choices");
            if (!choices.is_array() || choices.empty()) continue;
            const auto& choice = choices.front();
            if (auto reason = detail::text(field(choice, "finish_reason"))) reply_.finish_reason = std::move(*reason);
            const auto& delta = field(choice, "delta");
            for (const auto& part : field(delta, "tool_calls")) {
                auto& call = tools_[detail::token_count(field(part, "index"))];
                const auto& function = field(part, "function");
                if (call.id.empty()) call.id = detail::text(field(part, "id")).value_or("");
                if (call.name.empty()) call.name = detail::text(field(function, "name")).value_or("");
                call.arguments += detail::text(field(function, "arguments")).value_or("");
            }
            auto text = detail::text(field(delta, "content"));
            if (text && !text->empty()) {
                if (!reply_.text) reply_.text.emplace();
                *reply_.text += *text;
                return Next::ok(std::move(text));
            }
        }
        return Next::ok(std::nullopt);
    }

    /// Drain the remaining events and consume the assembled response.
    AiResult<ChatResponse> response() {
        while (!done_) {
            auto result = next();
            if (result.is_err()) return AiResult<ChatResponse>::err(result.unwrap_err());
        }
        done_ = false;
        return AiResult<ChatResponse>::ok(std::move(reply_));
    }
};

class Ai {
public:
    /// Calls OpenRouter directly with your own key. These calls cost no energy.
    Ai openrouter(std::string api_key) const {
        Ai ai;
        ai.openrouter_key_ = std::move(api_key);
        return ai;
    }

    AiResult<ChatResponse> chat(const ChatRequest& request) {
        auto body = detail::chat_body(request);
        if (auto error = detail::check_options(body)) return AiResult<ChatResponse>::err(*error);
        auto reply = post("chat/completions", body);
        return reply.is_ok() ? detail::parse_chat_response(std::move(reply.unwrap()))
                             : AiResult<ChatResponse>::err(reply.unwrap_err());
    }
    AiResult<ChatStream> chat_stream(const ChatRequest& request) {
        using Result = AiResult<ChatStream>;
        auto body = detail::chat_body(request);
        if (auto error = detail::check_options(body)) return Result::err(*error);
        body["stream"] = true;
        auto opened = http_.send_streaming(detail::make_request("chat/completions", body, openrouter_key_));
        if (!opened.is_ok()) return Result::err(detail::upstream_error(opened.error()));
        auto& stream = opened.value();
        const auto& response = stream.response;
        if (response.status_code < 200 || response.status_code >= 300) {
            std::string bytes;
            for (;;) {
                auto chunk = stream.read();
                if (!chunk.is_ok()) return Result::err(detail::upstream_error(chunk.error()));
                if (chunk.value().empty()) break;
                bytes.append(chunk.value().begin(), chunk.value().end());
            }
            auto reply = detail::parse_json(bytes);
            return Result::err(detail::reply_error(detail::field(reply, "error"), response.status_code, openrouter_key_.has_value()));
        }
        return Result::ok(ChatStream(std::move(stream), openrouter_key_.has_value()));
    }

    AiResult<EmbedResponse> embed(const EmbedRequest& request) {
        auto body = detail::embed_body(request);
        auto reply = post("embeddings", body);
        return reply.is_ok() ? detail::parse_embed_response(std::move(reply.unwrap()))
                             : AiResult<EmbedResponse>::err(reply.unwrap_err());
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
