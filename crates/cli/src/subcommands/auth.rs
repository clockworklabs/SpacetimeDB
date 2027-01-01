use crate::login::DEFAULT_AUTH_HOST;
use crate::Config;
use clap::{Arg, ArgMatches, Command, ValueEnum};
use dialoguer::Confirm;
use is_terminal::IsTerminal;
use reqwest::{Client, StatusCode};
use std::io::Read;

#[derive(Clone, Debug, ValueEnum)]
pub enum IdentityProvider {
    Google,
    Twitch,
    Discord,
    Kick,
    Github,
    Trackmania,
}

impl std::fmt::Display for IdentityProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.to_possible_value().unwrap().get_name())
    }
}

#[derive(Clone, Debug, ValueEnum)]
pub enum ClientSetting {
    Name,
    Private,
    Web,
    Native,
    #[value(name = "redirect_uris")]
    RedirectUris,
    #[value(name = "post_logout_redirect_uris")]
    PostLogoutRedirectUris,
}

impl std::fmt::Display for ClientSetting {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.to_possible_value().unwrap().get_name())
    }
}

#[derive(Clone, Debug, ValueEnum)]
pub enum AuthConfigSetting {
    #[value(name = "display_name")]
    DisplayName,
    #[value(name = "favicon_url")]
    FaviconUrl,
    #[value(name = "color.text")]
    ColorText,
    #[value(name = "color.background")]
    ColorBackground,
    #[value(name = "color.primary")]
    ColorPrimary,
    #[value(name = "color.input")]
    ColorInput,
    #[value(name = "color.border")]
    ColorBorder,
    #[value(name = "login.email")]
    LoginEmail,
    #[value(name = "login.anonymous")]
    LoginAnonymous,
    #[value(name = "steam.publisher_key")]
    SteamPublisherKey,
    #[value(name = "steam.app_ids")]
    SteamAppIds,
}

impl std::fmt::Display for AuthConfigSetting {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.to_possible_value().unwrap().get_name())
    }
}

const DEFAULT_CLIENT_NAME: &str = "Default Client";

/// Overrides the SpacetimeAuth management endpoint, e.g. to target a local dev server.
const SPACETIMEAUTH_API_ENV: &str = "SPACETIMEAUTH_API";

fn api_url() -> String {
    std::env::var(SPACETIMEAUTH_API_ENV).unwrap_or_else(|_| format!("{DEFAULT_AUTH_HOST}/api/spacetimeauth/cli"))
}

/// Sends `body` to the SpacetimeAuth management API.
async fn send(config: &Config, body: &serde_json::Value) -> anyhow::Result<(StatusCode, String)> {
    let token = config
        .web_session_token()
        .ok_or_else(|| anyhow::anyhow!("You are not logged in. Run `spacetime login` first."))?;

    let response = Client::builder()
        .user_agent(concat!(env!("CARGO_PKG_NAME"), "/", env!("CARGO_PKG_VERSION")))
        .build()?
        .post(api_url())
        .bearer_auth(token)
        .json(body)
        .send()
        .await?;

    let status = response.status();
    Ok((status, response.text().await?))
}

fn ensure_success(status: StatusCode, text: &str) -> anyhow::Result<()> {
    anyhow::ensure!(status.is_success(), "{status}: {text}");
    Ok(())
}

fn print_response(status: StatusCode, text: &str) -> anyhow::Result<()> {
    ensure_success(status, text)?;
    match serde_json::from_str::<serde_json::Value>(text) {
        Ok(json) => println!("{}", serde_json::to_string_pretty(&json)?),
        Err(_) => println!("{text}"),
    }

    Ok(())
}

/// Whether the API refused a request because SpacetimeAuth is not enabled for the database.
fn is_not_enabled(text: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(text).is_ok_and(|json| json["code"] == "not_enabled")
}

/// Whether a command can succeed on a database whose SpacetimeAuth was just enabled.
/// The others change or delete something that would not exist yet.
fn offers_to_enable(cmd: &str, subcmd: &str) -> bool {
    matches!(
        (cmd, subcmd),
        ("config" | "idp", "set") | ("client", "create" | "get" | "set")
    )
}

fn enable_body(database: &str) -> serde_json::Value {
    serde_json::json!({
        "action": "enable",
        "database": database,
    })
}

/// The API never echoes a client secret back, so point at the command that does.
fn secret_hint(database: &str, name: &str) -> String {
    format!(
        "The client secret is not shown. To retrieve it, run:\n  \
         spacetime auth client get {database} --name {name:?} --include-secret"
    )
}

fn enable_hint(database: &str) -> String {
    format!(
        "To get the client ID for your app, run:\n  \
         spacetime auth client get {database}\n\
         To set the URIs it may redirect to after login, run:\n  \
         spacetime auth client set {database} redirect_uris <uris>"
    )
}

fn read_client_secret() -> anyhow::Result<String> {
    let secret = if std::io::stdin().is_terminal() {
        dialoguer::Password::new()
            .with_prompt("OAuth client secret")
            .interact()?
    } else {
        let mut input = String::new();
        std::io::stdin().read_to_string(&mut input)?;
        input.trim_end_matches(['\r', '\n']).to_owned()
    };
    anyhow::ensure!(!secret.is_empty(), "the client secret cannot be empty");
    Ok(secret)
}

fn database_arg() -> Arg {
    Arg::new("database")
        .required(true)
        .help("The name of the database (not its identity)")
}

fn idp_arg() -> Arg {
    Arg::new("idp")
        .required(true)
        .value_parser(clap::builder::EnumValueParser::<IdentityProvider>::new())
        .help("The identity provider to configure")
}

fn client_name_arg() -> Arg {
    Arg::new("name")
        .long("name")
        .default_value(DEFAULT_CLIENT_NAME)
        .help("The client name")
}

pub fn cli() -> Command {
    Command::new("auth")
        .about("Manage SpacetimeAuth for a database")
        .subcommand_required(true)
        .subcommands(get_subcommands())
}

fn get_subcommands() -> Vec<Command> {
    vec![
        Command::new("enable")
            .about("Enable SpacetimeAuth for a database published on Maincloud")
            .long_about(
                "Enable SpacetimeAuth for a database published on Maincloud, and create a default OAuth client. \
                 If SpacetimeAuth is already enabled, this changes nothing",
            )
            .arg(database_arg()),
        Command::new("config")
            .about("Manage SpacetimeAuth configuration for a database")
            .subcommand_required(true)
            .subcommand(
                Command::new("set")
                    .about("Set a SpacetimeAuth configuration value for a database")
                    .arg(database_arg())
                    .arg(
                        Arg::new("key")
                            .required(true)
                            .value_parser(clap::builder::EnumValueParser::<AuthConfigSetting>::new())
                            .help("The setting to configure"),
                    )
                    .arg(
                        Arg::new("value")
                            .required(true)
                            .help("The value to assign to the setting. `steam.app_ids` takes a comma-separated list; an empty value clears a Steam setting"),
                    ),
            )
            .subcommand(
                Command::new("reset")
                    .about("Reset the SpacetimeAuth configuration of a database to its defaults, keeping the display name and Steam settings")
                    .arg(database_arg()),
            ),
        Command::new("idp")
            .about("Manage identity providers for a database")
            .subcommand_required(true)
            .subcommand(
                Command::new("set")
                    .about("Configure and enable an identity provider for a database")
                    .arg(database_arg())
                    .arg(idp_arg())
                    .arg(Arg::new("client_id").required(true).help("The OAuth client ID"))
                    .arg(Arg::new("client_secret").help(
                        "The OAuth client secret. If omitted, it is prompted for, or read from stdin when piped",
                    )),
            )
            .subcommand(
                Command::new("enable")
                    .about("Enable an identity provider for a database")
                    .arg(database_arg())
                    .arg(idp_arg()),
            )
            .subcommand(
                Command::new("disable")
                    .about("Disable an identity provider for a database")
                    .arg(database_arg())
                    .arg(idp_arg()),
            ),
        Command::new("client")
            .about("Manage OAuth clients for a database")
            .subcommand_required(true)
            .subcommand(
                Command::new("create")
                    .about("Create a new OAuth client")
                    .arg(database_arg())
                    .arg(client_name_arg())
                    .arg(
                        Arg::new("private")
                            .long("private")
                            .action(clap::ArgAction::SetTrue)
                            .help("Create the client as private (requires a client secret for token exchange)"),
                    ),
            )
            .subcommand(
                Command::new("delete")
                    .about("Delete an OAuth client")
                    .arg(database_arg())
                    .arg(client_name_arg()),
            )
            .subcommand(
                Command::new("get")
                    .about("Get an OAuth client")
                    .arg(database_arg())
                    .arg(client_name_arg())
                    .arg(
                        Arg::new("include-secret")
                            .long("include-secret")
                            .action(clap::ArgAction::SetTrue)
                            .help("Include the client secret in the output"),
                    ),
            )
            .subcommand(
                Command::new("set")
                    .about("Set a configuration value for an OAuth client")
                    .arg(database_arg())
                    .arg(
                        Arg::new("key")
                            .required(true)
                            .value_parser(clap::builder::EnumValueParser::<ClientSetting>::new())
                            .help("The setting to configure"),
                    )
                    .arg(
                        Arg::new("value")
                            .required(true)
                            .help("The value to assign to the setting. URI lists are comma-separated; an empty value clears the list"),
                    )
                    .arg(client_name_arg()),
            ),
    ]
}

pub async fn exec(config: Config, args: &ArgMatches) -> Result<(), anyhow::Error> {
    let (cmd, args) = args.subcommand().expect("Subcommand required");
    // `enable` has no subcommand.
    let (subcmd, args) = args.subcommand().unwrap_or(("", args));
    let database = args.get_one::<String>("database").unwrap();
    let mut hint = None;

    let body = match (cmd, subcmd) {
        ("enable", _) => {
            hint = Some(enable_hint(database));
            enable_body(database)
        }
        ("config", "set") => {
            let key = args.get_one::<AuthConfigSetting>("key").unwrap();
            let value = args.get_one::<String>("value").unwrap();
            validate_config_setting(key, value)?;
            serde_json::json!({
                "action": "config.set",
                "database": database,
                "key": key.to_string(),
                "value": value,
            })
        }
        ("config", "reset") => serde_json::json!({
            "action": "config.reset",
            "database": database,
        }),
        ("idp", "set") => {
            let client_secret = match args.get_one::<String>("client_secret") {
                Some(secret) => secret.clone(),
                None => read_client_secret()?,
            };
            serde_json::json!({
                "action": "idp.set",
                "database": database,
                "idp": args.get_one::<IdentityProvider>("idp").unwrap().to_string(),
                "client_id": args.get_one::<String>("client_id").unwrap(),
                "client_secret": client_secret,
            })
        }
        ("idp", toggle @ ("enable" | "disable")) => serde_json::json!({
            "action": "idp.toggle",
            "database": database,
            "idp": args.get_one::<IdentityProvider>("idp").unwrap().to_string(),
            "enabled": toggle == "enable",
        }),
        ("client", "create") => {
            let name = args.get_one::<String>("name").unwrap();
            let private = args.get_flag("private");
            if private {
                hint = Some(secret_hint(database, name));
            }
            serde_json::json!({
                "action": "client.create",
                "database": database,
                "name": name,
                "private": private,
            })
        }
        ("client", "delete") => serde_json::json!({
            "action": "client.delete",
            "database": database,
            "name": args.get_one::<String>("name").unwrap(),
        }),
        ("client", "get") => serde_json::json!({
            "action": "client.get",
            "database": database,
            "name": args.get_one::<String>("name").unwrap(),
            "include_secret": args.get_flag("include-secret"),
        }),
        ("client", "set") => {
            let key = args.get_one::<ClientSetting>("key").unwrap();
            let value = args.get_one::<String>("value").unwrap();
            validate_client_setting(key, value)?;
            let name = args.get_one::<String>("name").unwrap();
            if matches!(key, ClientSetting::Private) && matches!(value.to_lowercase().as_str(), "true" | "1") {
                hint = Some(secret_hint(database, name));
            }
            serde_json::json!({
                "action": "client.set",
                "database": database,
                "name": name,
                "key": key.to_string(),
                "value": value,
            })
        }
        (cmd, subcmd) => anyhow::bail!("Invalid subcommand: {cmd} {subcmd}"),
    };

    let (mut status, mut text) = send(&config, &body).await?;
    if is_not_enabled(&text)
        && offers_to_enable(cmd, subcmd)
        && std::io::stdin().is_terminal()
        && Confirm::new()
            .with_prompt(format!("SpacetimeAuth is not enabled for {database}. Enable it now?"))
            .default(true)
            .interact()?
    {
        let (enable_status, enable_text) = send(&config, &enable_body(database)).await?;
        ensure_success(enable_status, &enable_text)?;
        eprintln!("Enabled SpacetimeAuth for {database}.");
        (status, text) = send(&config, &body).await?;
    }
    print_response(status, &text)?;
    // On stderr, so stdout stays the JSON response.
    if let Some(hint) = hint {
        eprintln!("\n{hint}");
    }
    Ok(())
}

fn validate_bool(value: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        matches!(value.to_lowercase().as_str(), "true" | "false" | "1" | "0"),
        "expected a boolean (true/false), got: {value:?}"
    );
    Ok(())
}

/// Validates each entry of a comma-separated list. An empty value clears the list.
fn validate_list(value: &str, validate_entry: impl Fn(&str) -> anyhow::Result<()>) -> anyhow::Result<()> {
    if value.trim().is_empty() {
        return Ok(());
    }
    for entry in value.split(',') {
        let entry = entry.trim();
        anyhow::ensure!(!entry.is_empty(), "list must not contain empty entries: {value:?}");
        validate_entry(entry)?;
    }
    Ok(())
}

fn validate_client_setting(key: &ClientSetting, value: &str) -> anyhow::Result<()> {
    match key {
        ClientSetting::Name => {
            anyhow::ensure!(!value.trim().is_empty(), "client name cannot be empty");
        }
        ClientSetting::Private | ClientSetting::Web | ClientSetting::Native => validate_bool(value)?,
        ClientSetting::RedirectUris | ClientSetting::PostLogoutRedirectUris => validate_list(value, |uri| {
            url::Url::parse(uri).map_err(|e| anyhow::anyhow!("invalid URI {uri:?}: {e}"))?;
            Ok(())
        })?,
    }
    Ok(())
}

fn validate_config_setting(key: &AuthConfigSetting, value: &str) -> anyhow::Result<()> {
    match key {
        AuthConfigSetting::LoginEmail | AuthConfigSetting::LoginAnonymous => validate_bool(value)?,
        AuthConfigSetting::SteamAppIds => validate_list(value, |id| {
            id.parse::<u32>()
                .map_err(|_| anyhow::anyhow!("invalid Steam app ID: {id:?}, expected a positive integer"))?;
            Ok(())
        })?,
        // Validated by the server.
        AuthConfigSetting::DisplayName
        | AuthConfigSetting::FaviconUrl
        | AuthConfigSetting::ColorText
        | AuthConfigSetting::ColorBackground
        | AuthConfigSetting::ColorPrimary
        | AuthConfigSetting::ColorInput
        | AuthConfigSetting::ColorBorder
        | AuthConfigSetting::SteamPublisherKey => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bool_settings() {
        for value in ["true", "FALSE", "1", "0"] {
            assert!(validate_config_setting(&AuthConfigSetting::LoginEmail, value).is_ok());
            assert!(validate_client_setting(&ClientSetting::Private, value).is_ok());
        }
        for value in ["yes", "", "2"] {
            assert!(validate_config_setting(&AuthConfigSetting::LoginAnonymous, value).is_err());
            assert!(validate_client_setting(&ClientSetting::Web, value).is_err());
        }
    }

    #[test]
    fn steam_app_ids() {
        assert!(validate_config_setting(&AuthConfigSetting::SteamAppIds, "480, 730").is_ok());
        assert!(validate_config_setting(&AuthConfigSetting::SteamAppIds, "480,abc").is_err());
        assert!(validate_config_setting(&AuthConfigSetting::SteamAppIds, "480,,730").is_err());
        assert!(validate_config_setting(&AuthConfigSetting::SteamAppIds, "-1").is_err());
    }

    #[test]
    fn redirect_uris() {
        let key = ClientSetting::RedirectUris;
        assert!(validate_client_setting(&key, "https://example.com/cb, myapp://callback").is_ok());
        assert!(validate_client_setting(&key, "not a uri").is_err());
        assert!(validate_client_setting(&key, "https://example.com/cb,").is_err());
    }

    #[test]
    fn empty_list_clears() {
        assert!(validate_config_setting(&AuthConfigSetting::SteamAppIds, "").is_ok());
        assert!(validate_client_setting(&ClientSetting::RedirectUris, " ").is_ok());
        assert!(validate_client_setting(&ClientSetting::PostLogoutRedirectUris, "").is_ok());
    }

    #[test]
    fn client_name_not_empty() {
        assert!(validate_client_setting(&ClientSetting::Name, "My Client").is_ok());
        assert!(validate_client_setting(&ClientSetting::Name, "  ").is_err());
    }

    #[test]
    fn secret_hint_quotes_the_client_name() {
        assert!(secret_hint("my-db", "Default Client")
            .ends_with("spacetime auth client get my-db --name \"Default Client\" --include-secret"));
    }

    #[test]
    fn recognizes_the_not_enabled_error() {
        assert!(is_not_enabled(
            r#"{"success":false,"error":"...","code":"not_enabled"}"#
        ));
        for text in [r#"{"success":false,"error":"Client not found"}"#, "Bad Gateway", ""] {
            assert!(!is_not_enabled(text));
        }
    }

    #[test]
    fn enable_takes_only_a_database() {
        let matches = cli().try_get_matches_from(["auth", "enable", "my-db"]).unwrap();
        let (cmd, enable) = matches.subcommand().unwrap();
        assert_eq!(cmd, "enable");
        assert!(enable.subcommand().is_none());
        assert_eq!(enable.get_one::<String>("database").unwrap(), "my-db");
        assert!(cli().try_get_matches_from(["auth", "enable"]).is_err());
    }

    #[test]
    fn cli_parses() {
        cli().debug_assert();
        let matches = cli()
            .try_get_matches_from([
                "auth",
                "client",
                "set",
                "my-db",
                "redirect_uris",
                "https://a.b",
                "--name",
                "c",
            ])
            .unwrap();
        let (_, client) = matches.subcommand().unwrap();
        let (_, set) = client.subcommand().unwrap();
        assert_eq!(set.get_one::<String>("database").unwrap(), "my-db");
        assert_eq!(set.get_one::<String>("name").unwrap(), "c");
        assert!(matches!(
            set.get_one::<ClientSetting>("key").unwrap(),
            ClientSetting::RedirectUris
        ));
    }
}
