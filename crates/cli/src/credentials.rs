//! Login credentials for spacetimedb.com: a refresh token, which only the website
//! accepts and which it can revoke, and a cached short-lived access token, which is
//! sent to SpacetimeDB.
//!
//! They are kept in `credentials.toml`, next to `cli.toml`, readable only by the user.
//! With `--config-path staging.toml`, they are kept in `staging.credentials.toml`.
//! Tokens issued directly by a SpacetimeDB server (`spacetime login --server-issued-login`)
//! stay in `cli.toml`.

use std::fs::File;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Once;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::Context as _;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use chrono::{DateTime, Utc};
use reqwest::{StatusCode, Url};
use serde::{Deserialize, Serialize};

use crate::Config;

pub const REFRESH_TOKEN_PREFIX: &str = "stdb_rt_";
const RANDOM_LENGTH: usize = 43;
const CHECKSUM_LENGTH: usize = 6;

/// Issuer of the tokens spacetimedb.com signs. A token with this issuer stored in
/// `cli.toml` comes from a login made before refresh tokens.
pub const SPACETIMEDB_COM_ISSUER: &str = "https://auth.spacetimedb.com";

/// An access token is refreshed when it expires within this margin, to allow for
/// clock skew and the time a request takes.
const EXPIRY_MARGIN: Duration = Duration::from_secs(60);

/// Where to obtain a refresh token for CI.
pub const CLI_TOKENS_URL: &str = "https://spacetimedb.com/settings/cli-tokens";

/// How to use the CLI in CI.
const CI_DOCS_URL: &str = "https://spacetimedb.com/docs/how-to/deploy/maincloud#publishing-from-ci";

/// Commands warn that the login will expire during its last days.
const EXPIRY_WARNING_DAYS: i64 = 14;

/// How the user logged in, which decides whether logging out revokes the refresh token.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum LoginMethod {
    /// `spacetime login`: the refresh token was issued to this machine.
    Browser,
    /// `spacetime login --token`: other machines, such as CI runners, may use the same
    /// refresh token, so only the website revokes it.
    Token,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Credentials {
    /// The website that issued the refresh token, and that refreshes and revokes it.
    pub auth_host: String,
    pub refresh_token: String,
    pub refresh_token_expires_at: DateTime<Utc>,
    pub login_method: LoginMethod,
    /// A cache, to avoid a refresh on every command. Missing or expired is not an error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access_token: Option<String>,
}

/// Left in the credentials file when a login stops working.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ExpiredLogin {
    login_expired: bool,
}

/// The contents of the [`CredentialsFile`].
#[derive(Debug, PartialEq, Eq)]
pub enum StoredLogin {
    None,
    Credentials(Credentials),
    /// There was a login, but it stopped working. Kept until the next `login` or `logout`,
    /// so that no command takes the user for logged out and creates a server-issued
    /// identity, which would then own the databases it publishes.
    Expired,
    /// Not written by the CLI.
    Unrecognized,
}

/// The file that holds the [`Credentials`]. See [`Config::credentials_file`].
#[derive(Debug, Clone)]
pub struct CredentialsFile(PathBuf);

impl CredentialsFile {
    pub fn new(path: PathBuf) -> Self {
        Self(path)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    pub fn read(&self) -> anyhow::Result<StoredLogin> {
        let contents = match std::fs::read(&self.0) {
            Ok(contents) => contents,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(StoredLogin::None),
            Err(e) => return Err(e).with_context(|| format!("could not read {}", self.0.display())),
        };
        let contents = String::from_utf8(contents).unwrap_or_default();
        Ok(if let Ok(credentials) = toml::from_str(&contents) {
            StoredLogin::Credentials(credentials)
        } else if let Ok(ExpiredLogin { login_expired: true }) = toml::from_str(&contents) {
            StoredLogin::Expired
        } else {
            StoredLogin::Unrecognized
        })
    }

    /// The stored credentials, or `None` if there are none that work. An unrecognized
    /// file is reported and treated as no credentials.
    pub fn load(&self) -> anyhow::Result<Option<Credentials>> {
        match self.load_unexpired() {
            Err(AccessTokenError::Other(e)) => Err(e),
            result => Ok(result.unwrap_or_default()),
        }
    }

    /// Like [`Self::load`], but fails if there was a login that stopped working.
    fn load_unexpired(&self) -> Result<Option<Credentials>, AccessTokenError> {
        match self.read()? {
            StoredLogin::Credentials(credentials) => Ok(Some(credentials)),
            StoredLogin::None => Ok(None),
            StoredLogin::Expired => Err(AccessTokenError::LoginExpired),
            StoredLogin::Unrecognized => {
                eprintln!("Ignoring invalid credentials file {}.", self.0.display());
                Ok(None)
            }
        }
    }

    /// Fails if the file was not written by the CLI, for example because `--config-path`
    /// points into another application's directory. It must not be overwritten or deleted.
    pub fn ensure_ours(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.read()? != StoredLogin::Unrecognized,
            "{} was not written by the SpacetimeDB CLI. Move or delete it, or use another `--config-path`.",
            self.0.display()
        );
        Ok(())
    }

    pub fn save(&self, credentials: &Credentials) -> anyhow::Result<()> {
        let _lock = self.lock()?;
        self.ensure_ours()?;
        self.write(credentials)
    }

    pub fn delete(&self) -> anyhow::Result<()> {
        // Locking and deleting a missing file fail on a read-only filesystem.
        if !self.0.exists() {
            return Ok(());
        }
        let _lock = self.lock()?;
        self.ensure_ours()?;
        match std::fs::remove_file(&self.0) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                Err(e).with_context(|| format!("could not delete {}", self.0.display()))
            }
            _ => Ok(()),
        }
    }

    /// Stores a new access token, unless the stored refresh token changed since it
    /// was refreshed with `refresh_token`: a refresh that started before a `login`
    /// or `logout` in another process must not restore the old refresh token.
    fn store_access_token(&self, refresh_token: &str, response: &AccessTokenResponse) -> anyhow::Result<()> {
        let _lock = self.lock()?;
        match self.read()? {
            StoredLogin::Credentials(mut credentials) if credentials.refresh_token == refresh_token => {
                credentials.access_token = Some(response.access_token.clone());
                credentials.refresh_token_expires_at = response.refresh_token_expires_at;
                self.write(&credentials)
            }
            _ => Ok(()),
        }
    }

    /// Replaces the credentials with [`StoredLogin::Expired`] if they still hold `refresh_token`.
    fn expire(&self, refresh_token: &str) -> anyhow::Result<()> {
        let _lock = self.lock()?;
        match self.read()? {
            StoredLogin::Credentials(credentials) if credentials.refresh_token == refresh_token => {
                self.write(&ExpiredLogin { login_expired: true })
            }
            _ => Ok(()),
        }
    }

    /// Marks a login in `cli.toml` from an older CLI as [`StoredLogin::Expired`], unless
    /// there is a newer login.
    pub fn expire_legacy_login(&self) -> anyhow::Result<()> {
        let _lock = self.lock()?;
        self.ensure_ours()?;
        match self.read()? {
            StoredLogin::None => self.write(&ExpiredLogin { login_expired: true }),
            _ => Ok(()),
        }
    }

    /// Held while changing the file, so that processes do not undo each other's changes.
    /// Never held during a request.
    ///
    /// This locks another file, since [`Self::write`] replaces the credentials file.
    fn lock(&self) -> anyhow::Result<File> {
        let mut path = self.0.clone().into_os_string();
        path.push(".lock");
        let path = PathBuf::from(path);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let file = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .with_context(|| format!("could not open {}", path.display()))?;
        // Some network filesystems do not support locks. Logging in must still work there.
        let _ = file.lock();
        Ok(file)
    }

    /// Writes to a temporary file that is then renamed over the credentials file,
    /// so an interrupted write never loses the refresh token.
    fn write(&self, contents: &impl Serialize) -> anyhow::Result<()> {
        let contents = toml::to_string(contents)?;
        let dir = self.0.parent().context("credentials file has no parent directory")?;
        let mut temp = tempfile::Builder::new()
            .prefix(".credentials")
            .tempfile_in(dir)
            .with_context(|| format!("could not write to {}", dir.display()))?;
        // `tempfile` creates the file readable and writable by the user only.
        temp.write_all(contents.as_bytes())?;
        temp.as_file().sync_all()?;
        temp.persist(&self.0)
            .with_context(|| format!("could not write {}", self.0.display()))?;
        Ok(())
    }
}

impl Config {
    /// Where this config's login is kept. Each config file has its own, so that logins
    /// for different `--config-path`s in one directory stay separate.
    pub fn credentials_file(&self) -> CredentialsFile {
        let config_path = self.home_path();
        let name = config_path.file_name().unwrap_or_default().to_string_lossy();
        CredentialsFile::new(config_path.with_file_name(match name.strip_suffix(".toml") {
            Some("cli") => "credentials.toml".to_owned(),
            Some(stem) => format!("{stem}.credentials.toml"),
            // Not `.toml`, so that `staging` and `staging.toml` differ.
            None => format!("{name}.credentials"),
        }))
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum RefreshTokenFormatError {
    #[error(
        "This is not a refresh token: refresh tokens start with `{REFRESH_TOKEN_PREFIX}`. \
         Tokens from older versions of the CLI are no longer accepted. \
         Create a token at {CLI_TOKENS_URL}, or run `spacetime login`. For CI, see {CI_DOCS_URL}"
    )]
    NotARefreshToken,
    #[error("This refresh token is mistyped or truncated. Copy it again.")]
    BadChecksum,
}

/// Checks the prefix, length and checksum of a refresh token, without contacting the website.
pub fn check_refresh_token_format(token: &str) -> Result<(), RefreshTokenFormatError> {
    let rest = token
        .strip_prefix(REFRESH_TOKEN_PREFIX)
        .ok_or(RefreshTokenFormatError::NotARefreshToken)?;
    if rest.len() != RANDOM_LENGTH + CHECKSUM_LENGTH || !rest.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(RefreshTokenFormatError::BadChecksum);
    }
    let (body, checksum) = token.split_at(token.len() - CHECKSUM_LENGTH);
    if base62(crc32(body.as_bytes()), CHECKSUM_LENGTH) != checksum {
        return Err(RefreshTokenFormatError::BadChecksum);
    }
    Ok(())
}

/// CRC-32 (IEEE), as used by the website. Not CRC-32C.
fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                0xedb8_8320 ^ (crc >> 1)
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn base62(mut value: u32, width: usize) -> String {
    const DIGITS: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
    let mut digits = Vec::new();
    while value > 0 {
        digits.push(DIGITS[(value % 62) as usize]);
        value /= 62;
    }
    digits.resize(digits.len().max(width), b'0');
    digits.reverse();
    String::from_utf8(digits).unwrap()
}

/// The claims of a JWT, decoded without checking its signature.
pub fn decode_claims(token: &str) -> anyhow::Result<serde_json::Value> {
    let mut parts = token.split('.');
    let (Some(_), Some(payload), Some(_), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
        anyhow::bail!("Token does not look like a JSON web token");
    };
    let payload = URL_SAFE_NO_PAD.decode(payload.trim_end_matches('='))?;
    Ok(serde_json::from_slice(&payload)?)
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Whether `access_token` can still be used. With `renew_early`, an access token past
/// half its lifetime is treated as stale, so long-running commands renew it while the
/// current one still works.
fn is_fresh(access_token: &str, renew_early: bool) -> bool {
    let Ok(claims) = decode_claims(access_token) else {
        return false;
    };
    let (Some(exp), iat) = (claims["exp"].as_u64(), claims["iat"].as_u64()) else {
        return false;
    };
    let now = unix_now();
    let deadline = match (renew_early, iat) {
        (true, Some(iat)) if iat < exp => iat + (exp - iat) / 2,
        _ => exp.saturating_sub(EXPIRY_MARGIN.as_secs()),
    };
    now < deadline
}

fn is_usable(access_token: &str) -> bool {
    is_fresh(access_token, false)
}

static LONG_RUNNING: AtomicBool = AtomicBool::new(false);

/// Called by commands that run for longer than an access token's lifetime
/// (`spacetime dev`, `spacetime mcp`). From then on, access tokens are renewed once
/// half their lifetime has elapsed, and a failed renewal keeps the current one.
pub fn set_long_running() {
    LONG_RUNNING.store(true, Ordering::Relaxed);
}

#[derive(Debug, thiserror::Error)]
pub enum RefreshError {
    #[error("the refresh token is unknown, revoked or expired")]
    InvalidToken,
    #[error("{host} is rate limiting token refreshes{}", retry_after.map(|s| format!("; retry in {s} seconds")).unwrap_or_default())]
    RateLimited { host: String, retry_after: Option<u64> },
    #[error("could not reach {host} to refresh your login: {error:#}")]
    Unavailable { host: String, error: anyhow::Error },
}

#[derive(Deserialize)]
pub struct AccessTokenResponse {
    access_token: String,
    refresh_token_expires_at: DateTime<Utc>,
}

#[derive(Deserialize)]
struct OAuthErrorResponse {
    error: String,
}

fn http_client(timeout: Duration) -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(concat!(env!("CARGO_PKG_NAME"), "/", env!("CARGO_PKG_VERSION")))
        .timeout(timeout)
        .build()
        .expect("failed to build HTTP client")
}

/// Exchanges a refresh token for a new access token.
async fn request_access_token(auth_host: &str, refresh_token: &str) -> Result<AccessTokenResponse, RefreshError> {
    let unavailable = |error: anyhow::Error| RefreshError::Unavailable {
        host: auth_host.to_owned(),
        error,
    };
    let url = Url::parse(auth_host)
        .and_then(|host| host.join("api/auth/cli/token"))
        .map_err(|e| unavailable(e.into()))?;
    let response = http_client(Duration::from_secs(30))
        .post(url)
        .json(&serde_json::json!({ "refresh_token": refresh_token }))
        .send()
        .await
        .map_err(|e| unavailable(e.into()))?;

    let status = response.status();
    if status.is_success() {
        return response.json().await.map_err(|e| unavailable(e.into()));
    }
    if status == StatusCode::TOO_MANY_REQUESTS {
        let retry_after = response
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse().ok());
        return Err(RefreshError::RateLimited {
            host: auth_host.to_owned(),
            retry_after,
        });
    }
    let text = response.text().await.unwrap_or_default();
    // Only a rejected refresh token discards the credentials, never an outage.
    if status == StatusCode::UNAUTHORIZED
        && serde_json::from_str::<OAuthErrorResponse>(&text).is_ok_and(|e| e.error == "invalid_token")
    {
        return Err(RefreshError::InvalidToken);
    }
    Err(unavailable(anyhow::anyhow!("{status}: {text}")))
}

/// Revokes a refresh token. The website succeeds whether or not it was already revoked.
pub async fn revoke_refresh_token(auth_host: &str, refresh_token: &str) -> anyhow::Result<()> {
    http_client(Duration::from_secs(5))
        .post(Url::parse(auth_host)?.join("api/auth/cli/revoke")?)
        .json(&serde_json::json!({ "refresh_token": refresh_token }))
        .send()
        .await?
        .error_for_status()?;
    Ok(())
}

#[derive(Debug, thiserror::Error)]
pub enum AccessTokenError {
    /// The refresh token was rejected, now or by an earlier command.
    #[error("Your login has expired or was revoked. Run `spacetime login` to log in again.")]
    LoginExpired,
    #[error("You logged in with another account since this command started. Run it again.")]
    AccountChanged,
    #[error(transparent)]
    Refresh(RefreshError),
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

/// A valid access token from the stored credentials, refreshed if needed.
/// `Ok(None)` if there are no credentials. Commands use [`crate::util::get_auth_header`].
pub(crate) async fn access_token(file: &CredentialsFile) -> Result<Option<String>, AccessTokenError> {
    let Some(credentials) = file.load_unexpired()? else {
        return Ok(None);
    };
    let long_running = LONG_RUNNING.load(Ordering::Relaxed);
    let current = credentials.access_token.as_deref();
    let token = match current.filter(|t| is_fresh(t, long_running)) {
        Some(token) => token.to_owned(),
        None => match (refresh(file, &credentials).await, current) {
            // A long-running command keeps using the current token until it expires.
            (Err(AccessTokenError::Refresh(_)), Some(token)) if long_running && is_usable(token) => token.to_owned(),
            (result, _) => result?,
        },
    };

    if let Some(warning) = expiry_warning(&credentials, unix_now() as i64) {
        // Once per command, even if it gets a token several times.
        static WARNED: Once = Once::new();
        WARNED.call_once(|| eprintln!("{warning}"));
    }
    Ok(Some(token))
}

/// A warning that the login is about to expire, during its last [`EXPIRY_WARNING_DAYS`].
fn expiry_warning(credentials: &Credentials, now: i64) -> Option<String> {
    let days = (credentials.refresh_token_expires_at.timestamp() - now).div_euclid(24 * 60 * 60);
    if days >= EXPIRY_WARNING_DAYS {
        return None;
    }
    let when = match days {
        ..=0 => "in less than a day".to_owned(),
        1 => "in 1 day".to_owned(),
        _ => format!("in {days} days"),
    };
    let how = match credentials.login_method {
        LoginMethod::Browser => "Run `spacetime login` to log in again.".to_owned(),
        LoginMethod::Token => {
            format!("Create a new token at {CLI_TOKENS_URL} and log in with `spacetime login --token`.")
        }
    };
    Some(format!("Warning: Your login will expire {when}. {how}"))
}

/// An access token to replace `rejected`, which SpacetimeDB answered with 401.
/// `None` if there are no credentials.
pub(crate) async fn replace_rejected_access_token(
    file: &CredentialsFile,
    rejected: &str,
) -> Result<Option<String>, AccessTokenError> {
    let Some(credentials) = file.load_unexpired()? else {
        return Ok(None);
    };
    let token = match &credentials.access_token {
        // Another command refreshed it since.
        Some(token) if token != rejected && is_usable(token) => token.clone(),
        _ => refresh(file, &credentials).await?,
    };
    // Never repeat a request as another user.
    if subject(&token) != subject(rejected) {
        return Err(AccessTokenError::AccountChanged);
    }
    Ok(Some(token))
}

/// The issuer and subject of a JWT, which make up its Identity.
fn subject(token: &str) -> Option<(String, String)> {
    let claims = decode_claims(token).ok()?;
    Some((claims["iss"].as_str()?.to_owned(), claims["sub"].as_str()?.to_owned()))
}

async fn refresh(file: &CredentialsFile, credentials: &Credentials) -> Result<String, AccessTokenError> {
    match request_access_token(&credentials.auth_host, &credentials.refresh_token).await {
        Ok(response) => {
            file.store_access_token(&credentials.refresh_token, &response)?;
            Ok(response.access_token)
        }
        Err(RefreshError::InvalidToken) => {
            file.expire(&credentials.refresh_token)?;
            Err(AccessTokenError::LoginExpired)
        }
        Err(e) => Err(AccessTokenError::Refresh(e)),
    }
}

/// Logs in with a refresh token: checks its format, exchanges it for an access token,
/// so an invalid token fails now rather than on the next command, and returns the
/// credentials to save.
pub async fn credentials_from_refresh_token(auth_host: &str, refresh_token: &str) -> anyhow::Result<Credentials> {
    check_refresh_token_format(refresh_token)?;
    let response = request_access_token(auth_host, refresh_token)
        .await
        .map_err(|e| match e {
            RefreshError::InvalidToken => anyhow::anyhow!(
                "This refresh token is unknown, revoked or expired. Create a new one at {CLI_TOKENS_URL}."
            ),
            e => e.into(),
        })?;
    Ok(Credentials {
        auth_host: auth_host.to_owned(),
        refresh_token: refresh_token.to_owned(),
        refresh_token_expires_at: response.refresh_token_expires_at,
        login_method: LoginMethod::Token,
        access_token: Some(response.access_token),
    })
}

/// Whether `cli.toml` holds a spacetimedb.com login from a CLI that predates refresh
/// tokens. Server-issued tokens are not legacy: they cannot be recovered and are kept.
pub fn is_legacy_login(config: &Config) -> bool {
    config.web_session_token().is_some() || config.spacetimedb_token().is_some_and(|t| is_spacetimedb_com_token(t))
}

/// Whether a JWT was issued by spacetimedb.com.
pub fn is_spacetimedb_com_token(token: &str) -> bool {
    decode_claims(token).is_ok_and(|claims| claims["iss"].as_str() == Some(SPACETIMEDB_COM_ISSUER))
}

/// The machine's hostname, sent with a login so the token can be told apart from others.
pub fn hostname() -> String {
    std::env::var("COMPUTERNAME")
        .ok()
        .or_else(|| {
            std::process::Command::new("hostname")
                .output()
                .ok()
                .filter(|output| output.status.success())
                .and_then(|output| String::from_utf8(output.stdout).ok())
        })
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "unknown host".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Also in the website's tests (app/.server/cli-tokens/secret.test.ts), so both
    // sides agree on the format.
    const TEST_VECTOR: &str = "stdb_rt_0123456789abcdefghijABCDEFGHIJ0123456789abc2rH3eg";

    fn jwt(claims: serde_json::Value) -> String {
        let encode = |v: &serde_json::Value| URL_SAFE_NO_PAD.encode(v.to_string());
        format!(
            "{}.{}.signature",
            encode(&serde_json::json!({"alg": "RS256"})),
            encode(&claims)
        )
    }

    #[test]
    fn refresh_token_format() {
        assert_eq!(check_refresh_token_format(TEST_VECTOR), Ok(()));
        assert_eq!(
            check_refresh_token_format(&TEST_VECTOR.replace("0123", "1023")),
            Err(RefreshTokenFormatError::BadChecksum)
        );
        assert_eq!(
            check_refresh_token_format(&TEST_VECTOR[..TEST_VECTOR.len() - 1]),
            Err(RefreshTokenFormatError::BadChecksum)
        );
        assert_eq!(
            check_refresh_token_format("eyJhbGciOiJSUzI1NiJ9.e30.sig"),
            Err(RefreshTokenFormatError::NotARefreshToken)
        );
    }

    #[test]
    fn crc32_is_ieee() {
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
        assert_eq!(base62(0, 6), "000000");
        assert_eq!(base62(61, 2), "0z");
    }

    #[test]
    fn freshness() {
        let now = unix_now();
        let token = |iat: u64, exp: u64| jwt(serde_json::json!({"iat": iat, "exp": exp}));

        assert!(is_fresh(&token(now, now + 3600), false));
        assert!(is_fresh(&token(now, now + 3600), true));
        // Within the expiry margin.
        assert!(!is_fresh(&token(now - 3600, now + 30), false));
        // Past half its lifetime: still usable, but long-running commands renew it.
        let half_used = token(now - 2400, now + 1200);
        assert!(is_fresh(&half_used, false));
        assert!(!is_fresh(&half_used, true));
        assert!(!is_fresh("not a token", false));
    }

    #[test]
    fn credentials_file_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let file = CredentialsFile::new(dir.path().join("credentials.toml"));
        assert_eq!(file.load().unwrap(), None);

        let credentials = Credentials {
            auth_host: "https://spacetimedb.com".into(),
            refresh_token: TEST_VECTOR.into(),
            refresh_token_expires_at: DateTime::from_timestamp(1_800_000_000, 0).unwrap(),
            login_method: LoginMethod::Browser,
            access_token: None,
        };
        let response = |access_token: &str| AccessTokenResponse {
            access_token: access_token.into(),
            refresh_token_expires_at: credentials.refresh_token_expires_at,
        };
        file.save(&credentials).unwrap();
        assert_eq!(file.load().unwrap(), Some(credentials.clone()));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(file.path()).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        file.store_access_token(TEST_VECTOR, &response("at-1")).unwrap();
        assert_eq!(file.load().unwrap().unwrap().access_token.as_deref(), Some("at-1"));

        // A refresh that started with another refresh token must not overwrite these.
        file.store_access_token("stdb_rt_other", &response("at-2")).unwrap();
        assert_eq!(file.load().unwrap().unwrap().access_token.as_deref(), Some("at-1"));
        file.expire("stdb_rt_other").unwrap();
        assert!(file.load().unwrap().is_some());

        file.expire(TEST_VECTOR).unwrap();
        assert_eq!(file.read().unwrap(), StoredLogin::Expired);
        // Nor restore an expired login.
        file.store_access_token(TEST_VECTOR, &response("at-3")).unwrap();
        assert_eq!(file.read().unwrap(), StoredLogin::Expired);

        file.delete().unwrap();
        file.delete().unwrap();
        assert_eq!(file.read().unwrap(), StoredLogin::None);
    }

    #[test]
    fn refresh_waits_for_other_processes() {
        let dir = tempfile::tempdir().unwrap();
        let file = CredentialsFile::new(dir.path().join("credentials.toml"));
        let credentials = Credentials {
            auth_host: "https://spacetimedb.com".into(),
            refresh_token: TEST_VECTOR.into(),
            refresh_token_expires_at: DateTime::from_timestamp(1_800_000_000, 0).unwrap(),
            login_method: LoginMethod::Browser,
            access_token: None,
        };
        file.save(&credentials).unwrap();

        // As if another process were logging out.
        let lock = file.lock().unwrap();
        let refresh = std::thread::spawn({
            let file = file.clone();
            let response = AccessTokenResponse {
                access_token: "at-1".into(),
                refresh_token_expires_at: credentials.refresh_token_expires_at,
            };
            move || file.store_access_token(TEST_VECTOR, &response).unwrap()
        });
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(file.load().unwrap(), Some(credentials));
        std::fs::remove_file(file.path()).unwrap();
        drop(lock);

        refresh.join().unwrap();
        assert_eq!(file.read().unwrap(), StoredLogin::None);
    }

    #[test]
    fn each_config_file_has_its_own_credentials() {
        use spacetimedb_paths::{cli::CliTomlPath, FromPathUnchecked as _};
        let dir = tempfile::tempdir().unwrap();
        let credentials_for = |config: &str| {
            let path = CliTomlPath::from_path_unchecked(dir.path().join(config));
            Config::new_with_localhost(path).credentials_file().path().to_owned()
        };

        assert_eq!(credentials_for("cli.toml"), dir.path().join("credentials.toml"));
        assert_ne!(credentials_for("config.staging"), credentials_for("config.production"));
        assert_ne!(credentials_for("staging"), credentials_for("staging.toml"));
        assert_ne!(credentials_for("cli"), credentials_for("cli.toml"));
        assert_eq!(
            credentials_for("staging.toml"),
            dir.path().join("staging.credentials.toml")
        );
        assert_eq!(
            credentials_for("production.toml"),
            dir.path().join("production.credentials.toml")
        );
    }

    #[test]
    fn warns_before_the_login_expires() {
        const DAY: i64 = 24 * 60 * 60;
        let expires_at = 1_800_000_000;
        let warning = |login_method, seconds_left: i64| {
            let credentials = Credentials {
                auth_host: "https://spacetimedb.com".into(),
                refresh_token: TEST_VECTOR.into(),
                refresh_token_expires_at: DateTime::from_timestamp(expires_at, 0).unwrap(),
                login_method,
                access_token: None,
            };
            expiry_warning(&credentials, expires_at - seconds_left)
        };

        assert_eq!(warning(LoginMethod::Browser, 14 * DAY), None);
        assert_eq!(
            warning(LoginMethod::Browser, 14 * DAY - 1).unwrap(),
            "Warning: Your login will expire in 13 days. Run `spacetime login` to log in again."
        );
        assert!(warning(LoginMethod::Browser, DAY).unwrap().contains("in 1 day."));
        assert!(warning(LoginMethod::Browser, 60)
            .unwrap()
            .contains("in less than a day."));
        assert!(warning(LoginMethod::Token, 60).unwrap().contains(CLI_TOKENS_URL));
    }

    #[test]
    fn decodes_base64url_claims() {
        // These claims encode with `-` and `_`, which standard base64 rejects.
        let token = jwt(serde_json::json!({"sub": "~~~???>>>", "iss": SPACETIMEDB_COM_ISSUER}));
        assert_eq!(decode_claims(&token).unwrap()["sub"], "~~~???>>>");
    }
}
