use axum::http::Uri;
use spacetimedb_smoketests::{require_local_server, workspace_root, Smoketest};
use std::sync::mpsc;

/// A module's AI call reaches the address in `[ai-gateway]`, and the reply comes back.
#[test]
fn test_ai_call_goes_to_the_configured_gateway() {
    require_local_server!();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (requests_tx, requests) = mpsc::channel();
    let gateway = axum::Router::new().fallback(move |uri: Uri, body: String| {
        requests_tx.send((uri.to_string(), body)).unwrap();
        async { r#"{"choices":[{"message":{"content":"hello"}}]}"# }
    });
    let listener = runtime
        .block_on(tokio::net::TcpListener::bind(("127.0.0.1", 0)))
        .unwrap();
    let address = listener.local_addr().unwrap();
    runtime.spawn(async move { axum::serve(listener, gateway).await });

    let data_dir = tempfile::tempdir().unwrap();
    let default_config = std::fs::read_to_string(workspace_root().join("crates/standalone/config.toml")).unwrap();
    let config = format!("{default_config}\n[ai-gateway]\nbase-url = \"http://{address}/ai/v1\"\n");
    std::fs::write(data_dir.path().join("config.toml"), config).unwrap();
    let test = Smoketest::builder()
        .data_dir_fixture(data_dir.path(), "")
        .precompiled_module("ai-gateway")
        .build();

    let reply = test.call_output("chat", &[]);
    assert!(String::from_utf8_lossy(&reply.stdout).contains("hello"), "{reply:?}");
    let (uri, body) = requests.try_recv().unwrap();
    assert_eq!(uri, "/ai/v1/chat/completions");
    assert!(body.contains("fake/model"), "{body}");
}
