use axum::http::{header, Uri};
use spacetimedb_smoketests::{
    require_dotnet, require_emscripten, require_local_server, workspace_root, ModuleLanguage, Smoketest,
};
use std::sync::mpsc;

#[test]
fn test_ai_call_goes_to_the_configured_gateway() {
    check_gateway(None);
}

#[test]
fn csharp_chat_stream() {
    require_dotnet!();
    check_gateway(Some((
        ModuleLanguage::CSharp,
        r#"
using SpacetimeDB;
#pragma warning disable STDB_UNSTABLE
public static partial class Module
{
    [SpacetimeDB.Procedure]
    public static string complete(ProcedureContext ctx)
    {
        using var stream = ctx.Ai.ChatStream(new ChatRequest {
            Model = "fake/model", Messages = [ChatMessage.User("hi")]
        }).UnwrapOrThrow();
        if (stream.ReadNext().UnwrapOrThrow() != "first") return "bad delta";
        var reply = stream.Response().UnwrapOrThrow();
        if (reply.Text != "first second" || reply.Usage.EnergyTev != 10 ||
            reply.Usage.PromptTokens != 3 || reply.ToolCalls[0].Arguments != "{}") return "bad reply";
        return reply.FinishReason;
    }
}
"#,
    )));
}

#[test]
fn cpp_chat_stream() {
    require_emscripten!();
    check_gateway(Some((
        ModuleLanguage::Cpp,
        r#"
#undef SPACETIMEDB_UNSTABLE_FEATURES
#include "spacetimedb.h"
using namespace SpacetimeDB;
SPACETIMEDB_PROCEDURE(std::string, complete, ProcedureContext ctx) {
    auto opened = ctx.ai.chat_stream({.model="fake/model", .messages={ai::ChatMessage::user("hi")}});
    if (opened.is_err()) return opened.unwrap_err().message;
    auto& stream = opened.unwrap();
    auto first = stream.next();
    if (first.is_err() || first.unwrap().value_or("") != "first") return std::string("bad delta");
    auto result = stream.response();
    if (result.is_err()) return result.unwrap_err().message;
    const auto& reply = result.unwrap();
    if (reply.text != "first second" || reply.usage.energy_tev != 10 ||
        reply.usage.prompt_tokens != 3 || reply.tool_calls.at(0).arguments != "{}") return std::string("bad reply");
    return reply.finish_reason;
}
"#,
    )));
}

fn check_gateway(source: Option<(ModuleLanguage, &str)>) {
    require_local_server!();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (requests_tx, requests) = mpsc::channel();
    let gateway = axum::Router::new().fallback(move |uri: Uri, body: String| {
        let request: serde_json::Value = serde_json::from_str(&body).unwrap();
        let streaming = request["stream"] == true;
        requests_tx.send((uri.to_string(), request)).unwrap();
        async move {
            if streaming {
                let events = r#"data: {"choices":[{"delta":{"content":"first"}}],"usage":{"prompt_tokens":3}}

data: {"choices":[{"delta":{"content":" second","tool_calls":[{"index":0,"id":"a","function":{"name":"get","arguments":"{}"}}]},"finish_reason":"tool_calls"}]}

data: {"choices":[],"usage":{"energy_tev":10}}

data: [DONE]

"#;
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
    let builder = Smoketest::builder().data_dir_fixture(data_dir.path(), "");
    let test = if let Some((language, code)) = source {
        let mut test = builder.autopublish(false).build();
        test.publish()
            .name("gateway-test")
            .source(language, "gateway-test", code)
            .run()
            .unwrap();
        test
    } else {
        let test = builder.precompiled_module("ai-gateway").build();
        let reply = test.call_output("chat", &[]);
        assert!(String::from_utf8_lossy(&reply.stdout).contains("hello"), "{reply:?}");
        let (uri, body) = requests.try_recv().unwrap();
        assert_eq!(uri, "/ai/v1/chat/completions");
        assert_eq!(body["model"], "fake/model");
        test
    };

    // The procedure checks both text fragments, the tool arguments, and the final charge.
    let reply = test.call_output("complete", &[]);
    assert!(
        reply.status.success() && String::from_utf8_lossy(&reply.stdout).contains("tool_calls"),
        "{reply:?}"
    );
    let (uri, body) = requests.try_recv().unwrap();
    assert_eq!(uri, "/ai/v1/chat/completions");
    assert_eq!(body["stream"], true);
}
