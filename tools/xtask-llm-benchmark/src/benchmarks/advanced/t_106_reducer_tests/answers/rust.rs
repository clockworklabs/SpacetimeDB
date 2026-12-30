use super::*;
use spacetimedb::{
    test_utils::{TestAuth, TestContext},
    ConnectionId,
};

pub fn check() {
    let test = TestContext::new().unwrap();
    let auth = |name, connection| {
        TestAuth::from_jwt_payload(
            format!(r#"{{"iss":"test","sub":"{}"}}"#, name),
            ConnectionId::from_u128(connection),
        )
        .unwrap()
    };
    let verify = |text| {
        let row = test.db.note().id().find(7).unwrap();
        assert_eq!(row.owner, Identity::from_claims("test", "alice"));
        assert_eq!(row.text, text);
    };
    for text in ["one", "two"] {
        test.with_reducer_tx(auth("alice", 1), |ctx| save(ctx, 7, text.into()))
            .unwrap();
        verify(text);
    }
    assert!(test
        .with_reducer_tx(auth("bob", 2), |ctx| save(ctx, 7, "bad".into()))
        .is_err());
    verify("two");
}
