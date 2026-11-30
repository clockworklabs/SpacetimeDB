use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use spacetimedb_smoketests::{require_local_server, Smoketest};

/// One request the fake gateway received.
#[derive(Debug, Clone)]
struct Received {
    path: String,
    authorization: String,
    body: String,
}

/// A fake AI Gateway on a local port. Each model name picks a reply: `fake/echo` succeeds,
/// `fake/status-N` answers with status N.
fn spawn_fake_gateway() -> (u16, Arc<Mutex<Vec<Received>>>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("failed to bind fake gateway");
    let port = listener.local_addr().unwrap().port();
    let received = Arc::new(Mutex::new(Vec::new()));
    let log = received.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let log = log.clone();
            std::thread::spawn(move || answer(stream, &log));
        }
    });
    (port, received)
}

fn answer(stream: TcpStream, log: &Mutex<Vec<Received>>) {
    stream.set_read_timeout(Some(Duration::from_secs(10))).ok();
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut request_line = String::new();
    reader.read_line(&mut request_line).unwrap();
    let path = request_line.split_whitespace().nth(1).unwrap_or_default().to_owned();
    let (mut length, mut authorization) = (0, String::new());
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        let (name, value) = line.split_once(':').unwrap_or((line, ""));
        match name.to_ascii_lowercase().as_str() {
            "content-length" => length = value.trim().parse().unwrap_or(0),
            "authorization" => authorization = value.trim().to_owned(),
            _ => {}
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    let body = String::from_utf8_lossy(&body).into_owned();
    log.lock().unwrap().push(Received {
        path,
        authorization,
        body: body.clone(),
    });

    let (status, reply) = match body.split("fake/status-").nth(1) {
        Some(rest) => (
            rest[..3].to_owned(),
            r#"{"error":{"code":"upstream_error","message":"fake failure"}}"#.to_owned(),
        ),
        None => (
            "200".to_owned(),
            r#"{"choices":[{"index":0,"message":{"role":"assistant","content":"hello"},"finish_reason":"stop"}],"usage":{"prompt_tokens":1,"completion_tokens":1,"energy_tev":0.5}}"#.to_owned(),
        ),
    };
    let mut stream = stream;
    write!(
        stream,
        "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}",
        reply.len()
    )
    .unwrap();
}

/// Decodes the payload of a JWT without checking its signature.
fn token_claims(authorization: &str) -> serde_json::Value {
    use base64::Engine;
    let token = authorization.strip_prefix("Bearer ").expect("bearer token");
    let payload = token.split('.').nth(1).expect("JWT payload");
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload)
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[test]
fn test_ai_calls_go_to_the_gateway_signed_once() {
    require_local_server!();
    let (port, received) = spawn_fake_gateway();
    let test = Smoketest::builder()
        .server_config(&format!("[ai-gateway]\nbase-url = \"http://127.0.0.1:{port}/ai/v1\"\n"))
        .precompiled_module("ai-gateway")
        .build();
    let database = test.database_identity.clone().expect("published database");

    let reply = test.call_output("chat", &["\"fake/echo\""]);
    let stdout = String::from_utf8_lossy(&reply.stdout);
    assert!(stdout.contains("text=hello energy_tev=0.5"), "chat reply: {stdout}");

    let calls = received.lock().unwrap().clone();
    assert_eq!(calls.len(), 1, "one request per call: {calls:?}");
    assert_eq!(calls[0].path, "/ai/v1/chat/completions");
    assert!(calls[0].body.contains(r#""model":"fake/echo""#), "{}", calls[0].body);
    let claims = token_claims(&calls[0].authorization);
    assert_eq!(claims["iss"], "spacetimedb-ai-v1");
    assert_eq!(claims["db"], database.to_lowercase());
    assert!(claims["exp"].as_u64().unwrap() - claims["iat"].as_u64().unwrap() <= 60);
    for claim in ["req", "jti", "deadline_ms"] {
        assert!(!claims[claim].is_null(), "token has no {claim}");
    }

    // The library sends each call once; retrying is the gateway's job.
    for status in ["503", "429"] {
        received.lock().unwrap().clear();
        let reply = test.call_output("chat", &[&format!("\"fake/status-{status}\"")]);
        let stdout = String::from_utf8_lossy(&reply.stdout);
        assert!(
            stdout.contains("error upstream_error: fake failure"),
            "status {status}: {stdout}"
        );
        assert_eq!(received.lock().unwrap().len(), 1, "status {status} sent more than once");
    }
}
