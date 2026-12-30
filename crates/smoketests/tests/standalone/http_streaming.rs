use spacetimedb_smoketests::{random_string, require_local_server, require_pnpm, ModuleLanguage, Smoketest};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::{Duration, Instant};

const TYPESCRIPT: &str = r#"
import { schema, t, errors } from 'spacetimedb/server';
import 'spacetimedb/server/streaming';

const db = schema({});
export default db;

export const decode_split_character = db.procedure({}, t.unit(), () => {
    const decoder = new TextDecoder('utf-8', { fatal: true });
    const text = 'A\u00a2\u20ac\u{1f30d}B';
    let decoded = '';
    for (const byte of new TextEncoder().encode(text)) {
        decoded += decoder.decode(Uint8Array.of(byte), { stream: true });
    }
    if (decoded + decoder.decode() !== text) throw new Error('split character');

    const lossy = new TextDecoder();
    const tail = Uint8Array.of(0xe2, 0x82);
    if (lossy.decode(tail, { stream: true }) !== '' || lossy.decode() !== '\ufffd') {
        throw new Error('incomplete character');
    }
    decoder.decode(tail, { stream: true });
    try { decoder.decode(); }
    catch (e) { if (e instanceof TypeError) return {}; throw e; }
    throw new Error('accepted incomplete UTF-8');
});

export const stream = db.procedure({ url: t.string(), mode: t.string() }, t.unit(), (ctx, { url, mode }) => {
    const response = ctx.http.fetchStreaming(url);
    if (response.status !== 206 || !response.ok || response.headers.get('x-test') !== 'stream') {
        throw new Error('missing response metadata');
    }
    const it = response[Symbol.iterator]();
    switch (mode) {
        case 'read': {
            const first = it.next().value;
            if (first.length !== 1 || first[0] !== 65) throw new Error('expected A');
            ctx.withTx(() => {});
            ctx.http.fetch(url + 'ack');
            const rest = [];
            for (const chunk of response) rest.push(...chunk);
            if (String.fromCharCode(...rest) !== 'BC') throw new Error('expected BC');
            break;
        }
        case 'transaction':
            ctx.withTx(() => {
                try { it.next(); }
                catch (e) { if (e instanceof errors.WouldBlockTransaction) return; throw e; }
                throw new Error('read inside a transaction');
            });
            break;
        case 'truncated':
            if (it.next().value[0] !== 65) throw new Error('expected A');
            try { it.next(); }
            catch (e) { if (e instanceof errors.HttpError) break; throw e; }
            throw new Error('accepted truncated response');
        case 'close':
            for (const _ of response) break;
            ctx.http.fetch(url + 'ack');
            response.close();
            break;
        case 'abandon': break;
        case 'trap': throw new Error('stream test trap');
    }
    return {};
});
"#;

const TIMEOUT: Duration = Duration::from_secs(10);

fn accept(listener: &TcpListener, path: &str) -> TcpStream {
    let start = Instant::now();
    let socket = loop {
        match listener.accept() {
            Ok((socket, _)) => break socket,
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock && start.elapsed() < TIMEOUT => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(err) => panic!("expected request for {path}: {err}"),
        }
    };
    socket.set_nonblocking(false).unwrap();
    socket.set_read_timeout(Some(TIMEOUT)).unwrap();
    let mut lines = BufReader::new(&socket).lines().map(Result::unwrap);
    assert_eq!(lines.next().unwrap(), format!("GET {path} HTTP/1.1"));
    assert!(lines.any(|line| line.is_empty()));
    socket
}

fn exercise(test: &Smoketest) {
    for mode in ["read", "transaction", "truncated", "close", "abandon", "trap"] {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let mut socket = accept(&listener, "/");
            socket.write_all(b"HTTP/1.1 206 Partial Content\r\nX-Test: stream\r\nContent-Length: 3\r\nConnection: close\r\n\r\nA").unwrap();
            if mode == "truncated" {
                return;
            }
            if mode != "read" {
                match socket.read(&mut [0u8; 1]) {
                    Ok(0) => (),
                    Err(err) if err.kind() == std::io::ErrorKind::ConnectionReset => (),
                    other => panic!("{mode}: expected the host to close the response, got {other:?}"),
                }
            }
            // The procedure must read the prefix or close the stream before it can finish.
            if matches!(mode, "read" | "close") {
                accept(&listener, "/ack")
                    .write_all(b"HTTP/1.1 204 No Content\r\n\r\n")
                    .unwrap();
            }
            if mode == "read" {
                socket.write_all(b"BC").unwrap();
            }
        });
        let result = test.call("stream", &[&url, mode]);
        server.join().unwrap();
        if mode == "trap" {
            assert!(result.is_err(), "expected a procedure trap");
        } else {
            result.unwrap_or_else(|err| panic!("{mode}: {err:#}"));
        }
    }
}

#[test]
fn http_streaming_wasm() {
    require_local_server!();
    exercise(&Smoketest::builder().precompiled_module("http-egress").build());
}

#[test]
fn http_streaming_v8() {
    require_local_server!();
    require_pnpm!();
    let mut test = Smoketest::builder().autopublish(false).build();
    test.publish()
        .name(format!("http-streaming-{}", random_string()))
        .source(ModuleLanguage::TypeScript, "http-streaming", TYPESCRIPT)
        .run()
        .unwrap();
    test.call("decode_split_character", &[]).unwrap();
    exercise(&test);
}
