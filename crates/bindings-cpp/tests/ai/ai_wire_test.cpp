// Tests for ai_wire.h: the JSON value `ctx.ai` uses, and how requests and replies map to JSON.
// Run with run-ai-tests.sh or run-ai-tests.ps1.

#include <cstdio>
#include <string>

#include "spacetimedb/ai_wire.h"

using namespace SpacetimeDB::ai;

static int failures = 0;

#define CHECK(cond)                                                     \
    do {                                                                \
        if (!(cond)) {                                                  \
            std::printf("FAIL %s:%d: %s\n", __FILE__, __LINE__, #cond); \
            ++failures;                                                 \
        }                                                               \
    } while (0)

#define CHECK_EQ(actual, expected)                                                               \
    do {                                                                                         \
        auto a_ = (actual);                                                                      \
        auto e_ = (expected);                                                                    \
        if (!(a_ == e_)) {                                                                       \
            std::printf("FAIL %s:%d: %s\n  got:  %s\n  want: %s\n", __FILE__, __LINE__, #actual, \
                        std::string(a_).c_str(), std::string(e_).c_str());                        \
            ++failures;                                                                          \
        }                                                                                        \
    } while (0)

/// Parses and writes back, or "<invalid>".
static std::string round_trip(std::string_view text) {
    auto json = Json::parse(text);
    return json ? json->dump() : "<invalid>";
}

static void json_round_trips() {
    CHECK_EQ(round_trip(R"({"b":1,"a":[true,false,null],"c":{"d":"e"}})"),
             R"({"b":1,"a":[true,false,null],"c":{"d":"e"}})");
    CHECK_EQ(round_trip(" \n\t[ 1 , 2 ]\r\n "), "[1,2]");
    CHECK_EQ(round_trip("{}"), "{}");
    CHECK_EQ(round_trip("[]"), "[]");
    CHECK_EQ(round_trip(R"("")"), R"("")");
}

static void json_strings() {
    CHECK_EQ(round_trip(R"("a\"b\\c\/d\n\r\t")"), R"("a\"b\\c/d\n\r\t")");
    CHECK_EQ(round_trip(R"("\b\f")"), R"("\u0008\u000c")");
    // \u escapes become UTF-8, including a surrogate pair.
    CHECK_EQ(*Json::parse(R"("\u00e9")")->as_string(), "\xC3\xA9");
    CHECK_EQ(*Json::parse(R"("\u20AC")")->as_string(), "\xE2\x82\xAC");
    CHECK_EQ(*Json::parse(R"("\ud83d\ude00")")->as_string(), "\xF0\x9F\x98\x80");
    // A surrogate without its pair becomes U+FFFD, so the text stays valid UTF-8.
    CHECK_EQ(*Json::parse(R"("\ud83dx")")->as_string(), "\xEF\xBF\xBDx");
    CHECK_EQ(*Json::parse(R"("\ude00")")->as_string(), "\xEF\xBF\xBD");
    CHECK_EQ(*Json::parse(R"("\ud83d\u0041")")->as_string(), "\xEF\xBF\xBD" "A");
    CHECK(!Json::parse(R"("\ud83d\uZZZZ")"));
    // UTF-8 passes through unchanged.
    CHECK_EQ(round_trip("\"caf\xC3\xA9\""), "\"caf\xC3\xA9\"");
    // Control characters are escaped on the way out.
    CHECK_EQ(Json(std::string("a\x01")).dump(), R"("a\u0001")");
}

static void json_numbers() {
    CHECK_EQ(round_trip("[0,-1,2.5,-0.125,1e3,1E-2,123456789012]"), "[0,-1,2.5,-0.125,1000,0.01,123456789012]");
    CHECK_EQ(Json(0.1).dump(), "0.10000000000000001");
    CHECK_EQ(Json(1e20).dump(), "1e+20");
    CHECK_EQ(round_trip("1e999"), "null");  // Infinity has no JSON form.
    CHECK(Json::parse("3")->as_number() == 3.0);
    CHECK(!Json::parse("\"3\"")->as_number());
}

static void json_refuses_bad_text() {
    for (const char* bad : {"", "{", "[1,]", "{\"a\":}", "{\"a\" 1}", "{a:1}", "\"open", "\"bad \\q escape\"",
                            "\"\\u12\"", "tru", "nul", "1 2", "[1] x", "-", "1.2.3", "--1",
                            "{\"a\":1,}", "[", "]"}) {
        if (Json::parse(bad)) {
            std::printf("FAIL accepted bad JSON: %s\n", bad);
            ++failures;
        }
    }
}

static void json_nesting_limit() {
    std::string ok(128, '[');
    ok += std::string(128, ']');
    CHECK(Json::parse(ok).has_value());
    std::string deep(129, '[');
    deep += std::string(129, ']');
    CHECK(!Json::parse(deep).has_value());
}

static void json_objects() {
    Json obj = Json::object();
    obj.set("z", 1);
    obj.set("a", 2);
    obj.set("z", 3);  // Replaces in place.
    CHECK_EQ(obj.dump(), R"({"z":3,"a":2})");
    CHECK(obj.get("a")->as_number() == 2.0);
    CHECK(obj.get("missing") == nullptr);
    CHECK(Json(1).get("a") == nullptr);
    Json fresh;
    fresh.set("k", "v");  // A null value becomes an object.
    CHECK_EQ(fresh.dump(), R"({"k":"v"})");
}

static void chat_body_has_only_the_fields_given() {
    ChatRequest request{.model = "a/b", .messages = {ChatMessage::system("s"), ChatMessage::user("u")}};
    CHECK_EQ(detail::chat_body(request).dump(),
             R"({"model":"a/b","messages":[{"role":"system","content":"s"},{"role":"user","content":"u"}]})");
}

static void chat_body_carries_tools_options_and_extra() {
    ChatRequest request{.model = "a/b", .messages = {ChatMessage::tool_result("call_1", "{}")}};
    request.temperature = 0.5;
    request.max_completion_tokens = 10;
    request.stop = std::vector<std::string>{"x"};
    request.seed = 7;
    request.tools = std::vector<Tool>{Tool{"f", std::nullopt, *Json::parse(R"({"type":"object"})")}};
    request.tool_choice = ToolChoice::Named("f");
    request.extra = Json::parse(R"({"top_p":0.5})");
    CHECK_EQ(detail::chat_body(request).dump(),
             R"({"model":"a/b","messages":[{"role":"tool","content":"{}","tool_call_id":"call_1"}],)"
             R"("temperature":0.5,"max_completion_tokens":10,"stop":["x"],"seed":7,)"
             R"("tools":[{"type":"function","function":{"name":"f","parameters":{"type":"object"}}}],)"
             R"("tool_choice":{"type":"function","function":{"name":"f"}},"top_p":0.5})");
}

static void chat_reply_reads_text_tool_calls_and_energy() {
    auto body = Json::parse(R"({"choices":[{"message":{"content":null,"tool_calls":[
        {"id":"c1","type":"function","function":{"name":"f","arguments":"{\"a\":1}"}}]},
        "finish_reason":"tool_calls"}],"usage":{"prompt_tokens":3,"completion_tokens":4,"energy_tev":0.25}})");
    auto reply = detail::parse_chat_reply(*body);
    CHECK(reply.is_ok());
    const auto& r = reply.value();
    CHECK(!r.text.has_value());
    CHECK_EQ(r.finish_reason, "tool_calls");
    CHECK(r.tool_calls.size() == 1);
    CHECK_EQ(r.tool_calls[0].arguments, R"({"a":1})");
    CHECK(r.usage.prompt_tokens == 3 && r.usage.completion_tokens == 4);
    CHECK(r.usage.energy_tev == 0.25);

    // The reply goes back into the conversation as an assistant message.
    ChatRequest next{.model = "a/b", .messages = {ChatMessage::from_reply(r)}};
    CHECK_EQ((*detail::chat_body(next).get("messages")->as_array())[0].dump(),
             R"({"role":"assistant","content":null,"tool_calls":[{"id":"c1","type":"function",)"
             R"("function":{"name":"f","arguments":"{\"a\":1}"}}]})");

    auto own = detail::parse_chat_reply(*Json::parse(R"({"choices":[{"message":{"content":"hi"}}]})"));
    CHECK(own.is_ok() && *own.value().text == "hi" && own.value().usage.energy_tev == 0);

    auto bad = detail::parse_chat_reply(*Json::parse("{}"));
    CHECK(!bad.is_ok() && bad.error().code == "upstream_error");
}

static void embeddings_round_trip() {
    EmbedRequest request{.model = "e/m", .input = {"a", "b"}};
    request.dimensions = 2;
    CHECK_EQ(detail::embed_body(request).dump(), R"({"model":"e/m","input":["a","b"],"dimensions":2})");
    auto reply = detail::parse_embed_reply(*Json::parse(
        R"({"data":[{"embedding":[0.5,1]},{"embedding":[0,-1]}],"usage":{"prompt_tokens":2,"energy_tev":0.01}})"));
    CHECK(reply.is_ok());
    CHECK(reply.value().embeddings.size() == 2);
    CHECK(reply.value().embeddings[1][1] == -1.0f);
    CHECK(reply.value().usage.prompt_tokens == 2 && reply.value().usage.energy_tev == 0.01);
    CHECK(!detail::parse_embed_reply(*Json::parse("{}")).is_ok());
    for (const char* embedding : {"null", R"([0.5,"1"])", "[0.5,null]"}) {
        auto bad = detail::parse_embed_reply(*Json::parse(std::string(R"({"data":[{"embedding":)") + embedding + "}]}"));
        CHECK(!bad.is_ok() && bad.error().message.find("an embedding is not a list of numbers") != std::string::npos);
    }
}

static void errors_keep_our_codes_and_map_others_by_status() {
    auto ours = detail::error_from_reply(402, *Json::parse(R"({"error":{"code":"insufficient_quota","message":"cap"}})"), false);
    CHECK_EQ(ours.code, "insufficient_quota");
    CHECK_EQ(ours.message, "cap");
    CHECK_EQ(detail::error_from_reply(429, *Json::parse(R"({"error":{"code":429}})"), true).code, "rate_limit_exceeded");
    CHECK_EQ(detail::error_from_reply(408, Json(), false).code, "timeout");
    CHECK_EQ(detail::error_from_reply(413, Json(), false).code, "invalid_request");
    CHECK_EQ(detail::error_from_reply(500, Json(), false).code, "upstream_error");
    CHECK_EQ(detail::error_from_reply(503, Json(), false).message, "The call failed.");
}

static void a_refused_key_is_invalid_key_only_from_openrouter() {
    auto gateway = *Json::parse(R"({"error":{"code":"invalid_token","message":"bad"}})");
    CHECK_EQ(detail::error_from_reply(401, gateway, false).code, "upstream_error");
    CHECK_EQ(detail::error_from_reply(401, Json(), true).code, "invalid_key");
    CHECK_EQ(detail::error_from_reply(403, Json(), true).code, "upstream_error");
}

static void only_stream_true_is_refused() {
    CHECK(detail::asks_for_stream(Json::object({{"stream", true}})));
    CHECK(!detail::asks_for_stream(Json::object({{"stream", false}})));
    CHECK(!detail::asks_for_stream(std::nullopt));
}

int main() {
    json_round_trips();
    json_strings();
    json_numbers();
    json_refuses_bad_text();
    json_nesting_limit();
    json_objects();
    chat_body_has_only_the_fields_given();
    chat_body_carries_tools_options_and_extra();
    chat_reply_reads_text_tool_calls_and_energy();
    embeddings_round_trip();
    errors_keep_our_codes_and_map_others_by_status();
    a_refused_key_is_invalid_key_only_from_openrouter();
    only_stream_true_is_refused();
    if (failures) {
        std::printf("%d check(s) failed\n", failures);
        return 1;
    }
    std::printf("all ai_wire checks passed\n");
    return 0;
}
