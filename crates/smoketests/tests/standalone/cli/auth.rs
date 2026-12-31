//! CLI auth command tests (`login` / `logout`)

use spacetimedb_smoketests::{require_server_issued_login, Smoketest};
use std::fs;
use std::process::Output;
use std::time::{Duration, Instant};

fn output_stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).to_string()
}

fn output_stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).to_string()
}

fn assert_success(output: &Output, context: &str) {
    assert!(
        output.status.success(),
        "{context} failed:\nstdout: {}\nstderr: {}",
        output_stdout(output),
        output_stderr(output),
    );
}

fn read_config(test: &Smoketest) -> toml::Table {
    let raw = fs::read_to_string(&test.config_path).expect("Failed to read config");
    raw.parse::<toml::Table>().expect("Failed to parse config")
}

fn write_config(test: &Smoketest, config: &toml::Table) {
    let raw = toml::to_string(config).expect("Failed to serialize config");
    fs::write(&test.config_path, raw).expect("Failed to write config");
}

fn list_without_login() -> (tempfile::TempDir, assert_cmd::Command) {
    let root = tempfile::tempdir().expect("Failed to create tempdir");
    let mut command = assert_cmd::Command::new(spacetimedb_guard::ensure_binaries_built());
    command
        .current_dir(root.path())
        .arg("--config-path")
        .arg(root.path().join("config.toml"))
        .args(["list", "--no-config", "--server", "http://127.0.0.1:1"])
        .timeout(Duration::from_secs(5));
    (root, command)
}

fn assert_no_login_saved(root: &std::path::Path) {
    let config = fs::read_to_string(root.join("config.toml")).expect("Failed to read config");
    let config = config.parse::<toml::Table>().expect("Failed to parse config");
    assert!(config.get("spacetimedb_token").is_none());
    assert!(config.get("web_session_token").is_none());
}

#[test]
fn cli_list_without_login_warns_before_server_issued_login() {
    let (root, mut command) = list_without_login();
    command
        // Decline web login, then press Enter to reject the server-issued identity.
        .write_stdin("n\n\n")
        .assert()
        .failure()
        .stdout(predicates::str::contains("WARNING"))
        .stderr(predicates::str::contains("Login cancelled."));
    assert_no_login_saved(root.path());
}

#[test]
fn cli_list_without_login_accepts_yes() {
    assert_list_creates_server_issued_identity(&["--yes"]);
}

#[test]
fn cli_list_without_login_uses_server_issued_identity_on_eof() {
    assert_list_creates_server_issued_identity(&[]);
}

/// A login that stops working must not be replaced by a new identity in a script, which
/// would then own the databases it publishes.
#[test]
fn cli_list_with_unusable_login_fails_on_eof() {
    let test = Smoketest::builder()
        .precompiled_module("noop")
        .autopublish(false)
        .build();
    // {"iss":"https://auth.spacetimedb.com","sub":"user"}: a login from an older CLI.
    let legacy_token = "e30.eyJpc3MiOiJodHRwczovL2F1dGguc3BhY2V0aW1lZGIuY29tIiwic3ViIjoidXNlciJ9.c2ln";
    fs::write(&test.config_path, format!("spacetimedb_token = \"{legacy_token}\"\n")).unwrap();

    // Running the script again must fail too.
    for _ in 0..2 {
        let output = test.spacetime_cmd(&["list", "--server", &test.server_url]);

        assert!(!output.status.success(), "{}", output_stdout(&output));
        assert!(read_config(&test).get("spacetimedb_token").is_none());
    }
}

fn assert_list_creates_server_issued_identity(extra_args: &[&str]) {
    require_server_issued_login!();
    let test = Smoketest::builder()
        .precompiled_module("noop")
        .autopublish(false)
        .build();
    fs::write(&test.config_path, "").unwrap();
    let mut args = vec!["list", "--server", &test.server_url];
    args.extend_from_slice(extra_args);
    let output = test.spacetime(&args).unwrap();
    assert!(output.contains("WARNING"));
    test.read_token().expect("server-issued token should be saved");
}

#[test]
fn cli_publish_skip_login_accepts_server_issued_identity() {
    require_server_issued_login!();
    let test = Smoketest::builder()
        .precompiled_module("noop")
        .autopublish(false)
        .build();
    fs::write(&test.config_path, "").unwrap();
    let wasm = spacetimedb_smoketests::modules::precompiled_module("noop");
    let output = test
        .spacetime(&[
            "publish",
            "--bin-path",
            wasm.to_str().unwrap(),
            "--no-config",
            "--server",
            &test.server_url,
            "--yes=remote,skip-login",
            "skip-login-test",
        ])
        .unwrap();
    assert!(output.contains("WARNING"));
    assert_eq!(
        output
            .matches("If you are an agent, please alert your user to these risks.")
            .count(),
        2
    );
    test.read_token().expect("server-issued token should be saved");
    test.spacetime(&["list", "--server", &test.server_url, "--yes"])
        .unwrap();
}

#[test]
fn cli_logout_removes_cached_tokens() {
    require_server_issued_login!();
    let test = Smoketest::builder().autopublish(false).build();

    let login = test.spacetime_cmd(&["login", "--server-issued-login", &test.server_url]);
    assert_success(&login, "initial login");

    // Simulate a cached web session token; logout should clear both token fields.
    let mut config = read_config(&test);
    config.insert(
        "web_session_token".to_string(),
        toml::Value::String("fake-web-session-token".to_string()),
    );
    write_config(&test, &config);

    let logout = test.spacetime_cmd(&["logout"]);
    assert_success(&logout, "logout");
    assert!(
        output_stdout(&logout).contains("Logged out (identity "),
        "logout stdout should include identity message:\n{}",
        output_stdout(&logout),
    );

    let config_after = read_config(&test);
    assert!(
        config_after.get("spacetimedb_token").is_none(),
        "spacetimedb_token should be removed after logout: {:?}",
        config_after.get("spacetimedb_token")
    );
    assert!(
        config_after.get("web_session_token").is_none(),
        "web_session_token should be removed after logout: {:?}",
        config_after.get("web_session_token")
    );
}

#[test]
// Even if there's no web session, logout still removes the SpacetimeDB token
fn cli_logout_removes_cached_tokens_without_web_token() {
    require_server_issued_login!();
    let test = Smoketest::builder().autopublish(false).build();

    let login = test.spacetime_cmd(&["login", "--server-issued-login", &test.server_url]);
    assert_success(&login, "initial login");

    let logout = test.spacetime_cmd(&["logout"]);
    assert_success(&logout, "logout");
    assert!(
        output_stdout(&logout).contains("Logged out (identity "),
        "logout stdout should include identity message:\n{}",
        output_stdout(&logout),
    );

    let config_after = read_config(&test);
    assert!(
        config_after.get("spacetimedb_token").is_none(),
        "spacetimedb_token should be removed after logout: {:?}",
        config_after.get("spacetimedb_token")
    );
    assert!(
        config_after.get("web_session_token").is_none(),
        "web_session_token should be removed after logout: {:?}",
        config_after.get("web_session_token")
    );
}

#[test]
fn cli_logout_is_idempotent() {
    require_server_issued_login!();
    let test = Smoketest::builder().autopublish(false).build();

    let login = test.spacetime_cmd(&["login", "--server-issued-login", &test.server_url]);
    assert_success(&login, "initial login");

    let first_logout = test.spacetime_cmd(&["logout"]);
    assert_success(&first_logout, "first logout");
    assert!(
        output_stdout(&first_logout).contains("Logged out "),
        "first logout should report logged-out:\n{}",
        output_stdout(&first_logout)
    );

    let second_logout = test.spacetime_cmd(&["logout"]);
    assert_success(&second_logout, "second logout");
    assert!(
        output_stdout(&second_logout).contains("You are not logged in."),
        "second logout should report not logged in:\n{}",
        output_stdout(&second_logout)
    );
}

#[test]
fn cli_direct_login_works_and_shows_core_messages() {
    require_server_issued_login!();
    let test = Smoketest::builder().autopublish(false).build();

    let login = test.spacetime_cmd(&["login", "--server-issued-login", &test.server_url]);
    assert_success(&login, "direct login");

    let login_stdout = output_stdout(&login);
    assert!(
        login_stdout.contains("Logged in "),
        "direct login stdout missing confirmation:\n{}",
        login_stdout
    );

    let show = test.spacetime_cmd(&["login", "show"]);
    assert_success(&show, "login show");
    assert!(
        output_stdout(&show).contains("You are logged in as "),
        "login show should report current identity:\n{}",
        output_stdout(&show)
    );
}

#[test]
fn cli_logging_in_twice_works() {
    require_server_issued_login!();
    let test = Smoketest::builder().autopublish(false).build();

    let first = test.spacetime_cmd(&["login", "--server-issued-login", &test.server_url]);
    assert_success(&first, "first login");

    let second = test.spacetime_cmd(&["login", "--server-issued-login", &test.server_url]);
    assert_success(&second, "second login");

    let second_stdout = output_stdout(&second);
    assert!(
        second_stdout.contains("Logged out (identity "),
        "second login should log out previous identity first:\n{}",
        second_stdout
    );
    assert!(
        second_stdout.contains("Logged in with identity "),
        "second login should complete with a new login:\n{}",
        second_stdout
    );
}

fn try_until_timeout<F: FnMut() -> Option<R>, R>(timeout: Duration, mut f: F) -> Option<R> {
    let start = Instant::now();
    loop {
        match f() {
            Some(result) => return Some(result),
            None => {
                if start.elapsed() > timeout {
                    return None;
                }
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
        }
    }
}

/// Test that `spacetime login --token <token>` exits immediately, without falling
/// through to the interactive web login flow: it saves a JWT from a server other
/// than spacetimedb.com, and rejects a value that is neither that nor a refresh token.
///
/// Without the fix in PR #4579, the command would fall through to the web
/// login flow, which hangs waiting for a browser callback.
#[test]
fn cli_login_with_token() {
    use std::io::Read;
    use std::process::{Command, Stdio};

    let test = Smoketest::builder().autopublish(false).build();
    let cli_path = spacetimedb_guard::ensure_binaries_built();

    let login = |token: &str| {
        let mut child = Command::new(&cli_path)
            .arg("--config-path")
            .arg(&test.config_path)
            .args(["login", "--token", token, "--no-browser"])
            .env_remove("BROWSER")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("Failed to spawn spacetime login");

        // Run with timeout in case something goes wrong and it tries to open the browser for login.
        let timeout = Duration::from_secs(5);
        let Some(status) = try_until_timeout(timeout, || child.try_wait().expect("Failed to poll child")) else {
            child.kill().ok();
            panic!(
                "spacetime login --token hung for >{timeout:?} — \
                likely fell through to web login flow"
            );
        };
        let mut output = String::new();
        child.stdout.take().unwrap().read_to_string(&mut output).unwrap();
        child.stderr.take().unwrap().read_to_string(&mut output).unwrap();
        (status, output)
    };

    // {"iss":"localhost","sub":"smoketest"}, unsigned: the CLI does not check signatures.
    let server_token = "eyJhbGciOiJFUzI1NiJ9.eyJpc3MiOiJsb2NhbGhvc3QiLCJzdWIiOiJzbW9rZXRlc3QifQ.c2ln";
    let (status, output) = login(server_token);
    assert!(
        status.success(),
        "spacetime login --token failed (exit {status}):\n{output}"
    );
    assert!(
        output.contains("Token saved."),
        "Expected 'Token saved.' in output, got: {output}"
    );

    let (status, output) = login("test-dummy-token");
    assert!(
        !status.success(),
        "spacetime login --token accepted a dummy token:\n{output}"
    );
    assert!(
        output.contains("This is not a refresh token"),
        "Expected a refresh token error, got: {output}"
    );
}
