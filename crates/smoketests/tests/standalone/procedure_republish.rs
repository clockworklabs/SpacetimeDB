use spacetimedb_smoketests::{modules, random_string, require_local_server, require_pnpm, ModuleLanguage, Smoketest};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread::JoinHandle;
use std::time::Duration;

const TYPESCRIPT: &str = r#"
import { schema, t, table } from 'spacetimedb/server';
const writes = table({ public: true }, { marker: t.string() });
const db = schema({ writes });
export default db;

export const write_after_http = db.procedure({ url: t.string(), marker: t.string() }, t.unit(), (ctx, { url, marker }) => {
    if (url) {
        try { ctx.http.fetch(url); } catch {}
    }
    ctx.withTx(tx => tx.db.writes.insert({ marker: marker + '-v1' }));
    return {};
});
"#;

#[test]
fn wasm_republish_cancels_procedure() {
    require_local_server!();
    let mut test = Smoketest::builder().precompiled_module("http-egress").build();
    // A custom section named "v2" changes the program hash without changing the schema.
    let mut wasm = std::fs::read(modules::precompiled_module("http-egress")).unwrap();
    wasm.extend_from_slice(b"\0\x03\x02v2");
    let path = test.project_dir.path().join("v2.wasm");
    std::fs::write(&path, wasm).unwrap();
    test.use_precompiled_wasm_path(path).unwrap();
    check_republish(&mut test, |test| {
        test.publish().current_database().unwrap().run().unwrap();
    });
}

#[test]
fn v8_republish_cancels_procedure() {
    require_local_server!();
    require_pnpm!();
    let mut test = Smoketest::builder().autopublish(false).build();
    test.publish()
        .name(random_string())
        .source(ModuleLanguage::TypeScript, "v1", TYPESCRIPT)
        .run()
        .unwrap();
    check_republish(&mut test, |test| {
        test.publish()
            .current_database()
            .unwrap()
            .source(ModuleLanguage::TypeScript, "v2", TYPESCRIPT.replace("-v1", "-v2"))
            .run()
            .unwrap();
    });
}

#[test]
fn unchanged_and_rejected_publishes_keep_the_procedure_running() {
    require_local_server!();
    let mut test = Smoketest::builder().precompiled_module("http-egress").build();
    let (mut socket, call) = pending_write(&test);
    test.publish().current_database().unwrap().run().unwrap();

    // The default migration policy rejects the removal of a public table.
    let path = format!("/v1/database/{}", test.database_identity.as_ref().unwrap());
    let incompatible = std::fs::read(modules::precompiled_module("noop")).unwrap();
    let rejected = test.api_call_with_body("PUT", &path, Some(&incompatible)).unwrap();
    assert_eq!(rejected.status_code, 400, "{}", rejected.text().unwrap());
    let error = rejected.text().unwrap();
    assert!(error.contains("client-breaking") || error.contains("writes"), "{error}");

    socket.write_all(b"HTTP/1.1 204 No Content\r\n\r\n").unwrap();
    assert!(call.join().unwrap().is_success());
    assert!(test
        .sql_confirmed("SELECT marker FROM writes")
        .unwrap()
        .contains("original"));
}

fn pending_write(test: &Smoketest) -> (TcpStream, JoinHandle<reqwest::StatusCode>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let db = test.database_identity.as_ref().unwrap();
    let endpoint = format!("{}/v1/database/{db}/call/write_after_http", test.server_url);
    let token = test.read_token().unwrap();
    let call = std::thread::spawn(move || {
        reqwest::blocking::Client::new()
            .post(endpoint)
            .bearer_auth(token)
            .json(&[url.as_str(), "original"])
            .timeout(Duration::from_secs(30))
            .send()
            .unwrap()
            .status()
    });

    listener.set_nonblocking(true).unwrap();
    let socket = loop {
        match listener.accept() {
            Ok((socket, _)) => break socket,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock && !call.is_finished() => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => panic!("procedure did not reach the HTTP server: {e}"),
        }
    };
    socket.set_nonblocking(false).unwrap();
    socket.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    assert!(BufReader::new(&socket)
        .lines()
        .map(Result::unwrap)
        .any(|line| line.is_empty()));
    (socket, call)
}

fn check_republish(test: &mut Smoketest, republish: impl FnOnce(&mut Smoketest)) {
    let (mut socket, call) = pending_write(test);
    republish(test);

    // If the request survives, release it to expose a stale write.
    let mut byte = [0u8; 1];
    let closed = match socket.read(&mut byte) {
        Ok(0) => true,
        Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => true,
        _ => {
            socket.write_all(b"HTTP/1.1 204 No Content\r\n\r\n").unwrap();
            false
        }
    };
    let status = call.join().unwrap();
    test.call("write_after_http", &["", "fresh"]).unwrap();
    let rows = test.sql_confirmed("SELECT marker FROM writes").unwrap();
    assert!(
        !rows.contains("original"),
        "old procedure committed after republish: {rows}"
    );
    assert!(rows.contains("fresh"), "new procedure failed to commit: {rows}");
    assert!(closed, "republish left the old request running");
    assert!(!status.is_success());
}
