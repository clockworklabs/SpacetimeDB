//! Utilities for testing SpacetimeDB modules without a running host.
//!
//! Enabled via the `test-utils` feature. In your module crate:
//!
//! ```toml
//! [dev-dependencies]
//! spacetimedb = { features = ["test-utils"] }
//! ```
//!
//! Table names are registered before the test runner starts via platform init
//! sections (`.init_array` on ELF, `__mod_init_func` on Mach-O, `.CRT$XCU`
//! on Windows). No explicit setup or initialization call is needed.

#[cfg(not(target_arch = "wasm32"))]
use std::collections::BTreeMap;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::{Arc, Weak};

#[cfg(not(target_arch = "wasm32"))]
use spacetimedb_lib::db::raw_def::v10::{RawEnvVarTypeV10, RawEnvironmentDeclarationV10, RawModuleDefV10Section};
use spacetimedb_lib::RawModuleDef;

#[cfg(not(target_arch = "wasm32"))]
pub use spacetimedb_test_datastore::{TestDatastore, TestDatastoreError};

/// A deterministic clock for module unit tests.
#[cfg(not(target_arch = "wasm32"))]
pub struct TestClock {
    now: std::rc::Rc<std::cell::Cell<crate::Timestamp>>,
}

#[cfg(not(target_arch = "wasm32"))]
impl TestClock {
    /// Create a clock initialized to `timestamp`.
    pub fn new(timestamp: crate::Timestamp) -> Self {
        Self {
            now: std::rc::Rc::new(std::cell::Cell::new(timestamp)),
        }
    }

    /// Return the current test timestamp.
    pub fn now(&self) -> crate::Timestamp {
        self.now.get()
    }

    /// Set the current test timestamp.
    pub fn set(&self, timestamp: crate::Timestamp) {
        self.now.set(timestamp);
    }

    /// Advance the current test timestamp by `duration`.
    pub fn advance(&self, duration: crate::TimeDuration) {
        self.set(
            self.now()
                .checked_add(duration)
                .expect("advancing test clock overflowed Timestamp"),
        );
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Default for TestClock {
    fn default() -> Self {
        Self::new(crate::Timestamp::UNIX_EPOCH)
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Clone for TestClock {
    fn clone(&self) -> Self {
        Self { now: self.now.clone() }
    }
}

/// A deterministic RNG seed source for module unit tests.
#[cfg(all(feature = "rand08", not(target_arch = "wasm32")))]
pub struct TestRng {
    state: std::rc::Rc<std::cell::RefCell<TestRngState>>,
}

#[cfg(all(feature = "rand08", not(target_arch = "wasm32")))]
#[derive(Clone)]
struct TestRngState {
    explicit_seed: Option<u64>,
    rng: rand08::rngs::StdRng,
}

#[cfg(all(feature = "rand08", not(target_arch = "wasm32")))]
impl TestRng {
    /// Create a deterministic test RNG seed source initialized to `seed`.
    pub fn new(seed: u64) -> Self {
        Self {
            state: std::rc::Rc::new(std::cell::RefCell::new(TestRngState {
                explicit_seed: Some(seed),
                rng: <rand08::rngs::StdRng as rand08::SeedableRng>::seed_from_u64(seed),
            })),
        }
    }

    /// Return the optional root seed used by the test seed source.
    pub fn seed(&self) -> Option<u64> {
        self.state.borrow().explicit_seed
    }

    /// Reset the seed source to `seed`.
    ///
    /// Future reducer and procedure contexts will be seeded by drawing from this
    /// deterministic source. Existing contexts are not affected.
    pub fn set_seed(&self, seed: u64) {
        *self.state.borrow_mut() = TestRngState {
            explicit_seed: Some(seed),
            rng: <rand08::rngs::StdRng as rand08::SeedableRng>::seed_from_u64(seed),
        };
    }

    /// Clear the configured seed and restore root seed `0`.
    pub fn clear_seed(&self) {
        *self.state.borrow_mut() = TestRngState {
            explicit_seed: None,
            rng: <rand08::rngs::StdRng as rand08::SeedableRng>::seed_from_u64(0),
        };
    }

    pub(crate) fn next_seed(&self) -> u64 {
        rand08::RngCore::next_u64(&mut self.state.borrow_mut().rng)
    }
}

#[cfg(all(feature = "rand08", not(target_arch = "wasm32")))]
impl Default for TestRng {
    fn default() -> Self {
        Self {
            state: std::rc::Rc::new(std::cell::RefCell::new(TestRngState {
                explicit_seed: None,
                rng: <rand08::rngs::StdRng as rand08::SeedableRng>::seed_from_u64(0),
            })),
        }
    }
}

#[cfg(all(feature = "rand08", not(target_arch = "wasm32")))]
impl Clone for TestRng {
    fn clone(&self) -> Self {
        Self {
            state: self.state.clone(),
        }
    }
}

/// Authentication mode for a test reducer call.
#[cfg(not(target_arch = "wasm32"))]
pub enum TestAuth {
    /// An internal reducer call with no connection and no JWT.
    Internal,
    /// An authenticated client reducer call with a validated JWT payload.
    Authenticated {
        jwt_payload: String,
        connection_id: crate::ConnectionId,
        sender: crate::Identity,
    },
}

#[cfg(not(target_arch = "wasm32"))]
impl TestAuth {
    /// Create auth for an internal reducer call.
    pub fn internal() -> Self {
        Self::Internal
    }

    /// Create auth for an authenticated reducer call from a validated JWT payload.
    pub fn from_jwt_payload(
        jwt_payload: impl Into<String>,
        connection_id: crate::ConnectionId,
    ) -> Result<Self, TestAuthError> {
        let jwt_payload = jwt_payload.into();
        let claims: serde_json::Value = serde_json::from_str(&jwt_payload).map_err(TestAuthError::InvalidPayload)?;
        let sender = validate_test_jwt_claims(&claims).map_err(TestAuthError::InvalidClaims)?;
        Ok(Self::Authenticated {
            jwt_payload,
            connection_id,
            sender,
        })
    }

    fn into_parts(
        self,
        internal_identity: crate::Identity,
    ) -> (crate::AuthCtx, Option<crate::ConnectionId>, crate::Identity) {
        match self {
            Self::Internal => (crate::AuthCtx::internal(), None, internal_identity),
            Self::Authenticated {
                jwt_payload,
                connection_id,
                sender,
            } => (
                crate::AuthCtx::from_jwt_payload(jwt_payload),
                Some(connection_id),
                sender,
            ),
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn validate_test_jwt_claims(claims: &serde_json::Value) -> anyhow::Result<crate::Identity> {
    let issuer = required_claim(claims, "iss")?;
    let subject = required_claim(claims, "sub")?;

    if issuer.len() > 128 {
        anyhow::bail!("Issuer too long: {issuer:?}");
    }
    if subject.len() > 128 {
        anyhow::bail!("Subject too long: {subject:?}");
    }
    if issuer.is_empty() {
        anyhow::bail!("Issuer empty");
    }
    if subject.is_empty() {
        anyhow::bail!("Subject empty");
    }

    let computed_identity = crate::Identity::from_claims(issuer, subject);
    if let Some(token_identity) = claims.get("hex_identity") {
        let token_identity: crate::Identity = serde_json::from_value(token_identity.clone())
            .map_err(|err| anyhow::anyhow!("invalid hex_identity claim: {err}"))?;
        if token_identity != computed_identity {
            anyhow::bail!(
                "Identity mismatch: token identity {token_identity:?} does not match computed identity {computed_identity:?}",
            );
        }
    }

    Ok(computed_identity)
}

#[cfg(not(target_arch = "wasm32"))]
fn required_claim<'a>(claims: &'a serde_json::Value, name: &str) -> anyhow::Result<&'a str> {
    claims
        .get(name)
        .ok_or_else(|| anyhow::anyhow!("Missing `{name}` claim"))?
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("Claim `{name}` must be a string"))
}

/// Errors returned when constructing test reducer authentication.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug)]
pub enum TestAuthError {
    InvalidPayload(serde_json::Error),
    InvalidClaims(anyhow::Error),
}

#[cfg(not(target_arch = "wasm32"))]
impl std::fmt::Display for TestAuthError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidPayload(error) => write!(f, "invalid JWT payload JSON: {error}"),
            Self::InvalidClaims(error) => write!(f, "invalid JWT claims: {error}"),
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl std::error::Error for TestAuthError {}

/// Errors returned when executing typed test queries.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug)]
pub enum TestQueryError {
    Datastore(TestDatastoreError),
    Decode(spacetimedb_lib::sats::algebraic_value::de::ValueDeserializeError),
}

#[cfg(not(target_arch = "wasm32"))]
impl std::fmt::Display for TestQueryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Datastore(error) => write!(f, "{error}"),
            Self::Decode(error) => write!(f, "query row decode error: {error:?}"),
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl std::error::Error for TestQueryError {}

#[cfg(not(target_arch = "wasm32"))]
impl From<TestDatastoreError> for TestQueryError {
    fn from(error: TestDatastoreError) -> Self {
        Self::Datastore(error)
    }
}

/// Errors returned when changing a test environment.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug, PartialEq, Eq)]
pub enum TestEnvError {
    /// The module's `#[spacetimedb::env]` declaration does not contain this key.
    UndeclaredKey(String),
    /// The value is not allowed by the declared type of this key.
    InvalidValue(String),
}

#[cfg(not(target_arch = "wasm32"))]
impl std::fmt::Display for TestEnvError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UndeclaredKey(key) => write!(f, "environment key is not declared by the module: {key}"),
            Self::InvalidValue(key) => write!(f, "value is not allowed for environment key: {key}"),
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl std::error::Error for TestEnvError {}

/// Environment values for one [`TestContext`] (and its clones).
#[cfg(not(target_arch = "wasm32"))]
struct TestEnvironment {
    id: u64,
    declarations: Vec<RawEnvironmentDeclarationV10>,
    values: Mutex<BTreeMap<String, String>>,
}

/// Live test environments, keyed by id so that [`crate::Environment`] can stay `Copy`.
#[cfg(not(target_arch = "wasm32"))]
static TEST_ENVIRONMENTS: Mutex<BTreeMap<u64, Weak<TestEnvironment>>> = Mutex::new(BTreeMap::new());

#[cfg(not(target_arch = "wasm32"))]
static NEXT_TEST_ENVIRONMENT_ID: AtomicU64 = AtomicU64::new(0);

#[cfg(not(target_arch = "wasm32"))]
impl TestEnvironment {
    fn new(raw: &RawModuleDef) -> Arc<Self> {
        let declarations = match raw {
            RawModuleDef::V10(module) => module
                .sections
                .iter()
                .find_map(|section| match section {
                    RawModuleDefV10Section::Environment(declarations) => Some(declarations.clone()),
                    _ => None,
                })
                .unwrap_or_default(),
            _ => Vec::new(),
        };
        Self::register(declarations, BTreeMap::new())
    }

    fn fork(&self) -> Arc<Self> {
        Self::register(self.declarations.clone(), self.values.lock().unwrap().clone())
    }

    fn register(declarations: Vec<RawEnvironmentDeclarationV10>, values: BTreeMap<String, String>) -> Arc<Self> {
        let environment = Arc::new(Self {
            id: NEXT_TEST_ENVIRONMENT_ID.fetch_add(1, Ordering::Relaxed),
            declarations,
            values: Mutex::new(values),
        });
        TEST_ENVIRONMENTS
            .lock()
            .unwrap()
            .insert(environment.id, Arc::downgrade(&environment));
        environment
    }

    fn declaration(&self, key: &str) -> Result<&RawEnvironmentDeclarationV10, TestEnvError> {
        self.declarations
            .iter()
            .find(|declaration| declaration.name == key)
            .ok_or_else(|| TestEnvError::UndeclaredKey(key.to_owned()))
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for TestEnvironment {
    fn drop(&mut self) {
        TEST_ENVIRONMENTS.lock().unwrap().remove(&self.id);
    }
}

/// Handle from a [`crate::Environment`] to the [`TestContext`] environment it reads.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Copy, Debug)]
pub(crate) struct TestEnvironmentId(u64);

#[cfg(not(target_arch = "wasm32"))]
impl TestEnvironmentId {
    /// Mirrors the host: undeclared keys panic, absent keys read as `None`.
    pub(crate) fn get(self, key: &str) -> Option<String> {
        let environment = { TEST_ENVIRONMENTS.lock().unwrap().get(&self.0).and_then(Weak::upgrade) };
        let environment = environment.expect("test environment has expired");

        if let Err(error) = environment.declaration(key) {
            panic!("{error}");
        }
        environment.values.lock().unwrap().get(key).cloned()
    }
}

#[cfg(not(target_arch = "wasm32"))]
type AfterTxCommitHook = Box<dyn FnMut(&TestContext) -> anyhow::Result<()>>;

#[cfg(not(target_arch = "wasm32"))]
type OnSleepHook = Box<dyn FnMut(&TestContext, crate::Timestamp) -> anyhow::Result<()>>;

/// Hooks invoked at procedure transaction boundaries in native unit tests.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
pub struct ProcedureTestHooks {
    after_tx_commit: Vec<AfterTxCommitHook>,
    on_sleep: Vec<OnSleepHook>,
}

#[cfg(not(target_arch = "wasm32"))]
impl ProcedureTestHooks {
    /// Create an empty hook set.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a hook that runs after each successful procedure transaction commit.
    ///
    /// Hook failures panic after the transaction has already committed.
    pub fn after_tx_commit(mut self, hook: impl FnMut(&TestContext) -> anyhow::Result<()> + 'static) -> Self {
        self.after_tx_commit.push(Box::new(hook));
        self
    }

    /// Add a hook that runs when a test procedure sleeps.
    ///
    /// Hook failures panic before the procedure resumes.
    pub fn on_sleep(
        mut self,
        hook: impl FnMut(&TestContext, crate::Timestamp) -> anyhow::Result<()> + 'static,
    ) -> Self {
        self.on_sleep.push(Box::new(hook));
        self
    }

    #[doc(hidden)]
    pub fn __run_after_tx_commit(&mut self, ctx: &TestContext) {
        for hook in &mut self.after_tx_commit {
            hook(ctx).unwrap_or_else(|err| panic!("procedure test after_tx_commit hook failed: {err}"));
        }
    }

    #[doc(hidden)]
    pub fn __run_on_sleep(&mut self, ctx: &TestContext, wake_time: crate::Timestamp) {
        for hook in &mut self.on_sleep {
            hook(ctx, wake_time).unwrap_or_else(|err| panic!("procedure test on_sleep hook failed: {err}"));
        }
    }
}

/// Builder for a native unit-test procedure context.
#[cfg(all(feature = "unstable", not(target_arch = "wasm32")))]
pub struct ProcedureContextBuilder<'a> {
    test: &'a TestContext,
    auth: TestAuth,
    hooks: ProcedureTestHooks,
    http_responder: crate::http::TestHttpResponder,
}

#[cfg(all(feature = "unstable", not(target_arch = "wasm32")))]
impl<'a> ProcedureContextBuilder<'a> {
    /// Install the HTTP responder used by this procedure context.
    pub fn http(
        mut self,
        responder: impl Fn(&TestContext, crate::http::Request) -> Result<crate::http::Response, crate::http::Error>
            + 'static,
    ) -> Self {
        self.http_responder = std::rc::Rc::new(responder);
        self
    }

    /// Install transaction hooks used by this procedure context.
    pub fn hooks(mut self, hooks: ProcedureTestHooks) -> Self {
        self.hooks = hooks;
        self
    }

    /// Build the procedure context.
    pub fn build(self) -> crate::ProcedureContext {
        self.test
            .procedure_context_with_options(self.auth, self.hooks, self.http_responder)
    }
}

/// A native unit-test context with an in-memory module datastore.
///
/// Clones share the datastore, clock, RNG, and environment. Use
/// [`Self::fork`] to give a test its own state.
#[cfg(not(target_arch = "wasm32"))]
pub struct TestContext {
    pub db: crate::Local,
    pub clock: TestClock,
    #[cfg(feature = "rand08")]
    pub rng: TestRng,
    pub identity: crate::Identity,
    datastore: std::sync::Arc<TestDatastore>,
    environment: Arc<TestEnvironment>,
}

/// An initialized test world that can be shared across test threads.
#[cfg(not(target_arch = "wasm32"))]
pub struct TestContextTemplate {
    datastore: Arc<TestDatastore>,
    environment: Arc<TestEnvironment>,
    timestamp: crate::Timestamp,
    #[cfg(feature = "rand08")]
    rng: TestRngState,
    identity: crate::Identity,
}

#[cfg(not(target_arch = "wasm32"))]
impl TestContextTemplate {
    /// Create an independent context with the committed state captured by this template.
    pub fn fork(&self) -> Result<TestContext, TestDatastoreError> {
        Ok(TestContext::from_forked_parts(
            Arc::new(self.datastore.fork()?),
            self.environment.fork(),
            self.timestamp,
            #[cfg(feature = "rand08")]
            self.rng.clone(),
            self.identity,
        ))
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Clone for TestContext {
    fn clone(&self) -> Self {
        Self {
            db: self.db.clone(),
            clock: self.clock.clone(),
            #[cfg(feature = "rand08")]
            rng: self.rng.clone(),
            identity: self.identity,
            datastore: self.datastore.clone(),
            environment: self.environment.clone(),
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl TestContext {
    /// Create a test context from the module definition registered in this test binary.
    pub fn new() -> Result<Self, TestDatastoreError> {
        Self::from_module_def(module_def())
    }

    /// Create a test context from `raw`.
    pub fn from_module_def(raw: RawModuleDef) -> Result<Self, TestDatastoreError> {
        let environment = TestEnvironment::new(&raw);
        let datastore = std::sync::Arc::new(TestDatastore::from_module_def(raw)?);
        Ok(Self {
            db: crate::Local::__test(datastore.clone()),
            clock: TestClock::default(),
            #[cfg(feature = "rand08")]
            rng: TestRng::default(),
            identity: crate::Identity::ZERO,
            datastore,
            environment,
        })
    }

    /// Copy this test world into an independently writable context.
    ///
    /// Copies committed rows, indexes, sequence progress, identity, clock, RNG
    /// progress, and environment values. Scheduled rows still require explicit
    /// calls. Configure procedure hooks and HTTP responders on each procedure
    /// context as usual.
    ///
    /// Returns an error if a mutable transaction is open on this datastore.
    pub fn fork(&self) -> Result<Self, TestDatastoreError> {
        Ok(Self::from_forked_parts(
            Arc::new(self.datastore.fork()?),
            self.environment.fork(),
            self.clock.now(),
            #[cfg(feature = "rand08")]
            self.rng.state.borrow().clone(),
            self.identity,
        ))
    }

    fn from_forked_parts(
        datastore: Arc<TestDatastore>,
        environment: Arc<TestEnvironment>,
        timestamp: crate::Timestamp,
        #[cfg(feature = "rand08")] rng: TestRngState,
        identity: crate::Identity,
    ) -> Self {
        Self {
            db: crate::Local::__test(datastore.clone()),
            clock: TestClock::new(timestamp),
            #[cfg(feature = "rand08")]
            rng: TestRng {
                state: std::rc::Rc::new(std::cell::RefCell::new(rng)),
            },
            identity,
            datastore,
            environment,
        }
    }

    /// Capture this test world in a template suitable for a process-wide test fixture.
    ///
    /// The template owns its committed snapshot. Later changes to this context
    /// or to contexts created from the template leave the snapshot unchanged.
    /// Returns an error if a mutable transaction is open on this datastore.
    pub fn template(&self) -> Result<TestContextTemplate, TestDatastoreError> {
        Ok(TestContextTemplate {
            datastore: Arc::new(self.datastore.fork()?),
            environment: self.environment.fork(),
            timestamp: self.clock.now(),
            #[cfg(feature = "rand08")]
            rng: self.rng.state.borrow().clone(),
            identity: self.identity,
        })
    }

    /// Set a value declared by the module's `#[spacetimedb::env]` struct.
    ///
    /// The value is visible through `ctx.env` in every context created from this
    /// test context or its clones, including contexts created before this call.
    pub fn set_env(&self, key: &str, value: impl Into<String>) -> Result<(), TestEnvError> {
        let value = value.into();
        let allowed = match &self.environment.declaration(key)?.ty {
            RawEnvVarTypeV10::String => true,
            RawEnvVarTypeV10::StringLiteral(literal) => *literal == value,
            RawEnvVarTypeV10::Union(literals) => literals.contains(&value),
        };
        if !allowed {
            return Err(TestEnvError::InvalidValue(key.to_owned()));
        }
        self.environment.values.lock().unwrap().insert(key.to_owned(), value);
        Ok(())
    }

    /// Remove a value declared by the module's `#[spacetimedb::env]` struct.
    pub fn unset_env(&self, key: &str) -> Result<(), TestEnvError> {
        self.environment.declaration(key)?;
        self.environment.values.lock().unwrap().remove(key);
        Ok(())
    }

    fn env(&self) -> crate::Environment {
        crate::Environment::__test(TestEnvironmentId(self.environment.id))
    }

    /// The underlying in-memory datastore.
    pub fn datastore(&self) -> &std::sync::Arc<TestDatastore> {
        &self.datastore
    }

    /// Execute a typed querybuilder query against the current test database.
    pub fn run_query<Row, Q>(&self, query: Q) -> Result<Vec<Row>, TestQueryError>
    where
        Q: crate::Query<Row>,
        Row: crate::SpacetimeType + crate::DeserializeOwned,
    {
        let rows = self.datastore.run_select_query(&query.into_sql(), self.identity)?;
        rows.into_iter()
            .map(|row| {
                <Row as crate::Deserialize>::deserialize(
                    spacetimedb_lib::sats::algebraic_value::de::ValueDeserializer::new(
                        spacetimedb_lib::AlgebraicValue::product(row),
                    ),
                )
                .map_err(TestQueryError::Decode)
            })
            .collect()
    }

    /// Create a [`ViewContext`](crate::ViewContext) backed by this test context's datastore.
    pub fn view_context(&self, auth: TestAuth) -> crate::ViewContext {
        let (_, _, sender) = auth.into_parts(self.identity);
        crate::ViewContext::__test(self.env(), sender, crate::LocalReadOnly::__test(self.datastore.clone()))
    }

    /// Create an [`AnonymousViewContext`](crate::AnonymousViewContext) backed by this test context's datastore.
    pub fn anonymous_view_context(&self) -> crate::AnonymousViewContext {
        crate::AnonymousViewContext::__test(self.env(), crate::LocalReadOnly::__test(self.datastore.clone()))
    }

    #[cfg(feature = "unstable")]
    fn default_http_responder() -> crate::http::TestHttpResponder {
        std::rc::Rc::new(|_, _| Err(crate::http::Error::new("no test HTTP responder configured")))
    }

    /// Run `body` with a reducer context backed by a single mutable transaction.
    ///
    /// The transaction commits when `body` returns `Ok`, rolls back when `body`
    /// returns `Err`, and rolls back during unwinding if `body` panics.
    pub fn with_reducer_tx<T, E>(
        &self,
        auth: TestAuth,
        body: impl FnOnce(&crate::ReducerContext) -> Result<T, E>,
    ) -> Result<T, E> {
        with_reducer_tx(
            self.env(),
            &self.datastore,
            self.identity,
            self.clock.now(),
            #[cfg(feature = "rand08")]
            Some(self.rng.next_seed()),
            auth,
            body,
        )
    }

    /// Create a procedure context backed by this test context's datastore.
    #[cfg(feature = "unstable")]
    pub fn procedure_context(&self, auth: TestAuth) -> crate::ProcedureContext {
        self.procedure_context_builder(auth).build()
    }

    /// Create a builder for a procedure context backed by this test context's datastore.
    #[cfg(feature = "unstable")]
    pub fn procedure_context_builder(&self, auth: TestAuth) -> ProcedureContextBuilder<'_> {
        ProcedureContextBuilder {
            test: self,
            auth,
            hooks: ProcedureTestHooks::new(),
            http_responder: Self::default_http_responder(),
        }
    }

    #[cfg(feature = "unstable")]
    fn procedure_context_with_options(
        &self,
        auth: TestAuth,
        hooks: ProcedureTestHooks,
        http_responder: crate::http::TestHttpResponder,
    ) -> crate::ProcedureContext {
        let (auth, connection_id, sender) = auth.into_parts(self.identity);
        crate::ProcedureContext::__test(
            self.env(),
            self.datastore.clone(),
            sender,
            auth,
            connection_id,
            self.clock.now(),
            self.identity,
            crate::http::HttpClient::test(self.clone(), http_responder),
            self.clone(),
            hooks,
            #[cfg(feature = "rand08")]
            Some(self.rng.next_seed()),
        )
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn with_reducer_tx<T, E>(
    env: crate::Environment,
    datastore: &std::sync::Arc<TestDatastore>,
    identity: crate::Identity,
    timestamp: crate::Timestamp,
    #[cfg(feature = "rand08")] rng_seed: Option<u64>,
    auth: TestAuth,
    body: impl FnOnce(&crate::ReducerContext) -> Result<T, E>,
) -> Result<T, E> {
    use core::mem;

    let test_tx = std::rc::Rc::new(datastore.begin_mut_tx());
    let rollback_tx = test_tx.clone();

    struct DoOnDrop<F: Fn()>(F);
    impl<F: Fn()> Drop for DoOnDrop<F> {
        fn drop(&mut self) {
            (self.0)();
        }
    }

    let rollback_guard = DoOnDrop(move || {
        rollback_tx
            .rollback()
            .expect("should have a pending mutable test transaction")
    });

    let (auth, connection_id, sender) = auth.into_parts(identity);
    let ctx = crate::ReducerContext::__test(
        env,
        crate::Local::__test_tx(test_tx.clone()),
        sender,
        auth,
        connection_id,
        timestamp,
        identity,
        #[cfg(feature = "rand08")]
        rng_seed,
    );

    let res = body(&ctx);
    mem::forget(rollback_guard);
    match res {
        Ok(value) => {
            test_tx
                .commit()
                .expect("committing mutable test reducer transaction failed");
            Ok(value)
        }
        Err(error) => {
            test_tx
                .rollback()
                .expect("should have a pending mutable test transaction");
            Err(error)
        }
    }
}

static TABLE_NAMES: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());

/// Returns the name of every table defined in this binary via the `#[table]`
/// macro. Names are registered before `main()` runs, so this is safe to call
/// from any test without setup.
///
/// # Example
///
/// ```rust
/// use spacetimedb::test_utils::all_table_names;
///
/// fn check_tables() {
///     let names = all_table_names();
///     assert!(names.contains(&"my_table"));
/// }
/// ```
pub fn all_table_names() -> Vec<&'static str> {
    TABLE_NAMES.lock().unwrap().clone()
}

/// Returns the raw module definition registered by this native test binary.
///
/// This is the same versioned `RawModuleDef` shape that a module serializes
/// from `__describe_module__`, but it is built directly from the native
/// registrations emitted by the module macros.
pub fn module_def() -> RawModuleDef {
    crate::rt::module_def_for_tests()
}

/// Called by init functions generated by the `#[table]` macro.
/// Not intended for direct use.
#[doc(hidden)]
pub fn __register_table_name(name: &'static str) {
    TABLE_NAMES.lock().unwrap().push(name);
}
