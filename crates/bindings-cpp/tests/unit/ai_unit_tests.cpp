#include "test_harness.h"

#include "spacetimedb/ai.h"

using namespace SpacetimeDB;
using namespace SpacetimeDB::ai;

static Json json(std::string_view text) { return Json::parse(text).value(); }

TEST_CASE(ai_request_has_only_the_fields_set) {
    ChatRequest request{.model = "a/b", .messages = {ChatMessage::user("hi")}};
    ASSERT_EQ(std::string(R"({"model":"a/b","messages":[{"role":"user","content":"hi"}]})"),
              ai::detail::chat_body(request).dump());
}

TEST_CASE(ai_request_carries_every_field) {
    ChatRequest request{
        .model = "a/b",
        .messages = {ChatMessage::tool_result("c1", "{}")},
        .temperature = 0.2,
        .max_completion_tokens = 10,
        .stop = {{"x"}},
        .seed = 7,
        .tools = {{Tool{.name = "f", .parameters = json(R"({"type":"object"})")}}},
        .tool_choice = ToolChoice::Name("f"),
        .response_format = json(R"({"type":"json_object"})"),
        .extra = json(R"({"top_p":0.5,"seed":8})"),
    };
    ASSERT_EQ(std::string(
                  R"({"model":"a/b","messages":[{"role":"tool","content":"{}","tool_call_id":"c1"}],)"
                  R"("temperature":0.2,"max_completion_tokens":10,"stop":["x"],"seed":8,)"
                  R"("tools":[{"type":"function","function":{"name":"f","parameters":{"type":"object"}}}],)"
                  R"("tool_choice":{"type":"function","function":{"name":"f"}},)"
                  R"("response_format":{"type":"json_object"},"top_p":0.5})"),
              ai::detail::chat_body(request).dump());
}

TEST_CASE(ai_tool_calls_go_back_into_the_conversation) {
    const std::string message =
        R"({"role":"assistant","content":null,"tool_calls":[)"
        R"({"id":"c1","type":"function","function":{"name":"f","arguments":"{\"a\":1}"}}]})";
    auto reply = ai::detail::parse_chat_reply(json(
        R"({"choices":[{"message":)" + message + R"(,"finish_reason":"tool_calls"}],)"
        R"("usage":{"prompt_tokens":3,"completion_tokens":4,"energy_tev":0.25}})")).unwrap();
    ASSERT_TRUE(!reply.text);
    ASSERT_EQ(std::string("tool_calls"), reply.finish_reason);
    ASSERT_TRUE(reply.usage.prompt_tokens == 3 && reply.usage.completion_tokens == 4);
    ASSERT_EQ(0.25, reply.usage.energy_tev);
    ASSERT_EQ(message, ai::detail::message_json(ChatMessage::from_reply(reply)).dump());
}

TEST_CASE(ai_embeddings_must_be_numbers) {
    EmbedRequest request{.model = "e/m", .input = {"a"}, .dimensions = 2};
    ASSERT_EQ(std::string(R"({"model":"e/m","input":["a"],"dimensions":2})"), ai::detail::embed_body(request).dump());

    auto reply = ai::detail::parse_embed_reply(
        json(R"({"data":[{"embedding":[0.5,1]}],"usage":{"prompt_tokens":2,"energy_tev":0.01}})")).unwrap();
    ASSERT_EQ((std::vector<float>{0.5f, 1.0f}), reply.embeddings.at(0));
    ASSERT_TRUE(reply.usage.prompt_tokens == 2 && reply.usage.energy_tev == 0.01);
    for (const char* bad : {"{}", R"({"data":[{}]})", R"({"data":[{"embedding":[0.5,null]}]})"}) {
        ASSERT_TRUE(ai::detail::parse_embed_reply(json(bad)).is_err());
    }
}

TEST_CASE(ai_billing_can_finish_after_the_reply) {
    auto chat = ai::detail::parse_chat_reply(
        json(R"({"choices":[{"message":{"content":"hi"}}],"usage":{"billing_pending":true}})")).unwrap();
    auto embed = ai::detail::parse_embed_reply(
        json(R"({"data":[{"embedding":[1]}],"usage":{"billing_pending":true}})")).unwrap();
    ASSERT_TRUE(chat.usage.billing_pending && embed.usage.billing_pending);
}

TEST_CASE(ai_errors_keep_their_code) {
    auto error = [](uint16_t status, const char* body) {
        HttpResponse response{status, HttpVersion::Http11, {}, HttpBody::from_string(body)};
        return ai::detail::parse_response(response, false).unwrap_err();
    };
    AiError refused = error(402, R"({"error":{"code":"insufficient_quota","message":"over the cap"}})");
    ASSERT_EQ(std::string("insufficient_quota"), refused.code);
    ASSERT_EQ(std::string("over the cap"), refused.message);
    ASSERT_EQ(std::string("upstream_error"), error(502, "<html>").code);
    ASSERT_TRUE(ai::detail::parse_chat_reply(Json()).is_err());

    auto negative = ai::detail::parse_chat_reply(
        json(R"({"choices":[{"message":{}}],"usage":{"prompt_tokens":-1,"completion_tokens":1e300}})")).unwrap();
    ASSERT_TRUE(negative.usage.prompt_tokens == 0 && negative.usage.completion_tokens == 0);
}

TEST_CASE(ai_own_key_goes_to_openrouter) {
    HttpRequest gateway = ai::detail::make_request("embeddings", Json(), std::nullopt);
    ASSERT_EQ(std::string("https://ai.spacetime.internal/v1/embeddings"), gateway.uri);
    ASSERT_TRUE(gateway.headers.empty());

    // An empty key must not send the call to the gateway, which charges energy.
    for (const std::string key : {"my-key", ""}) {
        HttpRequest request = ai::detail::make_request("embeddings", Json(), key);
        ASSERT_EQ(std::string("https://openrouter.ai/api/v1/embeddings"), request.uri);
        const auto& authorization = request.headers.at(0);
        ASSERT_EQ(std::string("authorization"), authorization.name);
        ASSERT_EQ("Bearer " + key, std::string(authorization.value.begin(), authorization.value.end()));
        ASSERT_TRUE(request.timeout.has_value());
    }
}

TEST_CASE(ai_openrouter_errors_have_our_codes) {
    auto error = [](uint16_t status, const char* body) {
        HttpResponse response{status, HttpVersion::Http11, {}, HttpBody::from_string(body)};
        return ai::detail::parse_response(response, true).unwrap_err();
    };
    AiError refused = error(401, R"({"error":{"code":401,"message":"no"}})");
    ASSERT_EQ(std::string("invalid_key"), refused.code);
    ASSERT_EQ(std::string("OpenRouter: no"), refused.message);
    ASSERT_EQ(std::string("rate_limit_exceeded"), error(200, R"({"error":{"code":429,"message":"x"}})").code);
    ASSERT_EQ(std::string("timeout"), error(504, "<html>").code);
}
