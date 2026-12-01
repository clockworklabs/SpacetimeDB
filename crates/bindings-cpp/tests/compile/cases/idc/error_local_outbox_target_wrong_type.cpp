// A local outbox's target column must be this module's Identity, not a receiver
// bindings' Identity.
#include <spacetimedb.h>
#include <receiver/bindings.h>

using namespace SpacetimeDB;
namespace rx = receiver;

struct PingOutbox {
    uint64_t id;
    rx::Identity target;
    std::string body;
};
SPACETIMEDB_STRUCT(PingOutbox, id, target, body)
SPACETIMEDB_LOCAL_OUTBOX_TABLE(PingOutbox, ping_outbox, Private, receive_ping)
FIELD_PrimaryKeyAutoInc(ping_outbox, id)
FIELD_Target(ping_outbox, target)

SPACETIMEDB_REDUCER(receive_ping, ReducerContext ctx, std::string body) {
    return Ok();
}
