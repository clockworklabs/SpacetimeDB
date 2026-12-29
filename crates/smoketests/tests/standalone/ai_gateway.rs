use axum::http::{header, Uri};
use spacetimedb_smoketests::{require_local_server, workspace_root, Smoketest};
use std::sync::mpsc;

#[test]
fn test_ai_call_goes_to_the_configured_gateway() {
    require_local_server!();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (requests_tx, requests) = mpsc::channel();
    let gateway = axum::Router::new().fallback(move |uri: Uri, body: String| {
        let request: serde_json::Value = serde_json::from_str(&body).unwrap();
        let streaming = request["stream"] == true;
        requests_tx.send((uri.to_string(), request)).unwrap();
        async move {
            if streaming {
                let events = concat!(
                    "data: {\"choices\":[{\"delta\":{\"content\":\"first\"}}]}\n\n",
                    "data: {\"choices\":[{\"delta\":{\"content\":\" second\",\"tool_calls\":[",
                    "{\"index\":0,\"function\":{\"arguments\":\"{}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
                    "data: {\"choices\":[],\"usage\":{\"energy_tev\":10}}\n\ndata: [DONE]\n\n"
                );
                ([(header::CONTENT_TYPE, "text/event-stream")], events)
            } else {
                (
                    [(header::CONTENT_TYPE, "application/json")],
                    r#"{"choices":[{"message":{"content":"hello"}}]}"#,
                )
            }
        }
    });
    let listener = runtime
        .block_on(tokio::net::TcpListener::bind(("127.0.0.1", 0)))
        .unwrap();
    let address = listener.local_addr().unwrap();
    runtime.spawn(async move { axum::serve(listener, gateway).await });

    let data_dir = tempfile::tempdir().unwrap();
    let default_config = std::fs::read_to_string(workspace_root().join("crates/standalone/config.toml")).unwrap();
    let config = format!("{default_config}\n[ai-gateway]\nbase-url = \"http://{address}/ai\"\n");
    std::fs::write(data_dir.path().join("config.toml"), config).unwrap();
    let test = Smoketest::builder()
        .data_dir_fixture(data_dir.path(), "")
        .precompiled_module("ai-gateway")
        .build();

    let reply = test.call_output("chat", &[]);
    assert!(String::from_utf8_lossy(&reply.stdout).contains("hello"), "{reply:?}");
    let (uri, body) = requests.try_recv().unwrap();
    assert_eq!(uri, "/ai/v1/chat/completions");
    assert_eq!(body["model"], "fake/model");

    // The procedure checks both text fragments, the tool arguments, and the final charge.
    let reply = test.call_output("complete", &[]);
    assert!(
        String::from_utf8_lossy(&reply.stdout).contains("tool_calls"),
        "{reply:?}"
    );
    let (uri, body) = requests.try_recv().unwrap();
    assert_eq!(uri, "/ai/v1/chat/completions");
    assert_eq!(body["stream"], true);
}
