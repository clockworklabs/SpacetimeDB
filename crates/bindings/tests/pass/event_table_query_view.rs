// Query views can read event tables through `ctx.from`; the host infers them as event views.
// `ctx.db` still hides event tables from views (see `tests/ui/views.rs`).

use spacetimedb::{table, view, AnonymousViewContext, Query, ViewContext};

#[table(accessor = audit_event, event)]
struct AuditEvent {
    #[unique]
    id: u64,
}

#[view(accessor = event_table_view_query_builder, public)]
fn event_table_view_query_builder(ctx: &ViewContext) -> impl Query<AuditEvent> {
    ctx.from.audit_event()
}

#[view(accessor = event_table_view_anon_query_builder, public)]
fn event_table_view_anon_query_builder(ctx: &AnonymousViewContext) -> impl Query<AuditEvent> {
    ctx.from.audit_event().r#where(|e| e.id.eq(1))
}

fn main() {}
