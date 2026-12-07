//! The host side of managed AI: requests a module sends to the reserved address
//! `https://ai.spacetime.internal/v1/...` go to the AI gateway instead of the internet.
//!
//! The host checks the URL, method and path, keeps only a few headers,
//! signs the request with the server's AI key, and sends it to the gateway.
//! Refusals come back to the module as ordinary HTTP responses
//! with OpenAI's error format, so module code has one error path.

use std::fmt;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::Context as _;
use bytes::Bytes;
use jsonwebtoken::{Algorithm, EncodingKey, Header};
use spacetimedb_datastore::db_metrics::DB_METRICS;
use spacetimedb_lib::{http as st_http, Identity};

pub const RESERVED_HOST: &str = "ai.spacetime.internal";

/// Request headers the host keeps. It drops every other header, including `Authorization` and `Host`.
const KEPT_REQUEST_HEADERS: [&str; 3] = ["content-type", "accept", "anthropic-version"];
/// Response headers the host passes back to the module.
const KEPT_RESPONSE_HEADERS: [&str; 2] = ["content-type", "retry-after"];

const ALLOWED_ROUTES: [(&str, &str); 4] = [
    ("POST", "/v1/chat/completions"),
    ("POST", "/v1/embeddings"),
    ("GET", "/v1/models"),
    ("GET", "/v1/embeddings/models"),
];

/// The AI Gateway's public address, used when `[ai-gateway]` doesn't name another.
pub const DEFAULT_BASE_URL: &str = "https://spacetimedb.com/ai/v1";

/// The `[ai-gateway]` section of the server config.
#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct AiGatewayToml {
    /// Where the host sends requests for the reserved address, including the `/v1` prefix.
    #[serde(default = "default_base_url")]
    pub base_url: String,
}

impl Default for AiGatewayToml {
    fn default() -> Self {
        Self {
            base_url: default_base_url(),
        }
    }
}

fn default_base_url() -> String {
    DEFAULT_BASE_URL.to_owned()
}

/// The signing key and client the host uses for the reserved address.
pub struct AiGateway {
    base_url: String,
    key: EncodingKey,
    kid: String,
    client: reqwest::Client,
}

impl fmt::Debug for AiGateway {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AiGateway")
            .field("base_url", &self.base_url)
            .field("kid", &self.kid)
            .finish_non_exhaustive()
    }
}

impl AiGateway {
    /// Builds the gateway client from the config section and the server's AI key pair in PEM form.
    /// The key ID is derived from the public key, so the gateway can look the key up.
    pub fn new(config: &AiGatewayToml, public_pem: &[u8], private_pem: &[u8]) -> anyhow::Result<Arc<Self>> {
        let base_url = config.base_url.trim_end_matches('/');
        let url = reqwest::Url::parse(base_url).with_context(|| format!("[ai-gateway] base-url {base_url:?}"))?;
        anyhow::ensure!(
            matches!(url.scheme(), "http" | "https") && url.has_host() && url.query().is_none() && url.fragment().is_none(),
            "[ai-gateway] base-url {base_url:?} must be an http or https address with no query, like {DEFAULT_BASE_URL}"
        );
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Arc::new(Self {
            base_url: base_url.to_owned(),
            key: EncodingKey::from_ec_pem(private_pem)?,
            kid: key_id(public_pem),
            client,
        }))
    }

    /// Sets up the reserved address on `module_http`, signing with the server's own key pair:
    /// the login key on a local or self-hosted server, the cluster key on Maincloud.
    /// The token's issuer keeps AI tokens and login tokens apart.
    pub fn install(
        module_http: &mut crate::config::ModuleHttpConfig,
        config: &AiGatewayToml,
        keys: &crate::auth::JwtKeys,
    ) -> anyhow::Result<()> {
        let gateway = Self::new(config, &keys.public_pem, &keys.private_pem)?;
        log::info!(
            "AI Gateway: sending to {} with key ID {}",
            gateway.base_url,
            gateway.kid
        );
        module_http.ai_gateway = Some(gateway);
        Ok(())
    }

    pub fn kid(&self) -> &str {
        &self.kid
    }

    /// Signs one request for `database`, given its [`request_hash`].
    fn sign(&self, database: Identity, timeout: Duration, req: String) -> anyhow::Result<String> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?;
        let mut jti = [0u8; 16];
        openssl::rand::rand_bytes(&mut jti)?;
        let claims = Claims {
            iss: ISSUER,
            db: database.to_hex().to_string(),
            iat: now.as_secs(),
            exp: now.as_secs() + 60,
            deadline_ms: (now + timeout).as_millis() as u64,
            req,
            jti: jti.iter().map(|b| format!("{b:02x}")).collect(),
        };
        let mut header = Header::new(Algorithm::ES256);
        header.kid = Some(self.kid.clone());
        Ok(jsonwebtoken::encode(&header, &claims, &self.key)?)
    }
}

/// The key ID for a public key: the first 16 hex digits of its BLAKE3 hash.
pub fn key_id(public_pem: &[u8]) -> String {
    blake3::hash(public_pem).to_hex()[..16].to_owned()
}

/// Whether `uri` names the reserved hostname, in any scheme, case, port or form.
/// A request that names it is never sent as ordinary HTTP.
pub fn names_reserved_host(uri: &http::Uri) -> bool {
    uri.host()
        .map(|h| {
            let h = h.strip_suffix('.').unwrap_or(h);
            h.eq_ignore_ascii_case(RESERVED_HOST)
        })
        .unwrap_or(false)
}

/// The bytes the request hash covers, in this order, each part followed by a newline:
/// the method, the path, then each kept request header as `name:value` in the order of
/// [`KEPT_REQUEST_HEADERS`] (an absent header as `name:`), then the body.
/// The gateway computes the same bytes from the request it receives.
pub fn request_hash(method: &str, path: &str, headers: &http::HeaderMap, body: &[u8]) -> String {
    let mut h = blake3::Hasher::new();
    h.update(method.as_bytes());
    h.update(b"\n");
    h.update(path.as_bytes());
    h.update(b"\n");
    for name in KEPT_REQUEST_HEADERS {
        h.update(name.as_bytes());
        h.update(b":");
        if let Some(v) = headers.get(name) {
            h.update(v.as_bytes());
        }
        h.update(b"\n");
    }
    h.update(body);
    h.finalize().to_hex().to_string()
}

/// The issuer of AI tokens. The server signs login tokens with the same key,
/// so the gateway accepts only this issuer, and login tokens need a subject AI tokens lack.
pub const ISSUER: &str = "spacetimedb-ai-v1";

#[derive(serde::Serialize)]
struct Claims {
    iss: &'static str,
    /// The database the call is billed to.
    db: String,
    iat: u64,
    /// The gateway accepts the token only until this time: 60 seconds after signing.
    exp: u64,
    /// When the host stops waiting for the reply, in Unix milliseconds.
    deadline_ms: u64,
    /// See [`request_hash`].
    req: String,
    /// A one-time ID. The gateway refuses an ID it has already seen.
    jti: String,
}

/// A refusal or failure, returned to the module as an HTTP response in OpenAI's error format.
fn refusal(status: u16, code: &str, message: &str) -> (st_http::Response, Bytes) {
    let body = serde_json::json!({ "error": { "code": code, "message": message } }).to_string();
    let response = st_http::Response {
        headers: [(Some("content-type".into()), b"application/json".as_slice().into())]
            .into_iter()
            .collect(),
        version: st_http::Version::Http11,
        code: status,
    };
    (response, Bytes::from(body))
}

/// Sends a request for the reserved address. Never fails: refusals and errors become responses.
pub async fn send(
    gateway: Option<Arc<AiGateway>>,
    database: Identity,
    request: http::request::Parts,
    body: Bytes,
    timeout: Duration,
) -> (st_http::Response, Bytes) {
    let Some(gateway) = gateway else {
        return refusal(401, "not_enabled", "This server has no AI Gateway set up.");
    };

    // The URL must be exactly https://ai.spacetime.internal[:443]/<path>, with no userinfo or query.
    // `http::Uri` keeps the path as written, so the exact match below also refuses dot segments,
    // encoded separators and backslashes.
    let uri = &request.uri;
    let host_ok = names_reserved_host(uri);
    let scheme_ok = uri.scheme_str() == Some("https");
    let port_ok = matches!(uri.port_u16(), None | Some(443));
    let userinfo = uri.authority().is_some_and(|a| a.as_str().contains('@'));
    let query = uri.query().is_some();
    if !(host_ok && scheme_ok && port_ok) || userinfo || query {
        return refusal(
            400,
            "invalid_request",
            "Requests for ai.spacetime.internal must use https://ai.spacetime.internal/v1/... with no other port, userinfo or query.",
        );
    }
    let path = uri.path();
    let method = request.method.as_str();
    if !ALLOWED_ROUTES.iter().any(|&(m, p)| m == method && p == path) {
        return refusal(
            404,
            "invalid_request",
            "ai.spacetime.internal accepts POST /v1/chat/completions and /v1/embeddings, and GET /v1/models and /v1/embeddings/models.",
        );
    }

    let mut headers = http::HeaderMap::new();
    for name in KEPT_REQUEST_HEADERS {
        if let Some(v) = request.headers.get(name) {
            headers.insert(name, v.clone());
        }
    }
    // The HTTP client adds `accept: */*` when it is absent, so set it here,
    // where the request hash can cover it.
    headers
        .entry(http::header::ACCEPT)
        .or_insert(http::HeaderValue::from_static("*/*"));

    let token = match gateway.sign(database, timeout, request_hash(method, path, &headers, &body)) {
        Ok(token) => token,
        Err(e) => {
            log::error!("AI Gateway: could not sign a request for {database}: {e:#}");
            return refusal(500, "internal_error", "The host could not sign the request.");
        }
    };

    let target = format!("{}{}", gateway.base_url, path.strip_prefix("/v1").unwrap_or(path));
    let result = gateway
        .client
        .request(request.method.clone(), target)
        .headers(headers)
        .bearer_auth(token)
        .body(body)
        .timeout(timeout)
        .send()
        .await;
    // Fixed text for the module: the error must not reveal the gateway's address.
    let response = match result {
        Ok(r) => r,
        Err(e) => return failed(database, e, "The host could not reach the AI gateway."),
    };

    let status = response.status().as_u16();
    let kept: Vec<_> = KEPT_RESPONSE_HEADERS
        .iter()
        .filter_map(|&name| {
            response
                .headers()
                .get(name)
                .map(|v| (Some(name.into()), v.as_bytes().into()))
        })
        .collect();
    let body = match response.bytes().await {
        Ok(b) => b,
        Err(e) => return failed(database, e, "The AI gateway's reply was cut off."),
    };
    let response = st_http::Response {
        headers: kept.into_iter().collect(),
        version: st_http::Version::Http11,
        code: status,
    };
    DB_METRICS
        .procedure_http_response_size_bytes
        .with_label_values(&database)
        .inc_by((response.size_in_bytes() + body.len()) as _);
    (response, body)
}

/// Logs and counts a request that didn't get a whole reply, the way module HTTP requests are counted.
fn failed(database: Identity, error: reqwest::Error, message: &str) -> (st_http::Response, Bytes) {
    let timed_out = error.is_timeout();
    let counter = if timed_out {
        DB_METRICS.procedure_num_timeout_http_requests.with_label_values(&database)
    } else {
        DB_METRICS.procedure_num_failed_http_requests.with_label_values(&database)
    };
    counter.inc();
    log::warn!(
        "AI Gateway: request for {database} failed: {:#}",
        anyhow::Error::from(error)
    );
    if timed_out {
        refusal(408, "timeout", "The host stopped waiting for the AI reply.")
    } else {
        refusal(502, "upstream_error", message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::token_validation::TokenValidator;
    use crate::auth::JwtKeys;

    /// The server signs AI tokens with its login key, so an AI token must not work as a login.
    #[tokio::test]
    async fn ai_tokens_are_not_client_tokens() -> anyhow::Result<()> {
        let keys = JwtKeys::generate()?;
        let config = AiGatewayToml {
            base_url: "https://gateway.example".into(),
        };
        let gateway = AiGateway::new(&config, &keys.public_pem, &keys.private_pem)?;
        let token = gateway.sign(Identity::ONE, Duration::from_secs(30), "hash".into())?;
        assert!(keys.public.validate_token(&token).await.is_err());
        Ok(())
    }

    #[test]
    fn base_url_must_be_an_http_address() -> anyhow::Result<()> {
        let keys = JwtKeys::generate()?;
        let new = |base_url: &str| {
            let config = AiGatewayToml {
                base_url: base_url.into(),
            };
            AiGateway::new(&config, &keys.public_pem, &keys.private_pem)
        };
        assert!(new("https://gateway.example/ai/v1/").is_ok());
        assert!(new("http://127.0.0.1:5173/ai/v1").is_ok());
        for bad in [
            "gateway.example/ai/v1",
            "ftp://gateway.example",
            "https://gateway.example/v1?x=1",
            "",
        ] {
            assert!(new(bad).is_err(), "{bad:?} was accepted");
        }
        Ok(())
    }

    #[tokio::test]
    async fn an_unreachable_gateway_is_counted_as_a_failure() -> anyhow::Result<()> {
        let keys = JwtKeys::generate()?;
        // Nothing listens on port 1.
        let config = AiGatewayToml {
            base_url: "http://127.0.0.1:1/ai/v1".into(),
        };
        let gateway = AiGateway::new(&config, &keys.public_pem, &keys.private_pem)?;
        let database = Identity::from_byte_array([7; 32]);
        let failures = DB_METRICS
            .procedure_num_failed_http_requests
            .with_label_values(&database);
        let before = failures.get();
        let (parts, ()) = http::Request::post("https://ai.spacetime.internal/v1/chat/completions")
            .body(())?
            .into_parts();
        let (response, _) = send(Some(gateway), database, parts, Bytes::new(), Duration::from_secs(5)).await;
        assert_eq!(response.code, 502);
        assert_eq!(failures.get(), before + 1);
        Ok(())
    }
}
