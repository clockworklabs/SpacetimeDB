// Local outbox rows can't be updated, like other outbox rows.
#include <spacetimedb.h>

using namespace SpacetimeDB;

struct PingOutbox {
    uint64_t id;
    Identity target;
    std::string body;
};
SPACETIMEDB_STRUCT(PingOutbox, id, target, body)
SPACETIMEDB_LOCAL_OUTBOX_TABLE(PingOutbox, ping_outbox, Private, receive_ping)
FIELD_PrimaryKeyAutoInc(ping_outbox, id)
FIELD_Target(ping_outbox, target)

SPACETIMEDB_REDUCER(receive_ping, ReducerContext ctx, std::string body) {
    return Ok();
}

SPACETIMEDB_REDUCER(resend, ReducerContext ctx, PingOutbox row) {
    ctx.db[ping_outbox].update(row);
    return Ok();
}
