//! Login credentials for spacetimedb.com: a refresh token, which only the website
//! accepts and which it can revoke, and a cached short-lived access token, which is
//! sent to SpacetimeDB.
//!
//! They are kept in `credentials.toml`, next to `cli.toml`, readable only by the user.
//! Tokens issued directly by a SpacetimeDB server (`spacetime login --server-issued-login`)
//! stay in `cli.toml`.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::Context as _;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Credentials {
    /// The website that issued the refresh token, and that refreshes and revokes it.
    pub auth_host: String,
    pub refresh_token: String,
    /// A cache, to avoid a refresh on every command. Missing or expired is not an error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access_token: Option<String>,
}

/// `credentials.toml`.
#[derive(Debug, Clone)]
pub struct CredentialsFile(PathBuf);

impl CredentialsFile {
    pub fn new(path: PathBuf) -> Self {
        Self(path)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    /// The stored credentials, or `None` if there are none. A file that cannot be
    /// parsed is reported and treated as no credentials.
    pub fn load(&self) -> anyhow::Result<Option<Credentials>> {
        let contents = match std::fs::read_to_string(&self.0) {
            Ok(contents) => contents,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e).with_context(|| format!("could not read {}", self.0.display())),
        };
        match toml::from_str(&contents) {
            Ok(credentials) => Ok(Some(credentials)),
            Err(e) => {
                eprintln!("Ignoring invalid credentials file {}: {e}", self.0.display());
                Ok(None)
            }
        }
    }

    /// Writes to a temporary file that is then renamed over the credentials file,
    /// so an interrupted write never loses the refresh token.
    pub fn save(&self, credentials: &Credentials) -> anyhow::Result<()> {
        let contents = toml::to_string(credentials)?;
        let dir = self.0.parent().context("credentials file has no parent directory")?;
        std::fs::create_dir_all(dir)?;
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

    pub fn delete(&self) -> anyhow::Result<()> {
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
    pub fn store_access_token(&self, refresh_token: &str, access_token: &str) -> anyhow::Result<()> {
        match self.load()? {
            Some(mut credentials) if credentials.refresh_token == refresh_token => {
                credentials.access_token = Some(access_token.to_owned());
                self.save(&credentials)
            }
            _ => Ok(()),
        }
    }

    /// Deletes the credentials if they still hold `refresh_token`.
    fn delete_if_unchanged(&self, refresh_token: &str) -> anyhow::Result<()> {
        match self.load()? {
            Some(credentials) if credentials.refresh_token == refresh_token => self.delete(),
            _ => Ok(()),
        }
    }
}

impl Config {
    pub fn credentials_file(&self) -> CredentialsFile {
        CredentialsFile::new(self.home_path().with_file_name("credentials.toml"))
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum RefreshTokenFormatError {
    #[error(
        "This is not a refresh token: refresh tokens start with `{REFRESH_TOKEN_PREFIX}`. \
         Tokens from older versions of the CLI are no longer accepted. \
         Create a token at {CLI_TOKENS_URL}, or run `spacetime login`."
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
struct AccessTokenResponse {
    access_token: String,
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
pub async fn request_access_token(auth_host: &str, refresh_token: &str) -> Result<String, RefreshError> {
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
        let body: AccessTokenResponse = response.json().await.map_err(|e| unavailable(e.into()))?;
        return Ok(body.access_token);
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
    /// The refresh token was rejected; the credentials have been deleted.
    #[error("Your login has expired or was revoked. Run `spacetime login` to log in again.")]
    LoginExpired,
    #[error(transparent)]
    Refresh(RefreshError),
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

/// A valid access token from the stored credentials, refreshed if needed.
/// `Ok(None)` if there are no credentials.
pub async fn access_token(file: &CredentialsFile) -> Result<Option<String>, AccessTokenError> {
    let Some(credentials) = file.load()? else {
        return Ok(None);
    };
    let long_running = LONG_RUNNING.load(Ordering::Relaxed);
    let current = credentials.access_token.as_deref();
    if let Some(token) = current.filter(|t| is_fresh(t, long_running)) {
        return Ok(Some(token.to_owned()));
    }
    match refresh(file, &credentials).await {
        // A long-running command keeps using the current token until it expires.
        Err(AccessTokenError::Refresh(_)) if long_running && current.is_some_and(is_usable) => {
            Ok(current.map(str::to_owned))
        }
        result => result.map(Some),
    }
}

/// An access token to replace `rejected`, which SpacetimeDB answered with 401.
/// `None` if `rejected` is not from the credentials, e.g. a server-issued token.
pub async fn replace_rejected_access_token(
    file: &CredentialsFile,
    rejected: &str,
) -> Result<Option<String>, AccessTokenError> {
    let Some(credentials) = file.load()? else {
        return Ok(None);
    };
    match credentials.access_token.as_deref() {
        Some(token) if token == rejected => refresh(file, &credentials).await.map(Some),
        // Another command refreshed it since.
        Some(token) if decode_claims(rejected).is_ok_and(|c| c["sid"].is_string()) => Ok(Some(token.to_owned())),
        _ => Ok(None),
    }
}

async fn refresh(file: &CredentialsFile, credentials: &Credentials) -> Result<String, AccessTokenError> {
    match request_access_token(&credentials.auth_host, &credentials.refresh_token).await {
        Ok(token) => {
            file.store_access_token(&credentials.refresh_token, &token)?;
            Ok(token)
        }
        Err(RefreshError::InvalidToken) => {
            file.delete_if_unchanged(&credentials.refresh_token)?;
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
    let access_token = request_access_token(auth_host, refresh_token)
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
        access_token: Some(access_token),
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
            access_token: None,
        };
        file.save(&credentials).unwrap();
        assert_eq!(file.load().unwrap(), Some(credentials.clone()));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(file.path()).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        file.store_access_token(TEST_VECTOR, "at-1").unwrap();
        assert_eq!(file.load().unwrap().unwrap().access_token.as_deref(), Some("at-1"));

        // A refresh that started with another refresh token must not overwrite these.
        file.store_access_token("stdb_rt_other", "at-2").unwrap();
        assert_eq!(file.load().unwrap().unwrap().access_token.as_deref(), Some("at-1"));
        file.delete_if_unchanged("stdb_rt_other").unwrap();
        assert!(file.load().unwrap().is_some());

        file.delete().unwrap();
        file.delete().unwrap();
        assert_eq!(file.load().unwrap(), None);
    }

    #[test]
    fn decodes_base64url_claims() {
        // These claims encode with `-` and `_`, which standard base64 rejects.
        let token = jwt(serde_json::json!({"sub": "~~~???>>>", "iss": SPACETIMEDB_COM_ISSUER}));
        assert_eq!(decode_claims(&token).unwrap()["sub"], "~~~???>>>");
    }
}
