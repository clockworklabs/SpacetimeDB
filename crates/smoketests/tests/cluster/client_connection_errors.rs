use futures::StreamExt;
use spacetimedb_client_api_messages::websocket::{common as ws_common, v3 as ws_v3};
use spacetimedb_smoketests::Smoketest;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::header::SEC_WEBSOCKET_PROTOCOL;
use tokio_tungstenite::tungstenite::Message;

/// Test that client_connected returning an error rejects the connection
#[test]
fn test_client_connected_error_rejects_connection() {
    let test = Smoketest::builder()
        .precompiled_module("client-connection-reject")
        .build();

    // Subscribe should fail because client_connected returns an error
    let result = test.subscribe(&["SELECT * FROM all_u8s"]).expect_rows(0).run();
    assert!(
        result.is_err(),
        "Expected subscribe to fail when client_connected returns error"
    );

    // Direct WebSocket connection receives a Close frame with CLIENT_CONNECTED_REJECTED_CLOSE_CODE
    // and the module's rejection message.
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("failed to build tokio runtime");
    rt.block_on(async {
        let token = test.read_token().expect("read_token");
        let (ws_scheme, host) = if let Some(h) = test.server_url.strip_prefix("https://") {
            ("wss", h)
        } else if let Some(h) = test.server_url.strip_prefix("http://") {
            ("ws", h)
        } else {
            ("ws", test.server_host())
        };
        let database = test.database_identity.as_deref().expect("database_identity");
        let url = format!("{ws_scheme}://{host}/v1/database/{database}/subscribe?compression=None");
        let mut request = url.into_client_request().expect("request");
        request
            .headers_mut()
            .insert(SEC_WEBSOCKET_PROTOCOL, ws_v3::BIN_PROTOCOL.parse().unwrap());
        request
            .headers_mut()
            .insert("Authorization", format!("Bearer {token}").parse().unwrap());

        let (mut socket, _) = connect_async(request).await.expect("websocket upgrade");
        let frame = loop {
            match socket
                .next()
                .await
                .expect("stream ended before close frame")
                .expect("ws err")
            {
                Message::Close(frame) => break frame.expect("expected CloseFrame payload"),
                Message::Ping(_) | Message::Pong(_) => continue,
                other => panic!("expected Close frame on client_connected rejection, got {other:?}"),
            }
        };
        assert_eq!(u16::from(frame.code), ws_common::CLIENT_CONNECTED_REJECTED_CLOSE_CODE);
        assert_eq!(frame.reason.as_str(), "Rejecting connection from client");
    });

    let logs = test.logs(100).unwrap();
    assert!(
        logs.iter().any(|l| l.contains("Rejecting connection from client")),
        "Expected rejection message in logs: {:?}",
        logs
    );
    assert!(
        !logs.iter().any(|l| l.contains("This should never be called")),
        "client_disconnected should not have been called: {:?}",
        logs
    );
}

/// Test that client_disconnected panicking still cleans up the st_client row
#[test]
fn test_client_disconnected_error_still_deletes_st_client() {
    let test = Smoketest::builder()
        .precompiled_module("client-connection-disconnect-panic")
        .build();

    // Subscribe should succeed (client_connected returns Ok)
    let result = test.subscribe(&["SELECT * FROM all_u8s"]).expect_rows(0).run();
    assert!(result.is_ok(), "Expected subscribe to succeed");

    let logs = test.logs(100).unwrap();
    assert!(
        logs.iter()
            .any(|l| { l.contains("This should be called, but the `st_client` row should still be deleted") }),
        "Expected disconnect panic message in logs: {:?}",
        logs
    );

    // Verify the websocket's st_client row was deleted despite the panic.
    // The SQL query itself creates a temporary connection, so we may see
    // exactly one row (the SQL connection's own), but the websocket's row
    // should be gone.
    let sql_out = test.sql("SELECT * FROM st_client").unwrap();
    let row_count = sql_out.lines().filter(|l| l.contains("0x")).count();
    assert!(
        row_count <= 1,
        "Expected at most 1 st_client row (the SQL connection itself), got {row_count}: {sql_out}",
    );
}
