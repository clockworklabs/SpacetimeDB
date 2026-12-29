use anyhow::anyhow;
use axum::extract::{Query, Request, State};
use axum::middleware::Next;
use axum::response::IntoResponse;
use axum_extra::typed_header::TypedHeader;
use headers::{authorization, HeaderMapExt};
use http::{request, HeaderValue, StatusCode};
use serde::{Deserialize, Serialize};
use spacetimedb::auth::identity::{ConnectionAuthCtx, SpacetimeIdentityClaims};
use spacetimedb::auth::identity::{JwtError, JwtErrorKind};
use spacetimedb::auth::token_validation::{
    new_validator, DefaultValidator, TokenSigner, TokenValidationError, TokenValidator,
};
use spacetimedb::auth::JwtKeys;
use spacetimedb::energy::FunctionBudget;
use spacetimedb::identity::Identity;
use spacetimedb_data_structures::map::HashMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use uuid::Uuid;

use crate::{log_and_500, ControlStateDelegate, NodeDelegate};
use base64::{engine::general_purpose, Engine};

/// Credentials for login for a spacetime identity, represented as a JWT.
///
/// This can be passed as a header `Authentication: Bearer $token` or as
/// a query param `?token=$token`, with the former taking precedence over
/// the latter.
#[derive(Clone, Deserialize)]
pub struct SpacetimeCreds {
    token: String,
}

pub const LOCALHOST: &str = "localhost";

impl SpacetimeCreds {
    /// The JWT token representing these credentials.
    pub fn token(&self) -> &str {
        &self.token
    }

    pub fn from_signed_token(token: String) -> Self {
        Self { token }
    }

    fn extract_jwt_payload_string(&self) -> Option<String> {
        let parts: Vec<&str> = self.token.split('.').collect();
        if parts.len() != 3 {
            return None;
        }

        let payload_encoded = parts[1];
        let decoded_bytes = general_purpose::URL_SAFE_NO_PAD.decode(payload_encoded).ok()?;
        let json_str = String::from_utf8(decoded_bytes).ok()?;

        Some(json_str)
    }

    pub fn to_header_value(&self) -> HeaderValue {
        let mut val = HeaderValue::try_from(["Bearer ", self.token()].concat()).unwrap();
        val.set_sensitive(true);
        val
    }

    /// Extract credentials from the headers or else query string of a request.
    fn from_request_parts(parts: &request::Parts) -> Result<Option<Self>, headers::Error> {
        let header = parts
            .headers
            .typed_try_get::<headers::Authorization<authorization::Bearer>>()?;
        if let Some(headers::Authorization(bearer)) = header {
            let token = bearer.token().to_owned();
            return Ok(Some(SpacetimeCreds { token }));
        }
        if let Ok(Query(creds)) = Query::<Self>::try_from_uri(&parts.uri) {
            return Ok(Some(creds));
        }
        Ok(None)
    }
}

/// The auth information in a request.
///
/// This is inserted as an extension by [`auth_middleware`]; make sure that's applied if you're making expecting
/// this to be present.
#[derive(Clone)]
pub struct SpacetimeAuth {
    pub creds: SpacetimeCreds,
    pub claims: SpacetimeIdentityClaims,
    /// The JWT payload as a json string (after base64 decoding).
    pub jwt_payload: Box<str>,
}

impl SpacetimeAuth {
    pub fn new(creds: SpacetimeCreds, claims: SpacetimeIdentityClaims) -> Result<Self, anyhow::Error> {
        let payload = creds
            .extract_jwt_payload_string()
            .ok_or_else(|| anyhow!("Failed to extract JWT payload"))?
            .into_boxed_str();
        Ok(Self {
            creds,
            claims,
            jwt_payload: payload,
        })
    }
}

impl From<SpacetimeAuth> for ConnectionAuthCtx {
    fn from(auth: SpacetimeAuth) -> Self {
        ConnectionAuthCtx {
            identity: auth.claims.identity,
            jwt_payload: Some(auth.jwt_payload),
        }
    }
}

use jsonwebtoken;

// TimestampSeconds rounds to the nearest second, which can put iat in the future.
fn jwt_issue_time(now: SystemTime) -> SystemTime {
    let seconds = now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    UNIX_EPOCH + Duration::from_secs(seconds)
}

pub struct TokenClaims {
    pub issuer: Box<str>,
    pub subject: Box<str>,
    pub audience: Box<[Box<str>]>,
    pub extra: Option<HashMap<Box<str>, serde_json::Value>>,
}

impl From<SpacetimeAuth> for TokenClaims {
    fn from(auth: SpacetimeAuth) -> Self {
        Self {
            issuer: auth.claims.issuer,
            subject: auth.claims.subject,
            audience: auth.claims.audience,
            extra: auth.claims.extra,
        }
    }
}

impl TokenClaims {
    pub fn new(issuer: Box<str>, subject: Box<str>) -> Self {
        Self {
            issuer,
            subject,
            audience: [].into(),
            extra: None,
        }
    }

    // Compute the id from the issuer and subject.
    pub fn id(&self) -> Identity {
        Identity::from_claims(&self.issuer, &self.subject)
    }

    /// Encode the claims into a JWT token and sign it with the provided signer.
    /// This also adds claims for expiry and issued at time.
    /// Returns an object representing the claims and the signed token.
    pub fn encode_and_sign_with_expiry(
        &self,
        signer: &impl TokenSigner,
        expiry: Option<Duration>,
    ) -> Result<(SpacetimeIdentityClaims, String), JwtError> {
        let iat = jwt_issue_time(SystemTime::now());
        let exp = expiry.map(|dur| iat + dur);
        let claims = SpacetimeIdentityClaims {
            identity: self.id(),
            subject: self.subject.clone(),
            issuer: self.issuer.clone(),
            audience: self.audience.clone(),
            extra: self.extra.clone(),
            iat,
            exp,
        };
        let token = signer.sign(&claims)?;
        Ok((claims, token))
    }

    /// Encode the claims into a JWT token and sign it with the provided signer.
    /// This also adds a claim for issued at time.
    /// Returns an object representing the claims and the signed token.
    pub fn encode_and_sign(&self, signer: &impl TokenSigner) -> Result<(SpacetimeIdentityClaims, String), JwtError> {
        self.encode_and_sign_with_expiry(signer, None)
    }
}

impl SpacetimeAuth {
    /// Allocate a new identity, and mint a new token for it.
    pub async fn alloc(ctx: &(impl NodeDelegate + ControlStateDelegate + ?Sized)) -> axum::response::Result<Self> {
        // Generate claims with a random subject.
        let subject = Uuid::new_v4().to_string().into();
        let claims = TokenClaims {
            issuer: ctx.jwt_auth_provider().local_issuer().into(),
            subject,
            // Placeholder audience.
            audience: ["spacetimedb".into()].into(),
            extra: None,
        };

        let (claims, token) = claims.encode_and_sign(ctx.jwt_auth_provider()).map_err(log_and_500)?;
        let creds = SpacetimeCreds::from_signed_token(token);
        // Pulling out the payload should never fail, since we just made it.
        Self::new(creds, claims).map_err(log_and_500)
    }

    /// Get the auth credentials as headers to be returned from an endpoint.
    pub fn into_headers(self) -> (TypedHeader<SpacetimeIdentity>, TypedHeader<SpacetimeIdentityToken>) {
        (
            TypedHeader(SpacetimeIdentity(self.claims.identity)),
            TypedHeader(SpacetimeIdentityToken(self.creds)),
        )
    }

    // Sign a short-lived copy of this token that we will be able to verify.
    // Note that this will not change the issuer, so the private_key might not match.
    // The copy expires within `expiry`, but never after the original: re-signing a copy
    // can't renew a token forever. Keep the historical `iat` behavior (the re-sign time).
    pub fn re_sign_with_expiry(
        &self,
        signer: &impl TokenSigner,
        expiry: Duration,
    ) -> Result<(SpacetimeIdentityClaims, String), JwtError> {
        let iat = jwt_issue_time(SystemTime::now());
        let cap = iat + expiry;
        let claims = SpacetimeIdentityClaims {
            iat,
            exp: Some(self.claims.exp.map_or(cap, |exp| exp.min(cap))),
            ..self.claims.clone()
        };
        let token = signer.sign(&claims)?;
        Ok((claims, token))
    }
}

// JwtAuthProvider is used for signing and verifying JWT tokens.
pub trait JwtAuthProvider: Sync + Send + TokenSigner {
    type TV: TokenValidator + Send + Sync;
    /// Used to validate incoming JWTs.
    fn validator(&self) -> &Self::TV;

    /// The issuer to use when signing JWTs.
    fn local_issuer(&self) -> &str;

    /// Return the public key used to verify JWTs, as the bytes of a PEM public key file.
    ///
    /// The `/identity/public-key` route calls this method to return the public key to callers.
    fn public_key_bytes(&self) -> &[u8];
}

pub struct JwtKeyAuthProvider<TV: TokenValidator + Send + Sync> {
    keys: JwtKeys,
    local_issuer: Box<str>,
    validator: TV,
}

pub type DefaultJwtAuthProvider = JwtKeyAuthProvider<DefaultValidator>;

// Create a new AuthEnvironment using the default caching validator.
pub fn default_auth_environment(keys: JwtKeys, local_issuer: Box<str>) -> JwtKeyAuthProvider<DefaultValidator> {
    let validator = new_validator(keys.public.clone(), local_issuer.clone());
    JwtKeyAuthProvider::new(keys, local_issuer, validator)
}

impl<TV: TokenValidator + Send + Sync> JwtKeyAuthProvider<TV> {
    fn new(keys: JwtKeys, local_issuer: Box<str>, validator: TV) -> Self {
        Self {
            keys,
            local_issuer,
            validator,
        }
    }
}

impl<TV: TokenValidator + Send + Sync> TokenSigner for JwtKeyAuthProvider<TV> {
    fn sign<T: Serialize>(&self, claims: &T) -> Result<String, JwtError> {
        self.keys.sign(claims)
    }
}

impl<TV: TokenValidator + Send + Sync> JwtAuthProvider for JwtKeyAuthProvider<TV> {
    type TV = TV;

    fn validator(&self) -> &Self::TV {
        &self.validator
    }

    fn local_issuer(&self) -> &str {
        &self.local_issuer
    }

    fn public_key_bytes(&self) -> &[u8] {
        &self.keys.public_pem
    }
}

#[cfg(test)]
mod tests {
    use crate::auth::{AuthorizationRejection, SpacetimeCreds, TokenClaims};
    use anyhow::{anyhow, Ok};
    use axum::{body::to_bytes, response::IntoResponse};
    use http::StatusCode;

    use spacetimedb::auth::{token_validation::TokenValidationError, token_validation::TokenValidator, JwtKeys};
    use spacetimedb_data_structures::map::{HashCollectionExt as _, HashMap, HashSet};

    // Make sure that when we encode TokenClaims, we can decode to get the expected identity.
    #[tokio::test]
    async fn decode_encoded_token() -> Result<(), anyhow::Error> {
        let kp = JwtKeys::generate()?;

        let claims = TokenClaims {
            issuer: "localhost".into(),
            subject: "test-subject".into(),
            audience: ["spacetimedb".into()].into(),
            extra: None,
        };
        let id = claims.id();
        let (issued, token) = claims.encode_and_sign(&kp.private)?;
        let decoded = kp.public.validate_token(&token).await?;

        assert_eq!(decoded.identity, id);
        assert_eq!(decoded.iat, issued.iat);
        Ok(())
    }

    fn to_hashmap(value: serde_json::Value) -> HashMap<Box<str>, serde_json::Value> {
        let mut map = HashMap::new();
        value.as_object().unwrap().iter().for_each(|(k, v)| {
            map.insert(k.clone().into(), v.clone());
        });
        map
    }

    // Make sure that when we encode TokenClaims, we can decode the extra claims.
    #[tokio::test]
    async fn decode_encoded_token_with_extra_claims() -> Result<(), anyhow::Error> {
        let kp = JwtKeys::generate()?;

        let claims = TokenClaims {
            issuer: "localhost".into(),
            subject: "test-subject".into(),
            audience: ["spacetimedb".into()].into(),
            extra: Some(to_hashmap(serde_json::json!({"custom_claim": "value"}))),
        };
        let id = claims.id();
        let (_, token) = claims.encode_and_sign(&kp.private)?;
        let decoded = kp.public.validate_token(&token).await?;

        assert_eq!(decoded.identity, id);
        let custom_claim_value = decoded.extra.as_ref().unwrap().get("custom_claim").unwrap();
        assert_eq!(custom_claim_value.as_str().unwrap(), "value");
        Ok(())
    }

    // Test that extracting a JWT payload from a valid token gets the json representation.
    #[tokio::test]
    async fn extract_payload() -> Result<(), anyhow::Error> {
        let kp = JwtKeys::generate()?;

        let dummy_audience: Box<str> = "spacetimedb".into();
        let claims = TokenClaims {
            issuer: "localhost".into(),
            subject: "test-subject".into(),
            audience: [dummy_audience.clone()].into(),
            extra: None,
        };
        let (_, token) = claims.encode_and_sign(&kp.private)?;
        let st_creds = SpacetimeCreds::from_signed_token(token);
        let payload = st_creds
            .extract_jwt_payload_string()
            .ok_or_else(|| anyhow::anyhow!("Failed to extract JWT payload"))?;
        // Make sure it is valid json.
        let parsed: serde_json::Value = serde_json::from_str(&payload)?;
        assert_eq!(parsed.get("iss").unwrap().as_str().unwrap(), &*claims.issuer);
        assert_eq!(parsed.get("sub").unwrap().as_str().unwrap(), &*claims.subject);
        assert_eq!(
            parsed.get("aud").unwrap().as_array().unwrap()[0].as_str().unwrap(),
            &*dummy_audience
        );
        let as_object = parsed
            .as_object()
            .ok_or_else(|| anyhow::anyhow!("Failed to parse JWT payload as object"))?;
        let keys: HashSet<String> = as_object.keys().map(|s| s.to_string()).collect();
        // No-expiration tokens used to include `"exp": null`; new tokens omit it.
        let expected_keys = vec!["iss", "sub", "aud", "iat", "hex_identity"]
            .into_iter()
            .map(|s| s.to_string())
            .collect::<HashSet<String>>();
        assert_eq!(keys, expected_keys);
        Ok(())
    }

    // Re-signing cannot extend expiration, even when a longer lifetime is requested.
    #[tokio::test]
    async fn re_sign_never_extends_a_token() -> Result<(), anyhow::Error> {
        let kp = JwtKeys::generate()?;
        let claims = TokenClaims::new("localhost".into(), "test-subject".into());
        let re_sign = |token: String, claims, lifetime| {
            crate::auth::SpacetimeAuth::new(SpacetimeCreds::from_signed_token(token), claims)?
                .re_sign_with_expiry(&kp.private, std::time::Duration::from_secs(lifetime))
                .map_err(|e| anyhow!("{e}"))
        };

        let (_, token) = claims.encode_and_sign_with_expiry(&kp.private, Some(std::time::Duration::from_secs(30)))?;
        let original = kp.public.validate_token(&token).await?;
        let (_, copy) = re_sign(token, original.clone(), 60)?;
        let copy = kp.public.validate_token(&copy).await?;
        assert_eq!(copy.exp, original.exp);

        // A token without an expiry gets one, 60 seconds out.
        let (_, token) = claims.encode_and_sign(&kp.private)?;
        let original = kp.public.validate_token(&token).await?;
        let (_, copy_token) = re_sign(token.clone(), original.clone(), 60)?;
        let copy = kp.public.validate_token(&copy_token).await?;
        assert_eq!(copy.exp.unwrap().duration_since(copy.iat)?.as_secs(), 60);

        // Requesting a longer lifetime makes this fail on the old implementation
        // deterministically, without needing to sleep across a JWT whole-second boundary.
        let (_, again) = re_sign(copy_token, copy.clone(), 120)?;
        let again = kp.public.validate_token(&again).await?;
        assert_eq!(again.exp, copy.exp);

        // Keeping the non-expiring original still allows new temporary credentials.
        let (_, fresh) = re_sign(token, original, 120)?;
        let fresh = kp.public.validate_token(&fresh).await?;
        assert!(fresh.exp > copy.exp);
        Ok(())
    }

    #[test]
    fn jwt_issue_time_rounds_down_at_half_a_second() {
        use std::time::{Duration, UNIX_EPOCH};

        let second = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        assert_eq!(super::jwt_issue_time(second + Duration::from_millis(500)), second);
    }

    #[tokio::test]
    async fn re_sign_preserves_issue_time_behavior_and_caps_long_lived_tokens() -> Result<(), anyhow::Error> {
        use spacetimedb::auth::token_validation::TokenSigner;
        use std::time::{Duration, SystemTime};

        let kp = JwtKeys::generate()?;
        let (mut original, _) = TokenClaims::new("localhost".into(), "test-subject".into())
            .encode_and_sign_with_expiry(&kp.private, Some(Duration::from_secs(3600)))?;
        original.iat = SystemTime::now() - Duration::from_secs(3600);
        let token = kp.private.sign(&original)?;
        let auth = crate::auth::SpacetimeAuth::new(SpacetimeCreds::from_signed_token(token), original.clone())?;
        let before = super::jwt_issue_time(SystemTime::now());
        let (copy, token) = auth.re_sign_with_expiry(&kp.private, Duration::from_secs(60))?;
        assert!(copy.iat >= before && copy.iat <= SystemTime::now());
        assert_eq!(copy.exp, Some(copy.iat + Duration::from_secs(60)));
        assert!(copy.exp < original.exp);
        let decoded = kp.public.validate_token(&token).await?;
        assert!(decoded.iat > original.iat);
        assert_eq!(decoded.iat, copy.iat);
        assert_eq!(decoded.exp.unwrap().duration_since(decoded.iat)?.as_secs(), 60);
        Ok(())
    }

    #[tokio::test]
    async fn authorization_rejection_custom_uses_display_message() -> Result<(), anyhow::Error> {
        let response =
            AuthorizationRejection::Custom(TokenValidationError::Other(anyhow!("invalid jwks issuer"))).into_response();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

        let body = String::from_utf8(to_bytes(response.into_body(), usize::MAX).await?.to_vec())?;
        assert_eq!(body, "invalid jwks issuer");
        assert!(!body.contains("Other("));
        assert!(!body.contains("Stack backtrace"));
        Ok(())
    }
}

pub async fn validate_token<S: NodeDelegate>(
    state: &S,
    token: &str,
) -> Result<SpacetimeIdentityClaims, TokenValidationError> {
    state.jwt_auth_provider().validator().validate_token(token).await
}

pub struct SpacetimeAuthHeader {
    auth: Option<SpacetimeAuth>,
}

#[async_trait::async_trait]
impl<S: NodeDelegate + Send + Sync> axum::extract::FromRequestParts<S> for SpacetimeAuthHeader {
    type Rejection = AuthorizationRejection;
    async fn from_request_parts(parts: &mut request::Parts, state: &S) -> Result<Self, Self::Rejection> {
        let Some(creds) = SpacetimeCreds::from_request_parts(parts)? else {
            return Ok(Self { auth: None });
        };

        let claims = validate_token(state, &creds.token)
            .await
            .map_err(AuthorizationRejection::Custom)?;

        let payload = creds.extract_jwt_payload_string().ok_or_else(|| {
            AuthorizationRejection::Custom(TokenValidationError::Other(anyhow!("Internal error parsing token")))
        })?;
        let auth = SpacetimeAuth {
            creds,
            claims,
            jwt_payload: payload.into(),
        };
        Ok(Self { auth: Some(auth) })
    }
}

/// A response by the API signifying that an authorization was rejected with the `reason` for this.
#[derive(Debug, derive_more::From)]
pub enum AuthorizationRejection {
    Jwt(JwtError),
    Header(headers::Error),
    Custom(TokenValidationError),
    Required,
}

impl IntoResponse for AuthorizationRejection {
    fn into_response(self) -> axum::response::Response {
        // Most likely, the server key was rotated.
        const ROTATED: (StatusCode, &str) = (
            StatusCode::UNAUTHORIZED,
            "Authorization failed: token not signed by this instance",
        );
        // The JWT is malformed, see SpacetimeCreds for specifics on the format.
        const INVALID: (StatusCode, &str) = (StatusCode::BAD_REQUEST, "Authorization is invalid: malformed token");
        // Sensible fallback if no auth header is present.
        const REQUIRED: (StatusCode, &str) = (StatusCode::UNAUTHORIZED, "Authorization required");

        log::trace!("Authorization rejection: {self:?}");

        match self {
            AuthorizationRejection::Jwt(e) if *e.kind() == JwtErrorKind::InvalidSignature => ROTATED.into_response(),
            AuthorizationRejection::Jwt(_) | AuthorizationRejection::Header(_) => INVALID.into_response(),
            AuthorizationRejection::Custom(msg) => (StatusCode::UNAUTHORIZED, msg.to_string()).into_response(),
            AuthorizationRejection::Required => REQUIRED.into_response(),
        }
    }
}

impl SpacetimeAuthHeader {
    pub fn get(self) -> Option<SpacetimeAuth> {
        self.auth
    }

    /// Given an authorization header we will try to get the identity and token from the auth header (as JWT).
    /// If there is no JWT in the auth header we will create a new identity and token and return it.
    pub async fn get_or_create(
        self,
        ctx: &(impl NodeDelegate + ControlStateDelegate + ?Sized),
    ) -> axum::response::Result<SpacetimeAuth> {
        match self.auth {
            Some(auth) => Ok(auth),
            None => SpacetimeAuth::alloc(ctx).await,
        }
    }
}

pub struct SpacetimeAuthRequired(pub SpacetimeAuth);

#[async_trait::async_trait]
impl<S: NodeDelegate + Send + Sync> axum::extract::FromRequestParts<S> for SpacetimeAuthRequired {
    type Rejection = AuthorizationRejection;
    async fn from_request_parts(parts: &mut request::Parts, state: &S) -> Result<Self, Self::Rejection> {
        let auth = SpacetimeAuthHeader::from_request_parts(parts, state).await?;
        let auth = auth.get().ok_or(AuthorizationRejection::Required)?;
        Ok(SpacetimeAuthRequired(auth))
    }
}

pub struct SpacetimeIdentity(pub Identity);
impl headers::Header for SpacetimeIdentity {
    fn name() -> &'static http::HeaderName {
        static NAME: http::HeaderName = http::HeaderName::from_static("spacetime-identity");
        &NAME
    }

    fn decode<'i, I: Iterator<Item = &'i HeaderValue>>(_values: &mut I) -> Result<Self, headers::Error> {
        unimplemented!()
    }

    fn encode<E: Extend<HeaderValue>>(&self, values: &mut E) {
        values.extend([self.0.to_hex().as_str().try_into().unwrap()])
    }
}

pub struct SpacetimeIdentityToken(pub SpacetimeCreds);
impl headers::Header for SpacetimeIdentityToken {
    fn name() -> &'static http::HeaderName {
        static NAME: http::HeaderName = http::HeaderName::from_static("spacetime-identity-token");
        &NAME
    }

    fn decode<'i, I: Iterator<Item = &'i HeaderValue>>(_values: &mut I) -> Result<Self, headers::Error> {
        unimplemented!()
    }

    fn encode<E: Extend<HeaderValue>>(&self, values: &mut E) {
        values.extend([self.0.token().try_into().unwrap()])
    }
}

pub struct SpacetimeEnergyUsed(pub FunctionBudget);
impl headers::Header for SpacetimeEnergyUsed {
    fn name() -> &'static http::HeaderName {
        static NAME: http::HeaderName = http::HeaderName::from_static("spacetime-energy-used");
        &NAME
    }

    fn decode<'i, I: Iterator<Item = &'i HeaderValue>>(_values: &mut I) -> Result<Self, headers::Error> {
        unimplemented!()
    }

    fn encode<E: Extend<HeaderValue>>(&self, values: &mut E) {
        values.extend([self.0.get().into()]);
    }
}

pub struct SpacetimeExecutionDurationMicros(pub Duration);
impl headers::Header for SpacetimeExecutionDurationMicros {
    fn name() -> &'static http::HeaderName {
        static NAME: http::HeaderName = http::HeaderName::from_static("spacetime-execution-duration-micros");
        &NAME
    }

    fn decode<'i, I: Iterator<Item = &'i HeaderValue>>(_values: &mut I) -> Result<Self, headers::Error> {
        unimplemented!()
    }

    fn encode<E: Extend<HeaderValue>>(&self, values: &mut E) {
        values.extend([(self.0.as_micros() as u64).into()])
    }
}

pub async fn anon_auth_middleware<S: ControlStateDelegate + NodeDelegate>(
    State(worker_ctx): State<S>,
    auth: SpacetimeAuthHeader,
    mut req: Request,
    next: Next,
) -> axum::response::Result<impl IntoResponse> {
    let auth = auth.get_or_create(&worker_ctx).await?;
    req.extensions_mut().insert(auth.clone());
    let resp = next.run(req).await;
    Ok((auth.into_headers(), resp))
}

/// The sending database identity verified by the IDC authentication middleware.
#[derive(Clone, Copy)]
pub struct IdcCallerIdentity(pub Identity);

/// IDC authenticates a database, but must not expose its transport token to module code.
pub async fn idc_auth_middleware<S: NodeDelegate>(
    State(worker_ctx): State<S>,
    mut req: Request,
    next: Next,
) -> axum::response::Result<impl IntoResponse> {
    use crate::routes::database::ResolvedDatabase;
    let receiver = req
        .extensions()
        .get::<ResolvedDatabase>()
        .ok_or(http::StatusCode::INTERNAL_SERVER_ERROR)?
        .0
        .database_identity;
    let bearer = req
        .headers()
        .typed_try_get::<headers::Authorization<authorization::Bearer>>()
        .map_err(|_| http::StatusCode::UNAUTHORIZED)?
        .ok_or(http::StatusCode::UNAUTHORIZED)?;
    let key = jsonwebtoken::DecodingKey::from_ec_pem(worker_ctx.jwt_auth_provider().public_key_bytes())
        .map_err(log_and_500)?;
    let identity =
        spacetimedb::auth::idc::verify(&key, bearer.token(), receiver).map_err(|_| http::StatusCode::UNAUTHORIZED)?;
    req.extensions_mut().insert(IdcCallerIdentity(identity));
    Ok(next.run(req).await)
}
