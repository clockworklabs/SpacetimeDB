#include <spacetimedb.h>

using namespace SpacetimeDB;

template<typename TRow>
auto TableFor(const char* table_name) {
    return QueryBuilder{}.table<TRow>(
        table_name,
        query_builder::HasCols<TRow>::get(table_name),
        query_builder::HasIxCols<TRow>::get(table_name));
}

struct User {
    Identity identity;
    bool online;
};
SPACETIMEDB_STRUCT(User, identity, online)
SPACETIMEDB_TABLE(User, user, Public)
FIELD_PrimaryKey(user, identity)

struct UserMembership {
    uint64_t id;
    Identity user_identity;
};
SPACETIMEDB_STRUCT(UserMembership, id, user_identity)
SPACETIMEDB_TABLE(UserMembership, user_membership, Public)
FIELD_PrimaryKey(user_membership, id)
FIELD_Index(user_membership, user_identity)

struct AutoIncUser {
    uint64_t id;
    bool online;
};
SPACETIMEDB_STRUCT(AutoIncUser, id, online)
SPACETIMEDB_TABLE(AutoIncUser, auto_inc_user, Public)
FIELD_PrimaryKeyAutoInc(auto_inc_user, id)

struct AutoIncMembership {
    uint64_t id;
    uint64_t auto_inc_user_id;
};
SPACETIMEDB_STRUCT(AutoIncMembership, id, auto_inc_user_id)
SPACETIMEDB_TABLE(AutoIncMembership, auto_inc_membership, Public)
FIELD_PrimaryKey(auto_inc_membership, id)
FIELD_Index(auto_inc_membership, auto_inc_user_id)

struct AuditEvent {
    Identity identity;
};
SPACETIMEDB_STRUCT(AuditEvent, identity)
SPACETIMEDB_TABLE(AuditEvent, audit_event, Public, true)
FIELD_PrimaryKey(audit_event, identity)

SPACETIMEDB_CLIENT_VISIBILITY_FILTER(
    audit_event_filter,
    QueryBuilder{}[audit_event].where([](const auto& events) {
        return events.identity.eq(Identity{});
    }))

// Query views can read event tables through `ctx.from`.
SPACETIMEDB_VIEW(Query<AuditEvent>, audit_events, Public, ViewContext ctx) {
    return ctx.from[audit_event];
}

SPACETIMEDB_VIEW(Query<AuditEvent>, audit_events_anon, Public, AnonymousViewContext ctx) {
    return ctx.from[audit_event].where([](const auto& events) {
        return events.identity.eq(Identity{});
    });
}

SPACETIMEDB_CLIENT_VISIBILITY_FILTER(
    online_users_filter,
    TableFor<User>("user").where([](const auto& users) {
        return users.online;
    }))

SPACETIMEDB_VIEW(Query<User>, online_users, Public, AnonymousViewContext ctx) {
    return ctx.from[user].where([](const auto& users) {
        return users.online;
    });
}

SPACETIMEDB_VIEW(Query<User>, online_users_filter_alias, Public, AnonymousViewContext ctx) {
    return ctx.from[user].filter([](const auto& users) {
        return users.online;
    });
}

SPACETIMEDB_VIEW(std::optional<User>, first_online_user, Public, AnonymousViewContext ctx) {
    (void)ctx;
    return std::optional<User>(User{Identity{}, true});
}

SPACETIMEDB_VIEW(Query<User>, online_users_copy, Public, AnonymousViewContext ctx) {
    return ctx.from[online_users_view].where([](const auto& users) {
        return users.online;
    });
}

SPACETIMEDB_VIEW(Query<User>, first_online_user_copy, Public, AnonymousViewContext ctx) {
    return ctx.from[first_online_user_view].where([](const auto& users) {
        return users.online;
    });
}

SPACETIMEDB_VIEW(Query<User>, online_member_users, Public, AnonymousViewContext ctx) {
    return ctx.from[user_membership].right_semijoin(
        ctx.from[user],
        [](const auto& memberships, const auto& users) {
            return memberships.user_identity.eq(users.identity);
        })
        .where([](const auto& users) {
            return users.online;
        });
}

SPACETIMEDB_VIEW(Query<AutoIncUser>, online_auto_inc_users, Public, AnonymousViewContext ctx) {
    return ctx.from[auto_inc_membership].right_semijoin(
        ctx.from[auto_inc_user],
        [](const auto& memberships, const auto& users) {
            return memberships.auto_inc_user_id.eq(users.id);
        })
        .where([](const auto& users) {
            return users.online;
        });
}
