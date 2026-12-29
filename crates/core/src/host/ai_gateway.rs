//! Forwards the AI calls of modules to the gateway, signed so that it knows which database is calling.

use crate::auth::JwtKeys;
use crate::config::AiGatewayConfig;
use crate::messages::control_db::Database;
use anyhow::Context as _;
use bytes::Bytes;
use jsonwebtoken::{Algorithm, EncodingKey, Header};
use openssl::pkey::PKey;
use spacetimedb_datastore::db_metrics::DB_METRICS;
use spacetimedb_lib::http as st_http;
use spacetimedb_sats::uuid::Uuid;
use std::fmt;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The module libraries send AI calls to this host.
const HOST: &str = "ai.spacetime.internal";
const PATHS: [&str; 2] = ["/v1/chat/completions", "/v1/embeddings"];

/// Keeps AI tokens apart from login tokens, which are signed with the same key.
const ISSUER: &str = "spacetimedb-ai-v1";
const TOKEN_LIFETIME_SECS: u64 = 60;

pub struct AiGateway {
    base_url: String,
    signing_key: EncodingKey,
    key_id: String,
    client: reqwest::Client,
}

impl fmt::Debug for AiGateway {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AiGateway")
            .field("base_url", &self.base_url)
            .field("key_id", &self.key_id)
            .finish_non_exhaustive()
    }
}

#[derive(serde::Serialize)]
struct Claims<'a> {
    iss: &'static str,
    iat: u64,
    exp: u64,
    jti: String,
    database: String,
    owner: String,
    path: &'a str,
    body_hash: String,
}

pub fn is_ai_call(uri: &http::Uri) -> bool {
    uri.host() == Some(HOST)
}

impl AiGateway {
    pub fn new(config: &AiGatewayConfig, keys: &JwtKeys) -> anyhow::Result<Arc<Self>> {
        reqwest::Url::parse(&config.base_url)
            .with_context(|| format!("[ai-gateway] base-url {:?} is not a URL", config.base_url))?;
        Ok(Arc::new(Self {
            base_url: config.base_url.trim_end_matches('/').to_owned(),
            signing_key: keys.private.clone(),
            key_id: key_id(&keys.public_pem)?,
            client: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
        }))
    }

    /// Failures come back as error replies in the gateway's format, for the module libraries to read.
    pub async fn call(
        self: Arc<Self>,
        database: Database,
        request: http::request::Parts,
        body: Bytes,
        timeout: Duration,
    ) -> (st_http::Response, reqwest::Body) {
        let path = request.uri.path();
        if request.method != http::Method::POST || !PATHS.contains(&path) {
            return error_reply(404, "invalid_request", "The AI Gateway has no such method or path.");
        }

        let database_identity = database.database_identity;
        match self.forward(&database, path, body, timeout).await {
            Ok(reply) => {
                let streaming = reply
                    .headers()
                    .get(http::header::CONTENT_TYPE)
                    .and_then(|value| value.to_str().ok())
                    .and_then(|value| value.split(';').next())
                    .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("text/event-stream"));
                let content_type: &[u8] = if streaming {
                    b"text/event-stream"
                } else {
                    b"application/json"
                };
                let headers = response_headers(reply.status().as_u16(), content_type);
                (headers, http::Response::from(reply).into_body())
            }
            Err(err) => {
                log::warn!("AI call from {database_identity} failed: {err:#}");
                if err.downcast_ref().is_some_and(reqwest::Error::is_timeout) {
                    DB_METRICS
                        .procedure_num_timeout_http_requests
                        .with_label_values(&database_identity)
                        .inc();
                    error_reply(408, "timeout", "The AI call took too long.")
                } else {
                    DB_METRICS
                        .procedure_num_failed_http_requests
                        .with_label_values(&database_identity)
                        .inc();
                    error_reply(502, "upstream_error", "The server could not reach the AI Gateway.")
                }
            }
        }
    }

    async fn forward(
        &self,
        database: &Database,
        path: &str,
        body: Bytes,
        timeout: Duration,
    ) -> anyhow::Result<reqwest::Response> {
        let reply = self
            .client
            .post(format!("{}{path}", self.base_url))
            .header(http::header::CONTENT_TYPE, "application/json")
            .bearer_auth(self.sign(database, path, &body)?)
            .body(body)
            .timeout(timeout)
            .send()
            .await?;
        Ok(reply)
    }

    fn sign(&self, database: &Database, path: &str, body: &[u8]) -> anyhow::Result<String> {
        let mut random = [0; 16];
        openssl::rand::rand_bytes(&mut random)?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        let claims = Claims {
            iss: ISSUER,
            iat: now,
            exp: now + TOKEN_LIFETIME_SECS,
            jti: Uuid::from_random_bytes_v4(random).to_string(),
            database: database.database_identity.to_hex().to_string(),
            owner: database.owner_identity.to_hex().to_string(),
            path,
            body_hash: blake3::hash(body).to_hex().to_string(),
        };
        let header = Header {
            kid: Some(self.key_id.clone()),
            ..Header::new(Algorithm::ES256)
        };
        Ok(jsonwebtoken::encode(&header, &claims, &self.signing_key)?)
    }
}

/// Must match `keyId` in the website's `ai-gateway/server-tokens.ts`.
fn key_id(public_pem: &[u8]) -> anyhow::Result<String> {
    let der = PKey::public_key_from_pem(public_pem)?.public_key_to_der()?;
    Ok(blake3::hash(&der).to_hex()[..16].to_owned())
}

fn error_reply(status: u16, code: &str, message: &str) -> (st_http::Response, reqwest::Body) {
    let body = serde_json::json!({ "error": { "code": code, "message": message } });
    (response_headers(status, b"application/json"), body.to_string().into())
}

fn response_headers(code: u16, content_type: &'static [u8]) -> st_http::Response {
    let content_type = (Some("content-type".into()), content_type.into());
    st_http::Response {
        headers: [content_type].into_iter().collect(),
        version: st_http::Version::Http11,
        code,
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

    fn gateway(base_url: String, keys: &JwtKeys) -> anyhow::Result<Arc<AiGateway>> {
        AiGateway::new(&AiGatewayConfig { base_url }, keys)
    }

    async fn call(gateway: &Arc<AiGateway>, method: http::Method, path: &str) -> (u16, String) {
        let request = http::Request::builder()
            .method(method)
            .uri(format!("https://{HOST}{path}"))
            .body(())
            .unwrap();
        let (response, body) = gateway
            .clone()
            .call(
                database(),
                request.into_parts().0,
                "{}".into(),
                Duration::from_millis(500),
            )
            .await;
        use http_body_util::BodyExt;
        (
            response.code,
            String::from_utf8(body.collect().await.unwrap().to_bytes().to_vec()).unwrap(),
        )
    }

    #[test]
    fn key_id_matches_the_gateway() -> anyhow::Result<()> {
        let pem = "-----BEGIN PUBLIC KEY-----\n\
            MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEP2MC008J2RpFMGa/bvqy85qDpch0\n\
            emt0bKAebod69kcZyqM3EJh7fSwcT0GKGMSNgdkpuEHIxmz9ukZ14wVjQg==\n\
            -----END PUBLIC KEY-----\n";
        assert_eq!(key_id(pem.as_bytes())?, "a5d47f70eab2383e");
        Ok(())
    }

    #[tokio::test]
    async fn signs_and_forwards_ai_calls_only() -> anyhow::Result<()> {
        let (requests_tx, mut requests) = mpsc::unbounded_channel();
        let app = axum::Router::new().fallback(move |headers: http::HeaderMap, uri: http::Uri, body: String| {
            let token = headers["authorization"].to_str().unwrap()["Bearer ".len()..].to_owned();
            requests_tx.send((uri.to_string(), token, body)).unwrap();
            async { (http::StatusCode::PAYMENT_REQUIRED, "refused") }
        });
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let keys = JwtKeys::generate()?;
        let gateway = gateway(format!("http://{}/ai/", listener.local_addr()?), &keys)?;
        tokio::spawn(async move { axum::serve(listener, app).await });

        assert_eq!(call(&gateway, http::Method::POST, "/v1/keys").await.0, 404);
        assert_eq!(call(&gateway, http::Method::GET, "/v1/embeddings").await.0, 404);
        assert!(requests.try_recv().is_err());

        let reply = call(&gateway, http::Method::POST, "/v1/chat/completions").await;
        assert_eq!(reply, (402, "refused".into()));
        let (uri, token, body) = requests.try_recv()?;
        assert_eq!((uri.as_str(), body.as_str()), ("/ai/v1/chat/completions", "{}"));

        let mut validation = jsonwebtoken::Validation::new(Algorithm::ES256);
        validation.set_issuer(&[ISSUER]);
        let token_data = jsonwebtoken::decode::<serde_json::Value>(&token, &keys.public, &validation)?;
        assert_eq!(token_data.header.kid, Some(key_id(&keys.public_pem)?));
        let claims = token_data.claims;
        assert_eq!(claims["database"], database().database_identity.to_hex().to_string());
        assert_eq!(claims["owner"], database().owner_identity.to_hex().to_string());
        assert_eq!(claims["path"], "/v1/chat/completions");
        assert_eq!(claims["body_hash"], blake3::hash(b"{}").to_hex().to_string());
        assert!(
            keys.public.validate_token(&token).await.is_err(),
            "an AI token is not a login"
        );
        Ok(())
    }

    #[tokio::test]
    async fn forwards_event_stream_headers_and_bytes_before_eof() -> anyhow::Result<()> {
        use futures::{stream, StreamExt};
        use http_body_util::BodyExt;

        let app = axum::Router::new().fallback(|| async {
            let first = stream::iter([Ok::<_, std::convert::Infallible>("A")]);
            let body = axum::body::Body::from_stream(first.chain(stream::pending()));
            ([(http::header::CONTENT_TYPE, "Text/Event-Stream; charset=utf-8")], body)
        });
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let gateway = gateway(format!("http://{}", listener.local_addr()?), &JwtKeys::generate()?)?;
        tokio::spawn(async move { axum::serve(listener, app).await });
        let request = http::Request::post(format!("https://{HOST}/v1/chat/completions")).body(())?;
        let (headers, mut body) = gateway
            .call(
                database(),
                request.into_parts().0,
                r#"{"stream":true}"#.into(),
                Duration::from_secs(3),
            )
            .await;
        assert_eq!(headers.code, 200);
        let (name, value) = headers.headers.into_iter().next().unwrap();
        assert_eq!(&*name, "content-type");
        assert_eq!(&*value, b"text/event-stream");
        assert_eq!(body.frame().await.unwrap()?.data_ref().unwrap(), "A");
        Ok(())
    }

    #[tokio::test]
    async fn an_unreachable_or_slow_gateway_is_an_error_reply() -> anyhow::Result<()> {
        let keys = JwtKeys::generate()?;
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0))?;
        let slow = gateway(format!("http://{}", listener.local_addr()?), &keys)?;
        let (status, body) = call(&slow, http::Method::POST, "/v1/embeddings").await;
        assert_eq!(status, 408);
        assert!(body.contains("timeout"), "{body}");

        let unreachable = gateway("no-such-scheme://x".into(), &keys)?;
        let (status, body) = call(&unreachable, http::Method::POST, "/v1/embeddings").await;
        assert_eq!(status, 502);
        assert!(body.contains("upstream_error"), "{body}");
        Ok(())
    }
}
