use crate::credentials::{self, revoke_refresh_token, LoginMethod, StoredLogin, CLI_TOKENS_URL};
use crate::util::decode_identity;
use crate::Config;
use anyhow::Context as _;
use clap::{Arg, ArgMatches, Command};
use reqwest::Url;
use std::time::Duration;

pub fn cli() -> Command {
    Command::new("logout").arg(
        Arg::new("auth-host")
            .long("auth-host")
            .default_value("https://spacetimedb.com")
            .help("Log out from a custom auth server"),
    )
}

pub async fn exec(mut config: Config, args: &ArgMatches) -> Result<(), anyhow::Error> {
    let host: &String = args.get_one("auth-host").unwrap();
    let host = Url::parse(host)?;

    if !ensure_logged_out(&mut config, &host).await? {
        println!("You are not logged in.");
    }

    Ok(())
}

/// Invalidates the session of a CLI that predates refresh tokens.
async fn server_logout(host: &Url, web_session_token: &str) -> Result<(), anyhow::Error> {
    let client = reqwest::Client::builder().timeout(Duration::from_secs(5)).build()?;
    client
        .post(host.join("api/auth/cli/logout")?)
        .header("Authorization", format!("Bearer {web_session_token}"))
        .send()
        .await?
        .error_for_status()?;
    Ok(())
}

/// Removes a login made by a CLI that predates refresh tokens, after best-effort
/// invalidation of its web session. A server-issued token is kept.
pub async fn clear_legacy_login(config: &mut Config, host: &str) {
    if let (Some(web_session_token), Ok(host)) = (config.web_session_token(), Url::parse(host)) {
        let _ = server_logout(&host, web_session_token).await;
    }
    let server_issued = config
        .spacetimedb_token()
        .filter(|token| !credentials::is_spacetimedb_com_token(token))
        .cloned();
    config.clear_login_tokens();
    if let Some(token) = server_issued {
        config.set_spacetimedb_token(token);
    }
    config.save();
}

/// Revokes the refresh token on the website that issued it, unless it came from
/// `login --token` and so may be used elsewhere, deletes the credentials file, and
/// removes the tokens in `cli.toml`, invalidating a legacy web session on `host`.
/// Returns whether there was a login. Fails if the credentials file could not be read
/// or deleted, since later commands would still use it. Leaves a file that the CLI did
/// not write, which commands ignore.
pub async fn ensure_logged_out(config: &mut Config, host: &Url) -> anyhow::Result<bool> {
    let mut logged_in = false;
    let mut identity = None;

    let file = config.credentials_file();
    // Reported below, once the tokens in `cli.toml` are cleared too.
    let delete_result = match file.read() {
        Ok(StoredLogin::Credentials(credentials)) => {
            logged_in = true;
            identity = credentials
                .access_token
                .as_deref()
                .and_then(|token| decode_identity(token).ok());
            match credentials.login_method {
                LoginMethod::Browser => {
                    if let Err(e) = revoke_refresh_token(&credentials.auth_host, &credentials.refresh_token).await {
                        eprintln!(
                            "Warning: Failed to revoke your login on {}: {e}",
                            credentials.auth_host
                        );
                    }
                }
                LoginMethod::Token => eprintln!(
                    "The token you logged in with still works, since it may be used elsewhere. Revoke it at {CLI_TOKENS_URL}."
                ),
            }
            file.delete()
        }
        Ok(StoredLogin::Expired) => file.delete(),
        Ok(StoredLogin::None) => Ok(()),
        Ok(StoredLogin::Unrecognized) => {
            eprintln!("Ignoring invalid credentials file {}.", file.path().display());
            Ok(())
        }
        Err(e) => Err(e),
    };

    if let Some(token) = config.spacetimedb_token() {
        logged_in = true;
        identity = identity.or_else(|| decode_identity(token).ok());
    }
    if let Some(web_session_token) = config.web_session_token() {
        logged_in = true;
        if let Err(e) = server_logout(host, web_session_token).await {
            eprintln!("Warning: Failed to logout from auth server: {e}");
        }
    }
    if config.spacetimedb_token().is_some() || config.web_session_token().is_some() {
        config.clear_login_tokens();
        config.save();
    }
    delete_result.context("Logout is incomplete")?;

    match (logged_in, identity) {
        (true, Some(id)) => println!("Logged out (identity {id})."),
        (true, None) => println!("Logged out."),
        (false, _) => {}
    }
    Ok(logged_in)
}
