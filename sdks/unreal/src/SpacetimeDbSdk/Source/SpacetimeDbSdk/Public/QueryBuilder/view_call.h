#pragma once

#include "QueryBuilder/table.h"

#include <string>

namespace SpacetimeDB::query_builder {

/**
 * A call to a view that takes arguments, e.g. `SELECT * FROM "players_at_level"(5)`.
 * The server doesn't support filters or joins on these, so neither does this type.
 */
template<typename TRow>
class ViewCall {
public:
    using row_type = TRow;

    template<typename... TArgs>
    explicit ViewCall(const char* view_name, const TArgs&... args)
        : sql_(std::string("SELECT * FROM \"") + view_name + "\"(") {
        const char* separator = "";
        ((sql_ += separator, sql_ += detail::literal_sql(args), separator = ", "), ...);
        sql_ += ")";
    }

    [[nodiscard]] RawQuery<TRow> build() const { return RawQuery<TRow>(sql_); }
    [[nodiscard]] std::string into_sql() const { return sql_; }

private:
    std::string sql_;
};

template<typename TRow>
struct query_row_type<ViewCall<TRow>> {
    using type = TRow;
};

} // namespace SpacetimeDB::query_builder
