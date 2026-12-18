use crate::credentials::{self, revoke_refresh_token};
use crate::util::decode_identity;
use crate::Config;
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

    if !ensure_logged_out(&mut config, &host).await {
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

/// Revokes the refresh token on the website that issued it, deletes the credentials
/// file, and removes the tokens in `cli.toml`, invalidating a legacy web session on
/// `host`. Returns whether there was a login.
pub async fn ensure_logged_out(config: &mut Config, host: &Url) -> bool {
    let mut logged_in = false;
    let mut identity = None;

    let file = config.credentials_file();
    match file.load() {
        Ok(Some(credentials)) => {
            logged_in = true;
            identity = credentials
                .access_token
                .as_deref()
                .and_then(|token| decode_identity(token).ok());
            if let Err(e) = revoke_refresh_token(&credentials.auth_host, &credentials.refresh_token).await {
                eprintln!(
                    "Warning: Failed to revoke your login on {}: {e}\nLocal credentials have been cleared.",
                    credentials.auth_host
                );
            }
            if let Err(e) = file.delete() {
                eprintln!("Warning: {e:#}");
            }
        }
        Ok(None) => {}
        Err(e) => eprintln!("Warning: {e:#}"),
    }

    if let Some(token) = config.spacetimedb_token() {
        logged_in = true;
        identity = identity.or_else(|| decode_identity(token).ok());
    }
    if let Some(web_session_token) = config.web_session_token() {
        logged_in = true;
        if let Err(e) = server_logout(host, web_session_token).await {
            eprintln!("Warning: Failed to logout from auth server: {e}\nLocal credentials have been cleared.");
        }
    }
    if config.spacetimedb_token().is_some() || config.web_session_token().is_some() {
        config.clear_login_tokens();
        config.save();
    }

    match (logged_in, identity) {
        (true, Some(id)) => println!("Logged out (identity {id})."),
        (true, None) => println!("Logged out."),
        (false, _) => {}
    }
    logged_in
}
