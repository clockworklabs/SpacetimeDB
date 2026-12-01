// Local outboxes: calls to a reducer of this module, without receiver bindings.
// The reducer is declared after the table, a column is mapped to a parameter
// with FIELD_Param, and an extra column is kept for on_result.
#include <spacetimedb.h>

using namespace SpacetimeDB;

struct State {
    uint64_t revision;
    std::optional<std::string> display_name;
};
SPACETIMEDB_STRUCT(State, revision, display_name)

struct Message {
    uint64_t item_id;
    std::vector<State> states;
};
SPACETIMEDB_STRUCT(Message, item_id, states)

struct OutboundPing {
    uint64_t id;
    Identity target;
    Message payload;
    Timestamp requested_at;
};
SPACETIMEDB_STRUCT(OutboundPing, id, target, payload, requested_at)
SPACETIMEDB_LOCAL_OUTBOX_TABLE(OutboundPing, outbound_ping, Public, receive_ping)
FIELD_PrimaryKeyAutoInc(outbound_ping, id)
FIELD_Target(outbound_ping, target)
FIELD_Param(outbound_ping, payload, message_body)

struct OutboundNoop {
    uint64_t msg_id;
    Identity target;
};
SPACETIMEDB_STRUCT(OutboundNoop, msg_id, target)
SPACETIMEDB_LOCAL_OUTBOX_TABLE(OutboundNoop, outbound_noop, Private, noop, "noop_calls")
FIELD_PrimaryKeyAutoInc(outbound_noop, msg_id)
FIELD_Target(outbound_noop, target)

struct PingResult {
    uint64_t id;
    bool succeeded;
};
SPACETIMEDB_STRUCT(PingResult, id, succeeded)
SPACETIMEDB_TABLE(PingResult, ping_result, Private)
FIELD_PrimaryKey(ping_result, id)

SPACETIMEDB_REDUCER(receive_ping, ReducerContext ctx, Message message_body) {
    LOG_INFO("received item " + std::to_string(message_body.item_id));
    return Ok();
}

SPACETIMEDB_REDUCER(noop, ReducerContext ctx) {
    return Ok();
}

SPACETIMEDB_REDUCER(send, ReducerContext ctx, Identity target, Message message_body) {
    OutboundPing inserted = ctx.db[outbound_ping].insert(OutboundPing{0, target, message_body, ctx.timestamp});
    ctx.db[outbound_noop].insert(OutboundNoop{0, target});

    // Local outbox rows can be read, like other outbox rows.
    uint64_t pending = ctx.db[outbound_ping].count();
    for (const auto& queued : ctx.db[outbound_ping]) {
        (void)queued;
    }
    auto found = ctx.db[outbound_ping_id].find(inserted.id);
    (void)found;
    (void)pending;
    return Ok();
}

SPACETIMEDB_REDUCER_ON_RESULT(outbound_ping, on_ping_result,
                              ReducerContext ctx, OutboundPing row, OutboxResult result) {
    ctx.db[ping_result].insert(PingResult{row.id, result.is_ok()});
    return Ok();
}
