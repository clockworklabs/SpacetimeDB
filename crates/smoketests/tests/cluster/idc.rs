use std::time::{Duration, Instant};

use spacetimedb_smoketests::{
    copy_module_fixture, parse_identity_from_publish_output, patch_module_cargo_to_local_bindings, random_string,
    Smoketest,
};

struct IdcTest {
    test: Smoketest,
    receiver: String,
    /// The receiver of the sender's `auth` dependency; usually the same as `receiver`.
    auth_receiver: String,
    sender: String,
}

impl IdcTest {
    fn new() -> Self {
        let mut test = Smoketest::builder().autopublish(false).build();
        let receiver_db = format!("idc-receiver-{}", random_string());
        let sender_db = format!("idc-sender-{}", random_string());

        for name in ["receiver", "sender"] {
            let dir = test.project_dir.path().join(name);
            copy_module_fixture(&format!("idc-{name}"), &dir).expect("failed to copy module fixture");
            patch_module_cargo_to_local_bindings(&dir).expect("failed to patch module Cargo.toml");
        }
        std::fs::write(
            test.project_dir.path().join("spacetime.json"),
            serde_json::to_vec_pretty(&serde_json::json!({
                "server": test.server_url,
                "database": receiver_db,
                "module-path": "./receiver",
                "children": [
                    {
                        "database": sender_db,
                        "module-path": "./sender",
                        "dependencies": [{ "name": "game_world", "database": receiver_db }]
                    }
                ]
            }))
            .unwrap(),
        )
        .expect("failed to write spacetime.json");
        test.spacetime(&["generate", &sender_db])
            .expect("failed to generate receiver bindings");
        test.spacetime(&["publish", "--server", &test.server_url, "--yes=all"])
            .expect("failed to publish IDC modules");

        let resolve_identity = |database: &str| {
            let response = test
                .api_call("GET", &format!("/v1/database/{database}/identity"))
                .expect("failed to resolve database identity");
            assert!(
                response.is_success(),
                "identity lookup failed for {database}: HTTP {}",
                response.status_code
            );
            response.text().expect("invalid database identity response")
        };
        let receiver = resolve_identity(&receiver_db);
        let sender = resolve_identity(&sender_db);
        test.database_identity = Some(sender.clone());
        Self {
            test,
            auth_receiver: receiver.clone(),
            receiver,
            sender,
        }
    }

    fn publish(&self, module: &str, database: &str) -> String {
        let output = self
            .test
            .spacetime(&[
                "publish",
                "--no-config",
                "--server",
                &self.test.server_url,
                "--module-path",
                self.test.project_dir.path().join(module).to_str().unwrap(),
                "--yes=all",
                database,
            ])
            .expect("failed to publish module update");
        parse_identity_from_publish_output(&output).expect("publish output should contain database identity")
    }

    fn rows(&self, database: &str, sql: &str) -> Vec<serde_json::Value> {
        let output = self
            .test
            .spacetime(&[
                "sql",
                "--no-config",
                "--server",
                &self.test.server_url,
                "--format",
                "json",
                database,
                sql,
            ])
            .expect("failed to query database");
        let results: serde_json::Value = serde_json::from_str(&output).expect("invalid SQL JSON output");
        results[0]["rows"]
            .as_array()
            .expect("SQL result should contain rows")
            .clone()
    }

    fn enqueue(&self, bodies: &[String]) {
        self.test
            .call(
                "enqueue_pings",
                &[
                    &serde_json::to_string(&self.receiver).unwrap(),
                    &serde_json::to_string(bodies).unwrap(),
                ],
            )
            .expect("failed to enqueue pings");
    }

    fn wait_for_messages(&self, expected: &[(String, u32)]) {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            // The auto-increment columns record execution order, independently of message IDs.
            let mut delivered = self.rows(&self.receiver, "SELECT id, body, module_version FROM ping_log");
            let mut callbacks = self.rows(
                &self.sender,
                "SELECT callback_order, body, module_version, succeeded, error FROM ping_result",
            );
            delivered.sort_by_key(|row| row[0].as_u64().unwrap());
            callbacks.sort_by_key(|row| row[0].as_u64().unwrap());
            let pending = self.rows(&self.sender, "SELECT * FROM outbound_ping");
            assert!(delivered.len() <= expected.len(), "duplicate deliveries: {delivered:?}");
            assert!(callbacks.len() <= expected.len(), "duplicate callbacks: {callbacks:?}");
            if delivered.len() == expected.len() && callbacks.len() == expected.len() && pending.is_empty() {
                for (index, (body, version)) in expected.iter().enumerate() {
                    assert_eq!(delivered[index][1], *body, "receiver delivery order");
                    assert_eq!(delivered[index][2], *version, "receiver module version");
                    assert_eq!(callbacks[index][1], *body, "sender callback order");
                    assert_eq!(callbacks[index][2], *version, "sender module version");
                    assert_eq!(callbacks[index][3], true, "callback failed: {:?}", callbacks[index]);
                }
                return;
            }
            assert!(
                Instant::now() < deadline,
                "IDC did not finish: delivered={delivered:?}, callbacks={callbacks:?}, pending={pending:?}"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn send_ping_to(&self, receiver: &str, body: &str) {
        self.test
            .call(
                "enqueue_ping",
                &[
                    &serde_json::to_string(receiver).unwrap(),
                    &serde_json::to_string(body).unwrap(),
                ],
            )
            .expect("failed to enqueue ping");
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let callbacks = self.rows(
                &self.sender,
                &format!("SELECT succeeded FROM ping_result WHERE body = '{body}'"),
            );
            let pending = self.rows(&self.sender, "SELECT * FROM outbound_ping");
            if !callbacks.is_empty() && pending.is_empty() {
                assert_eq!(callbacks, vec![serde_json::json!([true])]);
                assert_eq!(
                    self.rows(receiver, &format!("SELECT body FROM ping_log WHERE body = '{body}'")),
                    vec![serde_json::json!([body])],
                );
                return;
            }
            assert!(
                Instant::now() < deadline,
                "ping {body} did not finish: {callbacks:?}, {pending:?}"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn send_detailed_ping(&self, body: &str) {
        self.test
            .call(
                "enqueue_detailed_ping",
                &[
                    &serde_json::to_string(&self.receiver).unwrap(),
                    &serde_json::to_string(body).unwrap(),
                ],
            )
            .expect("failed to enqueue detailed ping");
        let deadline = Instant::now() + Duration::from_secs(20);
        let expected_details = serde_json::json!([
            ["nested", "idc"],
            [[1, [0, []]], [2, [1, [0, "waiting"]]], [3, [1, [1, []]]]],
            [0, "optional-note"]
        ]);
        loop {
            let callbacks = self.rows(
                &self.sender,
                &format!("SELECT details FROM detailed_ping_result WHERE body = '{body}'"),
            );
            let pending = self.rows(&self.sender, "SELECT * FROM outbound_detailed_ping");
            let delivered = self.rows(
                &self.receiver,
                &format!("SELECT details FROM detailed_ping_log WHERE body = '{body}'"),
            );
            if !callbacks.is_empty() && pending.is_empty() {
                assert_eq!(delivered, vec![serde_json::json!([expected_details])]);
                assert_eq!(callbacks, vec![serde_json::json!([expected_details])]);
                return;
            }
            assert!(
                Instant::now() < deadline,
                "detailed IDC ping did not finish: delivered={delivered:?}, callbacks={callbacks:?}, pending={pending:?}"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn edit_module(&self, module: &str, from: &str, to: &str) {
        let dir = self.test.project_dir.path().join(module).join("src");
        let path = if dir.join("lib.rs").exists() {
            dir.join("lib.rs")
        } else if dir.join("lib.cpp").exists() {
            dir.join("lib.cpp")
        } else {
            dir.join("index.ts")
        };
        let source = std::fs::read_to_string(&path).unwrap().replace("\r\n", "\n");
        assert!(source.contains(from), "missing source in {module}: {from}");
        std::fs::write(&path, source.replace(from, to)).unwrap();
    }

    fn update_modules(&self, version: u32) {
        for (module, database) in [("receiver", &self.receiver), ("sender", &self.sender)] {
            self.edit_module(
                module,
                &format!("const MODULE_VERSION: u32 = {};", version - 1),
                &format!("const MODULE_VERSION: u32 = {version};"),
            );
            assert_eq!(self.publish(module, database), *database);
        }
    }
}

#[test]
fn idc_outbox_delivers_between_two_rust_modules() {
    let suite = IdcTest::new();
    suite
        .test
        .call(
            "enqueue_ping",
            &[&serde_json::to_string(&suite.receiver).unwrap(), "\"hello-idc\""],
        )
        .expect("failed to enqueue ping");
    suite.wait_for_messages(&[("hello-idc".into(), 1)]);
}

#[test]
fn idc_outbox_delivers_twenty_messages_in_order() {
    let suite = IdcTest::new();
    let bodies: Vec<_> = (0..20).map(|index| format!("message-{index}")).collect();
    suite.enqueue(&bodies);
    suite.wait_for_messages(&bodies.into_iter().map(|body| (body, 1)).collect::<Vec<_>>());
}

#[test]
fn idc_outbox_delivers_to_two_databases_with_the_same_receiver_module() {
    let suite = IdcTest::new();
    let second_receiver = suite.publish("receiver", &format!("idc-receiver-{}", random_string()));
    assert_ne!(suite.receiver, second_receiver);

    // The same bindings work for both databases before either receiver changes.
    suite.send_ping_to(&suite.receiver, "first-receiver");
    suite.send_ping_to(&second_receiver, "second-receiver");

    // Update only the first receiver. Existing rows get revision 0; new calls supply it.
    suite.edit_module(
        "receiver",
        "    module_version: u32,\n    body: String,",
        "    module_version: u32,\n    body: String,\n    #[default(0)]\n    revision: u32,",
    );
    suite.edit_module(
        "receiver",
        "pub fn receive_ping(ctx: &spacetimedb::ReducerContext, body: String)",
        "pub fn receive_ping(ctx: &spacetimedb::ReducerContext, body: String, revision: u32)",
    );
    suite.edit_module("receiver", "        body,\n", "        body,\n        revision,\n");
    assert_eq!(suite.publish("receiver", &suite.receiver), suite.receiver);
    assert_eq!(
        suite.rows(&suite.receiver, "SELECT body, revision FROM ping_log"),
        vec![serde_json::json!(["first-receiver", 0])],
    );

    // Regenerate the first receiver's bindings and add the new argument to the sender's outbox.
    suite
        .test
        .spacetime(&["generate"])
        .expect("failed to regenerate receiver bindings");
    suite.edit_module(
        "sender",
        "    bodypo: String,",
        "    bodypo: String,\n    #[default(0)]\n    revision: u32,",
    );
    suite.edit_module(
        "sender",
        "        bodypo: body,",
        "        bodypo: body,\n        revision: 7,",
    );
    assert_eq!(suite.publish("sender", &suite.sender), suite.sender);
    suite.send_ping_to(&suite.receiver, "after-update");
    assert_eq!(
        suite.rows(
            &suite.receiver,
            "SELECT revision FROM ping_log WHERE body = 'after-update'"
        ),
        vec![serde_json::json!([7])],
    );
    assert_eq!(
        suite.rows(&second_receiver, "SELECT body FROM ping_log"),
        vec![serde_json::json!(["second-receiver"])],
    );
}

#[test]
fn idc_outboxes_deliver_in_both_directions_concurrently() {
    let suite = IdcTest::new();
    let peer = suite.publish("sender", &format!("idc-peer-{}", random_string()));
    let from_sender: Vec<_> = (0..20).map(|index| format!("sender-{index}")).collect();
    let from_peer: Vec<_> = (0..20).map(|index| format!("peer-{index}")).collect();

    // Release both calls together, without waiting for either direction's deliveries.
    let start = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        for (source, target, bodies) in [(&suite.sender, &peer, &from_sender), (&peer, &suite.sender, &from_peer)] {
            let (test, start) = (&suite.test, &start);
            scope.spawn(move || {
                start.wait();
                test.spacetime(&[
                    "call",
                    "--no-config",
                    "--server",
                    &test.server_url,
                    "--",
                    source,
                    "enqueue_pings",
                    &serde_json::to_string(target).unwrap(),
                    &serde_json::to_string(bodies).unwrap(),
                ])
                .expect("failed to enqueue concurrent pings");
            });
        }
    });

    for (database, incoming, outgoing) in [
        (&suite.sender, &from_peer, &from_sender),
        (&peer, &from_sender, &from_peer),
    ] {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let mut delivered = suite.rows(database, "SELECT id, body FROM ping_log");
            let mut callbacks = suite.rows(database, "SELECT callback_order, body, succeeded FROM ping_result");
            let pending = suite.rows(database, "SELECT * FROM outbound_ping");
            assert!(delivered.len() <= incoming.len(), "duplicate deliveries: {delivered:?}");
            assert!(callbacks.len() <= outgoing.len(), "duplicate callbacks: {callbacks:?}");
            if delivered.len() == incoming.len() && callbacks.len() == outgoing.len() && pending.is_empty() {
                delivered.sort_by_key(|row| row[0].as_u64().unwrap());
                callbacks.sort_by_key(|row| row[0].as_u64().unwrap());
                for (row, body) in delivered.iter().zip(incoming) {
                    assert_eq!(row[1], *body, "delivery order for {database}");
                }
                for (row, body) in callbacks.iter().zip(outgoing) {
                    assert_eq!(row[1], *body, "callback order for {database}");
                    assert_eq!(row[2], true, "callback failed: {row:?}");
                }
                break;
            }
            assert!(
                Instant::now() < deadline,
                "bidirectional IDC did not finish for {database}: delivered={delivered:?}, callbacks={callbacks:?}, pending={pending:?}"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

#[test]
fn idc_outbox_preserves_order_across_module_updates() {
    let suite = IdcTest::new();
    let mut expected = Vec::new();
    for version in 1..=4 {
        if version == 2 {
            // Rename the Rust accessor while preserving the canonical name used by the old bindings.
            suite.edit_module(
                "receiver",
                "#[spacetimedb::reducer]\npub fn receive_ping",
                "#[spacetimedb::reducer(name = \"receive_ping\")]\npub fn accept_ping",
            );
        }
        if version > 1 {
            suite.update_modules(version);
        }
        let bodies: Vec<_> = (expected.len()..expected.len() + 5)
            .map(|index| format!("message-{index}"))
            .collect();
        suite.enqueue(&bodies);
        expected.extend(bodies.into_iter().map(|body| (body, version)));
        suite.wait_for_messages(&expected);
    }
}

#[test]
fn idc_outbox_uses_regenerated_bindings_after_argument_reordering() {
    let suite = IdcTest::new();
    suite.send_detailed_ping("before-update");

    // Changing parameter order changes the signature hash and the outbox's argument-column mapping.
    // The stored row types stay the same, so both databases can be updated without clearing data.
    suite.edit_module(
        "receiver",
        "body: String, details: PingDetails",
        "details: PingDetails, body: String",
    );
    suite
        .test
        .spacetime(&["generate"])
        .expect("failed to regenerate receiver bindings");
    assert_eq!(suite.publish("receiver", &suite.receiver), suite.receiver);
    // The regenerated bindings map the unchanged sender columns into the new argument order.
    assert_eq!(suite.publish("sender", &suite.sender), suite.sender);

    suite.send_detailed_ping("after-update");
}

/// The module path of a fixture prepared by [`prepare_fixture`] under `name`.
/// `spacetime init` puts a C# module in a `spacetimedb` subdirectory.
fn fixture_module_path(name: &str, fixture: &str) -> String {
    if fixture.ends_with("-cs") {
        format!("./{name}/spacetimedb")
    } else {
        format!("./{name}")
    }
}

/// Copy a Rust, TypeScript (`-ts`), C# (`-cs`) or C++ (`-cpp`) module fixture into the project
/// as `name`, using the workspace's bindings. TypeScript dependencies are installed when
/// `install` is set.
fn prepare_fixture(test: &mut Smoketest, name: &str, fixture_name: &str, install: bool) {
    use spacetimedb_smoketests::{copy_cpp_module_fixture, pnpm, workspace_root};

    let dir = test.project_dir.path().join(name);
    if fixture_name.ends_with("-cpp") {
        copy_cpp_module_fixture(fixture_name, &dir).unwrap();
        return;
    }
    let fixture = workspace_root().join("crates/smoketests/modules").join(fixture_name);
    if fixture_name.ends_with("-cs") {
        let source = std::fs::read_to_string(fixture.join("Lib.cs")).unwrap();
        test.prepare_csharp_module_source(name, name, &source).unwrap();
        return;
    }
    if !fixture_name.ends_with("-ts") {
        copy_module_fixture(fixture_name, &dir).unwrap();
        patch_module_cargo_to_local_bindings(&dir).unwrap();
        return;
    }
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::copy(fixture.join("src/index.ts"), dir.join("src/index.ts")).unwrap();
    std::fs::copy(fixture.join("tsconfig.json"), dir.join("tsconfig.json")).unwrap();
    let mut package: serde_json::Value =
        serde_json::from_slice(&std::fs::read(fixture.join("package.json")).unwrap()).unwrap();
    package["dependencies"]["spacetimedb"] =
        format!("file:{}", workspace_root().join("crates/bindings-typescript").display()).into();
    std::fs::write(dir.join("package.json"), serde_json::to_vec_pretty(&package).unwrap()).unwrap();
    if install {
        pnpm(&["install"], &dir).unwrap();
    }
}

#[test]
fn idc_self_outbox_uses_none_case_policy() {
    check_self_outbox("idc-self-outbox");
}

#[test]
fn idc_typescript_self_outbox_uses_none_case_policy() {
    spacetimedb_smoketests::require_pnpm!();
    spacetimedb_smoketests::build_typescript_sdk().expect("failed to build TypeScript SDK");
    check_self_outbox("idc-self-outbox-ts");
}

#[test]
fn idc_csharp_self_outbox_uses_none_case_policy() {
    spacetimedb_smoketests::require_dotnet!();
    check_self_outbox("idc-self-outbox-cs");
}

#[test]
fn idc_cpp_self_outbox_uses_none_case_policy() {
    spacetimedb_smoketests::require_emscripten!();
    check_self_outbox("idc-self-outbox-cpp");
}

/// Publish a module whose outbox calls its own reducer, without receiver bindings,
/// and send one message to the database itself.
fn check_self_outbox(fixture: &str) {
    let mut test = Smoketest::builder().autopublish(false).build();
    let database = format!("idc-self-{}", random_string());
    prepare_fixture(&mut test, "self_outbox", fixture, true);
    // One database is both sender and receiver, so only `publish` and `rows` are used.
    let mut idc = IdcTest {
        test,
        receiver: String::new(),
        auth_receiver: String::new(),
        sender: String::new(),
    };
    let identity = idc.publish(&fixture_module_path("self_outbox", fixture), &database);
    idc.test.database_identity = Some(identity.clone());
    let message = serde_json::json!([42, [[0, [7, [0, "self-message"]]], [0, [8, [1, []]]], [1, []]]]);
    idc.test
        .call(
            "enqueuePing",
            &[&serde_json::to_string(&identity).unwrap(), &message.to_string()],
        )
        .expect("failed to enqueue self-referential message");

    // The outbox row is deleted once the on_result reducer has run.
    let deadline = Instant::now() + Duration::from_secs(20);
    while !idc.rows(&database, "SELECT id FROM outbound_ping").is_empty() {
        assert!(Instant::now() < deadline, "self IDC did not finish");
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(
        idc.rows(&database, "SELECT body FROM delivered_ping"),
        vec![serde_json::json!([message])]
    );
    assert_eq!(
        idc.rows(&database, "SELECT body, error FROM ping_results"),
        vec![serde_json::json!([message, [1, []]])]
    );
}

#[test]
fn idc_generated_receiver_types_are_scoped_by_dependency() {
    // The world outbox uses the Rust shortcut; the auth outbox uses a manual table.
    let mut test = Smoketest::builder().autopublish(false).build();
    let world_db = format!("idc-world-{}", random_string());
    let auth_db = format!("idc-auth-{}", random_string());
    let sender_db = format!("idc-scoped-sender-{}", random_string());

    for (fixture, directory) in [
        ("idc-receiver", "world"),
        ("idc-receiver", "auth"),
        ("idc-two-dependencies", "sender"),
    ] {
        let module_dir = test.project_dir.path().join(directory);
        copy_module_fixture(fixture, &module_dir).expect("failed to copy IDC fixture");
        patch_module_cargo_to_local_bindings(&module_dir).expect("failed to patch module Cargo.toml");
    }
    std::fs::write(
        test.project_dir.path().join("spacetime.json"),
        serde_json::to_vec_pretty(&serde_json::json!({
            "server": test.server_url,
            "database": world_db,
            "module-path": "./world",
            "children": [
                { "database": auth_db, "module-path": "./auth" },
                {
                    "database": sender_db,
                    "module-path": "./sender",
                    "dependencies": [
                        { "name": "game_world", "database": world_db },
                        { "name": "auth", "database": auth_db }
                    ]
                }
            ]
        }))
        .unwrap(),
    )
    .expect("failed to write spacetime.json");

    test.spacetime(&["generate", &sender_db])
        .expect("failed to generate both receiver bindings");
    for dependency in ["game_world", "auth"] {
        let file = test
            .project_dir
            .path()
            .join("sender/src/remote_bindings")
            .join(dependency)
            .join("ping_details_type.rs");
        let source = std::fs::read_to_string(file).expect("generated receiver type is missing");
        assert!(source.contains(&format!("#[sats(name = \"{dependency}.PingDetails\")]")));
    }
    test.spacetime(&["publish", "--server", &test.server_url, "--yes=all"])
        .expect("failed to publish modules with same-named receiver types");

    let resolve_identity = |database: &str| {
        let response = test
            .api_call("GET", &format!("/v1/database/{database}/identity"))
            .expect("failed to resolve database identity");
        assert!(response.is_success(), "identity lookup failed for {database}");
        response.text().expect("invalid database identity response")
    };
    let world = resolve_identity(&world_db);
    let auth = resolve_identity(&auth_db);
    test.database_identity = Some(resolve_identity(&sender_db));
    test.call(
        "enqueue_both",
        &[
            &serde_json::to_string(&world).unwrap(),
            &serde_json::to_string(&auth).unwrap(),
        ],
    )
    .expect("failed to enqueue both remote messages");

    let rows = |database: &str, sql: &str| {
        let output = test
            .spacetime(&[
                "sql",
                "--no-config",
                "--server",
                &test.server_url,
                "--format",
                "json",
                database,
                sql,
            ])
            .expect("failed to query IDC database");
        let result: serde_json::Value = serde_json::from_str(&output).expect("invalid SQL JSON output");
        result[0]["rows"].as_array().unwrap().clone()
    };
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let world_messages = rows(&world_db, "SELECT body FROM detailed_ping_log");
        let auth_messages = rows(&auth_db, "SELECT body FROM detailed_ping_log");
        let world_pending = rows(&sender_db, "SELECT msg_id FROM world_wire_outbox");
        let auth_pending = rows(&sender_db, "SELECT id FROM auth_outbox");
        if world_messages == vec![serde_json::json!(["world"])]
            && auth_messages == vec![serde_json::json!(["auth"])]
            && world_pending.is_empty()
            && auth_pending.is_empty()
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "scoped IDC did not finish: world={world_messages:?}, auth={auth_messages:?}, world_pending={world_pending:?}, auth_pending={auth_pending:?}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}
impl IdcTest {
    /// Publishes a receiver and a sender fixture. The suffix picks the language: `-ts` for
    /// TypeScript, `-cs` for C#, `-cpp` for C++, none for Rust.
    fn new_with_fixtures(receiver_fixture: &str, sender_fixture: &str) -> Self {
        Self::new_with_receivers(receiver_fixture, None, sender_fixture)
    }

    /// Like `new_with_fixtures`, but `auth_fixture` publishes a separate receiver for the
    /// sender's `auth` dependency. Without it, both dependencies name the same receiver.
    fn new_with_receivers(receiver_fixture: &str, auth_fixture: Option<&str>, sender_fixture: &str) -> Self {
        use spacetimedb_smoketests::{build_typescript_sdk, pnpm};

        let mut fixtures = vec![("receiver", receiver_fixture), ("sender", sender_fixture)];
        fixtures.extend(auth_fixture.map(|fixture| ("auth", fixture)));
        if fixtures.iter().any(|(_, fixture)| fixture.ends_with("-ts")) {
            build_typescript_sdk().expect("failed to build TypeScript SDK");
        }
        let mut test = Smoketest::builder().autopublish(false).build();
        let receiver_db = format!("idc-ts-receiver-{}", random_string());
        let auth_db = auth_fixture.map(|_| format!("idc-ts-auth-{}", random_string()));
        let sender_db = format!("idc-ts-sender-{}", random_string());
        let project = test.project_dir.path().to_path_buf();
        let module_path = fixture_module_path;
        for &(name, fixture_name) in &fixtures {
            // The sender is installed once its bindings are generated.
            prepare_fixture(&mut test, name, fixture_name, name != "sender");
        }
        let mut children = Vec::new();
        if let (Some(database), Some(fixture)) = (&auth_db, auth_fixture) {
            children.push(serde_json::json!({ "database": database, "module-path": module_path("auth", fixture) }));
        }
        children.push(serde_json::json!({
            "database": sender_db,
            "module-path": module_path("sender", sender_fixture),
            // The TypeScript, C# and C++ senders also use a second dependency.
            "dependencies": if sender_fixture != "idc-sender" {
                serde_json::json!([
                    { "name": "game_world", "database": receiver_db },
                    { "name": "auth", "database": auth_db.as_ref().unwrap_or(&receiver_db) }
                ])
            } else {
                serde_json::json!([{ "name": "game_world", "database": receiver_db }])
            }
        }));
        std::fs::write(
            project.join("spacetime.json"),
            serde_json::to_vec_pretty(&serde_json::json!({
                "server": test.server_url,
                "database": receiver_db,
                "module-path": module_path("receiver", receiver_fixture),
                "children": children
            }))
            .unwrap(),
        )
        .unwrap();
        test.spacetime(&["generate", &sender_db])
            .expect("failed to generate receiver bindings");
        if sender_fixture.ends_with("-ts") {
            pnpm(&["install"], &project.join("sender")).unwrap();
        }
        for &(name, fixture) in &fixtures {
            if fixture.ends_with("-ts") {
                pnpm(&["exec", "tsc", "--noEmit"], &project.join(name)).expect("TypeScript IDC fixture must typecheck");
            }
        }
        test.spacetime(&["publish", "--server", &test.server_url, "--yes=all"])
            .expect("failed to publish IDC modules");
        let identity = |name: &str| {
            let response = test.api_call("GET", &format!("/v1/database/{name}/identity")).unwrap();
            assert!(response.is_success());
            response.text().unwrap()
        };
        let receiver = identity(&receiver_db);
        let auth_receiver = auth_db.as_deref().map_or_else(|| receiver.clone(), identity);
        let sender = identity(&sender_db);
        test.database_identity = Some(sender.clone());
        Self {
            test,
            receiver,
            auth_receiver,
            sender,
        }
    }

    /// Sends `reject`, which the TypeScript and C# receivers reject, and checks `on_result` gets the error.
    fn send_rejected_ping(&self) {
        self.test
            .call(
                "enqueue_ping",
                &[&serde_json::to_string(&self.receiver).unwrap(), "\"reject\""],
            )
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let callbacks = self.rows(
                &self.sender,
                "SELECT succeeded, error FROM ping_result WHERE body = 'reject'",
            );
            if !callbacks.is_empty() && self.rows(&self.sender, "SELECT * FROM outbound_ping").is_empty() {
                assert_eq!(callbacks, vec![serde_json::json!([false, [0, "rejected"]])]);
                assert!(self
                    .rows(&self.receiver, "SELECT id FROM ping_log WHERE body = 'reject'")
                    .is_empty());
                return;
            }
            assert!(
                Instant::now() < deadline,
                "failed IDC callback did not complete: {callbacks:?}"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// Sends a detailed ping through each dependency.
    fn send_to_two_dependencies(&self) {
        self.test
            .call(
                "enqueue_two_dependencies",
                &[
                    &serde_json::to_string(&self.receiver).unwrap(),
                    &serde_json::to_string(&self.auth_receiver).unwrap(),
                ],
            )
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let world = self.rows(
                &self.receiver,
                "SELECT body FROM detailed_ping_log WHERE body = 'world-dependency'",
            );
            let auth = self.rows(
                &self.auth_receiver,
                "SELECT body FROM detailed_ping_log WHERE body = 'auth-dependency'",
            );
            let world_pending = self.rows(&self.sender, "SELECT msg_id FROM outbound_detailed_ping");
            let auth_pending = self.rows(&self.sender, "SELECT msg_id FROM outbound_auth_details");
            if !world.is_empty() && !auth.is_empty() && world_pending.is_empty() && auth_pending.is_empty() {
                assert_eq!(world, vec![serde_json::json!(["world-dependency"])]);
                assert_eq!(auth, vec![serde_json::json!(["auth-dependency"])]);
                assert_eq!(
                    self.rows(&self.sender, "SELECT details FROM sender_details"),
                    vec![serde_json::json!([["sender"]])]
                );
                return;
            }
            assert!(
                Instant::now() < deadline,
                "two-dependency delivery did not complete: world={world:?}, auth={auth:?}"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

#[test]
fn idc_outbox_delivers_between_typescript_modules() {
    spacetimedb_smoketests::require_pnpm!();
    // The sender's ping outbox uses generated sugar; detailed pings use a manual declaration.
    let suite = IdcTest::new_with_fixtures("idc-receiver-ts", "idc-sender-ts");
    let bodies: Vec<_> = (0..20).map(|i| format!("typescript-{i}")).collect();
    suite.enqueue(&bodies);
    suite.wait_for_messages(&bodies.into_iter().map(|body| (body, 1)).collect::<Vec<_>>());
    suite.send_detailed_ping("nested-typescript");
    suite.send_rejected_ping();
}

#[test]
fn idc_typescript_generated_types_are_scoped_by_dependency() {
    spacetimedb_smoketests::require_pnpm!();
    let suite = IdcTest::new_with_fixtures("idc-receiver-ts", "idc-sender-ts");
    suite.send_to_two_dependencies();
}

#[test]
fn idc_typescript_uses_regenerated_bindings_after_argument_reordering() {
    spacetimedb_smoketests::require_pnpm!();
    let suite = IdcTest::new_with_fixtures("idc-receiver-ts", "idc-sender-ts");
    suite.send_detailed_ping("before-reorder");
    suite.edit_module(
        "receiver",
        "{ body: t.string(), details },",
        "{ details, body: t.string() },",
    );
    suite
        .test
        .spacetime(&["generate"])
        .expect("failed to regenerate TypeScript receiver bindings");
    assert_eq!(suite.publish("receiver", &suite.receiver), suite.receiver);
    assert_eq!(suite.publish("sender", &suite.sender), suite.sender);
    suite.send_detailed_ping("after-reorder");
}

#[test]
fn idc_typescript_sender_calls_rust_receiver() {
    spacetimedb_smoketests::require_pnpm!();
    let suite = IdcTest::new_with_fixtures("idc-receiver", "idc-sender-ts");
    suite.send_ping_to(&suite.receiver, "typescript-to-rust");
    suite.send_detailed_ping("nested-rust");
}

#[test]
fn idc_typescript_preserves_canonical_name_case_after_accessor_rename() {
    spacetimedb_smoketests::require_pnpm!();
    let suite = IdcTest::new_with_fixtures("idc-receiver-ts", "idc-sender-ts");
    // Receive_Ping and receive_ping have identical signatures but different behavior.
    // The generated receivePing accessor must retain the exact canonical name.
    suite.send_ping_to(&suite.receiver, "before-rename");

    suite.edit_module("receiver", "export const receivePing =", "export const renamedPing =");
    assert_eq!(suite.publish("receiver", &suite.receiver), suite.receiver);
    // Changing only the receiver's accessor needs neither regenerated bindings
    // nor a sender update: its canonical name remains Receive_Ping.
    suite.send_ping_to(&suite.receiver, "after-rename");
    suite.wait_for_messages(&[("before-rename".into(), 1), ("after-rename".into(), 1)]);
}

#[test]
fn idc_rust_sender_calls_typescript_receiver() {
    spacetimedb_smoketests::require_pnpm!();
    let suite = IdcTest::new_with_fixtures("idc-receiver-ts", "idc-sender");
    // Rust's receive_ping / receive_detailed_ping handles must dispatch to
    // Receive_Ping / Receive_DetailedPing, preserving canonical-name casing.
    suite.send_ping_to(&suite.receiver, "rust-to-typescript");
    suite.send_detailed_ping("nested-typescript-from-rust");
}

impl IdcTest {
    /// Waits until the sender has no pending pings, then returns the `[succeeded, error]`
    /// rows its on_result reducer recorded for `body`.
    fn ping_result_after_delivery(&self, body: &str) -> Vec<serde_json::Value> {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if self.rows(&self.sender, "SELECT * FROM outbound_ping").is_empty() {
                return self.rows(
                    &self.sender,
                    &format!("SELECT succeeded, error FROM ping_result WHERE body = '{body}'"),
                );
            }
            assert!(Instant::now() < deadline, "ping {body} was not delivered");
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn received_pings(&self, body: &str) -> Vec<serde_json::Value> {
        self.rows(
            &self.receiver,
            &format!("SELECT body FROM ping_log WHERE body = '{body}'"),
        )
    }
}

#[test]
fn idc_outbox_delivers_between_cpp_modules() {
    spacetimedb_smoketests::require_emscripten!();
    // The sender's ping outbox is a manual declaration; detailed pings use SPACETIMEDB_OUTBOX_FOR.
    let suite = IdcTest::new_with_fixtures("idc-receiver-cpp", "idc-sender-cpp");
    let bodies: Vec<_> = (0..20).map(|i| format!("cpp-{i}")).collect();
    suite.enqueue(&bodies);
    suite.wait_for_messages(&bodies.into_iter().map(|body| (body, 1)).collect::<Vec<_>>());
    suite.send_detailed_ping("nested-cpp");

    // A receiver error reaches on_result, and the receiver's changes roll back.
    suite
        .test
        .call(
            "enqueue_ping",
            &[&serde_json::to_string(&suite.receiver).unwrap(), "\"reject\""],
        )
        .unwrap();
    assert_eq!(
        suite.ping_result_after_delivery("reject"),
        vec![serde_json::json!([false, [0, "rejected"]])]
    );
    assert!(suite.received_pings("reject").is_empty());
}

#[test]
fn idc_cpp_generated_types_are_scoped_by_dependency() {
    spacetimedb_smoketests::require_emscripten!();
    let suite = IdcTest::new_with_fixtures("idc-receiver-cpp", "idc-sender-cpp");
    suite.send_to_two_dependencies();
}

#[test]
fn idc_cpp_sender_calls_rust_receiver() {
    spacetimedb_smoketests::require_emscripten!();
    let suite = IdcTest::new_with_fixtures("idc-receiver", "idc-sender-cpp");
    suite.send_ping_to(&suite.receiver, "cpp-to-rust");
    suite.send_detailed_ping("nested-rust-from-cpp");
}

#[test]
fn idc_rust_sender_calls_cpp_receiver() {
    spacetimedb_smoketests::require_emscripten!();
    let suite = IdcTest::new_with_fixtures("idc-receiver-cpp", "idc-sender");
    suite.send_ping_to(&suite.receiver, "rust-to-cpp");
    suite.send_detailed_ping("nested-cpp-from-rust");
}

#[test]
fn idc_cpp_sender_calls_typescript_receiver() {
    spacetimedb_smoketests::require_emscripten!();
    spacetimedb_smoketests::require_pnpm!();
    let suite = IdcTest::new_with_fixtures("idc-receiver-ts", "idc-sender-cpp");
    // The generated receive_ping handle must dispatch to the canonical name Receive_Ping.
    suite.send_ping_to(&suite.receiver, "cpp-to-typescript");
    suite.send_detailed_ping("nested-typescript-from-cpp");
}

#[test]
fn idc_typescript_sender_calls_cpp_receiver() {
    spacetimedb_smoketests::require_emscripten!();
    spacetimedb_smoketests::require_pnpm!();
    let suite = IdcTest::new_with_fixtures("idc-receiver-cpp", "idc-sender-ts");
    suite.send_ping_to(&suite.receiver, "typescript-to-cpp");
    suite.send_detailed_ping("nested-cpp-from-typescript");
}

#[test]
fn idc_cpp_sender_rollback_sends_nothing() {
    spacetimedb_smoketests::require_emscripten!();
    let suite = IdcTest::new_with_fixtures("idc-receiver-cpp", "idc-sender-cpp");
    let error = suite
        .test
        .call(
            "enqueue_ping_then_fail",
            &[&serde_json::to_string(&suite.receiver).unwrap(), "\"rolled-back\""],
        )
        .expect_err("the sending reducer should fail");
    assert!(
        error.to_string().contains("rolled back after enqueueing rolled-back"),
        "{error}"
    );
    assert!(suite.rows(&suite.sender, "SELECT * FROM outbound_ping").is_empty());

    // A later call goes through, so the rolled-back row was never queued ahead of it.
    suite.send_ping_to(&suite.receiver, "after-rollback");
    assert!(suite.received_pings("rolled-back").is_empty());
    assert!(suite
        .rows(&suite.sender, "SELECT id FROM ping_result WHERE body = 'rolled-back'")
        .is_empty());
}

#[test]
fn idc_cpp_failed_on_result_still_finishes_the_call() {
    spacetimedb_smoketests::require_emscripten!();
    let suite = IdcTest::new_with_fixtures("idc-receiver-cpp", "idc-sender-cpp");
    suite.send_ping_to(&suite.receiver, "before-failed-callback");
    suite
        .test
        .call(
            "enqueue_ping",
            &[&serde_json::to_string(&suite.receiver).unwrap(), "\"fail-callback\""],
        )
        .unwrap();
    // The call ran, the failed on_result rolled back its insert, and the row was still deleted.
    assert!(suite.ping_result_after_delivery("fail-callback").is_empty());
    assert_eq!(
        suite.received_pings("fail-callback"),
        vec![serde_json::json!(["fail-callback"])]
    );
    // on_result is not retried, and later calls through the outbox still run.
    suite.send_ping_to(&suite.receiver, "after-failed-callback");
    assert!(suite.ping_result_after_delivery("fail-callback").is_empty());
}

#[test]
fn idc_cpp_signature_mismatch_fails_calls_from_old_bindings() {
    spacetimedb_smoketests::require_emscripten!();
    let suite = IdcTest::new_with_fixtures("idc-receiver-cpp", "idc-sender-cpp");
    suite.send_ping_to(&suite.receiver, "before-change");
    // Add a parameter to the receiver without regenerating the sender's bindings.
    suite.edit_module(
        "receiver",
        "SPACETIMEDB_REDUCER(receive_ping, ReducerContext ctx, std::string body) {",
        "SPACETIMEDB_REDUCER(receive_ping, ReducerContext ctx, std::string body, uint32_t revision) {",
    );
    assert_eq!(suite.publish("receiver", &suite.receiver), suite.receiver);
    suite
        .test
        .call(
            "enqueue_ping",
            &[&serde_json::to_string(&suite.receiver).unwrap(), "\"after-change\""],
        )
        .unwrap();
    let result = suite.ping_result_after_delivery("after-change");
    assert_eq!(result.len(), 1, "{result:?}");
    assert_eq!(result[0][0], false);
    let error = result[0][1][1].as_str().unwrap();
    assert!(
        error.contains("IDC reducer signature mismatch for receive_ping"),
        "{error}"
    );
    assert!(suite.received_pings("after-change").is_empty());
}

/// Outbox declarations that compile but don't match their receiver fail to publish,
/// with an error that names the table and parameter.
#[test]
fn idc_cpp_invalid_outbox_declarations_fail_to_publish() {
    spacetimedb_smoketests::require_emscripten!();
    let suite = IdcTest::new_with_fixtures("idc-receiver-cpp", "idc-sender-cpp");
    let project = suite.test.project_dir.path();
    let prelude = "#include <spacetimedb.h>\n#include <game_world/bindings.h>\nusing namespace SpacetimeDB;\nnamespace gw = game_world;\n";
    let cases = [
        (
            "OUTBOX_NO_COLUMN_FOR_PARAM_body_outbound_ping",
            "struct OutboundPing { uint64_t id; gw::Identity target; std::string text; };
SPACETIMEDB_STRUCT(OutboundPing, id, target, text)
SPACETIMEDB_OUTBOX_TABLE(OutboundPing, outbound_ping, Private, gw::reducers::receive_ping)
FIELD_PrimaryKeyAutoInc(outbound_ping, id)
FIELD_Target(outbound_ping, target)",
        ),
        (
            "OUTBOX_MULTIPLE_COLUMNS_FOR_PARAM_body_outbound_ping",
            "struct OutboundPing { uint64_t id; gw::Identity target; std::string body; std::string text; };
SPACETIMEDB_STRUCT(OutboundPing, id, target, body, text)
SPACETIMEDB_OUTBOX_TABLE(OutboundPing, outbound_ping, Private, gw::reducers::receive_ping)
FIELD_PrimaryKeyAutoInc(outbound_ping, id)
FIELD_Target(outbound_ping, target)
FIELD_Param(outbound_ping, text, body)",
        ),
        (
            "OUTBOX_PARAM_TYPE_MISMATCH_body_outbound_ping",
            "struct OutboundPing { uint64_t id; gw::Identity target; uint32_t body; };
SPACETIMEDB_STRUCT(OutboundPing, id, target, body)
SPACETIMEDB_OUTBOX_TABLE(OutboundPing, outbound_ping, Private, gw::reducers::receive_ping)
FIELD_PrimaryKeyAutoInc(outbound_ping, id)
FIELD_Target(outbound_ping, target)",
        ),
        (
            "OUTBOX_MISSING_TARGET_outbound_ping",
            "struct OutboundPing { uint64_t id; gw::Identity target; std::string body; };
SPACETIMEDB_STRUCT(OutboundPing, id, target, body)
SPACETIMEDB_OUTBOX_TABLE(OutboundPing, outbound_ping, Private, gw::reducers::receive_ping)
FIELD_PrimaryKeyAutoInc(outbound_ping, id)",
        ),
        (
            "OUTBOX_PRIMARY_KEY_MUST_BE_AUTOINC_U64_outbound_ping",
            "struct OutboundPing { uint64_t id; gw::Identity target; std::string body; };
SPACETIMEDB_STRUCT(OutboundPing, id, target, body)
SPACETIMEDB_OUTBOX_TABLE(OutboundPing, outbound_ping, Private, gw::reducers::receive_ping)
FIELD_PrimaryKey(outbound_ping, id)
FIELD_Target(outbound_ping, target)",
        ),
    ];
    for (code, declaration) in cases {
        let dir = project.join(format!("invalid-{}", code.to_lowercase()));
        spacetimedb_smoketests::write_cpp_module(&dir, &format!("{prelude}{declaration}\n")).unwrap();
        copy_dir(&project.join("sender/remote_bindings"), &dir.join("remote_bindings"));
        let error = suite
            .test
            .spacetime(&[
                "publish",
                "--no-config",
                "--server",
                &suite.test.server_url,
                "--module-path",
                dir.to_str().unwrap(),
                "--yes=all",
                &format!("idc-invalid-{}", random_string()),
            ])
            .expect_err("publishing an invalid outbox should fail");
        assert!(
            error
                .to_string()
                .contains(&format!("ERROR_CONSTRAINT_REGISTRATION_{code}")),
            "expected {code}: {error}"
        );
    }
}

fn copy_dir(from: &std::path::Path, to: &std::path::Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let dest = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &dest);
        } else {
            std::fs::copy(entry.path(), &dest).unwrap();
        }
    }
}

#[test]
fn idc_csharp_sender_calls_csharp_and_rust_receivers() {
    spacetimedb_smoketests::require_dotnet!();
    // Each C# publish is a NativeAOT build, so one sender calls both receiver languages:
    // `game_world` is the C# receiver, and `auth` the Rust one.
    let suite = IdcTest::new_with_receivers("idc-receiver-cs", Some("idc-receiver"), "idc-sender-cs");
    // The C# receiver also has a `receive_ping`, which would log `wrong-case:` bodies,
    // so this also checks the C# bindings call `Receive_Ping`.
    let bodies: Vec<_> = (0..20).map(|i| format!("csharp-{i}")).collect();
    suite.enqueue(&bodies);
    suite.wait_for_messages(&bodies.into_iter().map(|body| (body, 1)).collect::<Vec<_>>());
    suite.send_detailed_ping("nested-csharp");
    suite.send_rejected_ping();
    suite.send_to_two_dependencies();

    // Both dependencies' plain `PingPriority` enum: publishing only works if their scoped
    // names survive NativeAOT, and delivery checks their encoding.
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let world = suite.rows(&suite.receiver, "SELECT priority FROM priority_log");
        let auth = suite.rows(&suite.auth_receiver, "SELECT priority FROM priority_log");
        if !world.is_empty() && !auth.is_empty() {
            // High through game_world, Low through auth.
            assert_eq!(world, vec![serde_json::json!([[1, []]])]);
            assert_eq!(auth, vec![serde_json::json!([[0, []]])]);
            break;
        }
        assert!(
            Instant::now() < deadline,
            "priorities were not delivered: world={world:?}, auth={auth:?}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}
