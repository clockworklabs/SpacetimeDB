// Several tables can share a row type: two manual outboxes, a regular table, and two
// generated outboxes for the same receiver. Each table keeps its own access rules.
#include <spacetimedb.h>
#include <receiver/bindings.h>

using namespace SpacetimeDB;
namespace rx = receiver;

struct PingOutbox {
    uint64_t msg_id;
    rx::Identity target;
    std::string body;
};
SPACETIMEDB_STRUCT(PingOutbox, msg_id, target, body)
SPACETIMEDB_OUTBOX_TABLE(PingOutbox, ping_outbox_a, Private, rx::reducers::receive_ping)
FIELD_PrimaryKeyAutoInc(ping_outbox_a, msg_id)
FIELD_Target(ping_outbox_a, target)
SPACETIMEDB_OUTBOX_TABLE(PingOutbox, ping_outbox_b, Private, rx::reducers::receive_ping)
FIELD_PrimaryKeyAutoInc(ping_outbox_b, msg_id)
FIELD_Target(ping_outbox_b, target)
FIELD_MultiColumnIndex(ping_outbox_b, by_target_body, target, body)

// A regular table with the same row type can still update and delete its rows.
SPACETIMEDB_TABLE(PingOutbox, ping_archive, Private)
FIELD_PrimaryKey(ping_archive, msg_id)
FIELD_Index(ping_archive, target)
FIELD_MultiColumnIndex(ping_archive, by_target_body, target, body)

SPACETIMEDB_OUTBOX_FOR(rx::reducers::noop, noop_outbox_a)
SPACETIMEDB_OUTBOX_FOR(rx::reducers::noop, noop_outbox_b)

SPACETIMEDB_REDUCER(send, ReducerContext ctx, rx::Identity world) {
    PingOutbox a = ctx.db[ping_outbox_a].insert(PingOutbox{0, world, "a"});
    ctx.db[ping_outbox_b].insert(PingOutbox{0, world, "b"});
    ctx.db.table<PingOutbox>("ping_outbox_b").insert(PingOutbox{0, world, "c"});
    auto found = ctx.db[ping_outbox_a_msg_id].find(a.msg_id);
    (void)found;
    for (const auto& queued : ctx.db[ping_outbox_b_by_target_body].filter(world)) {
        (void)queued;
    }

    ctx.db[ping_archive].insert(a);
    a.body = "archived";
    ctx.db[ping_archive_msg_id].update(a);
    ctx.db[ping_archive_target].delete_by_value(world);
    ctx.db[ping_archive_by_target_body].delete_by_value(a);
    ctx.db[ping_archive_msg_id].delete_by_key(a.msg_id);

    using NoopOutbox = rx::reducers::noop::outbox_row;
    ctx.db[noop_outbox_a].insert(NoopOutbox{0, world});
    ctx.db[noop_outbox_b].insert(NoopOutbox{0, world});
    return Ok();
}

SPACETIMEDB_REDUCER_ON_RESULT(ping_outbox_a, on_ping_a,
                              ReducerContext ctx, PingOutbox row, OutboxResult result) {
    (void)ctx; (void)row; (void)result;
    return Ok();
}

SPACETIMEDB_REDUCER_ON_RESULT(ping_outbox_b, on_ping_b,
                              ReducerContext ctx, PingOutbox row, OutboxResult result) {
    (void)ctx; (void)row; (void)result;
    return Ok();
}
