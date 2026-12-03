#ifndef SPACETIMEDB_AI_H
#define SPACETIMEDB_AI_H

/**
 * @file ai.h
 * @brief Model calls from procedures: `ctx.ai.chat` and `ctx.ai.embed`.
 *
 * Requests go to the reserved address `https://ai.spacetime.internal/v1`, which the host
 * sends to the Spacetime AI gateway. `ctx.ai.openrouter(key)` sends them straight to OpenRouter
 * with the developer's own key instead.
 * Modules build without exceptions, so calls return an AiResult holding the reply or an AiError.
 * Like `ctx.http`, `ctx.ai` can't be used inside `with_tx`.
 */

#include <optional>
#include <string>
#include <utility>
#include <vector>

#include "spacetimedb/ai_wire.h"
#include "spacetimedb/http.h"

namespace SpacetimeDB {
namespace ai {

namespace detail {

/// Sends one call, without retrying. With `api_key`, it goes straight to OpenRouter.
inline AiResult<Json> send(HttpClient& http, const std::string& path, const Json& body,
                           const std::string* api_key) {
    std::vector<HttpHeader> headers{HttpHeader{"content-type", "application/json"}};
    if (api_key) headers.push_back(HttpHeader{"authorization", "Bearer " + *api_key, true});
    HttpRequest request{
        .uri = std::string(api_key ? "https://openrouter.ai/api/v1" : "https://ai.spacetime.internal/v1") + path,
        .method = HttpMethod::post(),
        .headers = std::move(headers),
        .body = HttpBody::from_string(body.dump()),
        .version = HttpVersion::Http11,
        // Longer than any ceiling; the host clamps it to its request-timeout ceiling.
        .timeout = TimeDuration::from_hours(24),
    };
    auto result = http.send(request);
    if (!result.is_ok()) {
        // A dropped connection, a call inside a transaction, or another failure to send.
        return AiError{"upstream_error", result.error()};
    }
    const auto& response = result.value();
    auto reply = Json::parse(response.body.to_string_utf8_lossy());
    if (response.status_code >= 200 && response.status_code < 300 && reply) return std::move(*reply);
    return error_from_reply(response.status_code, reply ? *reply : Json(), api_key != nullptr);
}

/// Marks the error, so an empty OpenRouter balance isn't mistaken for a Spacetime cap.
template <typename T>
AiResult<T> from_openrouter(AiResult<T> result) {
    if (result.is_ok()) return result;
    return AiError{result.error().code, "OpenRouter: " + result.error().message};
}

inline AiResult<ChatReply> chat(HttpClient& http, const ChatRequest& request, const std::string* api_key) {
    if (asks_for_stream(request.extra)) return AiError{"invalid_request", "Streamed replies aren't supported."};
    auto reply = send(http, "/chat/completions", chat_body(request), api_key);
    if (!reply.is_ok()) return reply.error();
    return parse_chat_reply(reply.value());
}

inline AiResult<EmbedReply> embed(HttpClient& http, const EmbedRequest& request, const std::string* api_key) {
    auto reply = send(http, "/embeddings", embed_body(request), api_key);
    if (!reply.is_ok()) return reply.error();
    return parse_embed_reply(reply.value());
}

}  // namespace detail

/// Calls OpenRouter straight with the developer's own key, instead of through the gateway.
/// Get one with `ctx.ai.openrouter(key)`.
class OpenRouter {
public:
    AiResult<ChatReply> chat(const ChatRequest& request) {
        return detail::from_openrouter(detail::chat(http_, request, &api_key_));
    }
    AiResult<EmbedReply> embed(const EmbedRequest& request) {
        return detail::from_openrouter(detail::embed(http_, request, &api_key_));
    }

private:
    friend class Ai;
    explicit OpenRouter(std::string api_key) : api_key_(std::move(api_key)) {}

    HttpClient http_;
    std::string api_key_;
};

/// Model calls. Access it through `ctx.ai`.
class Ai {
public:
    AiResult<ChatReply> chat(const ChatRequest& request) { return detail::chat(http_, request, nullptr); }
    AiResult<EmbedReply> embed(const EmbedRequest& request) { return detail::embed(http_, request, nullptr); }

    /// Calls OpenRouter straight with the developer's own key. Read the key from `ctx.env`.
    OpenRouter openrouter(std::string api_key) { return OpenRouter(std::move(api_key)); }

private:
    HttpClient http_;
};

}  // namespace ai
}  // namespace SpacetimeDB

#endif  // SPACETIMEDB_AI_H
