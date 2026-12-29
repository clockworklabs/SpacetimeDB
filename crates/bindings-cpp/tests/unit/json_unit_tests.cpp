#include "test_harness.h"

#include "spacetimedb/json.h"

using SpacetimeDB::Json;

static std::string round_trip(std::string_view text) {
    auto json = Json::parse(text);
    return json ? json->dump() : "<invalid>";
}

static std::string text_of(std::string_view json) { return Json::parse(json).value_or(Json()).as_string().value_or(""); }

TEST_CASE(json_round_trips) {
    for (std::string json : {
             R"({"b":1,"a":[true,false,null],"c":{"d":"e"}})",
             R"([0,-1,2.5,-0.125,1000,123456789012])",
             R"([{},[],""])",
             R"("a\"b\\c\u000a")",
             "\"caf\xC3\xA9\"",
         }) {
        ASSERT_EQ(json, round_trip(json));
    }
    ASSERT_EQ(std::string("[1,{\"a\":2}]"), round_trip(" \n\t[ 1 , { \"a\" : 2 } ]\r\n "));
    ASSERT_EQ(std::string("0.1"), Json(0.1).dump());
    ASSERT_TRUE(Json::parse(Json(0.1 + 0.2).dump())->as_number() == 0.1 + 0.2);
    ASSERT_TRUE(!Json::parse("1e999"));
}

TEST_CASE(json_unicode_escapes_become_utf8) {
    ASSERT_EQ(std::string("\xC3\xA9"), text_of(R"("\u00e9")"));
    ASSERT_EQ(std::string("\xE2\x82\xAC"), text_of(R"("\u20AC")"));
    ASSERT_EQ(std::string("\xF0\x9F\x98\x80"), text_of(R"("\ud83d\ude00")"));
    ASSERT_EQ(std::string("\xEF\xBF\xBDx"), text_of(R"("\ud83dx")"));
    ASSERT_EQ(std::string("\xEF\xBF\xBD"), text_of(R"("\ude00")"));
    ASSERT_EQ(std::string("\xEF\xBF\xBD" "A"), text_of(R"("\ud83dA")"));
}

TEST_CASE(json_number_syntax) {
    ASSERT_EQ(std::string("[-125,0.01]"), round_trip("[-1.25E+2,1e-2]"));
    for (const char* bad : {"+1", "01", "-01", ".1", "-.1", "1.", "1.e3", "1e", "1e+"}) {
        ASSERT_TRUE(!Json::parse(bad));
    }
}

TEST_CASE(json_refuses_bad_text) {
    ASSERT_TRUE(!Json::parse("\"raw\nnewline\""));
    for (const char* bad : {"", "{", "[", "]", "[1,]", R"({"a":})", R"({"a" 1})", "{a:1}", R"({"a":1,})", "\"open",
                            R"("\q")", R"("\u12")", R"("\ud83d\uZZZZ")", "tru", "1 2", "[1] x", "-", "1.2.3", "--1"}) {
        ASSERT_TRUE(!Json::parse(bad));
    }
    auto nested = [](int depth) { return std::string(depth, '[') + std::string(depth, ']'); };
    ASSERT_TRUE(Json::parse(nested(32)).has_value());
    ASSERT_TRUE(!Json::parse(nested(33)));
}

TEST_CASE(json_members) {
    Json object = Json::object({{"z", 1}});
    object.set("a", 2);
    object.set("z", 3);
    ASSERT_EQ(std::string(R"({"z":3,"a":2})"), object.dump());
    ASSERT_EQ(std::string("null"), object["missing"]["deeper"].dump());
}
