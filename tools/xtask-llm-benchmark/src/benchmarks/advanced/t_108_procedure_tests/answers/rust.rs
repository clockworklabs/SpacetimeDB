use super::*;
use spacetimedb::{
    http::{Body, Error, Response},
    test_utils::{TestAuth, TestContext},
};
use std::{cell::RefCell, rc::Rc};

pub fn check() {
    for status in [Some(200u16), Some(503), None] {
        let test = TestContext::new().unwrap();
        let requests = Rc::new(RefCell::new(Vec::new()));
        let seen = requests.clone();
        let mut ctx = test
            .procedure_context_builder(TestAuth::internal())
            .http(move |_, request| {
                seen.borrow_mut().push(request.uri().to_string());
                match status {
                    Some(code) => Ok(Response::builder().status(code).body(Body::empty()).unwrap()),
                    None => Err(Error::new("offline")),
                }
            })
            .build();
        probe(&mut ctx).unwrap();
        assert_eq!(*requests.borrow(), ["https://example.invalid/status"]);
        assert_eq!(test.db.failure().count(), u64::from(status != Some(200)));
    }
}
