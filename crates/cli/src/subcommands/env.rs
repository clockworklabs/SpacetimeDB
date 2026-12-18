//! Read-only conveniences over the private st_env SQL table.
use anyhow::{ensure, Context};
use clap::{Arg, ArgAction, ArgMatches, Command};
use spacetimedb_lib::environment::{validate_key, MAX_ENV_KEY_BYTES, MAX_ENV_VALUE_BYTES, MAX_ENV_VARS};

use super::{
    db_arg_resolution::{load_config_db_targets, resolve_database_arg},
    sql,
};
use crate::util::{send_with_auth, AuthHeader};
use crate::{api::ClientApi, common_args, Config};

pub fn cli() -> Command {
    let target = |command: Command| {
        command
            .arg(
                Arg::new("database")
                    .index(1)
                    .required(true)
                    .help("The database name, identity, or configured target"),
            )
            .arg(common_args::server())
            .arg(common_args::anonymous())
            .arg(common_args::yes())
            .arg(common_args::confirmed())
            .arg(
                Arg::new("no_config")
                    .long("no-config")
                    .action(ArgAction::SetTrue)
                    .help("Ignore project configuration when resolving the database target"),
            )
    };
    Command::new("env")
        .about("Inspect published database environment variables")
        .subcommand_required(true)
        .subcommand(target(
            Command::new("get").about("Read one published environment value").arg(
                Arg::new("key")
                    .index(2)
                    .required(true)
                    .help("The stored environment key to read"),
            ),
        ))
        .subcommand(target(
            Command::new("list").about("List published environment keys and values"),
        ))
}

#[derive(Clone)]
enum Query {
    List,
    Get(String),
}
impl Query {
    fn sql(&self) -> anyhow::Result<String> {
        match self {
            Self::List => Ok("SELECT key, value FROM st_env".into()),
            Self::Get(key) => {
                // POSIX names cannot contain quotes or SQL syntax.
                validate_key(key).map_err(|_| anyhow::anyhow!("Invalid environment key name"))?;
                Ok(format!("SELECT value FROM st_env WHERE key = '{key}'"))
            }
        }
    }
}

pub async fn exec(config: Config, args: &ArgMatches) -> anyhow::Result<()> {
    let (command, args) = args.subcommand().context("Expected env get or list")?;
    let query = match command {
        "list" => Query::List,
        "get" => Query::Get(
            args.get_one::<String>("key")
                .context("Expected environment key")?
                .clone(),
        ),
        _ => anyhow::bail!("Environment values can only be changed by publishing"),
    };
    query.sql()?;
    let targets = load_config_db_targets(args.get_flag("no_config"))?;
    let database = resolve_database_arg(
        args.get_one::<String>("database").map(String::as_str),
        targets.as_deref(),
        "spacetime env get/list <database>",
    )?;
    let con = sql::parse_req(config, args, &database.database, database.server.as_deref()).await?;
    let api = ClientApi::new(con);
    let mut request = api.sql();
    if let Some(confirmed) = args.get_one::<bool>("confirmed") {
        request = request.query(&[("confirmed", confirmed)]);
    }
    print!("{}", fetch(request, &api.con.auth_header, query).await?);
    Ok(())
}

async fn fetch(request: reqwest::RequestBuilder, auth_header: &AuthHeader, query: Query) -> anyhow::Result<String> {
    use futures::StreamExt;
    let request = request.timeout(std::time::Duration::from_secs(30)).body(query.sql()?);
    let response = send_with_auth(request, auth_header).await?;
    let response = response.error_for_status().context("failed to fetch environment")?;
    // Read the body incrementally so a misbehaving server cannot make us buffer an unbounded
    // response, as `Response::bytes` would. The limit fits every variable at its maximum key and
    // value size with worst-case JSON escaping (one byte becomes the six bytes of `\u00XX`),
    // plus room for the rest of the SQL result.
    let mut body = Vec::new();
    let limit = MAX_ENV_VARS * (MAX_ENV_KEY_BYTES + MAX_ENV_VALUE_BYTES) * 6 + 64 * 1024;
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk?;
        ensure!(
            body.len().saturating_add(chunk.len()) <= limit,
            "Environment read response exceeds limit"
        );
        body.extend_from_slice(&chunk);
    }
    render(&body, &query)
}

fn render(body: &[u8], query: &Query) -> anyhow::Result<String> {
    // Validate the requested projection before rendering any response values.
    let results: Vec<spacetimedb_client_api_messages::http::SqlStmtResult<Vec<String>>> =
        serde_json::from_slice(body).map_err(|_| anyhow::anyhow!("Invalid environment read response"))?;
    ensure!(results.len() == 1, "Invalid environment read result count");
    let result = &results[0];
    let expected: &[&str] = match query {
        Query::List => &["key", "value"],
        Query::Get(_) => &["value"],
    };
    ensure!(
        result.schema.elements.len() == expected.len()
            && result.schema.elements.iter().zip(expected).all(|(column, name)| {
                column.name.as_deref() == Some(*name) && column.algebraic_type == spacetimedb_lib::AlgebraicType::String
            }),
        "Invalid environment read projection"
    );
    ensure!(result.rows.len() <= MAX_ENV_VARS, "Environment key count exceeds limit");
    for row in &result.rows {
        ensure!(row.len() == expected.len(), "Invalid environment read row");
        if matches!(query, Query::List) {
            validate_key(&row[0]).context("Invalid environment key in response")?;
        }
        ensure!(
            row.last().unwrap().len() <= MAX_ENV_VALUE_BYTES,
            "Environment read value exceeds limit"
        );
    }
    match query {
        Query::List => {
            let mut rows: Vec<_> = result.rows.iter().collect();
            rows.sort_unstable_by(|a, b| a[0].cmp(&b[0]));
            let rows = rows.into_iter().map(|row| {
                Ok::<_, std::convert::Infallible>(spacetimedb_lib::sats::product![row[0].as_str(), row[1].as_str()])
            });
            let table = sql::build_table(
                spacetimedb_lib::sats::satn::PsqlClient::SpacetimeDB,
                &result.schema,
                rows,
            )?;
            Ok(format!("{table}\n"))
        }
        Query::Get(_) => {
            ensure!(result.rows.len() == 1, "Environment key is absent");
            Ok(format!("{}\n", result.rows[0][0]))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn body(columns: &[&'static str], rows: Vec<Vec<&str>>) -> Vec<u8> {
        serde_json::to_vec(&[spacetimedb_client_api_messages::http::SqlStmtResult {
            schema: spacetimedb_lib::sats::ProductType::from_iter(
                columns
                    .iter()
                    .map(|column| (*column, spacetimedb_lib::AlgebraicType::String)),
            ),
            rows,
            total_duration_micros: 0,
            stats: Default::default(),
        }])
        .unwrap()
    }
    #[test]
    fn read_only_commands_and_safe_queries() {
        for command in ["set", "del", "delete", "update"] {
            assert!(cli().try_get_matches_from(["env", command, "db", "KEY"]).is_err());
        }
        let matches = cli()
            .try_get_matches_from([
                "env",
                "get",
                "db",
                "KEY",
                "--server",
                "http://127.0.0.1:9",
                "--no-config",
            ])
            .unwrap();
        let get = matches.subcommand_matches("get").unwrap();
        assert_eq!(get.get_one::<String>("database").unwrap(), "db");
        assert_eq!(get.get_one::<String>("key").unwrap(), "KEY");
        assert_eq!(Query::List.sql().unwrap(), "SELECT key, value FROM st_env");
        assert_eq!(
            Query::Get("KEY".into()).sql().unwrap(),
            "SELECT value FROM st_env WHERE key = 'KEY'"
        );
        assert!(Query::Get("x';DELETE FROM st_env;--".into()).sql().is_err());
    }
    #[test]
    fn list_renders_sorted_keys_and_values_and_rejects_unexpected_columns() {
        assert_eq!(
            render(
                &body(&["key", "value"], vec![vec!["Z", "last"], vec!["A", "first"]]),
                &Query::List
            )
            .unwrap()
            .lines()
            .enumerate()
            .filter(|(index, _)| *index != 1)
            .map(|(_, line)| line.split('|').map(str::trim).collect::<Vec<_>>())
            .collect::<Vec<_>>(),
            [["key", "value"], ["\"A\"", "\"first\""], ["\"Z\"", "\"last\""]]
        );
        let err = render(&body(&["value"], vec![vec!["generated-secret-sentinel"]]), &Query::List).unwrap_err();
        assert!(!format!("{err:#}").contains("generated-secret-sentinel"));
        assert_eq!(
            render(&body(&["value"], vec![vec![""]]), &Query::Get("A".into())).unwrap(),
            "\n"
        );
        assert!(render(&body(&["value"], vec![]), &Query::Get("A".into())).is_err());
    }
    #[tokio::test]
    async fn actual_loopback_queries_and_error_redaction() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        for (query, status, response, expected) in [
            (
                Query::List,
                "200 OK",
                body(&["key", "value"], vec![vec!["KEY", "generated-list-sentinel"]]),
                Some("generated-list-sentinel"),
            ),
            (
                Query::Get("KEY".into()),
                "200 OK",
                body(&["value"], vec![vec!["generated-read-sentinel"]]),
                Some("generated-read-sentinel\n"),
            ),
            (
                Query::Get("KEY".into()),
                "403 Forbidden",
                b"generated-error-secret".to_vec(),
                None,
            ),
        ] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let expected_sql = query.sql().unwrap();
            let server = tokio::spawn(async move {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut input = Vec::new();
                let (head, length) = loop {
                    let mut chunk = [0; 1024];
                    let n = stream.read(&mut chunk).await.unwrap();
                    assert!(n > 0);
                    input.extend_from_slice(&chunk[..n]);
                    assert!(input.len() <= 16384);
                    if let Some(end) = input.windows(4).position(|w| w == b"\r\n\r\n") {
                        let headers = std::str::from_utf8(&input[..end]).unwrap();
                        assert!(headers.starts_with("POST /v1/database/owned/sql HTTP/1.1\r\n"));
                        let length: usize = headers
                            .lines()
                            .find_map(|line| {
                                line.to_ascii_lowercase()
                                    .strip_prefix("content-length: ")
                                    .map(str::to_owned)
                            })
                            .unwrap()
                            .parse()
                            .unwrap();
                        break (end + 4, length);
                    }
                };
                while input.len() < head + length {
                    let mut chunk = [0; 1024];
                    let n = stream.read(&mut chunk).await.unwrap();
                    assert!(n > 0);
                    input.extend_from_slice(&chunk[..n]);
                }
                assert_eq!(&input[head..head + length], expected_sql.as_bytes());
                let headers = format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", response.len());
                stream.write_all(headers.as_bytes()).await.unwrap();
                stream.write_all(&response).await.unwrap();
                stream.shutdown().await.unwrap();
            });
            let client = reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap();
            let result = fetch(
                client.post(format!("http://{address}/v1/database/owned/sql")),
                &AuthHeader::default(),
                query.clone(),
            )
            .await;
            match expected {
                Some(expected) if matches!(query, Query::List) => {
                    let output = result.unwrap();
                    assert!(output.contains("key") && output.contains("value"));
                    assert!(output.contains("KEY") && output.contains(expected));
                }
                Some(expected) => assert_eq!(result.unwrap(), expected),
                None => assert!(!format!("{:#}", result.unwrap_err()).contains("generated-error-secret")),
            }
            tokio::time::timeout(std::time::Duration::from_secs(5), server)
                .await
                .unwrap()
                .unwrap();
        }
    }
}
