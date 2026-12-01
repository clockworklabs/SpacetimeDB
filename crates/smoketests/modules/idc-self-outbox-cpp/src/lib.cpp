// C++ port of idc-self-outbox: an outbox to a reducer in this module,
// declared without receiver bindings.
#include <spacetimedb.h>

using namespace SpacetimeDB;

SPACETIMEDB_SETTING_CASE_CONVERSION(SpacetimeDB::CaseConversionPolicy::None)

struct State {
    uint64_t revision;
    std::optional<std::string> displayName;
};
SPACETIMEDB_STRUCT(State, revision, displayName)

SPACETIMEDB_ENUM(Operation,
    (SetState, State),
    (ClearState, std::monostate)
)

struct Message {
    uint64_t ItemID;
    std::vector<Operation> operations;
};
SPACETIMEDB_STRUCT(Message, ItemID, operations)

struct DeliveredPing {
    uint64_t id;
    Message body;
};
SPACETIMEDB_STRUCT(DeliveredPing, id, body)
SPACETIMEDB_TABLE(DeliveredPing, delivered_ping, Private)
FIELD_PrimaryKeyAutoInc(delivered_ping, id)

struct OutboundPing {
    uint64_t id;
    Identity target;
    Message payload;
};
SPACETIMEDB_STRUCT(OutboundPing, id, target, payload)
SPACETIMEDB_LOCAL_OUTBOX_TABLE(OutboundPing, outbound_ping, Private, receivePing)
FIELD_PrimaryKeyAutoInc(outbound_ping, id)
FIELD_Target(outbound_ping, target)
FIELD_Param(outbound_ping, payload, messageBody)

struct PingResult {
    uint64_t id;
    Message body;
    std::optional<std::string> error;
};
SPACETIMEDB_STRUCT(PingResult, id, body, error)
SPACETIMEDB_TABLE(PingResult, ping_results, Private)
FIELD_PrimaryKey(ping_results, id)

SPACETIMEDB_REDUCER(receivePing, ReducerContext ctx, Message messageBody) {
    ctx.db[delivered_ping].insert(DeliveredPing{0, messageBody});
    return Ok();
}

SPACETIMEDB_REDUCER_ON_RESULT(outbound_ping, WirePingResult,
                              ReducerContext ctx, OutboundPing row, OutboxResult result) {
    ctx.db[ping_results].insert(PingResult{
        row.id,
        row.payload,
        result.is_err() ? std::optional<std::string>(result.unwrap_err()) : std::nullopt,
    });
    return Ok();
}

SPACETIMEDB_REDUCER(enqueuePing, ReducerContext ctx, Identity target, Message messageBody) {
    ctx.db[outbound_ping].insert(OutboundPing{0, target, messageBody});
    return Ok();
}
