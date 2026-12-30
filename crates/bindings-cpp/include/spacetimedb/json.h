#ifndef SPACETIMEDB_JSON_H
#define SPACETIMEDB_JSON_H

#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <optional>
#include <string>
#include <string_view>
#include <utility>
#include <vector>

namespace SpacetimeDB {

class Json {
public:
    Json() = default;
    Json(std::nullptr_t) {}
    Json(bool value) : type_(Type::Bool), bool_(value) {}
    Json(double value) : type_(Type::Number), number_(value) {}
    Json(int value) : Json(static_cast<double>(value)) {}
    Json(int64_t value) : Json(static_cast<double>(value)) {}
    Json(uint32_t value) : Json(static_cast<double>(value)) {}
    Json(const char* value) : Json(std::string(value)) {}
    Json(std::string value) : type_(Type::String), string_(std::move(value)) {}

    static Json array(std::vector<Json> items = {}) {
        Json json;
        json.type_ = Type::Array;
        json.items_ = std::move(items);
        return json;
    }
    static Json object(std::vector<std::pair<std::string, Json>> members = {}) {
        Json json;
        json.type_ = Type::Object;
        json.members_ = std::move(members);
        return json;
    }

    /// Nullopt if the text is invalid or nested more than 32 levels deep.
    static std::optional<Json> parse(std::string_view text) {
        Parser parser{text};
        auto value = parser.value();
        parser.skip_space();
        if (parser.pos != text.size()) return std::nullopt;
        return value;
    }

    bool is_null() const { return type_ == Type::Null; }
    bool is_object() const { return type_ == Type::Object; }
    bool is_true() const { return type_ == Type::Bool && bool_; }
    bool is_array() const { return type_ == Type::Array; }
    std::optional<std::string> as_string() const {
        return type_ == Type::String ? std::optional(string_) : std::nullopt;
    }
    std::optional<double> as_number() const {
        return type_ == Type::Number ? std::optional(number_) : std::nullopt;
    }

    const std::vector<Json>& items() const { return items_; }
    const std::vector<std::pair<std::string, Json>>& members() const { return members_; }

    const Json& operator[](std::string_view key) const {
        static const Json null;
        for (const auto& [name, value] : members_) {
            if (name == key) return value;
        }
        return null;
    }

    void set(std::string key, Json value) {
        for (auto& [name, existing] : members_) {
            if (name == key) {
                existing = std::move(value);
                return;
            }
        }
        members_.emplace_back(std::move(key), std::move(value));
    }

    std::string dump() const {
        std::string out;
        write(out);
        return out;
    }

private:
    enum class Type { Null, Bool, Number, String, Array, Object };

    Type type_ = Type::Null;
    bool bool_ = false;
    double number_ = 0;
    std::string string_;
    std::vector<Json> items_;
    std::vector<std::pair<std::string, Json>> members_;

    static void write_string(std::string& out, const std::string& text) {
        out += '"';
        for (unsigned char c : text) {
            if (c < 0x20) {
                char escape[8];
                std::snprintf(escape, sizeof escape, "\\u%04x", c);
                out += escape;
                continue;
            }
            if (c == '"' || c == '\\') out += '\\';
            out += static_cast<char>(c);
        }
        out += '"';
    }

    void write(std::string& out) const {
        const char* separator = "";
        switch (type_) {
            case Type::Null: out += "null"; break;
            case Type::Bool: out += bool_ ? "true" : "false"; break;
            case Type::Number: {
                // JSON has no infinity or NaN.
                if (!std::isfinite(number_)) {
                    out += "null";
                    break;
                }
                // The shortest text that reads back as the same number.
                char digits[32];
                for (int precision = 15; precision <= 17; ++precision) {
                    std::snprintf(digits, sizeof digits, "%.*g", precision, number_);
                    if (std::strtod(digits, nullptr) == number_) break;
                }
                out += digits;
                break;
            }
            case Type::String: write_string(out, string_); break;
            case Type::Array:
                out += '[';
                for (const auto& item : items_) {
                    out += separator;
                    item.write(out);
                    separator = ",";
                }
                out += ']';
                break;
            case Type::Object:
                out += '{';
                for (const auto& [name, value] : members_) {
                    out += separator;
                    write_string(out, name);
                    out += ':';
                    value.write(out);
                    separator = ",";
                }
                out += '}';
                break;
        }
    }

    struct Parser {
        std::string_view text;
        size_t pos = 0;

        // A module's stack is 64 KB by default, so nested input must not recurse far.
        static constexpr int max_depth = 32;

        void skip_space() {
            while (pos < text.size() && std::string_view(" \n\r\t").find(text[pos]) != std::string_view::npos) ++pos;
        }

        bool eat(std::string_view token) {
            if (text.substr(pos, token.size()) != token) return false;
            pos += token.size();
            return true;
        }

        bool eat_symbol(std::string_view symbol) {
            skip_space();
            return eat(symbol);
        }

        std::optional<Json> value(int depth = 0) {
            if (depth == max_depth) return std::nullopt;
            skip_space();
            if (eat("{")) return object(depth);
            if (eat("[")) return array(depth);
            if (eat("\"")) {
                auto parsed = string();
                return parsed ? std::optional<Json>(std::move(*parsed)) : std::nullopt;
            }
            if (eat("true")) return Json(true);
            if (eat("false")) return Json(false);
            if (eat("null")) return Json();
            return number();
        }

        std::optional<Json> object(int depth) {
            Json object = Json::object();
            if (eat_symbol("}")) return object;
            do {
                if (!eat_symbol("\"")) return std::nullopt;
                auto key = string();
                if (!key || !eat_symbol(":")) return std::nullopt;
                auto member = value(depth + 1);
                if (!member) return std::nullopt;
                object.members_.emplace_back(std::move(*key), std::move(*member));
            } while (eat_symbol(","));
            if (!eat_symbol("}")) return std::nullopt;
            return object;
        }

        std::optional<Json> array(int depth) {
            Json array = Json::array();
            if (eat_symbol("]")) return array;
            do {
                auto item = value(depth + 1);
                if (!item) return std::nullopt;
                array.items_.push_back(std::move(*item));
            } while (eat_symbol(","));
            if (!eat_symbol("]")) return std::nullopt;
            return array;
        }

        bool eat_digits() {
            const size_t start = pos;
            while (pos < text.size() && text[pos] >= '0' && text[pos] <= '9') ++pos;
            return pos != start;
        }

        std::optional<Json> number() {
            const size_t start = pos;
            eat("-");
            if (!eat("0") && !eat_digits()) return std::nullopt;
            if (eat(".") && !eat_digits()) return std::nullopt;
            if (eat("e") || eat("E")) {
                if (!eat("+")) eat("-");
                if (!eat_digits()) return std::nullopt;
            }
            std::string digits(text.substr(start, pos - start));
            char* parsed_end = nullptr;
            double parsed = std::strtod(digits.c_str(), &parsed_end);
            if (parsed_end != digits.c_str() + digits.size() || !std::isfinite(parsed)) return std::nullopt;
            return Json(parsed);
        }

        std::optional<std::string> string() {
            std::string out;
            while (pos < text.size()) {
                char c = text[pos++];
                if (c == '"') return out;
                if (static_cast<unsigned char>(c) < 0x20) return std::nullopt;
                if (c != '\\') {
                    auto lead = static_cast<unsigned char>(c);
                    out += c;
                    if (lead < 0x80) continue;
                    if (lead < 0xc2 || lead > 0xf4) return std::nullopt;
                    int count = lead < 0xe0 ? 1 : lead < 0xf0 ? 2 : 3;
                    // Exclude overlong sequences, surrogates and values above U+10FFFF.
                    unsigned char low = lead == 0xe0 ? 0xa0 : lead == 0xf0 ? 0x90 : 0x80;
                    unsigned char high = lead == 0xed ? 0x9f : lead == 0xf4 ? 0x8f : 0xbf;
                    while (count-- > 0) {
                        if (pos == text.size()) return std::nullopt;
                        auto byte = static_cast<unsigned char>(text[pos++]);
                        if (byte < low || byte > high) return std::nullopt;
                        out += static_cast<char>(byte);
                        low = 0x80;
                        high = 0xbf;
                    }
                    continue;
                }
                if (pos == text.size()) return std::nullopt;
                char escape = text[pos++];
                switch (escape) {
                    case '"':
                    case '\\':
                    case '/': out += escape; break;
                    case 'b': out += '\b'; break;
                    case 'f': out += '\f'; break;
                    case 'n': out += '\n'; break;
                    case 'r': out += '\r'; break;
                    case 't': out += '\t'; break;
                    case 'u': {
                        auto code = code_point();
                        if (!code) return std::nullopt;
                        append_utf8(out, *code);
                        break;
                    }
                    default: return std::nullopt;
                }
            }
            return std::nullopt;
        }

        /// A surrogate without its pair becomes U+FFFD.
        std::optional<uint32_t> code_point() {
            auto high = hex4();
            if (!high || *high < 0xD800 || *high >= 0xE000) return high;
            size_t after_high = pos;
            if (*high < 0xDC00 && eat("\\u")) {
                auto low = hex4();
                if (low && *low >= 0xDC00 && *low < 0xE000) {
                    return 0x10000 + ((*high - 0xD800) << 10) + (*low - 0xDC00);
                }
                pos = after_high;
            }
            return 0xFFFD;
        }

        std::optional<uint32_t> hex4() {
            std::string digits(text.substr(pos, 4));
            if (digits.size() != 4 || digits.find_first_not_of("0123456789abcdefABCDEF") != std::string::npos) {
                return std::nullopt;
            }
            pos += 4;
            return static_cast<uint32_t>(std::strtoul(digits.c_str(), nullptr, 16));
        }

        static void append_utf8(std::string& out, uint32_t code) {
            auto tail = [&](int shift) { out += static_cast<char>(0x80 | ((code >> shift) & 0x3F)); };
            if (code < 0x80) {
                out += static_cast<char>(code);
            } else if (code < 0x800) {
                out += static_cast<char>(0xC0 | (code >> 6));
                tail(0);
            } else if (code < 0x10000) {
                out += static_cast<char>(0xE0 | (code >> 12));
                tail(6);
                tail(0);
            } else {
                out += static_cast<char>(0xF0 | (code >> 18));
                tail(12);
                tail(6);
                tail(0);
            }
        }
    };
};

}  // namespace SpacetimeDB

#endif  // SPACETIMEDB_JSON_H
