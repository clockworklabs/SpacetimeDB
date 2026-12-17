//! Sends a module's requests for `https://ai.spacetime.internal/v1/...` to the AI gateway, signed by the host.
//!
//! The module always gets an HTTP response, never an `HttpError`.
//! Refusals and failures use OpenAI's error format, the same as the gateway's own.

use crate::auth::JwtKeys;
use crate::config::AiGatewayConfig;
use crate::messages::control_db::Database;
use anyhow::Context as _;
use bytes::Bytes;
use jsonwebtoken::{Algorithm, Header};
use openssl::pkey::PKey;
use spacetimedb_datastore::db_metrics::DB_METRICS;
use spacetimedb_lib::http as st_http;
use std::fmt;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const RESERVED_HOST: &str = "ai.spacetime.internal";

const ROUTES: [(&str, &str); 4] = [
    ("POST", "/v1/chat/completions"),
    ("POST", "/v1/embeddings"),
    ("GET", "/v1/models"),
    ("GET", "/v1/embeddings/models"),
];

/// Login tokens are signed with the same key. An AI token has no subject, so it is never accepted as a login.
const ISSUER: &str = "spacetimedb-ai-v1";

const TOKEN_LIFETIME_SECS: u64 = 60;

pub struct AiGateway {
    base_url: String,
    key: jsonwebtoken::EncodingKey,
    key_id: String,
    client: reqwest::Client,
}

/// Leaves out the signing key.
impl fmt::Debug for AiGateway {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AiGateway")
            .field("base_url", &self.base_url)
            .field("key_id", &self.key_id)
            .finish_non_exhaustive()
    }
}

#[derive(serde::Serialize)]
struct Claims {
    iss: &'static str,
    db: String,
    /// The gateway refuses a self-hosted database whose owner didn't register the server's key.
    owner: String,
    iat: u64,
    exp: u64,
    /// When the host stops waiting for the reply, in Unix milliseconds.
    deadline_ms: u64,
    req: String,
    jti: String,
}

impl AiGateway {
    pub fn new(config: &AiGatewayConfig, keys: &JwtKeys) -> anyhow::Result<Arc<Self>> {
        let base_url = config.base_url.trim_end_matches('/').to_owned();
        let url = reqwest::Url::parse(&base_url).with_context(|| format!("[ai-gateway] base-url {base_url:?}"))?;
        anyhow::ensure!(
            matches!(url.scheme(), "http" | "https")
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none(),
            "[ai-gateway] base-url {base_url:?} must be an http:// or https:// URL with no login, query or fragment"
        );
        Ok(Arc::new(Self {
            base_url,
            key: keys.private.clone(),
            key_id: key_id(&keys.public_pem)?,
            client: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
        }))
    }

    fn sign(&self, database: &Database, timeout: Duration, req: String) -> anyhow::Result<String> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?;
        let mut jti = [0; 16];
        openssl::rand::rand_bytes(&mut jti)?;
        let claims = Claims {
            iss: ISSUER,
            db: database.database_identity.to_hex().to_string(),
            owner: database.owner_identity.to_hex().to_string(),
            iat: now.as_secs(),
            exp: now.as_secs() + TOKEN_LIFETIME_SECS,
            deadline_ms: (now + timeout).as_millis() as u64,
            req,
            jti: format!("{:032x}", u128::from_be_bytes(jti)),
        };
        let mut header = Header::new(Algorithm::ES256);
        header.kid = Some(self.key_id.clone());
        Ok(jsonwebtoken::encode(&header, &claims, &self.key)?)
    }
}

/// The first 16 hex digits of the BLAKE3 hash of the public key in DER form.
/// The gateway computes the same ID.
fn key_id(public_pem: &[u8]) -> anyhow::Result<String> {
    let der = PKey::public_key_from_pem(public_pem)?.public_key_to_der()?;
    Ok(blake3::hash(&der).to_hex()[..16].to_owned())
}

/// Ties a token to one request. The gateway computes the same hash.
fn request_hash(method: &str, path: &str, body: &[u8]) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(format!("{method}\n{path}\n").as_bytes());
    hasher.update(body);
    hasher.finalize().to_hex().to_string()
}

/// Matches any scheme, port or case, so a malformed request for the gateway is refused
/// instead of going out as ordinary HTTP.
pub fn names_reserved_host(uri: &http::Uri) -> bool {
    uri.host().is_some_and(|host| {
        host.strip_suffix('.')
            .unwrap_or(host)
            .eq_ignore_ascii_case(RESERVED_HOST)
    })
}

fn error_response(status: u16, code: &str, message: &str) -> (st_http::Response, Bytes) {
    let body = serde_json::json!({ "error": { "code": code, "message": message } }).to_string();
    let headers = [(Some("content-type".into()), b"application/json".as_slice().into())];
    (response(status, headers.into_iter().collect()), body.into())
}

fn response(code: u16, headers: st_http::Headers) -> st_http::Response {
    st_http::Response {
        headers,
        version: st_http::Version::Http11,
        code,
    }
}

pub async fn send(
    gateway: Option<Arc<AiGateway>>,
    database: Database,
    request: http::request::Parts,
    body: Bytes,
    timeout: Duration,
) -> (st_http::Response, Bytes) {
    let Some(gateway) = gateway else {
        return error_response(401, "not_enabled", "This server has no AI gateway.");
    };
    let (method, uri) = (request.method, request.uri);
    let path = uri.path();
    if uri.scheme_str() != Some("https")
        || uri.authority().is_none_or(|authority| authority != RESERVED_HOST)
        || uri.query().is_some()
        || !ROUTES.contains(&(method.as_str(), path))
        || (method == http::Method::GET && !body.is_empty())
    {
        return error_response(404, "invalid_request", "Unsupported AI gateway method or URL.");
    }

    let token = match gateway.sign(&database, timeout, request_hash(method.as_str(), path, &body)) {
        Ok(token) => token,
        Err(err) => {
            log::error!("AI gateway: can't sign for {}: {err:#}", database.database_identity);
            return error_response(500, "upstream_error", "The host could not sign the request.");
        }
    };
    let url = format!("{}{}", gateway.base_url, &path["/v1".len()..]);
    let reply = async {
        let reply = gateway
            .client
            .request(method, url)
            .header("content-type", "application/json")
            .bearer_auth(token)
            .body(body)
            .timeout(timeout)
            .send()
            .await?;
        let status = reply.status().as_u16();
        let content_type = reply.headers().get("content-type");
        let headers = content_type
            .map(|value| (Some("content-type".into()), value.as_bytes().into()))
            .into_iter()
            .collect();
        Ok::<_, reqwest::Error>((response(status, headers), reply.bytes().await?))
    };

    let database = database.database_identity;
    match reply.await {
        Ok((response, body)) => {
            DB_METRICS
                .procedure_http_response_size_bytes
                .with_label_values(&database)
                .inc_by((response.size_in_bytes() + body.len()) as _);
            (response, body)
        }
        Err(err) => {
            let timed_out = err.is_timeout();
            log::warn!(
                "AI gateway: request for {database} failed: {:#}",
                anyhow::Error::from(err)
            );
            if timed_out {
                DB_METRICS
                    .procedure_num_timeout_http_requests
                    .with_label_values(&database)
                    .inc();
                error_response(408, "timeout", "The AI call took too long.")
            } else {
                DB_METRICS
                    .procedure_num_failed_http_requests
                    .with_label_values(&database)
                    .inc();
                error_response(502, "upstream_error", "The host could not reach the AI gateway.")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::token_validation::TokenValidator;
    use crate::messages::control_db::HostType;
    use spacetimedb_lib::{Hash, Identity};
    use tokio::sync::mpsc;

    fn database() -> Database {
        Database {
            id: 0,
            database_identity: Identity::ONE,
            owner_identity: Identity::from_byte_array([2; 32]),
            host_type: HostType::Wasm,
            initial_program: Hash::ZERO,
            bootstrap_generation: 0,
        }
    }

    async fn post(gateway: &Arc<AiGateway>, url: &str, body: &str) -> (u16, String) {
        call(gateway, http::Method::POST, url, body).await
    }

    async fn call(gateway: &Arc<AiGateway>, method: http::Method, url: &str, body: &str) -> (u16, String) {
        let (request, ()) = http::Request::builder()
            .method(method)
            .uri(url)
            .body(())
            .unwrap()
            .into_parts();
        let body = Bytes::from(body.to_owned());
        let (response, body) = send(Some(gateway.clone()), database(), request, body, Duration::from_secs(5)).await;
        (response.code, String::from_utf8(body.into()).unwrap())
    }

    /// The gateway's tests check the same values.
    #[test]
    fn key_id_and_request_hash_match_the_gateway() -> anyhow::Result<()> {
        let pem = "-----BEGIN PUBLIC KEY-----\n\
            MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEP2MC008J2RpFMGa/bvqy85qDpch0\n\
            emt0bKAebod69kcZyqM3EJh7fSwcT0GKGMSNgdkpuEHIxmz9ukZ14wVjQg==\n\
            -----END PUBLIC KEY-----\n";
        assert_eq!(key_id(pem.as_bytes())?, "a5d47f70eab2383e");
        assert_eq!(
            request_hash("POST", "/v1/chat/completions", br#"{"model":"a/b"}"#),
            "749b4b0306604b2309321c20d82d9e59a04cdf28757f57e857bb72c177487c17"
        );
        Ok(())
    }

    #[tokio::test]
    async fn signs_and_forwards_only_valid_requests() -> anyhow::Result<()> {
        let (requests_tx, mut requests) = mpsc::unbounded_channel();
        let app = axum::Router::new().fallback(move |headers: http::HeaderMap, uri: http::Uri, body: String| {
            let token = headers["authorization"].to_str().unwrap()["Bearer ".len()..].to_owned();
            requests_tx.send((uri.to_string(), token, body)).unwrap();
            async { (http::StatusCode::PAYMENT_REQUIRED, "refused") }
        });
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let config = AiGatewayConfig {
            base_url: format!("http://{}/ai/v1/", listener.local_addr()?),
        };
        tokio::spawn(async move { axum::serve(listener, app).await });
        let keys = JwtKeys::generate()?;
        let gateway = AiGateway::new(&config, &keys)?;

        for url in [
            "http://ai.spacetime.internal/v1/chat/completions",
            "https://user@ai.spacetime.internal/v1/chat/completions",
            "https://ai.spacetime.internal:8443/v1/chat/completions",
            "https://ai.spacetime.internal/v1/chat/completions?x=1",
            "https://ai.spacetime.internal/v1/models",
            "https://ai.spacetime.internal/v1/../keys",
        ] {
            assert_eq!(post(&gateway, url, "").await.0, 404, "{url}");
        }
        let models = "https://ai.spacetime.internal/v1/models";
        assert_eq!(call(&gateway, http::Method::GET, models, "{}").await.0, 404);
        assert!(requests.try_recv().is_err());

        let reply = post(&gateway, "https://AI.spacetime.internal/v1/chat/completions", "{}").await;
        assert_eq!(reply, (402, "refused".into()));
        let (uri, token, body) = requests.try_recv()?;
        assert_eq!((uri.as_str(), body.as_str()), ("/ai/v1/chat/completions", "{}"));

        call(&gateway, http::Method::GET, models, "").await;
        assert_eq!(requests.try_recv()?.0, "/ai/v1/models");

        let mut validation = jsonwebtoken::Validation::new(Algorithm::ES256);
        validation.set_issuer(&["spacetimedb-ai-v1"]);
        let token_data = jsonwebtoken::decode::<serde_json::Value>(&token, &keys.public, &validation)?;
        assert_eq!(token_data.header.kid, Some(key_id(&keys.public_pem)?));
        let claims = token_data.claims;
        let after_issue = claims["deadline_ms"].as_u64().unwrap() - claims["iat"].as_u64().unwrap() * 1000;
        assert!((5000..6000).contains(&after_issue), "the deadline is the 5 s timeout");
        assert_eq!(claims["db"], database().database_identity.to_hex().to_string());
        assert_eq!(claims["owner"], database().owner_identity.to_hex().to_string());
        assert_eq!(claims["req"], request_hash("POST", "/v1/chat/completions", b"{}"));
        assert!(
            keys.public.validate_token(&token).await.is_err(),
            "an AI token is not a login"
        );
        Ok(())
    }

    #[test]
    fn only_the_reserved_host_is_reserved() {
        for (uri, reserved) in [
            ("https://ai.spacetime.internal/v1/models", true),
            ("http://AI.Spacetime.Internal.:9/x", true),
            ("https://ai.spacetime.internal.example.com/", false),
            ("https://example.com/ai.spacetime.internal", false),
        ] {
            assert_eq!(names_reserved_host(&uri.parse().unwrap()), reserved, "{uri}");
        }
    }

    #[test]
    fn base_url_must_be_plain() -> anyhow::Result<()> {
        let keys = JwtKeys::generate()?;
        for base_url in [
            "ftp://a/v1",
            "https://user:pw@a/v1",
            "https://a/v1?key=x",
            "https://a/v1#x",
        ] {
            let config = AiGatewayConfig {
                base_url: base_url.into(),
            };
            assert!(AiGateway::new(&config, &keys).is_err(), "{base_url}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn an_unreachable_gateway_is_an_upstream_error() -> anyhow::Result<()> {
        let config = AiGatewayConfig {
            base_url: "http://127.0.0.1:1".into(),
        };
        let gateway = AiGateway::new(&config, &JwtKeys::generate()?)?;
        let (status, body) = post(&gateway, "https://ai.spacetime.internal/v1/embeddings", "{}").await;
        assert_eq!(status, 502);
        assert!(body.contains("upstream_error"), "{body}");
        Ok(())
    }
}
