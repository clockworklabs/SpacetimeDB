#include "test_harness.h"
#include <fstream>

#include "spacetimedb/ai.h"

using namespace SpacetimeDB;
using namespace SpacetimeDB::ai;

static Json json(std::string_view text) { return Json::parse(text); }

TEST_CASE(ai_request_has_only_the_fields_set) {
    ChatRequest request{.model = "a/b", .messages = {ChatMessage::user("hi")}};
    ASSERT_EQ(std::string(R"({"model":"a/b","messages":[{"role":"user","content":"hi"}]})"),
              ai::detail::chat_body(request).dump());
}

TEST_CASE(ai_preserves_integer_seeds) {
    ChatRequest request{.model = "a/b", .seed = 9007199254740993LL};
    ASSERT_EQ(std::string(R"({"model":"a/b","messages":[],"seed":9007199254740993})"),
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
        json(R"({"choices":[{"message":{"content":"ok"}}],"usage":{"prompt_tokens":-1,"completion_tokens":1e300}})")).unwrap();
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

TEST_CASE(ai_direct_reply_size_limit) {
    HttpResponse response{200, HttpVersion::Http11, {}, HttpBody::from_string("{}")};
    response.body.bytes.resize(8 * 1024 * 1024 + 1, ' ');
    auto result = ai::detail::parse_response(response, true);
    ASSERT_EQ(std::string("upstream_error"), result.unwrap_err().code);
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

namespace {
std::string events;
size_t offset;
int opens;
int closes;
bool split;
bool json_response;
}

extern "C" Status procedure_http_request(const uint8_t*, size_t, const uint8_t*, size_t, BytesSource[2]) {
    throw std::runtime_error("Unexpected HTTP request");
}

extern "C" Status procedure_http_stream_open(const uint8_t*, size_t, const uint8_t* body, size_t len, BytesSource out[2]) {
    ASSERT_TRUE(json(std::string_view(reinterpret_cast<const char*>(body), len))["stream"] == true);
    ++opens;
    offset = 0;
    out[0] = BytesSource{1};
    out[1] = BytesSource{42};
    return Status{0};
}

extern "C" Status procedure_http_stream_read(uint32_t id, BytesSource* out) {
    ASSERT_EQ(42u, id);
    *out = BytesSource{offset < events.size() ? 2u : 0u};
    return Status{0};
}

extern "C" void procedure_http_stream_close(uint32_t id) {
    ASSERT_EQ(42u, id);
    ++closes;
}

std::vector<uint8_t> SpacetimeDB::Internal::ConsumeBytes(BytesSource source) {
    if (source.inner == 1) {
        wire::HttpResponse head{};
        head.code = 200;
        if (json_response) {
            std::string type = "Application/JSON; charset=utf-8";
            head.headers.entries.push_back({"content-type", {type.begin(), type.end()}});
        }
        bsatn::Writer writer;
        bsatn::serialize(writer, head);
        return writer.take_buffer();
    }
    ASSERT_EQ(2u, source.inner);
    auto start = offset;
    offset = split ? offset + 1 : events.size();
    return {events.begin() + start, events.begin() + offset};
}

TEST_CASE(ai_stream_cases) {
    std::ifstream file("/chat-stream.json");
    ASSERT_TRUE(file.good());
    auto fixtures = json(std::string(std::istreambuf_iterator<char>(file), {}));
    Ai ai;
    for (bool split_bytes : {false, true}) {
        split = split_bytes;
        for (const auto& test : fixtures) {
            events = ": ping\r\n\r\n";
            for (const auto& event : test["events"]) events += "data: " + event.get<std::string>() + "\r\n\r\n";
            auto opened = ai.chat_stream({});
            ASSERT_TRUE(opened.is_ok());
            auto stream = std::move(opened.unwrap());
            if (test.contains("text")) {
                auto fragment = stream.next();
                ASSERT_EQ(std::string("Hi 🌍"), fragment.unwrap().value());
                if (split) ASSERT_TRUE(offset < events.size());
            }
            auto answer = stream.reply();
            if (test.contains("error")) {
                ASSERT_TRUE(answer.is_err());
                ASSERT_EQ(test["error"].get<std::string>(), answer.unwrap_err().code);
            } else if (test.contains("text")) {
                const auto& reply = answer.unwrap();
                ASSERT_EQ(test["text"].get<std::string>(), reply.text.value());
                ASSERT_EQ(std::string("a"), reply.tool_calls.at(0).id);
                ASSERT_EQ(std::string("get"), reply.tool_calls.at(0).name);
                ASSERT_EQ(std::string("{}"), reply.tool_calls.at(0).arguments);
                ASSERT_EQ(2.0, reply.usage.energy_tev);
                ASSERT_TRUE(reply.usage.prompt_tokens == 3 && reply.usage.completion_tokens == 4);
            } else {
                ASSERT_TRUE(answer.unwrap().usage.billing_pending);
            }
        }
    }
}

TEST_CASE(ai_stream_limits_total_output_bytes) {
    split = false;
    json_response = false;
    auto opened = Ai{}.openrouter("mine").chat_stream({});
    auto& stream = opened.unwrap();
    // Feed one event at a time so the test fits in the module's 16 MiB memory.
    for (int i = 0; i < 32; ++i) {
        std::string args = R"({"x":"界"})";
        auto id = "界" + std::to_string(i);
        std::string name = "get";
        args.resize(256 * 1024 - 1 - id.size() - name.size(), ' ');
        Json tool = {{"index", i}, {"id", id}, {"function", {{"name", name}, {"arguments", args}}}};
        events = R"(data: {"choices":[{"delta":{"content":".","tool_calls":[)" + tool.dump() + "]}}]}\n\n";
        if (i == 0) {
            events = R"(data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"界0","function":{"name":"get"}}]}}]})"
                     "\n\n" + events;
        }
        offset = 0;
        ASSERT_EQ(std::string("."), stream.next().unwrap().value());
    }
    events = R"(data: {"choices":[{"delta":{"content":"."}}]})" "\n\n";
    offset = 0;
    ASSERT_EQ(std::string("upstream_error"), stream.next().unwrap_err().code);
}

TEST_CASE(ai_rejects_empty_or_failed_replies) {
    ASSERT_TRUE(ai::detail::parse_chat_reply(json(R"({"choices":[{"message":{}}]})")).is_err());
    ASSERT_TRUE(ai::detail::parse_chat_reply(json(R"({"choices":[{"message":{"content":"partial"},"finish_reason":"error"}]})")).is_err());
    ASSERT_TRUE(ai::detail::parse_embed_reply(json(R"({"data":[]})")).is_err());
    ASSERT_TRUE(ai::detail::parse_embed_reply(json(R"({"data":[{"embedding":[]}]})")).is_err());
}

TEST_CASE(ai_handles_missing_fields_and_malformed_json) {
    using ai::detail::field;
    using ai::detail::parse_json;
    const auto object = parse_json(R"({"text":"\ud83c\udf0d"})");
    ASSERT_EQ(std::string("🌍"), field(object, "text").get<std::string>());
    ASSERT_TRUE(field(field(object, "missing"), "nested").is_null());
    for (auto bad : {"", "{", "[1,]", "true false", "1e999", R"("\ud83dx")", R"("\ude00")"}) {
        ASSERT_TRUE(parse_json(bad).is_null());
    }
}

TEST_CASE(ai_limits_reply_depth) {
    auto nested = [](int depth) { return std::string(depth, '[') + std::string(depth, ']'); };
    ASSERT_TRUE(ai::detail::parse_json(nested(32)).is_array());
    ASSERT_TRUE(ai::detail::parse_json(nested(33)).is_null());
}

TEST_CASE(ai_rejects_invalid_utf8) {
    for (auto bytes : {"\x80", "\xc0\xaf", "\xe0\x80\x80", "\xed\xa0\x80", "\xf4\x90\x80\x80", "\xe2\x82"}) {
        ASSERT_TRUE(ai::detail::parse_json(std::string("\"") + bytes + "\"").is_null());
    }
}

TEST_CASE(ai_rejects_wrong_json_types_without_trapping) {
    for (auto bad : {"42", "null", R"({"choices":[1]})", R"({"choices":[{"message":{"content":7}}]})",
                     R"({"choices":[{"message":{"tool_calls":[{"function":false}]}}]})"}) {
        ASSERT_TRUE(ai::detail::parse_chat_reply(json(bad)).is_err());
    }
    events = "data: {\"choices\":[{\"delta\":{\"tool_calls\":[null]}}]}\n\n";
    json_response = false;
    auto opened = Ai{}.chat_stream({});
    ASSERT_TRUE(opened.unwrap().next().is_err());
}

TEST_CASE(ai_stream_closes_once) {
    static_assert(!std::is_copy_constructible_v<ChatStream>);
    auto before = closes;
    {
        auto opened = Ai{}.chat_stream({});
        auto stream = std::move(opened.unwrap());
        stream.close();
        ASSERT_TRUE(stream.reply().is_err());
    }
    ASSERT_EQ(before + 1, closes);
}

TEST_CASE(ai_invalid_options_fail_before_sending) {
    auto before = opens;
    for (auto extra : {json(R"({"stream":true})"), json(R"({"n":2})"),
                       json(R"({"tool_choice":"required","tools":[]})"),
                       json(R"({"tool_choice":"required","tools":[{"type":"function","function":{"name":" "}}]})"),
                       json(R"({"tool_choice":{"type":"function","function":{"name":"set"}},"tools":[{"type":"function","function":{"name":"get"}}]})")}) {
        ChatRequest request{.extra = extra};
        ASSERT_EQ(std::string("invalid_request"), Ai{}.chat(request).unwrap_err().code);
        auto result = Ai{}.openrouter("mine").chat_stream(request);
        ASSERT_EQ(std::string("invalid_request"), result.unwrap_err().code);
    }
    EmbedRequest base64{.extra = json(R"({"encoding_format":"base64"})")};
    ASSERT_EQ(std::string("invalid_request"), Ai{}.embed(base64).unwrap_err().code);
    ASSERT_EQ(before, opens);
}

TEST_CASE(ai_direct_stream_reports_json_errors) {
    events = R"({"error":{"code":429,"message":"slow down"}})";
    json_response = true;
    auto result = Ai{}.openrouter("mine").chat_stream({});
    json_response = false;
    ASSERT_TRUE(result.is_err());
    ASSERT_EQ(std::string("rate_limit_exceeded"), result.unwrap_err().code);
}
