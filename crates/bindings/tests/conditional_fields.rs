use spacetimedb::table::TableInternal;

#[spacetimedb::table(accessor = records)]
#[spacetimedb::table(accessor = other_records)]
pub struct Record {
    plain: i32,
    #[unique]
    direct: i32,
    #[cfg_attr(all(), unique)]
    enabled: i32,
    #[cfg_attr(any(), unique)]
    disabled: i32,
}

#[test]
fn conditional_unique_columns_match_their_accessors() {
    for columns in [
        records__TableHandle::UNIQUE_COLUMNS,
        other_records__TableHandle::UNIQUE_COLUMNS,
    ] {
        assert_eq!(columns, &[1, 2]);
    }
    assert_eq!(records__TableHandle::INDEXES.len(), 2);
    let _ = records__TableHandle::direct;
    let _ = records__TableHandle::enabled;
    let _ = other_records__TableHandle::enabled;
}
