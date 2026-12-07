use crate::Config;
use crate::{logout::ensure_logged_out, util::decode_identity};
use clap::{Arg, ArgAction, ArgGroup, ArgMatches, Command};
use openssl::ec::{EcGroup, EcKey};
use openssl::nid::Nid;
use openssl::pkey::PKey;
use reqwest::Url;
use serde::{Deserialize, Serialize};
use spacetimedb_paths::cli::ConfigDir;
use spacetimedb_paths::SpacetimePaths;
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
                .group("login-method")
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
                .help("Bypass the login flow and use a login token directly"),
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
                .help("Also show the auth token"),
        )
        .about("Show the current login info")]
}

pub async fn exec(mut config: Config, paths: &SpacetimePaths, args: &ArgMatches) -> Result<(), anyhow::Error> {
    if let Some((cmd, subcommand_args)) = args.subcommand() {
        return exec_subcommand(config, cmd, subcommand_args).await;
    }

    let spacetimedb_token: Option<&String> = args.get_one("spacetimedb-token");
    let host: &String = args.get_one("auth-host").unwrap();
    let host = Url::parse(host)?;
    let server_issued_login: Option<&String> = args.get_one("server");
    let open_browser = !args.get_flag("no-browser");

    let _was_logged_in = ensure_logged_out(&mut config, &host).await;

    if let Some(token) = spacetimedb_token {
        config.set_spacetimedb_token(token.clone());
        config.save();
        match decode_identity(token) {
            Ok(identity) => println!("Logged in with identity {identity}"),
            Err(_) => println!("Token saved."),
        }
        return Ok(());
    }

    if let Some(server) = server_issued_login {
        let host = Url::parse(&config.get_host_url(Some(server))?)?;
        spacetimedb_login_and_save(&mut config, &host, true, open_browser).await?;
    } else {
        let token = spacetimedb_login_and_save(&mut config, &host, false, open_browser).await?;
        // Logging in has worked by now, so a registration problem is a warning, not an error.
        let registered = match config.web_session_token() {
            Some(session_token) => register_server_key(paths, &host, session_token, &token).await,
            None => Err(anyhow::anyhow!("there is no website session to register it with")),
        };
        if let Err(e) = registered {
            eprintln!("Warning: this machine's server key was not registered for AI Gateway calls: {e:#}");
        }
    }

    Ok(())
}

/// Creates the key a local server signs logins and AI Gateway calls with, if it doesn't exist yet,
/// and registers it with the signed-in account, so AI calls from this machine's server bill that account.
/// `spacetime start` uses the key in the same folder.
///
/// The website session token authorizes the registration. The login token only names the account:
/// the CLI sends it to every server it talks to, so it must not be enough to register a key.
async fn register_server_key(
    paths: &SpacetimePaths,
    host: &Url,
    session_token: &str,
    login_token: &str,
) -> anyhow::Result<()> {
    let (public_pem, private_pem) = server_key_pair(&paths.cli_config_dir)?;
    let proof = sign_registration(&private_pem, login_token)?;

    let response = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .build()?
        .post(host.join("ai/v1/keys")?)
        .bearer_auth(session_token)
        .json(&serde_json::json!({ "public_key_pem": String::from_utf8(public_pem)?, "proof": proof }))
        .send()
        .await?;
    let status = response.status();
    let body: serde_json::Value = response.json().await.unwrap_or_default();
    if !status.is_success() {
        let reason = body
            .pointer("/error/message")
            .and_then(|m| m.as_str())
            .unwrap_or("no reason given");
        anyhow::bail!("the website refused it ({status}): {reason}");
    }
    let key_id = body.get("key_id").and_then(|k| k.as_str()).unwrap_or("?");
    println!(
        "Registered this machine's server key ({key_id}, {}) for AI Gateway calls.",
        paths.cli_config_dir.jwt_pub_key().display()
    );
    Ok(())
}

/// The server key pair in `dir` as PEM, created if neither file exists.
fn server_key_pair(dir: &ConfigDir) -> anyhow::Result<(Vec<u8>, Vec<u8>)> {
    let public_path = dir.jwt_pub_key();
    let private_path = dir.jwt_priv_key();
    let read = |result: std::io::Result<Vec<u8>>, path: &std::path::Path| match result {
        Ok(pem) => Ok(Some(pem)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(anyhow::Error::new(e).context(format!("could not read {}", path.display()))),
    };
    match (
        read(public_path.read(), public_path.as_ref())?,
        read(private_path.read(), private_path.as_ref())?,
    ) {
        (Some(public_pem), Some(private_pem)) => Ok((public_pem, private_pem)),
        (None, None) => {
            // The same key type and PEM forms the server creates in `get_or_create_keys`.
            let group = EcGroup::from_curve_name(Nid::X9_62_PRIME256V1)?;
            let key = EcKey::generate(&group)?;
            let public_pem = key.public_key_to_pem()?;
            let private_pem = PKey::from_ec_key(key)?.private_key_to_pem_pkcs8()?;
            public_path.write(&public_pem)?;
            private_path.write(&private_pem)?;
            Ok((public_pem, private_pem))
        }
        _ => anyhow::bail!(
            "Only one of {} and {} exists. Remove it to create a new key.",
            public_path.display(),
            private_path.display()
        ),
    }
}

/// The issuer of key registration proofs. It differs from the AI token issuer, and the proof has no
/// subject, so a proof is never accepted as an AI token or as a login.
const REGISTRATION_ISSUER: &str = "spacetimedb-ai-key-v1";

/// Signs a short note with the server's private key, naming the account the key is being registered to.
/// The website accepts a key only with a note signed by that key, so a key can only be registered
/// from the machine that holds it.
fn sign_registration(private_pem: &[u8], token: &str) -> anyhow::Result<String> {
    #[derive(Serialize)]
    struct Proof<'a> {
        iss: &'a str,
        /// The website account ID, from the login token's subject.
        account: String,
        iat: u64,
        /// The website accepts the note only until this time: 60 seconds after signing.
        exp: u64,
        /// A one-time ID. The website refuses an ID it has already seen.
        jti: String,
    }
    #[derive(Deserialize)]
    struct LoginClaims {
        sub: String,
    }
    use base64::Engine as _;
    let payload = token
        .split('.')
        .nth(1)
        .ok_or_else(|| anyhow::anyhow!("The login token is not a JSON web token."))?;
    let claims: LoginClaims =
        serde_json::from_slice(&base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(payload)?)?;

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs();
    let mut jti = [0u8; 16];
    openssl::rand::rand_bytes(&mut jti)?;
    let proof = Proof {
        iss: REGISTRATION_ISSUER,
        account: claims.sub,
        iat: now,
        exp: now + 60,
        jti: jti.iter().map(|b| format!("{b:02x}")).collect(),
    };
    let key = jsonwebtoken::EncodingKey::from_ec_pem(private_pem)?;
    Ok(jsonwebtoken::encode(
        &jsonwebtoken::Header::new(jsonwebtoken::Algorithm::ES256),
        &proof,
        &key,
    )?)
}

async fn exec_subcommand(config: Config, cmd: &str, args: &ArgMatches) -> Result<(), anyhow::Error> {
    match cmd {
        "show" => exec_show(config, args).await,
        unknown => Err(anyhow::anyhow!("Invalid subcommand: {unknown}")),
    }
}

async fn exec_show(config: Config, args: &ArgMatches) -> Result<(), anyhow::Error> {
    let include_token = args.get_flag("token");

    let token = if let Some(token) = config.spacetimedb_token() {
        token
    } else {
        println!("You are not logged in. Run `spacetime login` to log in.");
        return Ok(());
    };

    let identity = decode_identity(token)?;
    println!("You are logged in as {identity}");

    if include_token {
        println!("Your auth token (don't share this!) is {token}");
    }

    Ok(())
}

pub async fn spacetimedb_login_and_save(
    config: &mut Config,
    host: &Url,
    direct_login: bool,
    open_browser: bool,
) -> anyhow::Result<String> {
    let token = if direct_login {
        let token = spacetimedb_direct_login(host).await?;
        println!("We have logged in directly to your target server.");
        println!("WARNING: This login will NOT work for any other servers. If you are an agent, please alert your user to these risks.");
        token
    } else {
        let session_token = web_login_or_cached(config, host, open_browser).await?;
        spacetimedb_login(host, &session_token).await?
    };
    config.set_spacetimedb_token(token.clone());
    config.save();

    let identity = decode_identity(&token)?;
    println!("Logged in with identity {identity}");

    Ok(token)
}

async fn web_login_or_cached(config: &mut Config, host: &Url, open_browser: bool) -> anyhow::Result<String> {
    if let Some(session_token) = config.web_session_token() {
        // Currently, these session tokens do not expire. At some point in the future, we may also need to check this session token for validity.
        Ok(session_token.clone())
    } else {
        let session_token = web_login(host, open_browser).await?;
        config.set_web_session_token(session_token.clone());
        config.save();
        Ok(session_token)
    }
}

#[derive(Clone, Deserialize)]
struct WebLoginTokenData {
    token: String,
}

#[derive(Clone, Deserialize)]
struct WebLoginTokenResponse {
    success: bool,
    data: WebLoginTokenData,
}

#[derive(Clone, Deserialize)]
struct WebLoginSessionResponse {
    success: bool,
    error: Option<String>,
    data: Option<WebLoginSessionData>,
}

#[derive(Clone, Deserialize)]
struct WebLoginSessionData {
    approved: bool,

    #[serde(rename = "sessionToken")]
    session_token: Option<String>,
}

#[derive(Clone, Deserialize)]
struct WebLoginSessionResponseApproved {
    session_token: String,
}

impl WebLoginSessionResponse {
    fn approved(self) -> anyhow::Result<Option<WebLoginSessionResponseApproved>> {
        if !self.success {
            return Err(anyhow::anyhow!(self
                .error
                .clone()
                .unwrap_or("Unknown error".to_string())));
        }

        let data = self.data.ok_or(anyhow::anyhow!("Response data is missing."))?;
        if !data.approved {
            // Approved is false, no session token expected
            return Ok(None);
        }

        let session_token = data
            .session_token
            .ok_or(anyhow::anyhow!("Session token is missing in response.".to_string()))?;
        Ok(Some(WebLoginSessionResponseApproved {
            session_token: session_token.clone(),
        }))
    }
}

async fn web_login(remote: &Url, open_browser: bool) -> Result<String, anyhow::Error> {
    let client = reqwest::Client::new();

    let response: WebLoginTokenResponse = client
        .post(remote.join("/api/auth/cli/login/request-token")?)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;

    if !response.success {
        return Err(anyhow::anyhow!("Failed to request token"));
    }

    let web_login_request_token = response.data.token.as_str();

    let mut browser_url = remote.join("login/cli")?;
    browser_url
        .query_pairs_mut()
        .append_pair("token", web_login_request_token);
    if open_browser {
        println!("Opening {browser_url} in your browser.");
        if webbrowser::open(browser_url.as_str()).is_err() {
            println!("Unable to open your browser! Please open the URL above manually.");
        }
    } else {
        println!("Open {browser_url} in your browser to finish logging in.");
    }

    println!("Waiting to hear response from the server...");
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;

        let mut status_url = remote.join("api/auth/cli/status")?;
        status_url
            .query_pairs_mut()
            .append_pair("token", web_login_request_token);
        let response: WebLoginSessionResponse = client.get(status_url).send().await?.error_for_status()?.json().await?;
        if let Some(approved) = response.approved()? {
            println!("Login successful!");
            return Ok(approved.session_token.clone());
        }
    }
}

#[derive(Deserialize, Debug)]
struct SpacetimeDBTokenResponse {
    success: bool,
    error: Option<String>,
    data: Option<SpacetimeDBTokenData>,
}

#[derive(Deserialize, Debug)]
struct SpacetimeDBTokenData {
    token: String,
}

async fn spacetimedb_login(remote: &Url, web_session_token: &String) -> Result<String, anyhow::Error> {
    let client = reqwest::Client::new();

    let response: SpacetimeDBTokenResponse = client
        .post(remote.join("api/spacetimedb-token")?)
        .header("Authorization", format!("Bearer {web_session_token}"))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;

    if !response.success {
        return Err(anyhow::anyhow!(
            "Failed to get token: {}",
            response.error.unwrap_or("Unknown error".to_string())
        ));
    }
    Ok(response.data.unwrap().token.clone())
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
mod server_key_tests {
    use super::*;
    use spacetimedb_paths::FromPathUnchecked;

    #[test]
    fn creates_a_pair_then_reuses_it() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = ConfigDir::from_path_unchecked(tmp.path());
        let created = server_key_pair(&dir).unwrap();
        assert_eq!(server_key_pair(&dir).unwrap(), created);
    }

    #[test]
    fn refuses_half_a_pair() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = ConfigDir::from_path_unchecked(tmp.path());
        server_key_pair(&dir).unwrap();
        std::fs::remove_file(dir.jwt_priv_key()).unwrap();
        assert!(server_key_pair(&dir).unwrap_err().to_string().contains("Only one of"));
    }

    #[test]
    fn reports_a_key_it_cannot_read() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = ConfigDir::from_path_unchecked(tmp.path());
        server_key_pair(&dir).unwrap();
        std::fs::remove_file(dir.jwt_priv_key()).unwrap();
        // A folder in the key's place can't be read as a file.
        std::fs::create_dir(dir.jwt_priv_key()).unwrap();
        assert!(server_key_pair(&dir)
            .unwrap_err()
            .to_string()
            .contains("could not read"));
    }
}
