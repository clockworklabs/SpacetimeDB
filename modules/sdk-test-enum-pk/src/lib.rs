//! Regression module for plain enum primary keys in generated client bindings (#6766).

use spacetimedb::{reducer, table, ReducerContext, SpacetimeType, Table};

#[derive(SpacetimeType, Clone, Copy)]
pub enum ItemKind {
    Sword,
    Shield,
}

#[table(accessor = enum_pk, public)]
pub struct EnumPk {
    #[primary_key]
    kind: ItemKind,
    value: u32,
}

#[reducer]
fn insert_enum_pk(ctx: &ReducerContext, kind: ItemKind, value: u32) {
    ctx.db.enum_pk().insert(EnumPk { kind, value });
}

#[reducer]
fn update_enum_pk(ctx: &ReducerContext, kind: ItemKind, value: u32) {
    ctx.db.enum_pk().kind().update(EnumPk { kind, value });
}

#[reducer]
fn delete_enum_pk(ctx: &ReducerContext, kind: ItemKind) {
    ctx.db.enum_pk().kind().delete(kind);
}
