use crate::common_args;
use crate::subcommands::db_arg_resolution::resolve_config_server;
use crate::util;
use crate::util::ResponseExt;
use crate::util::UNSTABLE_WARNING;
use crate::util::{get_auth_header, send_with_auth, IfLoggedOut};
use crate::Config;
use anyhow::Context;
use clap::{Arg, ArgMatches, Command};
use futures::future::join_all;
use serde::Deserialize;
use spacetimedb_lib::Identity;
use tabled::{
    settings::{object::Columns, Alignment, Modify, Style},
    Table, Tabled,
};

pub fn cli() -> Command {
    Command::new("list")
        .about(format!(
            "Lists the databases attached to an identity. {UNSTABLE_WARNING}"
        ))
        .arg(common_args::server().help("The nickname, host name or URL of the server from which to list databases"))
        .arg(common_args::yes())
        .arg(
            Arg::new("no_config")
                .long("no-config")
                .action(clap::ArgAction::SetTrue)
                .help("Ignore spacetime.json configuration"),
        )
}

#[derive(Deserialize)]
struct DatabasesResult {
    pub identities: Vec<Identity>,
}

#[derive(Tabled)]
struct DatabaseRow {
    #[tabled(rename = "Database Name(s)")]
    pub db_names: String,
    #[tabled(rename = "Identity")]
    pub db_identity: Identity,
}

pub async fn exec(mut config: Config, args: &ArgMatches) -> Result<(), anyhow::Error> {
    eprintln!("{UNSTABLE_WARNING}\n");

    let force = args.get_flag("force");
    let no_config = args.get_flag("no_config");

    // `list` has no database argument, so unlike `call`/`logs`/`sql` it picks up the
    // project's server directly from spacetime.json rather than from a database target.
    let config_server = resolve_config_server(no_config)?;
    let server = args
        .get_one::<String>("server")
        .map(|s| s.as_str())
        .or(config_server.as_deref());

    let auth_header = get_auth_header(
        &mut config,
        false,
        IfLoggedOut::LogIn {
            server,
            interactive: !force,
        },
    )
    .await?;
    let identity = util::decode_identity(auth_header.token().context("not logged in")?)?;

    let client = reqwest::Client::new();
    let request = client.get(format!(
        "{}/v1/identity/{}/databases",
        config.get_host_url(server)?,
        identity
    ));
    let res = send_with_auth(request, &auth_header).await?;

    let result: DatabasesResult = res
        .json_or_error()
        .await
        .context("unable to retrieve databases for identity")?;

    if !result.identities.is_empty() {
        let databases = assemble_rows(&config, server, result.identities).await?;
        let mut table = Table::new(databases);
        table
            .with(Style::psql())
            .with(Modify::new(Columns::first()).with(Alignment::left()));
        println!("Associated databases for user {identity}:\n");
        println!("{table}");
    } else {
        println!("No databases found for {identity}.");
    }

    Ok(())
}

async fn assemble_rows(
    config: &Config,
    server: Option<&str>,
    identities: Vec<Identity>,
) -> anyhow::Result<Vec<DatabaseRow>> {
    let lookups = identities.into_iter().map(|db_identity| async move {
        let response = util::spacetime_reverse_dns(config, &db_identity.to_string(), server).await?;
        let db_names: Vec<_> = response.names.into_iter().map(|name| name.to_string()).collect();
        Ok(DatabaseRow {
            db_names: db_names.join(", "),
            db_identity,
        })
    });
    join_all(lookups).await.into_iter().collect::<anyhow::Result<Vec<_>>>()
}
