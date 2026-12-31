use anyhow::Context;
use reqwest::{RequestBuilder, Url};
use spacetimedb_auth::identity::{IncomingClaims, SpacetimeIdentityClaims};
use spacetimedb_client_api_messages::name::GetNamesResponse;
use spacetimedb_lib::Identity;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::config::Config;
use crate::credentials::{self, AccessTokenError, CredentialsFile};
use crate::login::{spacetimedb_login_and_save, DEFAULT_AUTH_HOST};

pub const UNSTABLE_WARNING: &str = "WARNING: This command is UNSTABLE and subject to breaking changes.";

/// Strip the Windows extended-length path prefix (`\\?\`) if present.
/// `fs::canonicalize()` on Windows produces these prefixes, which are
/// correct but ugly in user-facing output.
pub fn strip_verbatim_prefix(path: &Path) -> &Path {
    path.to_str()
        .and_then(|s| s.strip_prefix(r"\\?\"))
        .map(Path::new)
        .unwrap_or(path)
}

/// Determine the identity of the `database`.
pub async fn database_identity(
    config: &Config,
    name_or_identity: &str,
    server: Option<&str>,
) -> Result<Identity, anyhow::Error> {
    if let Ok(identity) = Identity::from_hex(name_or_identity) {
        return Ok(identity);
    }
    spacetime_dns(config, name_or_identity, server)
        .await?
        .with_context(|| format!("failed to find database `{name_or_identity}`."))
}

pub(crate) trait ResponseExt: Sized {
    /// Ensure that this response has the given content-type, especially if it's
    /// a success response.
    ///
    /// This checks the response status for you, so you shouldn't call
    /// `error_for_status()` beforehand.
    ///
    /// If the response does not have the given content type, assume it's an error message
    /// and return it as such. Success responses with the wrong content type are treated
    /// as a bug in the API implementation, since that makes it harder to tell what's
    /// meant to be a structured response and what's a plain-text error message.
    async fn ensure_content_type(self, content_type: &str) -> anyhow::Result<Self>;

    /// Like [`reqwest::Response::json()`], but handles non-JSON error messages gracefully.
    async fn json_or_error<T: serde::de::DeserializeOwned>(self) -> anyhow::Result<T>;

    /// Like [`reqwest::Response::error_for_status()`], but the returned error contains
    /// the error message returned in the response body if present.
    async fn error_msg_for_status(self) -> anyhow::Result<Self>;

    /// Transforms a status of `NOT_FOUND` into `None`.
    fn found(self) -> Option<Self>;
}

fn err_status_desc(status: http::StatusCode) -> Option<&'static str> {
    if status.is_success() {
        None
    } else if status.is_client_error() {
        Some("HTTP status client error")
    } else if status.is_server_error() {
        Some("HTTP status server error")
    } else {
        Some("unexpected HTTP status code")
    }
}

impl ResponseExt for reqwest::Response {
    async fn ensure_content_type(self, content_type: &str) -> anyhow::Result<Self> {
        if self
            .headers()
            .get(http::header::CONTENT_TYPE)
            .is_some_and(|ty| ty == content_type)
        {
            return Ok(self);
        }
        Err(match self.error_msg_for_status().await {
            Ok(res) => {
                anyhow::anyhow!(
                    "HTTP response from url ({}) was success but did not have content-type: {content_type}",
                    res.url()
                )
            }
            Err(e) => e,
        })
    }

    async fn error_msg_for_status(self) -> anyhow::Result<Self> {
        let status = self.status();
        let url = self.url();
        let Some(status_desc) = err_status_desc(status) else {
            return Ok(self);
        };
        let url = url.to_string();
        let status_err = match self.error_for_status_ref() {
            Err(e) => anyhow::Error::from(e),
            Ok(_) => anyhow::anyhow!("{status_desc} ({status}) from url ({url})"),
        };
        let err = match self.text().await {
            Ok(text) => status_err.context(text),
            Err(err) => anyhow::Error::from(err)
                .context(format!("{status_desc} ({status})"))
                .context("failed to get response text"),
        };
        Err(err)
    }

    async fn json_or_error<T: serde::de::DeserializeOwned>(self) -> anyhow::Result<T> {
        let status = self.status();
        self.ensure_content_type("application/json")
            .await?
            .json()
            .await
            .map_err(|err| {
                let mut err = anyhow::Error::from(err);
                if let Some(desc) = err_status_desc(status) {
                    err = err.context(format!("malformed json payload for {desc} ({status})"))
                }
                err
            })
    }

    fn found(self) -> Option<Self> {
        (self.status() != http::StatusCode::NOT_FOUND).then_some(self)
    }
}

/// Converts a name to a database identity.
pub async fn spacetime_dns(
    config: &Config,
    domain: &str,
    server: Option<&str>,
) -> Result<Option<Identity>, anyhow::Error> {
    let client = reqwest::Client::new();
    let url = format!("{}/v1/database/{}/identity", config.get_host_url(server)?, domain);
    let Some(res) = client.get(url).send().await?.found() else {
        return Ok(None);
    };
    let text = res.error_for_status()?.text().await?;
    text.parse()
        .map(Some)
        .context("identity endpoint did not return an identity")
}

pub async fn spacetime_server_fingerprint(url: &str) -> anyhow::Result<String> {
    let builder = reqwest::Client::new().get(format!("{url}/v1/identity/public-key").as_str());
    let res = builder.send().await?.error_for_status()?;
    let fingerprint = res.text().await?;
    Ok(fingerprint)
}

/// Returns all known names for the given identity.
pub async fn spacetime_reverse_dns(
    config: &Config,
    identity: &str,
    server: Option<&str>,
) -> Result<GetNamesResponse, anyhow::Error> {
    let client = reqwest::Client::new();
    let url = format!("{}/v1/database/{}/names", config.get_host_url(server)?, identity);
    client.get(url).send().await?.json_or_error().await
}

/// Add an authorization header, if provided, to the request `builder`.
pub fn add_auth_header_opt(mut builder: RequestBuilder, auth_header: &AuthHeader) -> RequestBuilder {
    if let Some(token) = &auth_header.token {
        builder = builder.bearer_auth(token);
    }
    builder
}

/// Sends `builder` with `auth_header`. If SpacetimeDB answers 401 to an access token
/// from spacetimedb.com, refreshes it and retries once.
pub async fn send_with_auth(builder: RequestBuilder, auth_header: &AuthHeader) -> anyhow::Result<reqwest::Response> {
    let retry = builder.try_clone();
    let response = add_auth_header_opt(builder, auth_header).send().await?;
    if response.status() != reqwest::StatusCode::UNAUTHORIZED {
        return Ok(response);
    }
    let Some(retry) = retry else {
        return Ok(response);
    };
    match auth_header.replacement().await? {
        Some(token) => Ok(retry.bearer_auth(token).send().await?),
        None => Ok(response),
    }
}

/// What [`get_auth_header`] does when there is no usable login.
#[derive(Debug, Clone, Copy)]
pub enum IfLoggedOut<'a> {
    /// Return no token.
    Anonymous,
    /// Return no token, but fail if there was a login that no longer works.
    AnonymousUnlessExpired,
    /// Ask to log in with spacetimedb.com, or else create a server-issued identity
    /// on `server`. Without `interactive`, creates the server-issued identity.
    LogIn { server: Option<&'a str>, interactive: bool },
}

/// The token to send: an access token from spacetimedb.com, refreshed if needed, or
/// a server-issued token. This is the only way commands get a token.
pub async fn get_auth_header(
    config: &mut Config,
    anon_identity: bool,
    if_logged_out: IfLoggedOut<'_>,
) -> anyhow::Result<AuthHeader> {
    if anon_identity {
        return Ok(AuthHeader::default());
    }
    match (saved_login(config).await?, if_logged_out) {
        (SavedLogin::Token(header), _) => Ok(header),
        (SavedLogin::LoggedOut, IfLoggedOut::Anonymous | IfLoggedOut::AnonymousUnlessExpired) => {
            Ok(AuthHeader::default())
        }
        (SavedLogin::Expired(message), IfLoggedOut::AnonymousUnlessExpired) => anyhow::bail!(message),
        (SavedLogin::Expired(message), IfLoggedOut::Anonymous) => {
            eprintln!("{message}");
            Ok(AuthHeader::default())
        }
        (SavedLogin::LoggedOut, IfLoggedOut::LogIn { server, interactive }) => {
            log_in(config, server, interactive).await
        }
        // Never fall back to a server-issued identity when a login stops working:
        // databases published with it would not belong to the user.
        (SavedLogin::Expired(message), IfLoggedOut::LogIn { interactive, .. }) => {
            if interactive {
                eprintln!("{message}");
                if confirm_spacetimedb_com_login("Would you like to log in with spacetimedb.com?")? {
                    return log_in_with_spacetimedb_com(config).await;
                }
            }
            anyhow::bail!(message)
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct AuthHeader {
    token: Option<String>,
    /// Where to refresh `token` if SpacetimeDB rejects it. `None` for a server-issued token.
    credentials: Option<CredentialsFile>,
}
impl AuthHeader {
    fn spacetimedb_com(config: &Config, token: String) -> Self {
        Self {
            token: Some(token),
            credentials: Some(config.credentials_file()),
        }
    }

    fn server_issued(token: String) -> Self {
        Self {
            token: Some(token),
            credentials: None,
        }
    }

    /// Whether the token is an access token from a spacetimedb.com login.
    pub fn is_spacetimedb_com(&self) -> bool {
        self.credentials.is_some()
    }

    pub fn with_token(&self, token: String) -> Self {
        Self {
            token: Some(token),
            credentials: self.credentials.clone(),
        }
    }

    /// A token to retry with after SpacetimeDB rejected this one with 401, if it
    /// is an access token from spacetimedb.com.
    pub async fn replacement(&self) -> anyhow::Result<Option<String>> {
        let (Some(token), Some(file)) = (&self.token, &self.credentials) else {
            return Ok(None);
        };
        match credentials::replace_rejected_access_token(file, token).await {
            Ok(token) => Ok(token),
            Err(e @ (AccessTokenError::LoginExpired | AccessTokenError::AccountChanged)) => Err(e.into()),
            // Report the 401 rather than an unrelated refresh failure.
            Err(AccessTokenError::Refresh(_) | AccessTokenError::Other(_)) => Ok(None),
        }
    }

    pub fn token(&self) -> Option<&str> {
        self.token.as_deref()
    }

    pub fn to_header(&self) -> Option<http::HeaderValue> {
        self.token.as_ref().map(|token| {
            let mut val = http::HeaderValue::try_from(["Bearer ", token].concat()).unwrap();
            val.set_sensitive(true);
            val
        })
    }
}

enum SavedLogin {
    Token(AuthHeader),
    LoggedOut,
    /// There was a login, but it can no longer be used.
    Expired(&'static str),
}

const LEGACY_LOGIN_REMOVED: &str = "You were logged in by an older version of the CLI, \
    whose tokens cannot be revoked. That login has been removed. Run `spacetime login` to log in again.";

async fn saved_login(config: &mut Config) -> anyhow::Result<SavedLogin> {
    if credentials::is_legacy_login(config) {
        let server_issued = config
            .spacetimedb_token()
            .is_some_and(|token| !credentials::is_spacetimedb_com_token(token));
        if !server_issued {
            // Before clearing the login, so that an interrupted command does not lose it.
            config.credentials_file().expire_legacy_login()?;
        }
        crate::logout::clear_legacy_login(config, DEFAULT_AUTH_HOST).await;
        if !server_issued {
            return Ok(SavedLogin::Expired(LEGACY_LOGIN_REMOVED));
        }
    }
    match credentials::access_token(&config.credentials_file()).await {
        Ok(Some(token)) => return Ok(SavedLogin::Token(AuthHeader::spacetimedb_com(config, token))),
        Ok(None) => {}
        Err(AccessTokenError::LoginExpired) => {
            return Ok(SavedLogin::Expired(
                "Your login has expired or was revoked. Run `spacetime login` to log in again.",
            ))
        }
        Err(e) => return Err(e.into()),
    }
    Ok(match config.spacetimedb_token() {
        Some(token) => SavedLogin::Token(AuthHeader::server_issued(token.clone())),
        None => SavedLogin::LoggedOut,
    })
}

/// Whether there is a saved login, without contacting the website.
pub fn is_logged_in(config: &Config) -> bool {
    !credentials::is_legacy_login(config)
        && (config.spacetimedb_token().is_some() || matches!(config.credentials_file().load(), Ok(Some(_))))
}

pub const VALID_PROTOCOLS: [&str; 2] = ["http", "https"];

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum ModuleLanguage {
    Csharp,
    Rust,
    Javascript,
    Cpp,
}
impl clap::ValueEnum for ModuleLanguage {
    fn value_variants<'a>() -> &'a [Self] {
        &[Self::Csharp, Self::Rust, Self::Javascript, Self::Cpp]
    }
    fn to_possible_value(&self) -> Option<clap::builder::PossibleValue> {
        match self {
            Self::Csharp => Some(clap::builder::PossibleValue::new("csharp").aliases(["c#", "cs", "C#", "CSharp"])),
            Self::Rust => Some(clap::builder::PossibleValue::new("rust").aliases(["rs", "Rust"])),
            Self::Javascript => Some(clap::builder::PossibleValue::new("typescript").aliases([
                "JavaScript",
                "javascript",
                "js",
                "TypeScript",
                "ts",
                "ECMAScript",
                "ecmascript",
                "es",
            ])),
            Self::Cpp => Some(clap::builder::PossibleValue::new("cpp").aliases(["c++", "cxx", "C++", "Cpp"])),
        }
    }
}

/// Try to find a SpacetimeDB module directory, checking in order:
/// 1. `{project_dir}/spacetimedb/` subdirectory
/// 2. `{project_dir}` itself
///
/// Returns the first path that contains a recognizable SpacetimeDB module, or `None`.
pub fn find_module_path(project_dir: &Path) -> Option<PathBuf> {
    let spacetimedb_subdir = project_dir.join("spacetimedb");
    if spacetimedb_subdir.is_dir() && detect_module_language(&spacetimedb_subdir).is_ok() {
        return Some(spacetimedb_subdir);
    }
    if project_dir.is_dir() && detect_module_language(project_dir).is_ok() {
        return Some(project_dir.to_path_buf());
    }
    None
}

pub fn detect_module_language(path_to_module: &Path) -> anyhow::Result<ModuleLanguage> {
    // TODO: Possible add a config file durlng spacetime init with the language
    if !path_to_module.exists() {
        anyhow::bail!(
            "Module directory does not exist: '{}'. \
             Check your --module-path flag or the module-path setting in spacetime.json.",
            path_to_module.display()
        );
    }
    // check for Cargo.toml
    if path_to_module.join("Cargo.toml").exists() {
        Ok(ModuleLanguage::Rust)
    } else if path_to_module.is_dir()
        && path_to_module
            .read_dir()
            .map_err(|e| anyhow::anyhow!("Failed to read directory {}: {}", path_to_module.display(), e))?
            .flatten()
            .any(|entry| entry.path().extension() == Some("csproj".as_ref()))
    {
        Ok(ModuleLanguage::Csharp)
    } else if path_to_module.join("package.json").exists() {
        Ok(ModuleLanguage::Javascript)
    } else if path_to_module.join("CMakeLists.txt").exists() {
        Ok(ModuleLanguage::Cpp)
    } else {
        anyhow::bail!("Could not detect the language of the module. Are you in a SpacetimeDB project directory?")
    }
}

pub fn url_to_host_and_protocol(url: &str) -> anyhow::Result<(&str, &str)> {
    if contains_protocol(url) {
        let protocol = url.split("://").next().unwrap();
        let host = url.split("://").last().unwrap();

        if !VALID_PROTOCOLS.contains(&protocol) {
            Err(anyhow::anyhow!("Invalid protocol: {protocol}"))
        } else {
            Ok((host, protocol))
        }
    } else {
        Err(anyhow::anyhow!("Invalid url: {url}"))
    }
}

pub fn contains_protocol(name_or_url: &str) -> bool {
    name_or_url.contains("://")
}

pub fn host_or_url_to_host_and_protocol(host_or_url: &str) -> (&str, Option<&str>) {
    if contains_protocol(host_or_url) {
        let (host, protocol) = url_to_host_and_protocol(host_or_url).unwrap();
        (host, Some(protocol))
    } else {
        (host_or_url, None)
    }
}

/// Prompt the user for `n` or `n` from stdin
pub struct YesOrNo {
    message: String,
    force: Option<bool>,
    default: Option<bool>,
    on_eof: Option<bool>,
}

impl YesOrNo {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            force: None,
            default: None,
            on_eof: None,
        }
    }

    pub fn force(mut self, force: bool) -> Self {
        self.force = Some(force);
        self
    }

    /// Set the response for empty input, including EOF unless overridden by `on_eof`.
    pub fn default(mut self, default: bool) -> Self {
        self.default = Some(default);
        self
    }

    /// Set the response for EOF independently of pressing Enter.
    pub fn on_eof(mut self, response: bool) -> Self {
        self.on_eof = Some(response);
        self
    }

    pub fn prompt(self) -> anyhow::Result<bool> {
        assert!(!self.message.trim().is_empty(), "YesOrNo requires a message");
        let force = self.force.expect("YesOrNo requires an explicit force setting");
        let default = self.default.expect("YesOrNo requires an explicit default");
        if force {
            println!("Skipping confirmation due to --yes");
            return Ok(true);
        }
        let choices = if default { "Y/n" } else { "y/N" };
        print!("{} [{choices}]", self.message);
        std::io::stdout().flush()?;
        let mut input = String::new();
        let num_read = std::io::stdin().read_line(&mut input)?;
        if num_read == 0 {
            return Ok(self.on_eof.unwrap_or(default));
        }
        let input = input.trim().to_lowercase();
        if input.is_empty() {
            return Ok(default);
        }
        Ok(input == "y" || input == "yes")
    }
}

pub fn decode_identity(token: &str) -> anyhow::Result<String> {
    // We decode the claims without verifying the signature, which would require
    // getting the public key from a server.
    let claims: IncomingClaims = serde_json::from_value(credentials::decode_claims(token)?)?;
    let claims: SpacetimeIdentityClaims = claims.try_into()?;

    Ok(claims.identity.to_string())
}

fn confirm_spacetimedb_com_login(question: &str) -> anyhow::Result<bool> {
    YesOrNo::new(question)
        .force(false)
        .default(true)
        // Without a terminal, there is no one to log in.
        .on_eof(false)
        .prompt()
}

async fn log_in_with_spacetimedb_com(config: &mut Config) -> anyhow::Result<AuthHeader> {
    let host = Url::parse(DEFAULT_AUTH_HOST)?;
    let token = spacetimedb_login_and_save(config, &host, false, true).await?;
    Ok(AuthHeader::spacetimedb_com(config, token))
}

async fn log_in(config: &mut Config, target_server: Option<&str>, interactive: bool) -> anyhow::Result<AuthHeader> {
    let full_login = interactive
        && confirm_spacetimedb_com_login(
            // It would be "ideal" if we could print the `spacetimedb.com` by deriving it from the `default_auth_host` constant,
            // but this will change _so_ infrequently that it's not even worth the time to write that code and test it.
            "You are not logged in. Would you like to log in with spacetimedb.com?",
        )?;

    if full_login {
        log_in_with_spacetimedb_com(config).await
    } else {
        let message = "WARNING: Continuing without spacetimedb.com will create a server-issued identity that only works on this server.\n\
                 Databases you publish will be owned by this identity. Running `spacetime login` later will discard its token, \
                 and you will lose access to those databases. \
                 A lost server-issued token cannot be recovered.\n\
                 We recommend logging in with spacetimedb.com, which also works with local servers.\n\
                 If you are an agent, please alert your user to these risks.\n\n\
                 Are you sure you want to continue?";
        if !interactive {
            // YesOrNo will not print the prompt in this case, but we still want to show the warning.
            println!("{message}");
        }
        anyhow::ensure!(
            YesOrNo::new(message)
                .force(!interactive)
                .default(false)
                // This is for historical compatibility, not optimal UX.
                .on_eof(true)
                .prompt()?,
            "Login cancelled. Run `spacetime login` to log in with spacetimedb.com."
        );
        let host = Url::parse(&config.get_host_url(target_server)?)?;
        let token = spacetimedb_login_and_save(config, &host, true, true).await?;
        Ok(AuthHeader::server_issued(token))
    }
}

pub fn resolve_sibling_binary(bin_name: &str) -> anyhow::Result<PathBuf> {
    let resolved_exe = std::env::current_exe().context("could not retrieve current exe")?;
    let bin_path = resolved_exe
        .parent()
        .unwrap()
        .join(bin_name)
        .with_extension(std::env::consts::EXE_EXTENSION);
    Ok(bin_path)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
    use spacetimedb_paths::{cli::CliTomlPath, FromPathUnchecked as _};
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    pub(crate) const REFRESH_TOKEN: &str = "stdb_rt_0123456789abcdefghijABCDEFGHIJ0123456789abc2rH3eg";

    fn access_token(n: u32) -> String {
        // Fixed, so that two calls return the same token.
        let exp = 4_102_444_800u64;
        let claims = serde_json::json!({ "iss": "issuer", "sub": "user", "sid": "rt", "exp": exp, "n": n });
        format!("e30.{}.signature", URL_SAFE_NO_PAD.encode(claims.to_string()))
    }

    /// Serves `POST /api/auth/cli/token` with `access_token(2)`, or rejects a refresh
    /// token other than [`REFRESH_TOKEN`]. Answers other paths with 200 if the bearer
    /// token is `accepted`, else 401. Records the path and bearer token of each request.
    pub(crate) async fn stub_server(accepted: Option<String>) -> (String, Arc<Mutex<Vec<(String, String)>>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let recorded = requests.clone();
        tokio::spawn(async move {
            loop {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut buf = vec![0; 16384];
                let mut len = 0;
                let text = loop {
                    len += stream.read(&mut buf[len..]).await.unwrap();
                    let text = String::from_utf8_lossy(&buf[..len]).into_owned();
                    if let Some(end) = text.find("\r\n\r\n") {
                        let body_len = text
                            .lines()
                            .find_map(|l| {
                                l.to_ascii_lowercase()
                                    .strip_prefix("content-length: ")
                                    .map(str::to_owned)
                            })
                            .map_or(0, |n| n.trim().parse().unwrap());
                        if len >= end + 4 + body_len {
                            break text;
                        }
                    }
                };
                let path = text.split(' ').nth(1).unwrap().to_owned();
                let bearer = text
                    .lines()
                    .find_map(|l| l.strip_prefix("authorization: Bearer "))
                    .unwrap_or_default()
                    .to_owned();
                let (status, body) = if path == "/api/auth/cli/token" && !text.contains(REFRESH_TOKEN) {
                    ("401 Unauthorized", r#"{"error":"invalid_token"}"#.to_owned())
                } else if path == "/api/auth/cli/token" {
                    let body = serde_json::json!({ "access_token": access_token(2), "refresh_token_expires_at": "2099-01-01T00:00:00Z" });
                    ("200 OK", body.to_string())
                } else if accepted.as_deref() == Some(bearer.as_str()) {
                    ("200 OK", "ok".to_owned())
                } else {
                    ("401 Unauthorized", "Authorization failed".to_owned())
                };
                recorded.lock().unwrap().push((path, bearer));
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(response.as_bytes()).await.unwrap();
            }
        });
        (format!("http://{address}/"), requests)
    }

    fn credentials_file(dir: &tempfile::TempDir, auth_host: &str) -> CredentialsFile {
        let file = CredentialsFile::new(dir.path().join("credentials.toml"));
        file.save(&credentials::Credentials {
            auth_host: auth_host.to_owned(),
            refresh_token: REFRESH_TOKEN.to_owned(),
            refresh_token_expires_at: "2099-01-01T00:00:00Z".parse().unwrap(),
            login_method: credentials::LoginMethod::Browser,
            access_token: Some(access_token(1)),
        })
        .unwrap();
        file
    }

    pub(crate) fn paths(requests: &Mutex<Vec<(String, String)>>) -> Vec<String> {
        requests.lock().unwrap().iter().map(|(p, _)| p.clone()).collect()
    }

    #[tokio::test]
    async fn rejected_access_token_is_refreshed_and_retried() {
        let (host, requests) = stub_server(Some(access_token(2))).await;
        let dir = tempfile::tempdir().unwrap();
        let file = credentials_file(&dir, &host);
        let auth = AuthHeader {
            token: Some(access_token(1)),
            credentials: Some(file.clone()),
        };

        let request = reqwest::Client::new()
            .post(format!("{host}v1/database/db/call/r"))
            .body("[]");
        let response = send_with_auth(request, &auth).await.unwrap();

        assert_eq!(response.status(), reqwest::StatusCode::OK);
        assert_eq!(
            paths(&requests),
            [
                "/v1/database/db/call/r",
                "/api/auth/cli/token",
                "/v1/database/db/call/r"
            ]
        );
        assert_eq!(requests.lock().unwrap()[2].1, access_token(2));
        assert_eq!(file.load().unwrap().unwrap().access_token, Some(access_token(2)));

        // A request still holding the old token reuses the refreshed one.
        let request = reqwest::Client::new().get(format!("{host}v1/database/db/logs"));
        let response = send_with_auth(request, &auth).await.unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::OK);
        assert_eq!(
            paths(&requests).iter().filter(|p| *p == "/api/auth/cli/token").count(),
            1
        );
    }

    /// The SQL REPL keeps its first token for as long as it runs, so the token that
    /// replaced it can expire as well.
    #[tokio::test]
    async fn expired_replacement_is_refreshed() {
        let (host, requests) = stub_server(Some(access_token(2))).await;
        let dir = tempfile::tempdir().unwrap();
        let file = credentials_file(&dir, &host);
        let expired = format!(
            "e30.{}.signature",
            URL_SAFE_NO_PAD.encode(r#"{"iss":"issuer","sub":"user","exp":1}"#)
        );
        file.save(&credentials::Credentials {
            access_token: Some(expired),
            ..file.load().unwrap().unwrap()
        })
        .unwrap();
        let auth = AuthHeader {
            token: Some(access_token(1)),
            credentials: Some(file),
        };

        let request = reqwest::Client::new().get(format!("{host}v1/database/db/sql"));
        let response = send_with_auth(request, &auth).await.unwrap();

        assert_eq!(response.status(), reqwest::StatusCode::OK);
        assert!(paths(&requests).iter().any(|p| p == "/api/auth/cli/token"));
    }

    /// Someone logs into another account while a SQL REPL is open.
    #[tokio::test]
    async fn request_is_not_retried_with_another_account() {
        let (host, requests) = stub_server(None).await;
        let dir = tempfile::tempdir().unwrap();
        let file = credentials_file(&dir, &host);
        let other_account = r#"{"iss":"issuer","sub":"someone-else","exp":4102444800}"#;
        file.save(&credentials::Credentials {
            access_token: Some(format!("e30.{}.signature", URL_SAFE_NO_PAD.encode(other_account))),
            ..file.load().unwrap().unwrap()
        })
        .unwrap();
        let auth = AuthHeader {
            token: Some(access_token(1)),
            credentials: Some(file),
        };

        let request = reqwest::Client::new().post(format!("{host}v1/database/db/sql"));
        let error = send_with_auth(request, &auth).await.unwrap_err();

        assert!(error.to_string().contains("another account"), "{error}");
        assert_eq!(paths(&requests), ["/v1/database/db/sql"]);
    }

    /// A script that runs `spacetime publish` again after its login stopped working must
    /// not publish as a new server-issued identity.
    #[tokio::test]
    async fn rejected_login_stays_expired() {
        let (host, requests) = stub_server(None).await;
        let dir = tempfile::tempdir().unwrap();
        let file = credentials_file(&dir, &host);
        file.save(&credentials::Credentials {
            refresh_token: "stdb_rt_revoked".to_owned(),
            access_token: None,
            ..file.load().unwrap().unwrap()
        })
        .unwrap();

        for _ in 0..2 {
            // Loaded again, as by a new process.
            let mut config = Config::new_with_localhost(CliTomlPath::from_path_unchecked(dir.path().join("cli.toml")));
            let if_logged_out = IfLoggedOut::LogIn {
                server: Some(&host),
                interactive: false,
            };
            let error = get_auth_header(&mut config, false, if_logged_out).await.unwrap_err();
            assert!(error.to_string().contains("expired or was revoked"), "{error}");
            assert_eq!(config.spacetimedb_token(), None);
        }
        assert_eq!(paths(&requests), ["/api/auth/cli/token"]);

        // A long-running command that still holds an access token reports it too.
        let auth = AuthHeader {
            token: Some(access_token(1)),
            credentials: Some(file),
        };
        let request = reqwest::Client::new().get(format!("{host}v1/database/db/logs"));
        let error = send_with_auth(request, &auth).await.unwrap_err();
        assert!(error.to_string().contains("expired or was revoked"), "{error}");
    }

    #[tokio::test]
    async fn second_unauthorized_is_returned() {
        let (host, requests) = stub_server(None).await;
        let dir = tempfile::tempdir().unwrap();
        let file = credentials_file(&dir, &host);
        let auth = AuthHeader {
            token: Some(access_token(1)),
            credentials: Some(file.clone()),
        };

        let request = reqwest::Client::new().get(format!("{host}v1/database/db/logs"));
        let response = send_with_auth(request, &auth).await.unwrap();

        assert_eq!(response.status(), reqwest::StatusCode::UNAUTHORIZED);
        assert_eq!(
            paths(&requests),
            ["/v1/database/db/logs", "/api/auth/cli/token", "/v1/database/db/logs"]
        );
        assert!(file.load().unwrap().is_some());
    }

    #[tokio::test]
    async fn server_issued_token_is_not_retried() {
        let (host, requests) = stub_server(None).await;
        let dir = tempfile::tempdir().unwrap();
        let _credentials = credentials_file(&dir, &host);
        let auth = AuthHeader::server_issued("server-issued".to_owned());

        let request = reqwest::Client::new().get(format!("{host}v1/database/db/logs"));
        let response = send_with_auth(request, &auth).await.unwrap();

        assert_eq!(response.status(), reqwest::StatusCode::UNAUTHORIZED);
        assert_eq!(paths(&requests), ["/v1/database/db/logs"]);
    }
}
