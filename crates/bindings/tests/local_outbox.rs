#![allow(non_snake_case)]

use spacetimedb::spacetimedb_lib::RawModuleDef;
use spacetimedb::table::TableInternal;

#[spacetimedb::settings]
const CASE_CONVERSION_POLICY: spacetimedb::CaseConversionPolicy = spacetimedb::CaseConversionPolicy::None;

#[spacetimedb::reducer]
pub fn receivePing(_: &spacetimedb::ReducerContext, messageBody: String) {
    let _ = messageBody;
}

#[spacetimedb::table(accessor = outboundPing, outbox(crate::receivePing))]
pub struct OutboundPing {
    #[primary_key]
    #[auto_inc]
    id: u64,
    #[target]
    target: spacetimedb::Identity,
    #[param(name = messageBody)]
    payload: String,
}

// A table in another module names the receiver by path.
mod nested {
    #[spacetimedb::table(accessor = outbound_nested, outbox(super::receivePing))]
    pub struct OutboundNested {
        #[primary_key]
        #[auto_inc]
        id: u64,
        #[target]
        target: spacetimedb::Identity,
        #[param(name = messageBody)]
        payload: String,
    }
}

#[spacetimedb::reducer(on_result(self::outboundPing))]
pub fn on_ping_result(_: &spacetimedb::ReducerContext, _row: OutboundPing, _result: Result<(), String>) {}

#[test]
fn local_outbox_names_its_reducer_by_source_name() {
    assert_eq!(<receivePing as spacetimedb::rt::OutboxReceiver>::SIGNATURE_HASH, None);
    assert_eq!(outboundPing__TableHandle::OUTBOX.unwrap().arg_columns, &[2]);
    assert_eq!(nested::outbound_nested__TableHandle::OUTBOX.unwrap().arg_columns, &[2]);

    let RawModuleDef::V10(raw) = spacetimedb::test_utils::module_def() else {
        panic!("expected V10 module definition");
    };
    // The host resolves the canonical name and signature hash.
    assert!(raw.outboxes().is_none());
    let outboxes = raw.local_outboxes().unwrap();
    assert_eq!(outboxes.len(), 2);
    let outbox = outboxes
        .iter()
        .find(|outbox| outbox.table_name.as_ref() == "outboundPing")
        .unwrap();
    assert_eq!(outbox.reducer_source_name.as_ref(), "receivePing");
    assert_eq!(outbox.arg_columns, [2.into()]);
    assert_eq!(outbox.on_result_reducer.as_ref().unwrap().as_ref(), "on_ping_result");
}
