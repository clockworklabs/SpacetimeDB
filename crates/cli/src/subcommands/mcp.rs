use crate::api::{build_client, Connection};
use crate::common_args;
use crate::config::Config;
use crate::credentials::AccessTokenError;
use crate::subcommands::db_arg_resolution::resolve_config_server;
use crate::util::{
    database_identity, get_auth_header, send_with_auth, AuthHeader, IfLoggedOut, ResponseExt, UNSTABLE_WARNING,
};
use anyhow::Context;
use clap::{Arg, ArgMatches};
use spacetimedb_lib::Identity;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Stdout};

pub fn cli() -> clap::Command {
    clap::Command::new("mcp")
        .about(format!(
            "Serve SpacetimeDB to MCP-aware agents and editors over stdio. {UNSTABLE_WARNING}"
        ))
        .arg(Arg::new("database").required(false).env("SPACETIMEDB_DB_NAME").help(
            "The name or identity of a single database to serve. Falls back to the SPACETIMEDB_DB_NAME environment variable. Omit it to serve the whole server, where each tool takes a database argument instead",
        ))
        .arg(common_args::server().help("The nickname, host name or URL of the server hosting the database"))
        .arg(common_args::anonymous())
        .arg(
            Arg::new("no_config")
                .long("no-config")
                .action(clap::ArgAction::SetTrue)
                .help("Ignore spacetime.json configuration"),
        )
        .after_help("Run `spacetime help mcp` for more detailed information.\n")
}

pub async fn exec(mut config: Config, args: &ArgMatches) -> Result<(), anyhow::Error> {
    eprintln!("{UNSTABLE_WARNING}\n");
    crate::credentials::set_long_running();

    let database = args.get_one::<String>("database");
    let anon_identity = args.get_flag("anon_identity");
    let no_config = args.get_flag("no_config");

    // The database arg stays as given (omitting it deliberately serves the whole
    // server), but the server it is served from follows the project's config.
    let config_server = resolve_config_server(no_config)?;
    let server = args
        .get_one::<String>("server")
        .map(|s| s.as_str())
        .or(config_server.as_deref());

    let conn = Connection {
        host: config.get_host_url(server)?,
        // Fetched for each request instead, since access tokens expire.
        auth_header: AuthHeader::default(),
        database_identity: match database {
            Some(database) => database_identity(&config, database, server).await?,
            None => Identity::ZERO,
        },
        database: database.cloned().unwrap_or_default(),
    };

    let client = build_client();
    let url = match database {
        Some(_) => conn.db_uri("mcp"),
        None => conn.host_uri("mcp"),
    };
    eprintln!("Serving MCP over stdio, bridging to {url}");

    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut stdout = tokio::io::stdout();
    // A rejected login is deleted, so remember that there was one: without it, later
    // requests would silently be sent without a token.
    let mut had_login = false;
    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        let auth_header = match get_auth_header(&mut config, anon_identity, IfLoggedOut::AnonymousUnlessExpired).await {
            Ok(header) if had_login && header.token().is_none() => Err(AccessTokenError::LoginExpired.into()),
            result => result,
        };
        had_login |= !matches!(&auth_header, Ok(header) if header.token().is_none());
        let auth_header = match auth_header {
            Ok(header) => header,
            Err(e) => {
                reply_login_error(&mut stdout, &line, &e).await?;
                continue;
            }
        };
        let request = client
            .post(url.as_str())
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(line.clone());
        let response = match send_with_auth(request, &auth_header).await {
            Err(e) if e.is::<AccessTokenError>() => {
                reply_login_error(&mut stdout, &line, &e).await?;
                continue;
            }
            result => result.with_context(|| format!("could not reach the SpacetimeDB host at {}", conn.host))?,
        };
        // a notification answered with empty 202 body
        if response.status() == reqwest::StatusCode::ACCEPTED {
            continue;
        }
        let body = response.ensure_content_type("application/json").await?.text().await?;
        stdout.write_all(body.as_bytes()).await?;
        stdout.write_all(b"\n").await?;
        stdout.flush().await?;
    }

    Ok(())
}

/// Answers `request` with `error`, so the agent sees why instead of the permission
/// errors it would get without a token.
async fn reply_login_error(stdout: &mut Stdout, request: &str, error: &anyhow::Error) -> anyhow::Result<()> {
    eprintln!("{error:#}");
    if let Some(response) = error_response(request, error) {
        stdout.write_all(format!("{response}\n").as_bytes()).await?;
        stdout.flush().await?;
    }
    Ok(())
}

/// A JSON-RPC error answering `request`, or `None` if it is a notification, which has no `id`.
fn error_response(request: &str, error: &anyhow::Error) -> Option<serde_json::Value> {
    let request: serde_json::Value = serde_json::from_str(request).ok()?;
    let id = request.get("id")?;
    Some(serde_json::json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": -32000, "message": format!("{error:#}") },
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_error_answers_requests_only() {
        let error = AccessTokenError::LoginExpired.into();
        let response = error_response(r#"{"jsonrpc":"2.0","id":7,"method":"tools/list"}"#, &error).unwrap();
        assert_eq!(response["id"], 7);
        assert!(response["error"]["message"]
            .as_str()
            .unwrap()
            .contains("spacetime login"));
        assert_eq!(
            error_response(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#, &error),
            None
        );
    }
}
