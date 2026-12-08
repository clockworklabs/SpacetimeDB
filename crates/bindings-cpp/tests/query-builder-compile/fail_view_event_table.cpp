#include <spacetimedb.h>

using namespace SpacetimeDB;

struct AuditEvent {
    Identity identity;
};
SPACETIMEDB_STRUCT(AuditEvent, identity)
SPACETIMEDB_TABLE(AuditEvent, audit_event, Public, true)
FIELD_PrimaryKey(audit_event, identity)

SPACETIMEDB_VIEW(Query<AuditEvent>, audit_events, Public, AnonymousViewContext ctx) {
    return ctx.from[audit_event];
}
