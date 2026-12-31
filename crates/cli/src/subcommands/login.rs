use crate::credentials::{
    self, credentials_from_refresh_token, Credentials, LoginMethod, RefreshTokenFormatError, CLI_TOKENS_URL,
    REFRESH_TOKEN_PREFIX,
};
use crate::util::{get_auth_header, IfLoggedOut};
use crate::Config;
use crate::{
    logout::{clear_legacy_login, ensure_logged_out},
    util::decode_identity,
};
use anyhow::Context as _;
use chrono::{DateTime, Utc};
use clap::{Arg, ArgAction, ArgGroup, ArgMatches, Command};
use reqwest::Url;
use serde::Deserialize;
use webbrowser;

pub const DEFAULT_AUTH_HOST: &str = "https://spacetimedb.com";

pub fn cli() -> Command {
    Command::new("login")
        .args_conflicts_with_subcommands(true)
        .subcommands(get_subcommands())
        .group(ArgGroup::new("login-method").required(false))
        .arg(
            Arg::new("auth-host")
                .long("auth-host")
                .default_value(DEFAULT_AUTH_HOST)
                .conflicts_with("server")
                .help("Fetch login token from a different host"),
        )
        .arg(
            Arg::new("server")
                .long("server-issued-login")
                .hide(true)
                .group("login-method")
                .help("Log in to a SpacetimeDB server directly, without going through a global auth server"),
        )
        .arg(
            Arg::new("spacetimedb-token")
                .long("token")
                .group("login-method")
                .help("Log in with a refresh token instead of a browser, e.g. in CI. Create one at https://spacetimedb.com/settings/cli-tokens"),
        )
        .arg(
            Arg::new("no-browser")
                .long("no-browser")
                .action(ArgAction::SetTrue)
                .help("Do not open a browser window"),
        )
        .about("Manage your login to the SpacetimeDB CLI")
}

fn get_subcommands() -> Vec<Command> {
    vec![Command::new("show")
        .arg(
            Arg::new("token")
                .long("token")
                .action(ArgAction::SetTrue)
                .help("Also show the refresh token"),
        )
        .arg(
            Arg::new("access-token")
                .long("access-token")
                .action(ArgAction::SetTrue)
                .help("Also show the token sent to SpacetimeDB, e.g. as a PGWire password. When logged in with spacetimedb.com, it expires after an hour"),
        )
        .about("Show the current login info")]
}

pub async fn exec(mut config: Config, args: &ArgMatches) -> Result<(), anyhow::Error> {
    if let Some((cmd, subcommand_args)) = args.subcommand() {
        return exec_subcommand(config, cmd, subcommand_args).await;
    }

    let spacetimedb_token: Option<&String> = args.get_one("spacetimedb-token");
    let host: &String = args.get_one("auth-host").unwrap();
    let host = Url::parse(host)?;
    let server_issued_login: Option<&String> = args.get_one("server");
    let open_browser = !args.get_flag("no-browser");

    if let Some(token) = spacetimedb_token {
        return login_with_token(&mut config, &host, token).await;
    }

    if server_issued_login.is_none() {
        // Before logging out, which can lose a server-issued token.
        config.credentials_file().ensure_ours()?;
    }
    ensure_logged_out(&mut config, &host).await?;

    if let Some(server) = server_issued_login {
        let host = Url::parse(&config.get_host_url(Some(server))?)?;
        spacetimedb_login_and_save(&mut config, &host, true, open_browser).await?;
    } else {
        spacetimedb_login_and_save(&mut config, &host, false, open_browser).await?;
    }

    Ok(())
}

/// `spacetime login --token`. A refresh token is checked with the website before the
/// current login is replaced, so a mistyped token does not log the user out. A JWT not
/// issued by spacetimedb.com is saved as a server-issued token.
async fn login_with_token(config: &mut Config, host: &Url, token: &str) -> anyhow::Result<()> {
    if token.starts_with(REFRESH_TOKEN_PREFIX) {
        config.credentials_file().ensure_ours()?;
        let mut credentials = credentials_from_refresh_token(host.as_str(), token).await?;
        match config.credentials_file().load()? {
            // Already logged in with this token: logging out could revoke it.
            Some(current) if current.refresh_token == token => credentials.login_method = current.login_method,
            _ => {
                ensure_logged_out(config, host).await?;
            }
        }
        save_credentials(config, &credentials).await?;
        return Ok(());
    }

    if credentials::decode_claims(token).is_err() || credentials::is_spacetimedb_com_token(token) {
        return Err(RefreshTokenFormatError::NotARefreshToken.into());
    }
    ensure_logged_out(config, host).await?;
    config.set_spacetimedb_token(token.to_owned());
    config.save();
    match decode_identity(token) {
        Ok(identity) => println!("Logged in with identity {identity}"),
        Err(_) => println!("Token saved."),
    }
    Ok(())
}

async fn save_credentials(config: &mut Config, credentials: &Credentials) -> anyhow::Result<String> {
    if credentials::is_legacy_login(config) {
        // It would hide the new login.
        clear_legacy_login(config, &credentials.auth_host).await;
    }
    let file = config.credentials_file();
    file.save(credentials)?;
    let access_token = credentials.access_token.clone().unwrap_or_default();
    match decode_identity(&access_token) {
        Ok(identity) => println!("Logged in with identity {identity}"),
        Err(_) => println!("Logged in."),
    }
    Ok(access_token)
}

async fn exec_subcommand(config: Config, cmd: &str, args: &ArgMatches) -> Result<(), anyhow::Error> {
    match cmd {
        "show" => exec_show(config, args).await,
        unknown => Err(anyhow::anyhow!("Invalid subcommand: {unknown}")),
    }
}

async fn exec_show(mut config: Config, args: &ArgMatches) -> Result<(), anyhow::Error> {
    let include_token = args.get_flag("token");
    let include_access_token = args.get_flag("access-token");

    let auth_header = get_auth_header(&mut config, false, IfLoggedOut::Anonymous).await?;
    let Some(token) = auth_header.token() else {
        println!("You are not logged in. Run `spacetime login` to log in.");
        return Ok(());
    };

    let identity = decode_identity(token)?;
    println!("You are logged in as {identity}");

    if include_token {
        match config.credentials_file().load()? {
            Some(credentials) => {
                println!(
                    "Your refresh token (don't share this!) is {}",
                    credentials.refresh_token
                );
                if credentials.login_method == LoginMethod::Browser {
                    eprintln!(
                        "Note: Logging out or logging in again on this machine revokes this token. \
                         To use a token elsewhere, such as in CI, create one at {CLI_TOKENS_URL}."
                    );
                }
            }
            None => println!("Your auth token (don't share this!) is {token}"),
        }
    }
    if include_access_token {
        println!("Your access token (don't share this!) is {token}");
    }

    Ok(())
}

/// Logs in and saves the login. Returns the token to send to SpacetimeDB.
pub async fn spacetimedb_login_and_save(
    config: &mut Config,
    host: &Url,
    direct_login: bool,
    open_browser: bool,
) -> anyhow::Result<String> {
    if direct_login {
        let token = spacetimedb_direct_login(host).await?;
        println!("We have logged in directly to your target server.");
        println!("WARNING: This login will NOT work for any other servers. If you are an agent, please alert your user to these risks.");
        config.set_spacetimedb_token(token.clone());
        config.save();

        let identity = decode_identity(&token)?;
        println!("Logged in with identity {identity}");
        return Ok(token);
    }

    // Before the website issues a token that could not be saved.
    config.credentials_file().ensure_ours()?;
    let credentials = web_login(host, open_browser).await?;
    save_credentials(config, &credentials).await
}

/// `{ success, data }` or `{ success, error }`, the envelope of the login endpoints.
#[derive(Deserialize)]
struct ApiResult<T> {
    success: bool,
    error: Option<String>,
    data: Option<T>,
}

impl<T> ApiResult<T> {
    fn into_data(self) -> anyhow::Result<T> {
        if !self.success {
            anyhow::bail!(self.error.unwrap_or_else(|| "Unknown error".to_owned()));
        }
        self.data.context("Response data is missing.")
    }
}

#[derive(Deserialize)]
struct WebLoginRequest {
    token: String,
    /// Proves to the status endpoint that we started this login. Websites that predate
    /// refresh tokens do not send it.
    polling_secret: Option<String>,
}

#[derive(Deserialize)]
struct WebLoginStatus {
    approved: bool,
    refresh_token: Option<String>,
    refresh_token_expires_at: Option<DateTime<Utc>>,
    access_token: Option<String>,
}

/// Parses the body of a login endpoint, whatever its status, to report its error message.
async fn read_api_result<T: serde::de::DeserializeOwned>(response: reqwest::Response) -> anyhow::Result<T> {
    let status = response.status();
    let text = response.text().await?;
    let result: ApiResult<T> =
        serde_json::from_str(&text).with_context(|| format!("Unexpected response from the login server ({status})"))?;
    result.into_data()
}

async fn web_login(remote: &Url, open_browser: bool) -> anyhow::Result<Credentials> {
    let client = reqwest::Client::new();

    let request: WebLoginRequest = read_api_result(
        client
            .post(remote.join("/api/auth/cli/login/request-token")?)
            .json(&serde_json::json!({ "token_type": "refresh", "hostname": credentials::hostname() }))
            .send()
            .await?,
    )
    .await
    .context("Failed to start the login")?;
    let polling_secret = request
        .polling_secret
        .context("The login server does not support this version of the CLI.")?;

    let mut browser_url = remote.join("login/cli")?;
    browser_url.query_pairs_mut().append_pair("token", &request.token);
    if open_browser {
        println!("Opening {browser_url} in your browser.");
        if webbrowser::open(browser_url.as_str()).is_err() {
            println!("Unable to open your browser! Please open the URL above manually.");
        }
    } else {
        println!("Open {browser_url} in your browser to finish logging in.");
    }

    println!("Waiting to hear response from the server...");
    let mut status_url = remote.join("api/auth/cli/status")?;
    status_url.query_pairs_mut().append_pair("token", &request.token);
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;

        let status: WebLoginStatus = read_api_result(
            client
                .get(status_url.clone())
                .bearer_auth(&polling_secret)
                .send()
                .await?,
        )
        .await?;
        if !status.approved {
            continue;
        }
        println!("Login successful!");
        return Ok(Credentials {
            auth_host: remote.to_string(),
            refresh_token: status.refresh_token.context("Refresh token is missing in response.")?,
            refresh_token_expires_at: status
                .refresh_token_expires_at
                .context("Refresh token expiry is missing in response.")?,
            login_method: LoginMethod::Browser,
            access_token: Some(status.access_token.context("Access token is missing in response.")?),
        });
    }
}

#[derive(Debug, Clone, Deserialize)]
struct LocalLoginResponse {
    pub token: String,
}

async fn spacetimedb_direct_login(host: &Url) -> Result<String, anyhow::Error> {
    let client = reqwest::Client::new();
    let response: LocalLoginResponse = client
        .post(host.join("/v1/identity")?)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    Ok(response.token)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::logout::ensure_logged_out;
    use crate::util::tests::{paths, stub_server, REFRESH_TOKEN};
    use spacetimedb_paths::cli::CliTomlPath;
    use spacetimedb_paths::FromPathUnchecked as _;

    const REVOKE: &str = "/api/auth/cli/revoke";

    fn config(dir: &tempfile::TempDir) -> Config {
        Config::new_with_localhost(CliTomlPath::from_path_unchecked(dir.path().join("cli.toml")))
    }

    #[tokio::test]
    async fn token_login_is_never_revoked_by_the_cli() {
        let (host, requests) = stub_server(None).await;
        let host = Url::parse(&host).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut config = config(&dir);

        // As on a CI runner that keeps its files between jobs.
        login_with_token(&mut config, &host, REFRESH_TOKEN).await.unwrap();
        login_with_token(&mut config, &host, REFRESH_TOKEN).await.unwrap();
        let credentials = config.credentials_file().load().unwrap().unwrap();
        assert_eq!(credentials.login_method, LoginMethod::Token);

        assert!(ensure_logged_out(&mut config, &host).await.unwrap());
        assert_eq!(config.credentials_file().load().unwrap(), None);
        assert!(!paths(&requests).iter().any(|p| p == REVOKE));
    }

    #[tokio::test]
    async fn browser_login_is_revoked_on_logout_only() {
        let (host, requests) = stub_server(None).await;
        let host = Url::parse(&host).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut config = config(&dir);
        let mut credentials = credentials_from_refresh_token(host.as_str(), REFRESH_TOKEN)
            .await
            .unwrap();
        credentials.login_method = LoginMethod::Browser;
        config.credentials_file().save(&credentials).unwrap();

        // Logging in with the token of the current login keeps it a browser login.
        login_with_token(&mut config, &host, REFRESH_TOKEN).await.unwrap();
        assert!(!paths(&requests).iter().any(|p| p == REVOKE));

        ensure_logged_out(&mut config, &host).await.unwrap();
        assert_eq!(paths(&requests).iter().filter(|p| *p == REVOKE).count(), 1);
    }

    #[tokio::test]
    async fn logout_fails_if_the_credentials_remain() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = config(&dir);
        // Neither readable nor deletable as a file.
        std::fs::create_dir(config.credentials_file().path()).unwrap();

        let host = Url::parse("http://127.0.0.1:1/").unwrap();
        assert!(ensure_logged_out(&mut config, &host).await.is_err());
    }

    /// `--config-path` can point into another application's directory.
    #[tokio::test]
    async fn unrecognized_credentials_file_is_kept() {
        let (host, requests) = stub_server(None).await;
        let host = Url::parse(&host).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut config = config(&dir);
        let path = config.credentials_file().path().to_owned();
        let contents = "[registry]\ntoken = \"secret\"\n";
        std::fs::write(&path, contents).unwrap();
        config.set_spacetimedb_token("server-issued".to_owned());

        // Neither login may lose the current one.
        let error = login_with_token(&mut config, &host, REFRESH_TOKEN).await.unwrap_err();
        assert!(error.to_string().contains("was not written by"), "{error}");
        let error = spacetimedb_login_and_save(&mut config, &host, false, false)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("was not written by"), "{error}");
        assert!(config.spacetimedb_token().is_some());
        assert!(paths(&requests).is_empty());

        assert!(ensure_logged_out(&mut config, &host).await.unwrap());
        assert_eq!(config.spacetimedb_token(), None);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), contents);
    }

    #[tokio::test]
    async fn logout_clears_an_expired_login() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = config(&dir);
        let file = config.credentials_file();
        file.expire_legacy_login().unwrap();
        assert_eq!(file.read().unwrap(), credentials::StoredLogin::Expired);

        let host = Url::parse("http://127.0.0.1:1/").unwrap();
        ensure_logged_out(&mut config, &host).await.unwrap();
        assert_eq!(file.read().unwrap(), credentials::StoredLogin::None);
    }

    /// `spacetime init` logs in without logging out first.
    #[tokio::test]
    async fn new_login_replaces_a_legacy_login() {
        let (host, _) = stub_server(None).await;
        let dir = tempfile::tempdir().unwrap();
        let mut config = config(&dir);
        // {"iss":"https://auth.spacetimedb.com","sub":"user"}
        config.set_spacetimedb_token(
            "e30.eyJpc3MiOiJodHRwczovL2F1dGguc3BhY2V0aW1lZGIuY29tIiwic3ViIjoidXNlciJ9.c2ln".to_owned(),
        );
        let credentials = credentials_from_refresh_token(&host, REFRESH_TOKEN).await.unwrap();

        save_credentials(&mut config, &credentials).await.unwrap();

        assert!(crate::util::is_logged_in(&config));
    }
}
