use spacetimedb::ProcedureContext;

#[spacetimedb::procedure]
pub fn request_disallowed_ip(ctx: &mut ProcedureContext, url: String) -> Result<(), String> {
    match ctx.http.get(url) {
        Ok(_) => Err("request unexpectedly succeeded".to_owned()),
        Err(err) => {
            let message = err.to_string();
            if message.contains("refusing to connect to private or special-purpose addresses") {
                Ok(())
            } else {
                Err(format!("unexpected error from http request: {message}"))
            }
        }
    }
}

#[spacetimedb::procedure]
pub fn stream(ctx: &mut ProcedureContext, url: String, mode: String) {
    let open = || spacetimedb::http::Request::get(&url).body("").unwrap();
    let response = ctx.http.send_streaming(open()).unwrap();
    assert_eq!(response.status(), 206);
    assert_eq!(response.headers()["x-test"], "stream");
    let mut body = response.into_body();
    match mode.as_str() {
        "read" => {
            assert_eq!(&body.next().unwrap().unwrap()[..], b"A");
            ctx.with_tx(|_| ());
            ctx.http.get(format!("{url}ack")).unwrap();
            let mut rest = Vec::new();
            for chunk in body {
                rest.extend_from_slice(&chunk.unwrap());
            }
            assert_eq!(rest, b"BC");
        }
        "transaction" => {
            let body = std::cell::RefCell::new(body);
            ctx.with_tx(|_| {
                let err = body.borrow_mut().next().unwrap().unwrap_err();
                assert!(err.to_string().contains("holding open a transaction"));
            });
        }
        "truncated" => {
            assert_eq!(&body.next().unwrap().unwrap()[..], b"A");
            assert!(body.next().unwrap().is_err());
            assert!(body.next().is_none());
        }
        "close" => {
            drop(body);
            ctx.http.get(format!("{url}ack")).unwrap();
        }
        "abandon" => std::mem::forget(body),
        "trap" => panic!("stream test trap"),
        _ => unreachable!(),
    }
}
