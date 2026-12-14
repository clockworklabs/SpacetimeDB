use crate::credentials::{
    self, credentials_from_refresh_token, Credentials, RefreshTokenFormatError, REFRESH_TOKEN_PREFIX,
};
use crate::util::{saved_token, SavedToken};
use crate::Config;
use crate::{logout::ensure_logged_out, util::decode_identity};
use anyhow::Context as _;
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

    let _was_logged_in = ensure_logged_out(&mut config, &host).await;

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
        let credentials = credentials_from_refresh_token(host.as_str(), token).await?;
        ensure_logged_out(config, host).await;
        save_credentials(config, &credentials)?;
        return Ok(());
    }

    if credentials::decode_claims(token).is_err() || credentials::is_spacetimedb_com_token(token) {
        return Err(RefreshTokenFormatError::NotARefreshToken.into());
    }
    ensure_logged_out(config, host).await;
    config.set_spacetimedb_token(token.to_owned());
    config.save();
    match decode_identity(token) {
        Ok(identity) => println!("Logged in with identity {identity}"),
        Err(_) => println!("Token saved."),
    }
    Ok(())
}

fn save_credentials(config: &Config, credentials: &Credentials) -> anyhow::Result<String> {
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

    let token = match saved_token(&mut config).await? {
        SavedToken::Token(token) => token,
        SavedToken::LoggedOut => {
            println!("You are not logged in. Run `spacetime login` to log in.");
            return Ok(());
        }
        SavedToken::Expired(message) => {
            println!("{message}");
            return Ok(());
        }
    };

    let identity = decode_identity(&token)?;
    println!("You are logged in as {identity}");

    let refresh_token = config.credentials_file().load()?.map(|c| c.refresh_token);
    if include_token {
        match &refresh_token {
            Some(refresh_token) => println!("Your refresh token (don't share this!) is {refresh_token}"),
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

    let credentials = web_login(host, open_browser).await?;
    save_credentials(config, &credentials)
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
