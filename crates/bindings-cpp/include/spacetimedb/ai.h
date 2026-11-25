#ifndef SPACETIMEDB_AI_H
#define SPACETIMEDB_AI_H

/**
 * @file ai.h
 * @brief Model calls from procedures: `ctx.ai.chat` and `ctx.ai.embed`.
 *
 * Requests go to the reserved address `https://ai.spacetime.internal/v1`, which the host
 * sends to the Spacetime AI gateway, or straight to a provider with the developer's own key.
 * Modules build without exceptions, so calls return an AiResult holding the reply or an AiError.
 * Like `ctx.http`, `ctx.ai` can't be used inside `with_tx`.
 */

#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <optional>
#include <string>
#include <string_view>
#include <utility>
#include <variant>
#include <vector>

#include "spacetimedb/http.h"

namespace SpacetimeDB {
namespace ai {

/// A JSON value. Objects keep their keys in insertion order.
class Json {
public:
    enum class Type { Null, Bool, Number, String, Array, Object };

    Json() = default;
    Json(std::nullptr_t) {}
    Json(bool b) : type_(Type::Bool), bool_(b) {}
    Json(double n) : type_(Type::Number), number_(n) {}
    Json(int n) : Json(static_cast<double>(n)) {}
    Json(int64_t n) : Json(static_cast<double>(n)) {}
    Json(uint32_t n) : Json(static_cast<double>(n)) {}
    Json(const char* s) : type_(Type::String), string_(s) {}
    Json(std::string s) : type_(Type::String), string_(std::move(s)) {}

    static Json array(std::vector<Json> items = {}) {
        Json j;
        j.type_ = Type::Array;
        j.array_ = std::move(items);
        return j;
    }
    static Json object(std::vector<std::pair<std::string, Json>> members = {}) {
        Json j;
        j.type_ = Type::Object;
        j.object_ = std::move(members);
        return j;
    }

    /// Parses JSON text. Returns nullopt if the text is not valid JSON.
    static std::optional<Json> parse(std::string_view text) {
        Parser p{text};
        auto value = p.value();
        p.skip_space();
        if (!value || p.pos != text.size()) return std::nullopt;
        return value;
    }

    Type type() const { return type_; }
    bool is_null() const { return type_ == Type::Null; }
    const std::string* as_string() const { return type_ == Type::String ? &string_ : nullptr; }
    std::optional<double> as_number() const {
        return type_ == Type::Number ? std::optional<double>(number_) : std::nullopt;
    }
    const std::vector<Json>* as_array() const { return type_ == Type::Array ? &array_ : nullptr; }

    /// The member named `key`, or nullptr if this isn't an object or has no such member.
    const Json* get(std::string_view key) const {
        if (type_ != Type::Object) return nullptr;
        for (const auto& [name, value] : object_) {
            if (name == key) return &value;
        }
        return nullptr;
    }

    /// Sets the member named `key`, replacing an existing one. Turns a null value into an object.
    void set(std::string key, Json value) {
        if (type_ == Type::Null) type_ = Type::Object;
        for (auto& [name, existing] : object_) {
            if (name == key) {
                existing = std::move(value);
                return;
            }
        }
        object_.emplace_back(std::move(key), std::move(value));
    }

    const std::vector<std::pair<std::string, Json>>& members() const { return object_; }

    std::string dump() const {
        std::string out;
        write(out);
        return out;
    }

private:
    Type type_ = Type::Null;
    bool bool_ = false;
    double number_ = 0;
    std::string string_;
    std::vector<Json> array_;
    std::vector<std::pair<std::string, Json>> object_;

    static void write_string(std::string& out, const std::string& s) {
        out += '"';
        for (unsigned char c : s) {
            switch (c) {
                case '"': out += "\\\""; break;
                case '\\': out += "\\\\"; break;
                case '\n': out += "\\n"; break;
                case '\r': out += "\\r"; break;
                case '\t': out += "\\t"; break;
                default:
                    if (c < 0x20) {
                        char buf[8];
                        std::snprintf(buf, sizeof buf, "\\u%04x", c);
                        out += buf;
                    } else {
                        out += static_cast<char>(c);
                    }
            }
        }
        out += '"';
    }

    void write(std::string& out) const {
        switch (type_) {
            case Type::Null: out += "null"; break;
            case Type::Bool: out += bool_ ? "true" : "false"; break;
            case Type::Number: {
                char buf[32];
                if (!std::isfinite(number_)) {
                    out += "null";
                } else if (number_ == std::floor(number_) && std::fabs(number_) < 1e15) {
                    std::snprintf(buf, sizeof buf, "%lld", static_cast<long long>(number_));
                    out += buf;
                } else {
                    std::snprintf(buf, sizeof buf, "%.17g", number_);
                    out += buf;
                }
                break;
            }
            case Type::String: write_string(out, string_); break;
            case Type::Array:
                out += '[';
                for (size_t i = 0; i < array_.size(); ++i) {
                    if (i) out += ',';
                    array_[i].write(out);
                }
                out += ']';
                break;
            case Type::Object:
                out += '{';
                for (size_t i = 0; i < object_.size(); ++i) {
                    if (i) out += ',';
                    write_string(out, object_[i].first);
                    out += ':';
                    object_[i].second.write(out);
                }
                out += '}';
                break;
        }
    }

    struct Parser {
        std::string_view s;
        size_t pos = 0;
        int depth = 0;

        void skip_space() {
            while (pos < s.size() && (s[pos] == ' ' || s[pos] == '\n' || s[pos] == '\r' || s[pos] == '\t')) ++pos;
        }
        bool literal(std::string_view word) {
            if (s.substr(pos, word.size()) != word) return false;
            pos += word.size();
            return true;
        }
        static void append_utf8(std::string& out, uint32_t cp) {
            if (cp < 0x80) {
                out += static_cast<char>(cp);
            } else if (cp < 0x800) {
                out += static_cast<char>(0xC0 | (cp >> 6));
                out += static_cast<char>(0x80 | (cp & 0x3F));
            } else if (cp < 0x10000) {
                out += static_cast<char>(0xE0 | (cp >> 12));
                out += static_cast<char>(0x80 | ((cp >> 6) & 0x3F));
                out += static_cast<char>(0x80 | (cp & 0x3F));
            } else {
                out += static_cast<char>(0xF0 | (cp >> 18));
                out += static_cast<char>(0x80 | ((cp >> 12) & 0x3F));
                out += static_cast<char>(0x80 | ((cp >> 6) & 0x3F));
                out += static_cast<char>(0x80 | (cp & 0x3F));
            }
        }
        std::optional<uint32_t> hex4() {
            if (pos + 4 > s.size()) return std::nullopt;
            uint32_t v = 0;
            for (int i = 0; i < 4; ++i) {
                char c = s[pos++];
                v <<= 4;
                if (c >= '0' && c <= '9') v |= c - '0';
                else if (c >= 'a' && c <= 'f') v |= c - 'a' + 10;
                else if (c >= 'A' && c <= 'F') v |= c - 'A' + 10;
                else return std::nullopt;
            }
            return v;
        }
        std::optional<std::string> string() {
            if (pos >= s.size() || s[pos] != '"') return std::nullopt;
            ++pos;
            std::string out;
            while (pos < s.size()) {
                char c = s[pos++];
                if (c == '"') return out;
                if (c != '\\') {
                    out += c;
                    continue;
                }
                if (pos >= s.size()) return std::nullopt;
                char e = s[pos++];
                switch (e) {
                    case '"': out += '"'; break;
                    case '\\': out += '\\'; break;
                    case '/': out += '/'; break;
                    case 'b': out += '\b'; break;
                    case 'f': out += '\f'; break;
                    case 'n': out += '\n'; break;
                    case 'r': out += '\r'; break;
                    case 't': out += '\t'; break;
                    case 'u': {
                        auto cp = hex4();
                        if (!cp) return std::nullopt;
                        uint32_t code = *cp;
                        if (code >= 0xD800 && code < 0xDC00 && literal("\\u")) {
                            auto low = hex4();
                            if (!low || *low < 0xDC00 || *low >= 0xE000) return std::nullopt;
                            code = 0x10000 + ((code - 0xD800) << 10) + (*low - 0xDC00);
                        }
                        append_utf8(out, code);
                        break;
                    }
                    default: return std::nullopt;
                }
            }
            return std::nullopt;
        }
        std::optional<Json> value() {
            if (++depth > 128) return std::nullopt;
            skip_space();
            std::optional<Json> result;
            if (pos >= s.size()) {
                result = std::nullopt;
            } else if (s[pos] == '{') {
                ++pos;
                Json obj = Json::object();
                skip_space();
                if (pos < s.size() && s[pos] == '}') {
                    ++pos;
                    result = std::move(obj);
                } else {
                    for (;;) {
                        skip_space();
                        auto key = string();
                        skip_space();
                        if (!key || pos >= s.size() || s[pos] != ':') break;
                        ++pos;
                        auto member = value();
                        if (!member) break;
                        obj.object_.emplace_back(std::move(*key), std::move(*member));
                        skip_space();
                        if (pos < s.size() && s[pos] == ',') { ++pos; continue; }
                        if (pos < s.size() && s[pos] == '}') { ++pos; result = std::move(obj); }
                        break;
                    }
                }
            } else if (s[pos] == '[') {
                ++pos;
                Json arr = Json::array();
                skip_space();
                if (pos < s.size() && s[pos] == ']') {
                    ++pos;
                    result = std::move(arr);
                } else {
                    for (;;) {
                        auto item = value();
                        if (!item) break;
                        arr.array_.push_back(std::move(*item));
                        skip_space();
                        if (pos < s.size() && s[pos] == ',') { ++pos; continue; }
                        if (pos < s.size() && s[pos] == ']') { ++pos; result = std::move(arr); }
                        break;
                    }
                }
            } else if (s[pos] == '"') {
                if (auto str = string()) result = Json(std::move(*str));
            } else if (literal("true")) {
                result = Json(true);
            } else if (literal("false")) {
                result = Json(false);
            } else if (literal("null")) {
                result = Json();
            } else {
                size_t start = pos;
                if (pos < s.size() && s[pos] == '-') ++pos;
                while (pos < s.size() && ((s[pos] >= '0' && s[pos] <= '9') || s[pos] == '.' || s[pos] == 'e' ||
                                          s[pos] == 'E' || s[pos] == '+' || s[pos] == '-')) ++pos;
                if (pos > start) {
                    std::string number(s.substr(start, pos - start));
                    char* end = nullptr;
                    double n = std::strtod(number.c_str(), &end);
                    if (end == number.c_str() + number.size()) result = Json(n);
                }
            }
            --depth;
            return result;
        }
    };
};

/// A refused or failed call. `code` is one of `not_enabled`, `insufficient_quota`,
/// `rate_limit_exceeded`, `invalid_request`, `timeout` or `upstream_error`.
struct AiError {
    std::string code;
    std::string message;
};

/// The reply of a call, or the AiError it failed with.
template <typename T>
class AiResult {
public:
    AiResult(T value) : value_(std::move(value)) {}
    AiResult(AiError error) : value_(std::move(error)) {}

    bool is_ok() const { return value_.index() == 0; }
    const T& value() const { return std::get<0>(value_); }
    const AiError& error() const { return std::get<1>(value_); }

private:
    std::variant<T, AiError> value_;
};

enum class Role { System, User, Assistant, Tool };

struct ToolCall {
    std::string id;
    std::string name;
    /// The arguments as JSON text, as the model wrote them.
    std::string arguments;
};

struct ChatUsage {
    uint64_t prompt_tokens = 0;
    uint64_t completion_tokens = 0;
    /// The energy the call was charged, in TeV. Zero for calls made with the developer's own key.
    double energy_tev = 0;
};

struct ChatReply {
    std::optional<std::string> text;
    std::vector<ToolCall> tool_calls;
    std::string finish_reason;
    ChatUsage usage;
    /// The provider's whole reply.
    Json body;
};

struct ChatMessage {
    Role role = Role::User;
    /// Text, or nullopt for an assistant turn that only calls tools.
    std::optional<std::string> content;
    /// A list of content parts, such as images. Sent instead of `content` when set.
    std::optional<Json> parts;
    std::vector<ToolCall> tool_calls;
    std::optional<std::string> tool_call_id;

    static ChatMessage system(std::string text) { return {Role::System, std::move(text)}; }
    static ChatMessage user(std::string text) { return {Role::User, std::move(text)}; }
    static ChatMessage assistant(std::string text) { return {Role::Assistant, std::move(text)}; }
    /// The assistant turn of a reply, including its tool calls, to send back with the tool results.
    static ChatMessage from_reply(const ChatReply& reply) {
        ChatMessage m{Role::Assistant, reply.text};
        m.tool_calls = reply.tool_calls;
        return m;
    }
    /// The result of a tool call.
    static ChatMessage tool_result(std::string tool_call_id, std::string text) {
        ChatMessage m{Role::Tool, std::move(text)};
        m.tool_call_id = std::move(tool_call_id);
        return m;
    }
};

struct Tool {
    std::string name;
    std::optional<std::string> description;
    /// A JSON Schema for the arguments.
    Json parameters;
};

/// `auto`, `none`, `required`, or the name of one tool to call.
struct ToolChoice {
    std::string value;
    bool is_name = false;

    static ToolChoice Auto() { return {"auto", false}; }
    static ToolChoice None() { return {"none", false}; }
    static ToolChoice Required() { return {"required", false}; }
    static ToolChoice Named(std::string name) { return {std::move(name), true}; }
};

struct ChatRequest {
    std::string model;
    std::vector<ChatMessage> messages;
    std::optional<double> temperature;
    std::optional<uint32_t> max_completion_tokens;
    std::optional<std::vector<std::string>> stop;
    std::optional<int64_t> seed;
    std::optional<std::vector<Tool>> tools;
    std::optional<ToolChoice> tool_choice;
    std::optional<Json> response_format;
    /// Any other field the provider accepts, sent as is. Must be a JSON object.
    std::optional<Json> extra;
};

struct EmbedRequest {
    std::string model;
    std::vector<std::string> input;
    std::optional<uint32_t> dimensions;
    std::optional<Json> extra;
};

struct EmbedUsage {
    uint64_t prompt_tokens = 0;
    /// The energy the call was charged, in TeV. Zero for calls made with the developer's own key.
    double energy_tev = 0;
};

struct EmbedReply {
    std::vector<std::vector<float>> embeddings;
    EmbedUsage usage;
    Json body;
};

/// Sends the call straight to a provider with the developer's own key, instead of through the gateway.
/// `model` must then be the provider's own model name.
struct OwnKey {
    std::string base_url;
    std::string api_key;
};

/// Model calls. Access it through `ctx.ai`.
class Ai {
public:
    AiResult<ChatReply> chat(const ChatRequest& request, const std::optional<OwnKey>& key = std::nullopt) {
        auto reply = call("/chat/completions", chat_body(request), key);
        if (!reply.is_ok()) return reply.error();
        return parse_chat_reply(reply.value());
    }

    AiResult<EmbedReply> embed(const EmbedRequest& request, const std::optional<OwnKey>& key = std::nullopt) {
        Json body = Json::object();
        body.set("model", request.model);
        std::vector<Json> input;
        for (const auto& text : request.input) input.emplace_back(text);
        body.set("input", Json::array(std::move(input)));
        if (request.dimensions) body.set("dimensions", *request.dimensions);
        merge_extra(body, request.extra);

        auto result = call("/embeddings", body, key);
        if (!result.is_ok()) return result.error();
        const Json& reply = result.value();
        const auto* data = reply.get("data") ? reply.get("data")->as_array() : nullptr;
        if (!data) return bad_reply("no data");
        EmbedReply out;
        for (const auto& item : *data) {
            const auto* vector = item.get("embedding") ? item.get("embedding")->as_array() : nullptr;
            if (!vector) return bad_reply("no embedding");
            std::vector<float> embedding;
            embedding.reserve(vector->size());
            for (const auto& x : *vector) embedding.push_back(static_cast<float>(x.as_number().value_or(0)));
            out.embeddings.push_back(std::move(embedding));
        }
        out.usage = {usage_number(reply, "prompt_tokens"), energy_tev(reply)};
        out.body = reply;
        return out;
    }

private:
    static constexpr const char* GATEWAY_BASE_URL = "https://ai.spacetime.internal/v1";

    HttpClient http_;

    /// Sends one call. The gateway retries failed calls, so the library doesn't.
    AiResult<Json> call(const std::string& path, const Json& body, const std::optional<OwnKey>& key) {
        std::string base = GATEWAY_BASE_URL;
        if (key) {
            base = key->base_url;
            while (!base.empty() && base.back() == '/') base.pop_back();
        }
        std::vector<HttpHeader> headers{HttpHeader{"content-type", "application/json"}};
        if (key) headers.push_back(HttpHeader{"authorization", "Bearer " + key->api_key, true});
        HttpRequest request{
            .uri = base + path,
            .method = HttpMethod::post(),
            .headers = std::move(headers),
            .body = HttpBody::from_string(body.dump()),
            .version = HttpVersion::Http11,
            // Longer than any ceiling; the host clamps it to its request-timeout ceiling.
            .timeout = TimeDuration::from_hours(24),
        };
        auto result = http_.send(request);
        if (!result.is_ok()) {
            // A dropped connection, a call inside a transaction, or another failure to send.
            return AiError{"upstream_error", result.error()};
        }
        const auto& response = result.value();
        auto reply = Json::parse(response.body.to_string_utf8_lossy());
        if (response.status_code >= 200 && response.status_code < 300 && reply) return std::move(*reply);
        return error_from_reply(response.status_code, reply ? *reply : Json());
    }

    static AiError error_from_reply(uint16_t status, Json reply) {
        // Google's compatibility endpoint wraps the error in a one-element array.
        if (const auto* items = reply.as_array(); items && items->size() == 1) reply = (*items)[0];
        const Json* error = reply.get("error");
        const std::string* message = error && error->get("message") ? error->get("message")->as_string() : nullptr;
        const std::string* given = error && error->get("code") ? error->get("code")->as_string() : nullptr;
        static const char* const known[] = {"not_enabled", "insufficient_quota", "rate_limit_exceeded",
                                            "invalid_request", "timeout", "upstream_error"};
        std::string code;
        if (given) {
            for (const char* k : known) {
                if (*given == k) code = k;
            }
        }
        if (code.empty()) {
            code = status == 402                                                    ? "insufficient_quota"
                   : status == 408                                                  ? "timeout"
                   : status == 400 || status == 404 || status == 413 || status == 422 ? "invalid_request"
                   : status == 429                                                  ? "rate_limit_exceeded"
                                                                                    : "upstream_error";
        }
        return AiError{code, message ? *message : "The call failed."};
    }

    static Json chat_body(const ChatRequest& request) {
        Json body = Json::object();
        body.set("model", request.model);
        std::vector<Json> messages;
        for (const auto& m : request.messages) messages.push_back(to_wire(m));
        body.set("messages", Json::array(std::move(messages)));
        if (request.temperature) body.set("temperature", *request.temperature);
        if (request.max_completion_tokens) body.set("max_completion_tokens", *request.max_completion_tokens);
        if (request.stop) {
            std::vector<Json> stop;
            for (const auto& s : *request.stop) stop.emplace_back(s);
            body.set("stop", Json::array(std::move(stop)));
        }
        if (request.seed) body.set("seed", *request.seed);
        if (request.tools) {
            std::vector<Json> tools;
            for (const auto& t : *request.tools) {
                Json function = Json::object();
                function.set("name", t.name);
                if (t.description) function.set("description", *t.description);
                function.set("parameters", t.parameters);
                tools.push_back(Json::object({{"type", "function"}, {"function", std::move(function)}}));
            }
            body.set("tools", Json::array(std::move(tools)));
        }
        if (request.tool_choice) {
            if (request.tool_choice->is_name) {
                body.set("tool_choice",
                         Json::object({{"type", "function"},
                                       {"function", Json::object({{"name", request.tool_choice->value}})}}));
            } else {
                body.set("tool_choice", request.tool_choice->value);
            }
        }
        if (request.response_format) body.set("response_format", *request.response_format);
        merge_extra(body, request.extra);
        return body;
    }

    static Json to_wire(const ChatMessage& m) {
        static const char* const roles[] = {"system", "user", "assistant", "tool"};
        Json message = Json::object();
        message.set("role", roles[static_cast<int>(m.role)]);
        message.set("content", m.parts ? *m.parts : m.content ? Json(*m.content) : Json());
        if (!m.tool_calls.empty()) {
            std::vector<Json> calls;
            for (const auto& c : m.tool_calls) {
                calls.push_back(Json::object(
                    {{"id", c.id},
                     {"type", "function"},
                     {"function", Json::object({{"name", c.name}, {"arguments", c.arguments}})}}));
            }
            message.set("tool_calls", Json::array(std::move(calls)));
        }
        if (m.tool_call_id) message.set("tool_call_id", *m.tool_call_id);
        return message;
    }

    static AiResult<ChatReply> parse_chat_reply(const Json& body) {
        const auto* choices = body.get("choices") ? body.get("choices")->as_array() : nullptr;
        const Json* message = choices && !choices->empty() ? (*choices)[0].get("message") : nullptr;
        if (!message || message->type() != Json::Type::Object) return bad_reply("no choices");
        ChatReply reply;
        if (const Json* content = message->get("content"); content && content->as_string()) {
            reply.text = *content->as_string();
        }
        if (const Json* calls = message->get("tool_calls"); calls && calls->as_array()) {
            for (const auto& c : *calls->as_array()) {
                const Json* function = c.get("function");
                reply.tool_calls.push_back(ToolCall{
                    string_of(c.get("id")),
                    string_of(function ? function->get("name") : nullptr),
                    string_of(function ? function->get("arguments") : nullptr),
                });
            }
        }
        reply.finish_reason = string_of((*choices)[0].get("finish_reason"));
        reply.usage = {usage_number(body, "prompt_tokens"), usage_number(body, "completion_tokens"), energy_tev(body)};
        reply.body = body;
        return reply;
    }

    static void merge_extra(Json& body, const std::optional<Json>& extra) {
        if (!extra) return;
        for (const auto& [name, value] : extra->members()) body.set(name, value);
    }

    static std::string string_of(const Json* node) {
        return node && node->as_string() ? *node->as_string() : std::string();
    }

    static uint64_t usage_number(const Json& body, std::string_view name) {
        const Json* usage = body.get("usage");
        const Json* value = usage ? usage->get(name) : nullptr;
        return value ? static_cast<uint64_t>(value->as_number().value_or(0)) : 0;
    }

    /// The energy the gateway charged, which it puts in the reply's usage.
    static double energy_tev(const Json& body) {
        const Json* usage = body.get("usage");
        const Json* value = usage ? usage->get("energy_tev") : nullptr;
        return value ? value->as_number().value_or(0) : 0;
    }

    static AiError bad_reply(const std::string& what) {
        return AiError{"upstream_error", "The provider's reply could not be read: " + what + "."};
    }
};

}  // namespace ai
}  // namespace SpacetimeDB

#endif  // SPACETIMEDB_AI_H
