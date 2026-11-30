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

#include <optional>
#include <string>
#include <vector>

#include "spacetimedb/ai_wire.h"
#include "spacetimedb/http.h"

namespace SpacetimeDB {
namespace ai {

/// Model calls. Access it through `ctx.ai`.
class Ai {
public:
    AiResult<ChatReply> chat(const ChatRequest& request, const std::optional<OwnKey>& key = std::nullopt) {
        auto reply = call("/chat/completions", detail::chat_body(request), key);
        if (!reply.is_ok()) return reply.error();
        return detail::parse_chat_reply(reply.value());
    }

    AiResult<EmbedReply> embed(const EmbedRequest& request, const std::optional<OwnKey>& key = std::nullopt) {
        auto reply = call("/embeddings", detail::embed_body(request), key);
        if (!reply.is_ok()) return reply.error();
        return detail::parse_embed_reply(reply.value());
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
        return detail::error_from_reply(response.status_code, reply ? *reply : Json());
    }
};

}  // namespace ai
}  // namespace SpacetimeDB

#endif  // SPACETIMEDB_AI_H
