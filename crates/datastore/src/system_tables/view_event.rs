//! Marks event views. A view without a row is an ordinary view.
use super::*;

pub const ST_VIEW_EVENT_ID: TableId = TableId(28);
pub const ST_VIEW_EVENT_NAME: &str = "st_view_event";

st_fields_enum!(enum StViewEventFields {
    "view_id", ViewId = 0,
});

#[derive(Debug, Clone, PartialEq, Eq, SpacetimeType)]
#[sats(crate = spacetimedb_lib)]
pub struct StViewEventRow {
    pub view_id: ViewId,
}

impl TryFrom<RowRef<'_>> for StViewEventRow {
    type Error = DatastoreError;
    fn try_from(row: RowRef<'_>) -> Result<Self, Self::Error> {
        read_via_bsatn(row)
    }
}

impl From<StViewEventRow> for ProductValue {
    fn from(row: StViewEventRow) -> Self {
        to_product_value(&row)
    }
}

pub(super) fn register_table(builder: &mut RawModuleDefV9Builder) {
    let ty = builder.add_type::<StViewEventRow>();
    builder
        .build_table(ST_VIEW_EVENT_NAME, *ty.as_ref().expect("system row must be a product"))
        .with_type(TableType::System)
        .with_primary_key(StViewEventFields::ViewId)
        .with_unique_constraint(StViewEventFields::ViewId)
        .with_index_no_accessor_name(btree(StViewEventFields::ViewId));
}

pub(crate) fn st_view_event_schema() -> TableSchema {
    st_schema(ST_VIEW_EVENT_NAME, ST_VIEW_EVENT_ID)
}
