#![cfg_attr(
    not(any(target_os = "macos", target_os = "linux", test)),
    allow(dead_code)
)]

mod computer_usage;

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    future::Future,
    sync::{
        Arc, Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard, TryLockError,
        atomic::{AtomicBool, Ordering as AtomicOrdering},
    },
    time::{Duration, Instant},
};

use base64::{Engine as _, engine::general_purpose};
use convex::{ConvexClient, FunctionResult, Value};
use schemars::{JsonSchema, Schema, schema_for};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use zeroize::Zeroizing;

use crate::diagnostics::{
    self, DoomerboardAudience, DoomerboardCode, DoomerboardContext, DoomerboardReason,
    DoomerboardScope, DoomerboardStage, DurationBand, Failure,
};
use crate::profile::{
    ProfileCoordinator, Secret, is_exact_authority_rejection, valid_touch_grass_id,
};
use crate::updater::OnlineFeatureGate;

pub(crate) use computer_usage::{COMPUTER_USAGE_CONTRACT_VERSION, ComputerUsageViewV1};

pub const DOOMERBOARD_CONTRACT_VERSION: u8 = 1;
pub const ADD_TOKENMAXXER_CONTRACT_VERSION: u8 = 1;
const CURRENT_GLOBAL_QUERY: &str = "doomerboards:currentGlobal";
const CURRENT_MY_TOKENMAXXERS_QUERY: &str = "doomerboards:currentMyTokenmaxxers";
const ADD_TOKENMAXXER_MUTATION: &str = "tokenmaxxers:addToMyTokenmaxxers";
const REMOVE_TOKENMAXXER_MUTATION: &str = "tokenmaxxers:removeFromMyTokenmaxxers";
const CONVEX_TOKEN_PATH: &str = "/api/auth/convex/token";
const MAX_ROWS: usize = 100;
const MAX_FRIEND_ROWS: usize = MAX_ROWS + 1;
const MAX_TOKEN_RESPONSE_BYTES: usize = 16 * 1_024;
const MAX_JWT_BYTES: usize = 8 * 1_024;
const MAX_READ_REQUEST_ID_BYTES: usize = 64;
const MAX_COMPLETED_READ_IDS: usize = 256;
const JWT_REFRESH_MARGIN_SECONDS: i64 = 60;
const CONVEX_CALL_TIMEOUT: Duration = Duration::from_secs(30);
const READ_COORDINATOR_WAIT_TIMEOUT: Duration = Duration::from_secs(30);
const READ_CANCELLATION_POLL_INTERVAL: Duration = Duration::from_millis(5);
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum DoomerboardAudienceV1 {
    Global,
    Mine,
}

#[derive(
    Clone, Copy, Debug, Deserialize, Eq, JsonSchema, Ord, PartialEq, PartialOrd, Serialize,
)]
#[serde(rename_all = "lowercase")]
pub enum DoomerboardScopeV1 {
    Claude,
    Codex,
    Combined,
}

#[derive(Clone, Copy, Debug, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum AddTokenmaxxerStatusV1 {
    Added,
    AlreadyAdded,
    Invalid,
    LimitReached,
    NotFound,
    #[serde(rename = "self")]
    SelfProfile,
    Unavailable,
}

#[derive(Clone, Copy, Debug, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AddTokenmaxxerOutcomeV1 {
    contract_version: u8,
    status: AddTokenmaxxerStatusV1,
}

impl AddTokenmaxxerOutcomeV1 {
    fn new(status: AddTokenmaxxerStatusV1) -> Self {
        Self {
            contract_version: ADD_TOKENMAXXER_CONTRACT_VERSION,
            status,
        }
    }
}

impl DoomerboardScopeV1 {
    fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Combined => "combined",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DoomerboardQueryV1 {
    audience: DoomerboardAudienceV1,
    scope: DoomerboardScopeV1,
    window_days: u8,
}

impl DoomerboardQueryV1 {
    fn is_valid(self) -> bool {
        matches!(self.window_days, 1 | 7 | 30)
    }

    fn capture_failure(
        self,
        stage: DoomerboardStage,
        reason: DoomerboardReason,
        elapsed: Duration,
        epoch: u64,
    ) {
        diagnostics::capture_at_epoch(
            Failure::Doomerboard {
                code: DoomerboardCode::DoomerboardReadFailed,
                provider: None,
                context: DoomerboardContext {
                    audience: match self.audience {
                        DoomerboardAudienceV1::Global => DoomerboardAudience::Global,
                        DoomerboardAudienceV1::Mine => DoomerboardAudience::MyTokenmaxxers,
                    },
                    scope: match self.scope {
                        DoomerboardScopeV1::Combined => DoomerboardScope::Combined,
                        DoomerboardScopeV1::Codex => DoomerboardScope::Codex,
                        DoomerboardScopeV1::Claude => DoomerboardScope::Claude,
                    },
                    window_days: u64::from(self.window_days),
                    stage,
                    reason,
                    duration_band: DurationBand::from_elapsed(elapsed),
                },
            },
            epoch,
        );
    }
}

#[derive(Clone, Debug, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DoomerboardRowV1 {
    #[schemars(length(min = 1, max = 40))]
    pub display_name: String,
    #[schemars(regex(pattern = r"^TG-[23456789ABCDEFGHJKLMNPQRSTUVWXYZ]{6}$"))]
    pub touch_grass_id: String,
    #[schemars(range(min = 1, max = 9007199254740991_u64))]
    pub rank: u64,
    #[schemars(range(min = 1, max = 9007199254740991_u64))]
    pub token_score: u64,
    pub api_equivalent_cost_usd: Option<f64>,
    #[schemars(range(min = 0, max = 100))]
    pub api_equivalent_cost_coverage_percent: Option<f64>,
}

#[derive(Clone, Debug, JsonSchema, PartialEq, Serialize)]
#[serde(
    rename_all = "kebab-case",
    rename_all_fields = "camelCase",
    tag = "status"
)]
pub enum DoomerboardViewV1 {
    Ready {
        contract_version: u8,
        #[schemars(length(max = 101))]
        rows: Vec<DoomerboardRowV1>,
    },
    Unavailable {
        contract_version: u8,
    },
}

impl DoomerboardViewV1 {
    fn ready(rows: Vec<DoomerboardRowV1>) -> Self {
        Self::Ready {
            contract_version: DOOMERBOARD_CONTRACT_VERSION,
            rows,
        }
    }

    pub(crate) fn unavailable() -> Self {
        Self::Unavailable {
            contract_version: DOOMERBOARD_CONTRACT_VERSION,
        }
    }
}

pub fn doomerboard_view_schema() -> Schema {
    schema_for!(DoomerboardViewV1)
}

pub fn add_tokenmaxxer_outcome_schema() -> Schema {
    schema_for!(AddTokenmaxxerOutcomeV1)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum TransportError {
    AuthorityRejected(DoomerboardStage),
    Canceled,
    Failure {
        stage: DoomerboardStage,
        reason: DoomerboardReason,
    },
    // No active authority, a changed Profile, or an invalid local selection.
    Unavailable,
}

impl TransportError {
    fn failure(stage: DoomerboardStage, reason: DoomerboardReason) -> Self {
        Self::Failure { stage, reason }
    }

    fn request(stage: DoomerboardStage, error: &reqwest::Error) -> Self {
        Self::failure(
            stage,
            if error.is_timeout() {
                DoomerboardReason::DeadlineExceeded
            } else {
                DoomerboardReason::RequestFailed
            },
        )
    }
}

#[derive(Default)]
struct DoomerboardReadCancellation {
    abort_handle: Mutex<Option<tokio::task::AbortHandle>>,
    canceled: AtomicBool,
}

impl DoomerboardReadCancellation {
    fn cancel(&self) {
        self.canceled.store(true, AtomicOrdering::Release);
        if let Ok(mut abort_handle) = self.abort_handle.lock()
            && let Some(abort_handle) = abort_handle.take()
        {
            abort_handle.abort();
        }
    }

    fn clear(&self) {
        if let Ok(mut abort_handle) = self.abort_handle.lock() {
            *abort_handle = None;
        }
    }

    fn is_canceled(&self) -> bool {
        self.canceled.load(AtomicOrdering::Acquire)
    }

    fn register(&self, abort_handle: tokio::task::AbortHandle) {
        let Ok(mut current) = self.abort_handle.lock() else {
            abort_handle.abort();
            return;
        };
        if self.is_canceled() {
            abort_handle.abort();
            return;
        }
        *current = Some(abort_handle);
    }
}

fn run_abortable<T>(
    runtime: &tokio::runtime::Runtime,
    cancellation: Option<&DoomerboardReadCancellation>,
    stage: DoomerboardStage,
    future: impl Future<Output = Result<T, TransportError>> + Send + 'static,
) -> Result<T, TransportError>
where
    T: Send + 'static,
{
    if cancellation.is_some_and(DoomerboardReadCancellation::is_canceled) {
        return Err(TransportError::Canceled);
    }
    let task = runtime.spawn(future);
    if let Some(cancellation) = cancellation {
        cancellation.register(task.abort_handle());
    }
    let result = runtime.block_on(task);
    if let Some(cancellation) = cancellation {
        cancellation.clear();
    }
    match result {
        Ok(result) => result,
        Err(error) if error.is_cancelled() => Err(TransportError::Canceled),
        Err(_) => Err(TransportError::failure(
            stage,
            DoomerboardReason::InternalFailed,
        )),
    }
}

struct RegisteredDoomerboardRead {
    begun: bool,
    cancellation: Arc<DoomerboardReadCancellation>,
}

#[derive(Default)]
struct DoomerboardReadRegistry {
    completed: BTreeSet<String>,
    completed_order: VecDeque<String>,
    reads: BTreeMap<String, RegisteredDoomerboardRead>,
}

impl DoomerboardReadRegistry {
    fn record_completed(&mut self, request_id: &str) {
        if self.completed.insert(request_id.to_owned()) {
            self.completed_order.push_back(request_id.to_owned());
        }
        while self.completed_order.len() > MAX_COMPLETED_READ_IDS {
            if let Some(expired) = self.completed_order.pop_front() {
                self.completed.remove(&expired);
            }
        }
    }
}

enum ConvexCall {
    Mutation {
        arguments: BTreeMap<String, Value>,
        function_name: &'static str,
    },
    Query {
        arguments: BTreeMap<String, Value>,
        function_name: &'static str,
    },
}

trait DoomerboardTransport: Send + Sync {
    fn computer_usage(&self, session: &Secret) -> Result<ComputerUsageViewV1, TransportError>;

    fn remove(&self, session: &Secret, touch_grass_id: &str) -> Result<(), TransportError>;

    fn add(
        &self,
        session: &Secret,
        touch_grass_id: &str,
    ) -> Result<AddTokenmaxxerStatusV1, TransportError>;

    fn read(
        &self,
        session: &Secret,
        query: DoomerboardQueryV1,
        cancellation: &DoomerboardReadCancellation,
    ) -> Result<Vec<DoomerboardRowV1>, TransportError>;
}

struct FetchedConvexToken {
    refresh_after_unix_seconds: i64,
    token: Zeroizing<String>,
}

trait ConvexTokenProvider: Send + Sync {
    fn fetch(
        &self,
        session: &Secret,
        now_unix_seconds: i64,
        cancellation: Option<&DoomerboardReadCancellation>,
    ) -> Result<FetchedConvexToken, TransportError>;
}

trait DoomerboardConnection: Send + Sync {
    fn authenticate(
        &self,
        token: Zeroizing<String>,
        cancellation: Option<&DoomerboardReadCancellation>,
    ) -> Result<(), TransportError>;
    fn call(
        &self,
        call: ConvexCall,
        cancellation: Option<&DoomerboardReadCancellation>,
    ) -> Result<FunctionResult, TransportError>;
}

trait DoomerboardConnectionFactory: Send + Sync {
    fn connect(
        &self,
        convex_url: &str,
        cancellation: Option<&DoomerboardReadCancellation>,
    ) -> Result<Arc<dyn DoomerboardConnection>, TransportError>;
}

#[derive(Clone)]
struct HttpConvexTokenProvider {
    auth_site_url: Option<&'static str>,
    client: reqwest::Client,
    runtime: Option<Arc<tokio::runtime::Runtime>>,
}

impl HttpConvexTokenProvider {
    fn endpoint(&self, path: &str) -> Result<String, TransportError> {
        let base = self.auth_site_url.ok_or(TransportError::failure(
            DoomerboardStage::TokenFetch,
            DoomerboardReason::InternalFailed,
        ))?;
        Ok(format!("{}{path}", base.trim_end_matches('/')))
    }
}

#[derive(Deserialize)]
struct ConvexJwtClaims {
    exp: i64,
}

fn convex_jwt_refresh_after(token: &str, now_unix_seconds: i64) -> i64 {
    let Some(payload) = token.split('.').nth(1) else {
        return now_unix_seconds;
    };
    let decoded = general_purpose::URL_SAFE_NO_PAD
        .decode(payload)
        .or_else(|_| general_purpose::URL_SAFE.decode(payload));
    let Ok(decoded) = decoded else {
        return now_unix_seconds;
    };
    serde_json::from_slice::<ConvexJwtClaims>(&decoded)
        .map(|claims| claims.exp.saturating_sub(JWT_REFRESH_MARGIN_SECONDS))
        .unwrap_or(now_unix_seconds)
}

impl ConvexTokenProvider for HttpConvexTokenProvider {
    fn fetch(
        &self,
        session: &Secret,
        now_unix_seconds: i64,
        cancellation: Option<&DoomerboardReadCancellation>,
    ) -> Result<FetchedConvexToken, TransportError> {
        let runtime = self.runtime.as_deref().ok_or(TransportError::failure(
            DoomerboardStage::TokenFetch,
            DoomerboardReason::InternalFailed,
        ))?;
        let endpoint = self.endpoint(CONVEX_TOKEN_PATH)?;
        let client = self.client.clone();
        let session = Zeroizing::new(session.expose().to_owned());
        run_abortable(
            runtime,
            cancellation,
            DoomerboardStage::TokenFetch,
            async move {
                let response = client
                    .get(endpoint)
                    .bearer_auth(session.as_str())
                    .send()
                    .await
                    .map_err(|error| {
                        TransportError::request(DoomerboardStage::TokenFetch, &error)
                    })?;
                if matches!(response.status().as_u16(), 401 | 403) {
                    return Err(TransportError::AuthorityRejected(
                        DoomerboardStage::TokenFetch,
                    ));
                }
                let mut response = response.error_for_status().map_err(|error| {
                    TransportError::request(DoomerboardStage::TokenFetch, &error)
                })?;
                let mut body = Zeroizing::new(Vec::with_capacity(MAX_TOKEN_RESPONSE_BYTES));
                while let Some(chunk) = response.chunk().await.map_err(|error| {
                    TransportError::request(DoomerboardStage::TokenFetch, &error)
                })? {
                    if body.len().saturating_add(chunk.len()) > MAX_TOKEN_RESPONSE_BYTES {
                        return Err(TransportError::failure(
                            DoomerboardStage::TokenFetch,
                            DoomerboardReason::InvalidResponse,
                        ));
                    }
                    body.extend_from_slice(&chunk);
                }
                let response: ConvexTokenResponse = serde_json::from_slice(body.as_slice())
                    .map_err(|_| {
                        TransportError::failure(
                            DoomerboardStage::TokenFetch,
                            DoomerboardReason::InvalidResponse,
                        )
                    })?;
                if response.token.is_empty() || response.token.len() > MAX_JWT_BYTES {
                    return Err(TransportError::failure(
                        DoomerboardStage::TokenFetch,
                        DoomerboardReason::InvalidResponse,
                    ));
                }
                let token = Zeroizing::new(response.token);
                Ok(FetchedConvexToken {
                    refresh_after_unix_seconds: convex_jwt_refresh_after(
                        token.as_str(),
                        now_unix_seconds,
                    ),
                    token,
                })
            },
        )
    }
}

struct ReusableDoomerboardConnection {
    client: Mutex<ConvexClient>,
    runtime: Arc<tokio::runtime::Runtime>,
}

impl DoomerboardConnection for ReusableDoomerboardConnection {
    fn authenticate(
        &self,
        token: Zeroizing<String>,
        cancellation: Option<&DoomerboardReadCancellation>,
    ) -> Result<(), TransportError> {
        if cancellation.is_some_and(DoomerboardReadCancellation::is_canceled) {
            return Err(TransportError::Canceled);
        }
        let mut client = self.client.lock().map_err(|_| {
            TransportError::failure(
                DoomerboardStage::Connection,
                DoomerboardReason::InternalFailed,
            )
        })?;
        if cancellation.is_some_and(DoomerboardReadCancellation::is_canceled) {
            return Err(TransportError::Canceled);
        }
        self.runtime
            .block_on(client.set_auth(Some(token.as_str().to_owned())));
        if cancellation.is_some_and(DoomerboardReadCancellation::is_canceled) {
            Err(TransportError::Canceled)
        } else {
            Ok(())
        }
    }

    fn call(
        &self,
        call: ConvexCall,
        cancellation: Option<&DoomerboardReadCancellation>,
    ) -> Result<FunctionResult, TransportError> {
        let mut client = self
            .client
            .lock()
            .map_err(|_| {
                TransportError::failure(
                    DoomerboardStage::Connection,
                    DoomerboardReason::InternalFailed,
                )
            })?
            .clone();
        run_abortable(
            self.runtime.as_ref(),
            cancellation,
            DoomerboardStage::Request,
            async move {
                tokio::time::timeout(CONVEX_CALL_TIMEOUT, async move {
                    let result = match call {
                        ConvexCall::Mutation {
                            arguments,
                            function_name,
                        } => client.mutation(function_name, arguments).await,
                        ConvexCall::Query {
                            arguments,
                            function_name,
                        } => client.query(function_name, arguments).await,
                    };
                    result.map_err(|_| {
                        TransportError::failure(
                            DoomerboardStage::Request,
                            DoomerboardReason::RequestFailed,
                        )
                    })
                })
                .await
                .map_err(|_| {
                    TransportError::failure(
                        DoomerboardStage::Request,
                        DoomerboardReason::DeadlineExceeded,
                    )
                })?
            },
        )
    }
}

struct ReusableDoomerboardConnectionFactory {
    runtime: Option<Arc<tokio::runtime::Runtime>>,
}

impl DoomerboardConnectionFactory for ReusableDoomerboardConnectionFactory {
    fn connect(
        &self,
        convex_url: &str,
        cancellation: Option<&DoomerboardReadCancellation>,
    ) -> Result<Arc<dyn DoomerboardConnection>, TransportError> {
        let runtime = self.runtime.clone().ok_or(TransportError::failure(
            DoomerboardStage::Connection,
            DoomerboardReason::InternalFailed,
        ))?;
        let connection_runtime = runtime.clone();
        let convex_url = convex_url.to_owned();
        run_abortable(
            runtime.as_ref(),
            cancellation,
            DoomerboardStage::Connection,
            async move {
                let client = tokio::time::timeout(
                    CONVEX_CALL_TIMEOUT,
                    ConvexClient::new(convex_url.as_str()),
                )
                .await
                .map_err(|_| {
                    TransportError::failure(
                        DoomerboardStage::Connection,
                        DoomerboardReason::DeadlineExceeded,
                    )
                })?
                .map_err(|_| {
                    TransportError::failure(
                        DoomerboardStage::Connection,
                        DoomerboardReason::RequestFailed,
                    )
                })?;
                Ok(Arc::new(ReusableDoomerboardConnection {
                    client: Mutex::new(client),
                    runtime: connection_runtime,
                }) as Arc<dyn DoomerboardConnection>)
            },
        )
    }
}

struct CachedDoomerboardConnection {
    connection: Arc<dyn DoomerboardConnection>,
    refresh_after_unix_seconds: i64,
    session: Secret,
}

struct HttpDoomerboardTransport {
    connection: RwLock<Option<CachedDoomerboardConnection>>,
    connection_factory: Arc<dyn DoomerboardConnectionFactory>,
    convex_url: Option<&'static str>,
    now_unix_seconds: Arc<dyn Fn() -> i64 + Send + Sync>,
    token_provider: Arc<dyn ConvexTokenProvider>,
}

impl HttpDoomerboardTransport {
    fn new(
        convex_url: Option<&'static str>,
        token_provider: Arc<dyn ConvexTokenProvider>,
        connection_factory: Arc<dyn DoomerboardConnectionFactory>,
        now_unix_seconds: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Self {
        Self {
            connection: RwLock::new(None),
            connection_factory,
            convex_url,
            now_unix_seconds,
            token_provider,
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn from_build_configuration() -> Self {
        let runtime = tokio::runtime::Runtime::new().ok().map(Arc::new);
        Self::new(
            option_env!("CONVEX_URL").filter(|value| !value.is_empty()),
            Arc::new(HttpConvexTokenProvider {
                auth_site_url: option_env!("CONVEX_SITE_URL").filter(|value| !value.is_empty()),
                client: crate::native_async_https_client(),
                runtime: runtime.clone(),
            }),
            Arc::new(ReusableDoomerboardConnectionFactory { runtime }),
            Arc::new(|| OffsetDateTime::now_utc().unix_timestamp()),
        )
    }

    fn connection_read(
        &self,
        cancellation: Option<&DoomerboardReadCancellation>,
    ) -> Result<RwLockReadGuard<'_, Option<CachedDoomerboardConnection>>, TransportError> {
        let Some(cancellation) = cancellation else {
            return self.connection.read().map_err(|_| {
                TransportError::failure(
                    DoomerboardStage::Connection,
                    DoomerboardReason::InternalFailed,
                )
            });
        };
        let deadline = Instant::now() + CONVEX_CALL_TIMEOUT;
        loop {
            if cancellation.is_canceled() {
                return Err(TransportError::Canceled);
            }
            match self.connection.try_read() {
                Ok(cached) => return Ok(cached),
                Err(TryLockError::Poisoned(_)) => {
                    return Err(TransportError::failure(
                        DoomerboardStage::Connection,
                        DoomerboardReason::InternalFailed,
                    ));
                }
                Err(TryLockError::WouldBlock) => {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        return Err(TransportError::failure(
                            DoomerboardStage::Connection,
                            DoomerboardReason::DeadlineExceeded,
                        ));
                    }
                    std::thread::park_timeout(remaining.min(READ_CANCELLATION_POLL_INTERVAL));
                }
            }
        }
    }

    fn connection_write(
        &self,
        cancellation: Option<&DoomerboardReadCancellation>,
    ) -> Result<RwLockWriteGuard<'_, Option<CachedDoomerboardConnection>>, TransportError> {
        let Some(cancellation) = cancellation else {
            return self.connection.write().map_err(|_| {
                TransportError::failure(
                    DoomerboardStage::Connection,
                    DoomerboardReason::InternalFailed,
                )
            });
        };
        let deadline = Instant::now() + CONVEX_CALL_TIMEOUT;
        loop {
            if cancellation.is_canceled() {
                return Err(TransportError::Canceled);
            }
            match self.connection.try_write() {
                Ok(cached) => return Ok(cached),
                Err(TryLockError::Poisoned(_)) => {
                    return Err(TransportError::failure(
                        DoomerboardStage::Connection,
                        DoomerboardReason::InternalFailed,
                    ));
                }
                Err(TryLockError::WouldBlock) => {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        return Err(TransportError::failure(
                            DoomerboardStage::Connection,
                            DoomerboardReason::DeadlineExceeded,
                        ));
                    }
                    std::thread::park_timeout(remaining.min(READ_CANCELLATION_POLL_INTERVAL));
                }
            }
        }
    }

    fn can_reuse(
        cached: &CachedDoomerboardConnection,
        session: &Secret,
        now_unix_seconds: i64,
    ) -> bool {
        cached.session.expose() == session.expose()
            && now_unix_seconds < cached.refresh_after_unix_seconds
    }

    fn failed_read_needs_connection_replacement(
        result: &Result<FunctionResult, TransportError>,
        cancellation: Option<&DoomerboardReadCancellation>,
    ) -> bool {
        cancellation.is_some_and(|cancellation| !cancellation.is_canceled())
            && matches!(
                result,
                Err(TransportError::Failure {
                    stage: DoomerboardStage::Request,
                    reason: DoomerboardReason::DeadlineExceeded | DoomerboardReason::RequestFailed,
                })
            )
    }

    fn discard_failed_read_connection(
        &self,
        connection: &Arc<dyn DoomerboardConnection>,
        result: &Result<FunctionResult, TransportError>,
        cancellation: Option<&DoomerboardReadCancellation>,
    ) {
        if !Self::failed_read_needs_connection_replacement(result, cancellation) {
            return;
        }
        let Ok(mut cached) = self.connection_write(cancellation) else {
            return;
        };
        if cached
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(&current.connection, connection))
        {
            *cached = None;
        }
    }

    fn authenticated_call(
        &self,
        session: &Secret,
        call: ConvexCall,
        cancellation: Option<&DoomerboardReadCancellation>,
    ) -> Result<FunctionResult, TransportError> {
        if cancellation.is_some_and(DoomerboardReadCancellation::is_canceled) {
            return Err(TransportError::Canceled);
        }
        let convex_url = self.convex_url.ok_or(TransportError::failure(
            DoomerboardStage::Connection,
            DoomerboardReason::InternalFailed,
        ))?;
        let now_unix_seconds = (self.now_unix_seconds)();
        {
            let cached = self.connection_read(cancellation)?;
            if cancellation.is_some_and(DoomerboardReadCancellation::is_canceled) {
                return Err(TransportError::Canceled);
            }
            if let Some(current) = cached.as_ref()
                && Self::can_reuse(current, session, now_unix_seconds)
            {
                let connection = current.connection.clone();
                let result = connection.call(call, cancellation);
                drop(cached);
                self.discard_failed_read_connection(&connection, &result, cancellation);
                return result;
            }
        }

        let mut cached = self.connection_write(cancellation)?;
        if cancellation.is_some_and(DoomerboardReadCancellation::is_canceled) {
            return Err(TransportError::Canceled);
        }
        if let Some(current) = cached.as_ref()
            && Self::can_reuse(current, session, now_unix_seconds)
        {
            let result = current.connection.call(call, cancellation);
            if Self::failed_read_needs_connection_replacement(&result, cancellation) {
                *cached = None;
            }
            return result;
        }

        let fetched = self
            .token_provider
            .fetch(session, now_unix_seconds, cancellation)?;
        if cancellation.is_some_and(DoomerboardReadCancellation::is_canceled) {
            return Err(TransportError::Canceled);
        }
        let connection = match cached.as_ref() {
            Some(current) => current.connection.clone(),
            None => self.connection_factory.connect(convex_url, cancellation)?,
        };
        if let Err(error) = connection.authenticate(fetched.token, cancellation) {
            *cached = None;
            return Err(error);
        }
        if cancellation.is_some_and(DoomerboardReadCancellation::is_canceled) {
            *cached = None;
            return Err(TransportError::Canceled);
        }
        *cached = Some(CachedDoomerboardConnection {
            connection: connection.clone(),
            refresh_after_unix_seconds: fetched.refresh_after_unix_seconds,
            session: session.clone(),
        });
        let result = connection.call(call, cancellation);
        if Self::failed_read_needs_connection_replacement(&result, cancellation) {
            *cached = None;
        }
        result
    }
}

fn parse_function_result<T>(
    result: FunctionResult,
    parse_value: impl FnOnce(Value) -> Result<T, TransportError>,
) -> Result<T, TransportError> {
    match result {
        FunctionResult::Value(value) => parse_value(value),
        FunctionResult::ConvexError(error) if is_exact_authority_rejection(&error.data) => {
            Err(TransportError::AuthorityRejected(DoomerboardStage::Request))
        }
        FunctionResult::ErrorMessage(_) | FunctionResult::ConvexError(_) => Err(
            TransportError::failure(DoomerboardStage::Request, DoomerboardReason::RequestFailed),
        ),
    }
}

impl DoomerboardTransport for HttpDoomerboardTransport {
    fn computer_usage(&self, session: &Secret) -> Result<ComputerUsageViewV1, TransportError> {
        computer_usage::read(self, session, OffsetDateTime::now_utc())
    }

    fn remove(&self, session: &Secret, touch_grass_id: &str) -> Result<(), TransportError> {
        let result = self.authenticated_call(
            session,
            ConvexCall::Mutation {
                arguments: add_tokenmaxxer_arguments(touch_grass_id),
                function_name: REMOVE_TOKENMAXXER_MUTATION,
            },
            None,
        )?;
        parse_function_result(result, |value| match value {
            Value::Null => Ok(()),
            _ => Err(TransportError::Unavailable),
        })
    }

    fn add(
        &self,
        session: &Secret,
        touch_grass_id: &str,
    ) -> Result<AddTokenmaxxerStatusV1, TransportError> {
        let result = self.authenticated_call(
            session,
            ConvexCall::Mutation {
                arguments: add_tokenmaxxer_arguments(touch_grass_id),
                function_name: ADD_TOKENMAXXER_MUTATION,
            },
            None,
        )?;
        parse_function_result(result, |value| {
            parse_add_tokenmaxxer_status(value).ok_or(TransportError::Unavailable)
        })
    }

    fn read(
        &self,
        session: &Secret,
        query: DoomerboardQueryV1,
        cancellation: &DoomerboardReadCancellation,
    ) -> Result<Vec<DoomerboardRowV1>, TransportError> {
        let result = self.authenticated_call(
            session,
            ConvexCall::Query {
                arguments: doomerboard_query_arguments(query, OffsetDateTime::now_utc()),
                function_name: doomerboard_query_name(query),
            },
            Some(cancellation),
        )?;
        parse_function_result(result, |value| {
            parse_selected_rows(query, value).map_err(|_| {
                TransportError::failure(
                    DoomerboardStage::Response,
                    DoomerboardReason::InvalidResponse,
                )
            })
        })
    }
}

fn doomerboard_query_name(query: DoomerboardQueryV1) -> &'static str {
    match query.audience {
        DoomerboardAudienceV1::Global => CURRENT_GLOBAL_QUERY,
        DoomerboardAudienceV1::Mine => CURRENT_MY_TOKENMAXXERS_QUERY,
    }
}

fn doomerboard_query_arguments(
    query: DoomerboardQueryV1,
    now: OffsetDateTime,
) -> BTreeMap<String, Value> {
    let mut arguments = BTreeMap::from([
        (
            "rankingDay".to_owned(),
            Value::String(now.date().to_string()),
        ),
        (
            "scope".to_owned(),
            Value::String(query.scope.as_str().to_owned()),
        ),
        (
            "windowDays".to_owned(),
            Value::Float64(f64::from(query.window_days)),
        ),
    ]);
    if query.audience == DoomerboardAudienceV1::Mine {
        arguments.insert("includeSelf".to_owned(), Value::Boolean(true));
    }
    arguments
}

fn add_tokenmaxxer_arguments(touch_grass_id: &str) -> BTreeMap<String, Value> {
    BTreeMap::from([(
        "touchGrassId".to_owned(),
        Value::String(touch_grass_id.to_owned()),
    )])
}

#[derive(Deserialize)]
struct ConvexTokenResponse {
    token: String,
}

#[derive(Clone)]
pub(crate) struct DoomerboardRuntime {
    coordinator: Arc<Mutex<ProfileCoordinator>>,
    online_gate: OnlineFeatureGate,
    read_registry: Arc<Mutex<DoomerboardReadRegistry>>,
    transport: Arc<dyn DoomerboardTransport>,
}

impl DoomerboardRuntime {
    fn new(
        coordinator: Arc<Mutex<ProfileCoordinator>>,
        transport: Arc<dyn DoomerboardTransport>,
        online_gate: OnlineFeatureGate,
    ) -> Self {
        Self {
            coordinator,
            online_gate,
            read_registry: Arc::new(Mutex::new(DoomerboardReadRegistry::default())),
            transport,
        }
    }

    pub(crate) fn begin_read(&self, request_id: &str) -> Result<(), ()> {
        if !valid_read_request_id(request_id) {
            return Err(());
        }
        let mut registry = self.read_registry.lock().map_err(|_| ())?;
        if registry.completed.contains(request_id) {
            return Err(());
        }
        match registry.reads.entry(request_id.to_owned()) {
            std::collections::btree_map::Entry::Occupied(mut entry) => {
                if entry.get().begun {
                    return Err(());
                }
                entry.get_mut().begun = true;
                Ok(())
            }
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(RegisteredDoomerboardRead {
                    begun: true,
                    cancellation: Arc::new(DoomerboardReadCancellation::default()),
                });
                Ok(())
            }
        }
    }

    pub(crate) fn cancel_read(&self, request_id: &str) {
        if !valid_read_request_id(request_id) {
            return;
        }
        let cancellation = {
            let Ok(mut registry) = self.read_registry.lock() else {
                return;
            };
            if registry.completed.contains(request_id) {
                return;
            }
            registry
                .reads
                .entry(request_id.to_owned())
                .or_insert_with(|| RegisteredDoomerboardRead {
                    begun: false,
                    cancellation: Arc::new(DoomerboardReadCancellation::default()),
                })
                .cancellation
                .clone()
        };
        cancellation.cancel();
    }

    pub(crate) fn abandon_read(&self, request_id: &str) {
        let cancellation = {
            let Ok(mut registry) = self.read_registry.lock() else {
                return;
            };
            let cancellation = registry
                .reads
                .remove(request_id)
                .map(|read| read.cancellation);
            registry.record_completed(request_id);
            cancellation
        };
        if let Some(cancellation) = cancellation {
            cancellation.cancel();
        }
    }

    pub(crate) fn abandon_failed_read(
        &self,
        request_id: &str,
        query: DoomerboardQueryV1,
        elapsed: Duration,
        epoch: u64,
    ) {
        let report = self
            .read_cancellation(request_id)
            .is_some_and(|cancellation| !cancellation.is_canceled())
            && query.is_valid()
            && !self.online_gate.is_paused();
        self.abandon_read(request_id);
        if report {
            query.capture_failure(
                DoomerboardStage::Request,
                DoomerboardReason::InternalFailed,
                elapsed,
                epoch,
            );
        }
    }

    fn finish_read(&self, request_id: &str, cancellation: &Arc<DoomerboardReadCancellation>) {
        if let Ok(mut registry) = self.read_registry.lock()
            && registry
                .reads
                .get(request_id)
                .is_some_and(|current| Arc::ptr_eq(&current.cancellation, cancellation))
        {
            registry.reads.remove(request_id);
            registry.record_completed(request_id);
        }
    }

    fn read_cancellation(&self, request_id: &str) -> Option<Arc<DoomerboardReadCancellation>> {
        if !valid_read_request_id(request_id) {
            return None;
        }
        self.read_registry
            .lock()
            .ok()?
            .reads
            .get(request_id)
            .filter(|read| read.begun)
            .map(|read| read.cancellation.clone())
    }

    fn coordinator_lock(
        &self,
        cancellation: Option<&DoomerboardReadCancellation>,
    ) -> Result<MutexGuard<'_, ProfileCoordinator>, TransportError> {
        let Some(cancellation) = cancellation else {
            return self.coordinator.lock().map_err(|_| {
                TransportError::failure(
                    DoomerboardStage::CoordinatorWait,
                    DoomerboardReason::InternalFailed,
                )
            });
        };
        let deadline = Instant::now() + READ_COORDINATOR_WAIT_TIMEOUT;
        loop {
            if cancellation.is_canceled() {
                return Err(TransportError::Canceled);
            }
            match self.coordinator.try_lock() {
                Ok(coordinator) => return Ok(coordinator),
                Err(TryLockError::Poisoned(_)) => {
                    return Err(TransportError::failure(
                        DoomerboardStage::CoordinatorWait,
                        DoomerboardReason::InternalFailed,
                    ));
                }
                Err(TryLockError::WouldBlock) => {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        return Err(TransportError::failure(
                            DoomerboardStage::CoordinatorWait,
                            DoomerboardReason::DeadlineExceeded,
                        ));
                    }
                    std::thread::park_timeout(remaining.min(READ_CANCELLATION_POLL_INTERVAL));
                }
            }
        }
    }

    fn with_active_session_for<T>(
        &self,
        expected_touch_grass_id: &str,
        cancellation: Option<&DoomerboardReadCancellation>,
        operation: impl Fn(&Secret) -> Result<T, TransportError>,
    ) -> Result<T, TransportError> {
        let session = self
            .coordinator_lock(cancellation)?
            .active_sync_credentials_for(expected_touch_grass_id)
            .map_err(|error| {
                TransportError::failure(
                    DoomerboardStage::SessionCredentials,
                    if error.is_authority_rejected() {
                        DoomerboardReason::AuthorityRejected
                    } else {
                        DoomerboardReason::InternalFailed
                    },
                )
            })?
            .map(|credentials| credentials.session)
            .ok_or(TransportError::Unavailable)?;
        if cancellation.is_some_and(DoomerboardReadCancellation::is_canceled) {
            return Err(TransportError::Canceled);
        }
        match operation(&session) {
            Err(TransportError::AuthorityRejected(_)) => {
                let refreshed = self
                    .coordinator_lock(cancellation)?
                    .refresh_active_sync_session_for(&session, expected_touch_grass_id)
                    .map_err(|error| {
                        TransportError::failure(
                            DoomerboardStage::SessionRefresh,
                            if error.is_authority_rejected() {
                                DoomerboardReason::AuthorityRejected
                            } else {
                                DoomerboardReason::RequestFailed
                            },
                        )
                    })?
                    .ok_or(TransportError::Unavailable)?;
                if cancellation.is_some_and(DoomerboardReadCancellation::is_canceled) {
                    return Err(TransportError::Canceled);
                }
                operation(&refreshed)
            }
            result => result,
        }
    }

    pub(crate) fn read(
        &self,
        request_id: &str,
        expected_touch_grass_id: &str,
        query: DoomerboardQueryV1,
    ) -> DoomerboardViewV1 {
        let Some(cancellation) = self.read_cancellation(request_id) else {
            return DoomerboardViewV1::unavailable();
        };
        if self.online_gate.is_paused() || !query.is_valid() {
            self.finish_read(request_id, &cancellation);
            return DoomerboardViewV1::unavailable();
        }
        let started = Instant::now();
        let capture_epoch = diagnostics::capture_epoch();
        let result = self.with_active_session_for(
            expected_touch_grass_id,
            Some(cancellation.as_ref()),
            |session| self.transport.read(session, query, cancellation.as_ref()),
        );
        self.finish_read(request_id, &cancellation);
        match result {
            Ok(rows) => DoomerboardViewV1::ready(rows),
            Err(error) => {
                let failure = match error {
                    TransportError::AuthorityRejected(stage) => {
                        Some((stage, DoomerboardReason::AuthorityRejected))
                    }
                    TransportError::Failure { stage, reason } => Some((stage, reason)),
                    TransportError::Canceled | TransportError::Unavailable => None,
                };
                if !cancellation.is_canceled()
                    && let Some((stage, reason)) = failure
                {
                    query.capture_failure(stage, reason, started.elapsed(), capture_epoch);
                }
                DoomerboardViewV1::unavailable()
            }
        }
    }

    /// Reads the usage of each computer on the Profile. The panel shows the
    /// local records if this is unavailable, for example with an older server.
    pub(crate) fn computer_usage(&self, expected_touch_grass_id: &str) -> ComputerUsageViewV1 {
        if self.online_gate.is_paused() {
            return ComputerUsageViewV1::unavailable();
        }
        self.with_active_session_for(expected_touch_grass_id, None, |session| {
            self.transport.computer_usage(session)
        })
        .unwrap_or_else(|_| ComputerUsageViewV1::unavailable())
    }

    pub(crate) fn remove(&self, expected_touch_grass_id: &str, touch_grass_id: &str) -> bool {
        if !valid_touch_grass_id(touch_grass_id)
            || touch_grass_id == expected_touch_grass_id
            || self.online_gate.is_paused()
        {
            return false;
        }
        self.with_active_session_for(expected_touch_grass_id, None, |session| {
            self.transport.remove(session, touch_grass_id)
        })
        .is_ok()
    }

    pub(crate) fn add(
        &self,
        expected_touch_grass_id: &str,
        touch_grass_id: &str,
    ) -> AddTokenmaxxerOutcomeV1 {
        if !valid_touch_grass_id(touch_grass_id) {
            return AddTokenmaxxerOutcomeV1::new(AddTokenmaxxerStatusV1::Invalid);
        }
        if self.online_gate.is_paused() {
            return AddTokenmaxxerOutcomeV1::new(AddTokenmaxxerStatusV1::Unavailable);
        }
        let status = match self.with_active_session_for(expected_touch_grass_id, None, |session| {
            self.transport.add(session, touch_grass_id)
        }) {
            Ok(status) => status,
            Err(
                TransportError::AuthorityRejected(_)
                | TransportError::Canceled
                | TransportError::Failure { .. }
                | TransportError::Unavailable,
            ) => AddTokenmaxxerStatusV1::Unavailable,
        };
        AddTokenmaxxerOutcomeV1::new(status)
    }
}

fn valid_read_request_id(request_id: &str) -> bool {
    !request_id.is_empty()
        && request_id.len() <= MAX_READ_REQUEST_ID_BYTES
        && request_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) fn production_runtime(
    coordinator: Arc<Mutex<ProfileCoordinator>>,
    online_gate: OnlineFeatureGate,
) -> DoomerboardRuntime {
    DoomerboardRuntime::new(
        coordinator,
        Arc::new(HttpDoomerboardTransport::from_build_configuration()),
        online_gate,
    )
}

fn nonnegative_safe_integer(value: &Value) -> Option<u64> {
    match value {
        Value::Int64(value) => u64::try_from(*value)
            .ok()
            .filter(|value| *value <= MAX_SAFE_INTEGER),
        Value::Float64(value)
            if value.is_finite()
                && value.fract() == 0.0
                && (0.0..=MAX_SAFE_INTEGER as f64).contains(value) =>
        {
            Some(*value as u64)
        }
        _ => None,
    }
}

fn exact_keys<const N: usize>(object: &BTreeMap<String, Value>, expected: [&str; N]) -> bool {
    let expected = expected.into_iter().collect::<BTreeSet<_>>();
    object.len() == expected.len() && object.keys().all(|key| expected.contains(key.as_str()))
}

fn parse_add_tokenmaxxer_status(value: Value) -> Option<AddTokenmaxxerStatusV1> {
    let Value::Object(object) = value else {
        return None;
    };
    if !exact_keys(&object, ["status"]) {
        return None;
    }
    match object.get("status") {
        Some(Value::String(status)) if status == "added" => Some(AddTokenmaxxerStatusV1::Added),
        Some(Value::String(status)) if status == "already-added" => {
            Some(AddTokenmaxxerStatusV1::AlreadyAdded)
        }
        Some(Value::String(status)) if status == "invalid" => Some(AddTokenmaxxerStatusV1::Invalid),
        Some(Value::String(status)) if status == "limit-reached" => {
            Some(AddTokenmaxxerStatusV1::LimitReached)
        }
        Some(Value::String(status)) if status == "not-found" => {
            Some(AddTokenmaxxerStatusV1::NotFound)
        }
        Some(Value::String(status)) if status == "self" => {
            Some(AddTokenmaxxerStatusV1::SelfProfile)
        }
        _ => None,
    }
}

fn parse_cost(value: &Value) -> Option<(Option<f64>, Option<f64>)> {
    if matches!(value, Value::Null) {
        return Some((None, None));
    }
    let Value::Object(object) = value else {
        return None;
    };
    if !exact_keys(
        object,
        ["coveragePercent", "micros", "pricingBasis", "quality"],
    ) {
        return None;
    }
    let micros = object.get("micros").and_then(nonnegative_safe_integer)?;
    let coverage = match object.get("coveragePercent")? {
        Value::Null => None,
        Value::Float64(value) if (0.0..=100.0).contains(value) => Some(*value),
        Value::Int64(value) if (0..=100).contains(value) => Some(*value as f64),
        _ => return None,
    };
    Some((Some(micros as f64 / 1_000_000.0), coverage))
}

fn parse_row(value: Value) -> Option<DoomerboardRowV1> {
    let Value::Object(object) = value else {
        return None;
    };
    if !exact_keys(
        &object,
        [
            "apiEquivalentCost",
            "displayName",
            "rank",
            "tokenScore",
            "touchGrassId",
        ],
    ) {
        return None;
    }
    let display_name = match object.get("displayName") {
        Some(Value::String(value)) if (1..=40).contains(&value.chars().count()) => value.clone(),
        _ => return None,
    };
    let touch_grass_id = match object.get("touchGrassId") {
        Some(Value::String(value)) if valid_touch_grass_id(value) => value.clone(),
        _ => return None,
    };
    let rank = object.get("rank").and_then(nonnegative_safe_integer)?;
    if rank == 0 {
        return None;
    }
    let token_score = object
        .get("tokenScore")
        .and_then(nonnegative_safe_integer)?;
    if token_score == 0 {
        return None;
    }
    let (api_equivalent_cost_usd, api_equivalent_cost_coverage_percent) =
        parse_cost(object.get("apiEquivalentCost")?)?;
    Some(DoomerboardRowV1 {
        display_name,
        touch_grass_id,
        rank,
        token_score,
        api_equivalent_cost_usd,
        api_equivalent_cost_coverage_percent,
    })
}

fn valid_order(rows: &[DoomerboardRowV1]) -> bool {
    let mut identities = BTreeSet::new();
    for (index, row) in rows.iter().enumerate() {
        if !identities.insert(row.touch_grass_id.as_str()) {
            return false;
        }
        if row.rank != index as u64 + 1 {
            return false;
        }
        if index == 0 {
            continue;
        }
        let previous = &rows[index - 1];
        if row.token_score > previous.token_score
            || (row.token_score == previous.token_score
                && row.touch_grass_id <= previous.touch_grass_id)
        {
            return false;
        }
    }
    true
}

fn parse_rows(value: Value) -> Result<Vec<DoomerboardRowV1>, TransportError> {
    parse_rows_with_limit(value, MAX_ROWS)
}

fn parse_rows_with_limit(
    value: Value,
    limit: usize,
) -> Result<Vec<DoomerboardRowV1>, TransportError> {
    let Value::Array(values) = value else {
        return Err(TransportError::Unavailable);
    };
    if values.len() > limit {
        return Err(TransportError::Unavailable);
    }
    let rows = values
        .into_iter()
        .map(parse_row)
        .collect::<Option<Vec<_>>>()
        .ok_or(TransportError::Unavailable)?;
    valid_order(&rows)
        .then_some(rows)
        .ok_or(TransportError::Unavailable)
}

fn parse_selected_rows(
    query: DoomerboardQueryV1,
    value: Value,
) -> Result<Vec<DoomerboardRowV1>, TransportError> {
    if query.audience == DoomerboardAudienceV1::Global {
        return parse_rows(value);
    }
    let Value::Object(mut object) = value else {
        return Err(TransportError::Unavailable);
    };
    if !exact_keys(&object, ["rows", "savedTokenmaxxerCount"]) {
        return Err(TransportError::Unavailable);
    }
    let saved_tokenmaxxer_count = object
        .remove("savedTokenmaxxerCount")
        .as_ref()
        .and_then(nonnegative_safe_integer)
        .filter(|count| *count <= MAX_ROWS as u64)
        .ok_or(TransportError::Unavailable)?;
    let rows = parse_rows_with_limit(
        object.remove("rows").ok_or(TransportError::Unavailable)?,
        MAX_FRIEND_ROWS,
    )?;
    let max_rows = saved_tokenmaxxer_count + u64::from(saved_tokenmaxxer_count > 0);
    if rows.len() as u64 > max_rows || (saved_tokenmaxxer_count > 0 && rows.is_empty()) {
        Err(TransportError::Unavailable)
    } else {
        Ok(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[derive(Default)]
    struct CountingTransport {
        calls: AtomicUsize,
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    impl DoomerboardTransport for CountingTransport {
        fn computer_usage(&self, _session: &Secret) -> Result<ComputerUsageViewV1, TransportError> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            Ok(ComputerUsageViewV1::unavailable())
        }

        fn remove(&self, _session: &Secret, _touch_grass_id: &str) -> Result<(), TransportError> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }

        fn add(
            &self,
            _session: &Secret,
            _touch_grass_id: &str,
        ) -> Result<AddTokenmaxxerStatusV1, TransportError> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            Ok(AddTokenmaxxerStatusV1::Added)
        }

        fn read(
            &self,
            _session: &Secret,
            _query: DoomerboardQueryV1,
            _cancellation: &DoomerboardReadCancellation,
        ) -> Result<Vec<DoomerboardRowV1>, TransportError> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            Ok(Vec::new())
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[derive(Default)]
    struct CountingTokenProvider {
        calls: AtomicUsize,
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    impl ConvexTokenProvider for CountingTokenProvider {
        fn fetch(
            &self,
            _session: &Secret,
            _now_unix_seconds: i64,
            _cancellation: Option<&DoomerboardReadCancellation>,
        ) -> Result<FetchedConvexToken, TransportError> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            Ok(FetchedConvexToken {
                refresh_after_unix_seconds: 2_000,
                token: Zeroizing::new("test-jwt".to_owned()),
            })
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[derive(Default)]
    struct CountingConnection {
        authentications: AtomicUsize,
        call_tokens: Mutex<Vec<String>>,
        calls: AtomicUsize,
        cancel_after_authentication: AtomicBool,
        current_token: Mutex<Option<String>>,
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    impl DoomerboardConnection for CountingConnection {
        fn authenticate(
            &self,
            token: Zeroizing<String>,
            cancellation: Option<&DoomerboardReadCancellation>,
        ) -> Result<(), TransportError> {
            self.authentications.fetch_add(1, Ordering::Relaxed);
            *self
                .current_token
                .lock()
                .map_err(|_| TransportError::Unavailable)? = Some(token.as_str().to_owned());
            if self
                .cancel_after_authentication
                .swap(false, Ordering::Relaxed)
            {
                let cancellation = cancellation.ok_or(TransportError::Unavailable)?;
                cancellation.cancel();
                return Err(TransportError::Canceled);
            }
            Ok(())
        }

        fn call(
            &self,
            _call: ConvexCall,
            _cancellation: Option<&DoomerboardReadCancellation>,
        ) -> Result<FunctionResult, TransportError> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            let token = self
                .current_token
                .lock()
                .map_err(|_| TransportError::Unavailable)?
                .clone()
                .ok_or(TransportError::Unavailable)?;
            self.call_tokens
                .lock()
                .map_err(|_| TransportError::Unavailable)?
                .push(token);
            Ok(FunctionResult::Value(Value::Null))
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[derive(Default)]
    struct SessionTokenProvider;

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    impl ConvexTokenProvider for SessionTokenProvider {
        fn fetch(
            &self,
            session: &Secret,
            _now_unix_seconds: i64,
            _cancellation: Option<&DoomerboardReadCancellation>,
        ) -> Result<FetchedConvexToken, TransportError> {
            let token = match session.expose() {
                "session-a" => "token-a",
                "session-b" => "token-b",
                _ => return Err(TransportError::Unavailable),
            };
            Ok(FetchedConvexToken {
                refresh_after_unix_seconds: 2_000,
                token: Zeroizing::new(token.to_owned()),
            })
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    struct CountingConnectionFactory {
        calls: AtomicUsize,
        connection: Arc<CountingConnection>,
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    impl DoomerboardConnectionFactory for CountingConnectionFactory {
        fn connect(
            &self,
            _convex_url: &str,
            _cancellation: Option<&DoomerboardReadCancellation>,
        ) -> Result<Arc<dyn DoomerboardConnection>, TransportError> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            Ok(self.connection.clone())
        }
    }

    #[test]
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn reuses_one_authenticated_convex_connection_for_the_same_session() {
        let token_provider = Arc::new(CountingTokenProvider::default());
        let connection = Arc::new(CountingConnection::default());
        let connection_factory = Arc::new(CountingConnectionFactory {
            calls: AtomicUsize::new(0),
            connection: connection.clone(),
        });
        let transport = HttpDoomerboardTransport::new(
            Some("https://example.convex.cloud"),
            token_provider.clone(),
            connection_factory.clone(),
            Arc::new(|| 1_000),
        );
        let session = Secret::test_only();
        let call = || ConvexCall::Query {
            arguments: BTreeMap::new(),
            function_name: CURRENT_GLOBAL_QUERY,
        };

        transport
            .authenticated_call(&session, call(), None)
            .expect("first authenticated call");
        transport
            .authenticated_call(&session, call(), None)
            .expect("second authenticated call");

        assert_eq!(token_provider.calls.load(Ordering::Relaxed), 1);
        assert_eq!(connection_factory.calls.load(Ordering::Relaxed), 1);
        assert_eq!(connection.authentications.load(Ordering::Relaxed), 1);
        assert_eq!(connection.calls.load(Ordering::Relaxed), 2);
    }

    #[test]
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn later_read_recovers_after_the_cached_connection_request_deadline() {
        struct DeadlineConnection {
            calls: AtomicUsize,
            failed: bool,
            successful_calls_before_failure: usize,
        }

        impl DoomerboardConnection for DeadlineConnection {
            fn authenticate(
                &self,
                _token: Zeroizing<String>,
                _cancellation: Option<&DoomerboardReadCancellation>,
            ) -> Result<(), TransportError> {
                Ok(())
            }

            fn call(
                &self,
                _call: ConvexCall,
                _cancellation: Option<&DoomerboardReadCancellation>,
            ) -> Result<FunctionResult, TransportError> {
                if self.failed
                    && self.calls.fetch_add(1, Ordering::Relaxed)
                        >= self.successful_calls_before_failure
                {
                    Err(TransportError::failure(
                        DoomerboardStage::Request,
                        DoomerboardReason::DeadlineExceeded,
                    ))
                } else {
                    Ok(FunctionResult::Value(Value::Array(vec![row(
                        "TG-234567",
                        1,
                        500,
                    )])))
                }
            }
        }

        struct RecoveringConnectionFactory(AtomicUsize, usize);

        impl DoomerboardConnectionFactory for RecoveringConnectionFactory {
            fn connect(
                &self,
                _convex_url: &str,
                _cancellation: Option<&DoomerboardReadCancellation>,
            ) -> Result<Arc<dyn DoomerboardConnection>, TransportError> {
                Ok(Arc::new(DeadlineConnection {
                    calls: AtomicUsize::new(0),
                    failed: self.0.fetch_add(1, Ordering::Relaxed) == 0,
                    successful_calls_before_failure: self.1,
                }))
            }
        }

        for successful_calls_before_failure in [0, 1] {
            let (profile_key, coordinator) = crate::profile::ready_test_coordinator();
            let factory = Arc::new(RecoveringConnectionFactory(
                AtomicUsize::new(0),
                successful_calls_before_failure,
            ));
            let runtime = DoomerboardRuntime::new(
                Arc::new(Mutex::new(coordinator)),
                Arc::new(HttpDoomerboardTransport::new(
                    Some("https://example.convex.cloud"),
                    Arc::new(CountingTokenProvider::default()),
                    factory.clone(),
                    Arc::new(|| 1_000),
                )),
                OnlineFeatureGate::default(),
            );
            let selected = query(
                DoomerboardAudienceV1::Global,
                DoomerboardScopeV1::Combined,
                1,
            );
            let ready = DoomerboardViewV1::ready(
                parse_rows(Value::Array(vec![row("TG-234567", 1, 500)])).unwrap(),
            );
            if successful_calls_before_failure > 0 {
                runtime.begin_read("healthy-cached-read").unwrap();
                assert_eq!(
                    runtime.read("healthy-cached-read", &profile_key, selected),
                    ready
                );
            }
            runtime.begin_read("timed-out-connection-read").unwrap();
            assert_eq!(
                runtime.read("timed-out-connection-read", &profile_key, selected),
                DoomerboardViewV1::unavailable(),
            );
            runtime.begin_read("recovered-connection-read").unwrap();
            assert_eq!(
                runtime.read("recovered-connection-read", &profile_key, selected),
                ready,
                "a later read must recover through the healthy replacement connection",
            );
            assert_eq!(factory.0.load(Ordering::Relaxed), 2);
        }
    }

    #[test]
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn late_failed_read_does_not_discard_a_replacement_connection() {
        let connection = Arc::new(CountingConnection::default());
        let factory = Arc::new(CountingConnectionFactory {
            calls: AtomicUsize::new(0),
            connection,
        });
        let transport = HttpDoomerboardTransport::new(
            Some("https://example.convex.cloud"),
            Arc::new(CountingTokenProvider::default()),
            factory.clone(),
            Arc::new(|| 1_000),
        );
        let session = Secret::test_only();
        let cancellation = DoomerboardReadCancellation::default();
        let call = || ConvexCall::Query {
            arguments: BTreeMap::new(),
            function_name: CURRENT_GLOBAL_QUERY,
        };
        transport
            .authenticated_call(&session, call(), Some(&cancellation))
            .expect("authenticate the replacement connection");
        let failed_connection: Arc<dyn DoomerboardConnection> =
            Arc::new(CountingConnection::default());
        transport.discard_failed_read_connection(
            &failed_connection,
            &Err(TransportError::failure(
                DoomerboardStage::Request,
                DoomerboardReason::DeadlineExceeded,
            )),
            Some(&cancellation),
        );
        transport
            .authenticated_call(&session, call(), Some(&cancellation))
            .expect("keep the replacement connection after an older failure");
        assert_eq!(factory.calls.load(Ordering::Relaxed), 1);
    }

    #[test]
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn cancellation_authority_rejection_and_mutation_failures_keep_the_cached_connection() {
        let connection: Arc<dyn DoomerboardConnection> = Arc::new(CountingConnection::default());
        let canceled = DoomerboardReadCancellation::default();
        canceled.cancel();
        let active = DoomerboardReadCancellation::default();
        let deadline = || {
            TransportError::failure(
                DoomerboardStage::Request,
                DoomerboardReason::DeadlineExceeded,
            )
        };
        for (error, cancellation) in [
            (deadline(), Some(&canceled)),
            (TransportError::Canceled, Some(&active)),
            (
                TransportError::AuthorityRejected(DoomerboardStage::Request),
                Some(&active),
            ),
            (deadline(), None),
        ] {
            let session = Secret::test_only();
            let transport = HttpDoomerboardTransport::new(
                Some("https://example.convex.cloud"),
                Arc::new(CountingTokenProvider::default()),
                Arc::new(CountingConnectionFactory {
                    calls: AtomicUsize::new(0),
                    connection: Arc::new(CountingConnection::default()),
                }),
                Arc::new(|| 1_000),
            );
            *transport.connection.write().unwrap() = Some(CachedDoomerboardConnection {
                connection: connection.clone(),
                refresh_after_unix_seconds: 2_000,
                session: session.clone(),
            });
            transport.discard_failed_read_connection(&connection, &Err(error), cancellation);
            assert!(transport.connection.read().unwrap().is_some());
        }
    }

    #[test]
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn reauthenticates_the_reused_connection_when_the_session_changes() {
        let token_provider = Arc::new(CountingTokenProvider::default());
        let connection = Arc::new(CountingConnection::default());
        let connection_factory = Arc::new(CountingConnectionFactory {
            calls: AtomicUsize::new(0),
            connection: connection.clone(),
        });
        let transport = HttpDoomerboardTransport::new(
            Some("https://example.convex.cloud"),
            token_provider.clone(),
            connection_factory.clone(),
            Arc::new(|| 1_000),
        );
        let first_session = Secret::test_only();
        let replacement_session = Secret::new("replacement-session".to_owned());
        let call = || ConvexCall::Query {
            arguments: BTreeMap::new(),
            function_name: CURRENT_GLOBAL_QUERY,
        };

        transport
            .authenticated_call(&first_session, call(), None)
            .expect("first authenticated call");
        transport
            .authenticated_call(&replacement_session, call(), None)
            .expect("replacement authenticated call");

        assert_eq!(token_provider.calls.load(Ordering::Relaxed), 2);
        assert_eq!(connection_factory.calls.load(Ordering::Relaxed), 1);
        assert_eq!(connection.authentications.load(Ordering::Relaxed), 2);
        assert_eq!(connection.calls.load(Ordering::Relaxed), 2);
    }

    #[test]
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn canceled_authentication_cannot_reuse_another_profiles_authority() {
        let connection = Arc::new(CountingConnection::default());
        let connection_factory = Arc::new(CountingConnectionFactory {
            calls: AtomicUsize::new(0),
            connection: connection.clone(),
        });
        let transport = HttpDoomerboardTransport::new(
            Some("https://example.convex.cloud"),
            Arc::new(SessionTokenProvider),
            connection_factory,
            Arc::new(|| 1_000),
        );
        let first_session = Secret::new("session-a".to_owned());
        let canceled_session = Secret::new("session-b".to_owned());
        let call = || ConvexCall::Query {
            arguments: BTreeMap::new(),
            function_name: CURRENT_GLOBAL_QUERY,
        };

        transport
            .authenticated_call(&first_session, call(), None)
            .expect("first Profile call");
        connection
            .cancel_after_authentication
            .store(true, Ordering::Relaxed);
        let cancellation = DoomerboardReadCancellation::default();
        assert!(matches!(
            transport.authenticated_call(&canceled_session, call(), Some(&cancellation)),
            Err(TransportError::Canceled)
        ));
        transport
            .authenticated_call(&first_session, call(), None)
            .expect("restored Profile call");

        assert_eq!(
            connection
                .call_tokens
                .lock()
                .expect("recorded call tokens")
                .as_slice(),
            ["token-a", "token-a"]
        );
    }

    #[test]
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn refreshes_authentication_when_the_cached_jwt_reaches_its_margin() {
        let now = Arc::new(AtomicI64::new(1_000));
        let token_provider = Arc::new(CountingTokenProvider::default());
        let connection = Arc::new(CountingConnection::default());
        let connection_factory = Arc::new(CountingConnectionFactory {
            calls: AtomicUsize::new(0),
            connection: connection.clone(),
        });
        let transport = HttpDoomerboardTransport::new(
            Some("https://example.convex.cloud"),
            token_provider.clone(),
            connection_factory.clone(),
            {
                let now = now.clone();
                Arc::new(move || now.load(Ordering::Relaxed))
            },
        );
        let session = Secret::test_only();
        let call = || ConvexCall::Query {
            arguments: BTreeMap::new(),
            function_name: CURRENT_GLOBAL_QUERY,
        };

        transport
            .authenticated_call(&session, call(), None)
            .expect("first authenticated call");
        now.store(2_000, Ordering::Relaxed);
        transport
            .authenticated_call(&session, call(), None)
            .expect("refreshed authenticated call");

        assert_eq!(token_provider.calls.load(Ordering::Relaxed), 2);
        assert_eq!(connection_factory.calls.load(Ordering::Relaxed), 1);
        assert_eq!(connection.authentications.load(Ordering::Relaxed), 2);
        assert_eq!(connection.calls.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn reads_the_jwt_expiry_with_a_refresh_margin() {
        let payload = general_purpose::URL_SAFE_NO_PAD.encode(br#"{"exp":2060}"#);
        let token = format!("header.{payload}.signature");

        assert_eq!(convex_jwt_refresh_after(&token, 1_000), 2_000);
    }

    #[test]
    fn refreshes_immediately_when_the_jwt_expiry_is_not_valid() {
        assert_eq!(convex_jwt_refresh_after("not-a-jwt", 1_000), 1_000);
        assert_eq!(
            convex_jwt_refresh_after("header.not-base64.signature", 1_000),
            1_000
        );
    }

    fn cost(micros: i64) -> Value {
        Value::Object(BTreeMap::from([
            ("coveragePercent".to_owned(), Value::Null),
            ("micros".to_owned(), Value::Int64(micros)),
            (
                "pricingBasis".to_owned(),
                Value::String("approved-basis".to_owned()),
            ),
            ("quality".to_owned(), Value::String("reconciled".to_owned())),
        ]))
    }

    fn row(public_id: &str, rank: i64, score: i64) -> Value {
        Value::Object(BTreeMap::from([
            ("apiEquivalentCost".to_owned(), cost(12_500_000)),
            (
                "displayName".to_owned(),
                Value::String(format!("Tokenmaxxer {public_id}")),
            ),
            ("rank".to_owned(), Value::Int64(rank)),
            ("tokenScore".to_owned(), Value::Int64(score)),
            (
                "touchGrassId".to_owned(),
                Value::String(public_id.to_owned()),
            ),
        ]))
    }

    fn query(
        audience: DoomerboardAudienceV1,
        scope: DoomerboardScopeV1,
        window_days: u8,
    ) -> DoomerboardQueryV1 {
        DoomerboardQueryV1 {
            audience,
            scope,
            window_days,
        }
    }

    fn saved_rows(saved_tokenmaxxer_count: i64, rows: Vec<Value>) -> Value {
        Value::Object(BTreeMap::from([
            (
                "savedTokenmaxxerCount".to_owned(),
                Value::Int64(saved_tokenmaxxer_count),
            ),
            ("rows".to_owned(), Value::Array(rows)),
        ]))
    }

    fn add_outcome(status: &str) -> Value {
        Value::Object(BTreeMap::from([(
            "status".to_owned(),
            Value::String(status.to_owned()),
        )]))
    }

    #[test]
    fn accepts_only_bounded_add_tokenmaxxer_outcomes() {
        assert_eq!(
            parse_add_tokenmaxxer_status(add_outcome("added")),
            Some(AddTokenmaxxerStatusV1::Added)
        );
        assert_eq!(
            parse_add_tokenmaxxer_status(add_outcome("already-added")),
            Some(AddTokenmaxxerStatusV1::AlreadyAdded)
        );
        assert_eq!(
            parse_add_tokenmaxxer_status(add_outcome("invalid")),
            Some(AddTokenmaxxerStatusV1::Invalid)
        );
        assert_eq!(
            parse_add_tokenmaxxer_status(add_outcome("limit-reached")),
            Some(AddTokenmaxxerStatusV1::LimitReached)
        );
        assert_eq!(
            parse_add_tokenmaxxer_status(add_outcome("not-found")),
            Some(AddTokenmaxxerStatusV1::NotFound)
        );
        assert_eq!(
            parse_add_tokenmaxxer_status(add_outcome("self")),
            Some(AddTokenmaxxerStatusV1::SelfProfile)
        );

        let mut private_outcome = match add_outcome("added") {
            Value::Object(object) => object,
            _ => unreachable!(),
        };
        private_outcome.insert("session".to_owned(), Value::String("private".to_owned()));
        assert_eq!(
            parse_add_tokenmaxxer_status(Value::Object(private_outcome)),
            None
        );
    }

    #[test]
    fn keeps_modeled_public_price_coverage_bounded_and_optional() {
        let row_with = |value| {
            let Value::Object(mut entry) = row("TG-234567", 1, 500) else {
                unreachable!()
            };
            let Value::Object(price) = entry.get_mut("apiEquivalentCost").unwrap() else {
                unreachable!()
            };
            price.insert("quality".to_owned(), Value::String("modeled".to_owned()));
            price.insert("coveragePercent".to_owned(), value);
            parse_row(Value::Object(entry))
        };
        let parsed = row_with(Value::Float64(14.25)).unwrap();
        assert_eq!(parsed.api_equivalent_cost_usd, Some(12.5));
        assert_eq!(parsed.api_equivalent_cost_coverage_percent, Some(14.25));
        assert_eq!(
            row_with(Value::Null)
                .unwrap()
                .api_equivalent_cost_coverage_percent,
            None
        );
        assert_eq!(
            row_with(Value::Int64(100))
                .unwrap()
                .api_equivalent_cost_coverage_percent,
            Some(100.0)
        );
        for value in [
            Value::Float64(f64::NAN),
            Value::Float64(100.1),
            Value::Int64(-1),
            Value::Boolean(false),
        ] {
            assert!(row_with(value).is_none());
        }
    }

    #[test]
    fn accepts_only_ordered_bounded_public_rows() {
        let parsed = parse_rows(Value::Array(vec![
            row("TG-234567", 1, 500),
            row("TG-234568", 2, 500),
            row("TG-234569", 3, 400),
        ]))
        .expect("parse public board");
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0].api_equivalent_cost_usd, Some(12.5));
        assert_eq!(parsed[1].rank, 2);
        assert_eq!(parsed[2].rank, 3);
        assert_eq!(
            parse_rows(Value::Array(vec![row("TG-234567", 1, 0)])),
            Err(TransportError::Unavailable)
        );
    }

    #[test]
    fn both_boards_accept_distinct_ranks_for_equal_token_scores() {
        let rows = vec![
            row("TG-222222", 1, 100),
            row("TG-222223", 2, 100),
            row("TG-222224", 3, 80),
        ];
        let global = query(
            DoomerboardAudienceV1::Global,
            DoomerboardScopeV1::Combined,
            1,
        );
        let mine = query(DoomerboardAudienceV1::Mine, DoomerboardScopeV1::Combined, 1);
        let public = parse_selected_rows(global, Value::Array(rows.clone())).unwrap();
        let saved = parse_selected_rows(mine, saved_rows(2, rows)).unwrap();
        assert_eq!(public, saved);
        assert_eq!(
            saved.iter().map(|row| row.rank).collect::<Vec<_>>(),
            [1, 2, 3]
        );
    }

    #[test]
    fn selected_query_uses_the_native_utc_day_provider_and_period() {
        let now =
            OffsetDateTime::from_unix_timestamp(1_775_819_696).expect("valid fixture timestamp");
        let selected = query(DoomerboardAudienceV1::Mine, DoomerboardScopeV1::Claude, 30);
        assert_eq!(
            doomerboard_query_name(selected),
            CURRENT_MY_TOKENMAXXERS_QUERY
        );
        assert_eq!(
            doomerboard_query_arguments(selected, now),
            BTreeMap::from([
                ("includeSelf".to_owned(), Value::Boolean(true)),
                (
                    "rankingDay".to_owned(),
                    Value::String("2026-04-10".to_owned()),
                ),
                ("scope".to_owned(), Value::String("claude".to_owned()),),
                ("windowDays".to_owned(), Value::Float64(30.0)),
            ]),
        );
    }

    #[test]
    fn read_cancellation_aborts_registered_async_work() {
        let runtime = tokio::runtime::Runtime::new().expect("test runtime");
        let cancellation = DoomerboardReadCancellation::default();
        let task = runtime.spawn(async {
            tokio::time::sleep(Duration::from_secs(30)).await;
        });
        cancellation.register(task.abort_handle());

        cancellation.cancel();

        let error = runtime
            .block_on(task)
            .expect_err("canceled task must not complete");
        assert!(error.is_cancelled());
    }

    #[test]
    fn read_cancellation_interrupts_a_blocked_token_fetch() {
        use std::{net::TcpListener, sync::mpsc, thread, time::Duration};

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind token test server");
        let address = listener.local_addr().expect("read token test address");
        let (accepted_send, accepted_receive) = mpsc::sync_channel(1);
        let (release_send, release_receive) = mpsc::sync_channel(1);
        let server = thread::spawn(move || {
            let (_stream, _) = listener.accept().expect("accept token request");
            accepted_send.send(()).expect("report accepted request");
            release_receive
                .recv_timeout(Duration::from_secs(2))
                .expect("release token server");
        });

        let auth_site_url: &'static str = Box::leak(format!("http://{address}").into_boxed_str());
        let provider = HttpConvexTokenProvider {
            auth_site_url: Some(auth_site_url),
            client: crate::native_async_https_client(),
            runtime: Some(Arc::new(
                tokio::runtime::Runtime::new().expect("token test runtime"),
            )),
        };
        let cancellation = Arc::new(DoomerboardReadCancellation::default());
        let worker_cancellation = cancellation.clone();
        let (result_send, result_receive) = mpsc::sync_channel(1);
        let worker = thread::spawn(move || {
            let result = provider.fetch(
                &Secret::test_only(),
                1_000,
                Some(worker_cancellation.as_ref()),
            );
            result_send.send(result).expect("report fetch result");
        });

        accepted_receive
            .recv_timeout(Duration::from_secs(2))
            .expect("token request must start");
        cancellation.cancel();
        assert!(matches!(
            result_receive
                .recv_timeout(Duration::from_secs(1))
                .expect("canceled token fetch must return"),
            Err(TransportError::Canceled)
        ));

        release_send.send(()).expect("release token server");
        worker.join().expect("join token worker");
        server.join().expect("join token server");
    }

    #[test]
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn read_registry_preserves_early_cancellation_and_ignores_late_cancellation() {
        let transport = Arc::new(CountingTransport::default());
        let runtime = DoomerboardRuntime::new(
            Arc::new(Mutex::new(crate::profile::production_coordinator(
                crate::lifecycle::DesktopLifecycle::unavailable(),
            ))),
            transport.clone(),
            OnlineFeatureGate::default(),
        );

        runtime
            .begin_read("cancel-after-begin")
            .expect("begin read");
        runtime.cancel_read("cancel-after-begin");
        let cancellation = runtime
            .read_cancellation("cancel-after-begin")
            .expect("registered cancellation");
        assert!(cancellation.is_canceled());
        assert_eq!(
            runtime.read(
                "cancel-after-begin",
                "TG-234567",
                query(
                    DoomerboardAudienceV1::Global,
                    DoomerboardScopeV1::Combined,
                    1,
                ),
            ),
            DoomerboardViewV1::unavailable()
        );

        runtime.cancel_read("cancel-before-begin");
        runtime
            .begin_read("cancel-before-begin")
            .expect("begin pre-canceled read");
        let cancellation = runtime
            .read_cancellation("cancel-before-begin")
            .expect("pre-canceled registration");
        assert!(cancellation.is_canceled());
        assert_eq!(
            runtime.read(
                "cancel-before-begin",
                "TG-234567",
                query(
                    DoomerboardAudienceV1::Global,
                    DoomerboardScopeV1::Combined,
                    1,
                ),
            ),
            DoomerboardViewV1::unavailable()
        );

        runtime.cancel_read("cancel-before-begin");
        assert!(runtime.read_cancellation("cancel-before-begin").is_none());
        assert_eq!(transport.calls.load(Ordering::Relaxed), 0);
    }

    #[test]
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn canceled_read_returns_while_profile_work_holds_the_coordinator() {
        use std::{sync::mpsc, thread};

        let (profile_key, coordinator) = crate::profile::ready_test_coordinator();
        let coordinator = Arc::new(Mutex::new(coordinator));
        let runtime = DoomerboardRuntime::new(
            coordinator.clone(),
            Arc::new(CountingTransport::default()),
            OnlineFeatureGate::default(),
        );
        runtime.begin_read("profile-busy-read").expect("begin read");
        let profile_work = coordinator.lock().expect("hold Profile work");
        let worker_runtime = runtime.clone();
        let (started_send, started_receive) = mpsc::sync_channel(1);
        let (result_send, result_receive) = mpsc::sync_channel(1);
        let worker = thread::spawn(move || {
            started_send.send(()).expect("report read start");
            let view = worker_runtime.read(
                "profile-busy-read",
                &profile_key,
                query(
                    DoomerboardAudienceV1::Global,
                    DoomerboardScopeV1::Combined,
                    1,
                ),
            );
            result_send.send(view).expect("report read result");
        });

        started_receive
            .recv_timeout(Duration::from_secs(1))
            .expect("read worker starts");
        runtime.cancel_read("profile-busy-read");
        let completed = result_receive.recv_timeout(Duration::from_millis(100));
        drop(profile_work);
        worker.join().expect("join read worker");
        assert_eq!(
            completed.expect("canceled read must return while Profile work is busy"),
            DoomerboardViewV1::unavailable(),
        );
    }

    #[test]
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn profile_bound_read_rejects_another_profile_before_transport() {
        let (profile_key, coordinator) = crate::profile::ready_test_coordinator();
        let other_profile_key = if profile_key == "TG-234567" {
            "TG-234568"
        } else {
            "TG-234567"
        };
        let transport = Arc::new(CountingTransport::default());
        let runtime = DoomerboardRuntime::new(
            Arc::new(Mutex::new(coordinator)),
            transport.clone(),
            OnlineFeatureGate::default(),
        );
        let selected = query(DoomerboardAudienceV1::Mine, DoomerboardScopeV1::Combined, 1);

        runtime
            .begin_read("wrong-profile-read")
            .expect("begin read");
        assert_eq!(
            runtime.read("wrong-profile-read", other_profile_key, selected),
            DoomerboardViewV1::unavailable()
        );
        assert_eq!(transport.calls.load(Ordering::Relaxed), 0);

        runtime
            .begin_read("matching-profile-read")
            .expect("begin matching read");
        assert_eq!(
            runtime.read("matching-profile-read", &profile_key, selected),
            DoomerboardViewV1::ready(Vec::new())
        );
        assert_eq!(transport.calls.load(Ordering::Relaxed), 1);
    }

    #[test]
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn invalid_read_response_captures_only_fixed_selection_and_failure_fields() {
        use crate::diagnostics::{
            DoomerboardAudience, DoomerboardCode, DoomerboardContext, DoomerboardReason,
            DoomerboardScope, DoomerboardStage, DurationBand, Failure,
        };

        let (profile_key, coordinator) = crate::profile::ready_test_coordinator();
        let connection = Arc::new(CountingConnection::default());
        let transport = HttpDoomerboardTransport::new(
            Some("https://example.convex.cloud"),
            Arc::new(CountingTokenProvider::default()),
            Arc::new(CountingConnectionFactory {
                calls: AtomicUsize::new(0),
                connection,
            }),
            Arc::new(|| 1_000),
        );
        let runtime = DoomerboardRuntime::new(
            Arc::new(Mutex::new(coordinator)),
            Arc::new(transport),
            OnlineFeatureGate::default(),
        );
        runtime
            .begin_read("invalid-response-read")
            .expect("begin read");
        // CountingConnection returns null. A leaderboard must return public rows.
        let failures = crate::diagnostics::collect_failures_for_test(|| {
            assert_eq!(
                runtime.read(
                    "invalid-response-read",
                    &profile_key,
                    query(DoomerboardAudienceV1::Mine, DoomerboardScopeV1::Claude, 7),
                ),
                DoomerboardViewV1::unavailable(),
            );
        });
        assert_eq!(
            failures,
            vec![Failure::Doomerboard {
                code: DoomerboardCode::DoomerboardReadFailed,
                provider: None,
                context: DoomerboardContext {
                    audience: DoomerboardAudience::MyTokenmaxxers,
                    scope: DoomerboardScope::Claude,
                    window_days: 7,
                    stage: DoomerboardStage::Response,
                    reason: DoomerboardReason::InvalidResponse,
                    duration_band: DurationBand::Under1s,
                },
            }]
        );
    }

    #[test]
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn token_http_failures_keep_request_response_and_deadline_categories() {
        use std::{
            io::{Read, Write},
            net::TcpListener,
            thread,
        };

        for (status, body, delay, reason) in [
            (500, "{}", Duration::ZERO, DoomerboardReason::RequestFailed),
            (
                200,
                "invalid-json",
                Duration::ZERO,
                DoomerboardReason::InvalidResponse,
            ),
            (
                200,
                "{}",
                Duration::from_millis(150),
                DoomerboardReason::DeadlineExceeded,
            ),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind token server");
            let base: &'static str =
                Box::leak(format!("http://{}", listener.local_addr().unwrap()).into_boxed_str());
            let server = thread::spawn(move || {
                let (mut stream, _) = listener.accept().expect("accept token request");
                let mut request = [0; 4_096];
                let _ = stream.read(&mut request).expect("read token request");
                thread::sleep(delay);
                let response = format!(
                    "HTTP/1.1 {status} Test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
            });
            let (profile_key, coordinator) = crate::profile::ready_test_coordinator();
            let connection = Arc::new(CountingConnection::default());
            let transport = HttpDoomerboardTransport::new(
                Some("https://example.convex.cloud"),
                Arc::new(HttpConvexTokenProvider {
                    auth_site_url: Some(base),
                    client: reqwest::Client::builder()
                        .no_proxy()
                        .timeout(Duration::from_millis(100))
                        .build()
                        .unwrap(),
                    runtime: Some(Arc::new(tokio::runtime::Runtime::new().unwrap())),
                }),
                Arc::new(CountingConnectionFactory {
                    calls: AtomicUsize::new(0),
                    connection,
                }),
                Arc::new(|| 1_000),
            );
            let runtime = DoomerboardRuntime::new(
                Arc::new(Mutex::new(coordinator)),
                Arc::new(transport),
                OnlineFeatureGate::default(),
            );
            runtime.begin_read("failed-token-read").unwrap();
            let failures = diagnostics::collect_failures_for_test(|| {
                assert_eq!(
                    runtime.read(
                        "failed-token-read",
                        &profile_key,
                        query(
                            DoomerboardAudienceV1::Global,
                            DoomerboardScopeV1::Combined,
                            1
                        )
                    ),
                    DoomerboardViewV1::unavailable()
                );
            });
            assert!(
                matches!(failures.as_slice(), [Failure::Doomerboard { context, .. }] if context.stage == DoomerboardStage::TokenFetch && context.reason == reason)
            );
            server.join().expect("join token server");
        }
    }

    #[test]
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn normal_read_cancellation_profile_change_and_pause_are_quiet() {
        let (profile_key, coordinator) = crate::profile::ready_test_coordinator();
        let transport = Arc::new(CountingTransport::default());
        let runtime = DoomerboardRuntime::new(
            Arc::new(Mutex::new(coordinator)),
            transport.clone(),
            OnlineFeatureGate::default(),
        );
        let selected = query(
            DoomerboardAudienceV1::Global,
            DoomerboardScopeV1::Combined,
            1,
        );
        let other_profile_key = if profile_key == "TG-234567" {
            "TG-234568"
        } else {
            "TG-234567"
        };
        let failures = diagnostics::collect_failures_for_test(|| {
            runtime.begin_read("canceled-read").unwrap();
            runtime.cancel_read("canceled-read");
            assert_eq!(
                runtime.read("canceled-read", &profile_key, selected),
                DoomerboardViewV1::unavailable()
            );
            runtime.begin_read("changed-profile-read").unwrap();
            assert_eq!(
                runtime.read("changed-profile-read", other_profile_key, selected),
                DoomerboardViewV1::unavailable()
            );
            runtime.begin_read("invalid-selection-read").unwrap();
            assert_eq!(
                runtime.read(
                    "invalid-selection-read",
                    &profile_key,
                    query(
                        DoomerboardAudienceV1::Global,
                        DoomerboardScopeV1::Combined,
                        2
                    )
                ),
                DoomerboardViewV1::unavailable()
            );
            let paused = DoomerboardRuntime::new(
                runtime.coordinator.clone(),
                transport.clone(),
                OnlineFeatureGate::paused(),
            );
            assert_eq!(
                paused.computer_usage(&profile_key),
                ComputerUsageViewV1::unavailable()
            );
            paused.begin_read("paused-read").unwrap();
            assert_eq!(
                paused.read("paused-read", &profile_key, selected),
                DoomerboardViewV1::unavailable()
            );
        });
        assert!(failures.is_empty());
        assert_eq!(transport.calls.load(Ordering::Relaxed), 0);
    }

    #[test]
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn recovered_auth_rejection_is_quiet_and_terminal_rejection_is_reported() {
        struct RejectingTransport {
            calls: AtomicUsize,
            recover: bool,
        }
        impl DoomerboardTransport for RejectingTransport {
            fn computer_usage(&self, _: &Secret) -> Result<ComputerUsageViewV1, TransportError> {
                if self.calls.fetch_add(1, Ordering::Relaxed) > 0 && self.recover {
                    Ok(ComputerUsageViewV1::Ready {
                        contract_version: COMPUTER_USAGE_CONTRACT_VERSION,
                        computers: Vec::new(),
                        total: Vec::new(),
                    })
                } else {
                    Err(TransportError::AuthorityRejected(DoomerboardStage::Request))
                }
            }
            fn remove(&self, _: &Secret, _: &str) -> Result<(), TransportError> {
                unreachable!()
            }
            fn add(&self, _: &Secret, _: &str) -> Result<AddTokenmaxxerStatusV1, TransportError> {
                unreachable!()
            }
            fn read(
                &self,
                _: &Secret,
                _: DoomerboardQueryV1,
                _: &DoomerboardReadCancellation,
            ) -> Result<Vec<DoomerboardRowV1>, TransportError> {
                if self.calls.fetch_add(1, Ordering::Relaxed) > 0 && self.recover {
                    Ok(Vec::new())
                } else {
                    Err(TransportError::AuthorityRejected(DoomerboardStage::Request))
                }
            }
        }
        for recover in [true, false] {
            let (profile_key, coordinator) = crate::profile::ready_test_coordinator();
            let transport = Arc::new(RejectingTransport {
                calls: AtomicUsize::new(0),
                recover,
            });
            let runtime = DoomerboardRuntime::new(
                Arc::new(Mutex::new(coordinator)),
                transport.clone(),
                OnlineFeatureGate::default(),
            );
            runtime.begin_read("auth-retry-read").unwrap();
            let failures = diagnostics::collect_failures_for_test(|| {
                let result = runtime.read(
                    "auth-retry-read",
                    &profile_key,
                    query(DoomerboardAudienceV1::Global, DoomerboardScopeV1::Codex, 30),
                );
                assert_eq!(
                    result,
                    if recover {
                        DoomerboardViewV1::ready(Vec::new())
                    } else {
                        DoomerboardViewV1::unavailable()
                    }
                );
            });
            assert_eq!(transport.calls.load(Ordering::Relaxed), 2);
            // Usage by computer renews the session in the same way. The panel
            // falls back to local records, so a failure sends no report.
            transport.calls.store(0, Ordering::Relaxed);
            let usage_failures = diagnostics::collect_failures_for_test(|| {
                let usage = runtime.computer_usage(&profile_key);
                assert_eq!(usage != ComputerUsageViewV1::unavailable(), recover);
            });
            assert!(usage_failures.is_empty());
            assert_eq!(transport.calls.load(Ordering::Relaxed), 2);
            if recover {
                assert!(failures.is_empty());
            } else {
                assert!(
                    matches!(failures.as_slice(), [Failure::Doomerboard { context, .. }] if context.reason == DoomerboardReason::AuthorityRejected)
                );
            }
        }
    }

    #[test]
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn failed_native_worker_is_reported_once_and_canceled_worker_is_quiet() {
        let (_, coordinator) = crate::profile::ready_test_coordinator();
        let runtime = DoomerboardRuntime::new(
            Arc::new(Mutex::new(coordinator)),
            Arc::new(CountingTransport::default()),
            OnlineFeatureGate::default(),
        );
        let selected = query(
            DoomerboardAudienceV1::Global,
            DoomerboardScopeV1::Combined,
            1,
        );
        let failures = diagnostics::collect_failures_for_test(|| {
            runtime.begin_read("failed-worker").unwrap();
            runtime.abandon_failed_read(
                "failed-worker",
                selected,
                Duration::from_secs(2),
                diagnostics::capture_epoch(),
            );
            runtime.abandon_failed_read(
                "failed-worker",
                selected,
                Duration::from_secs(2),
                diagnostics::capture_epoch(),
            );
            runtime.begin_read("canceled-worker").unwrap();
            runtime.cancel_read("canceled-worker");
            runtime.abandon_failed_read(
                "canceled-worker",
                selected,
                Duration::from_secs(2),
                diagnostics::capture_epoch(),
            );
        });
        assert!(
            matches!(failures.as_slice(), [Failure::Doomerboard { context, .. }] if context.reason == DoomerboardReason::InternalFailed && context.duration_band == DurationBand::From1sTo5s)
        );
    }

    #[test]
    fn add_mutation_sends_only_the_public_touch_grass_id() {
        assert_eq!(
            add_tokenmaxxer_arguments("TG-234567"),
            BTreeMap::from([(
                "touchGrassId".to_owned(),
                Value::String("TG-234567".to_owned()),
            )])
        );
    }

    #[test]
    fn saved_profiles_without_current_scores_are_unavailable_not_empty() {
        let selected = query(DoomerboardAudienceV1::Mine, DoomerboardScopeV1::Combined, 1);
        assert_eq!(
            parse_selected_rows(selected, saved_rows(0, Vec::new())),
            Ok(Vec::new())
        );
        assert_eq!(
            parse_selected_rows(selected, saved_rows(1, Vec::new())),
            Err(TransportError::Unavailable)
        );
        assert_eq!(
            parse_selected_rows(selected, saved_rows(1, vec![row("TG-234567", 1, 500)]),)
                .expect("parse saved board")
                .len(),
            1
        );
        assert_eq!(
            parse_selected_rows(selected, saved_rows(2, vec![row("TG-234567", 1, 500)]),)
                .expect("omit an unscored saved Profile")
                .len(),
            1
        );
    }

    #[test]
    fn friends_allow_the_current_profile_in_addition_to_one_hundred_saved_profiles() {
        let selected = query(DoomerboardAudienceV1::Mine, DoomerboardScopeV1::Combined, 1);
        let alphabet = b"23456789ABCDEFGHJKLMNPQRSTUVWXYZ";
        let rows = (0..MAX_FRIEND_ROWS)
            .map(|index| {
                let id = format!(
                    "TG-2345{}{}",
                    alphabet[index / alphabet.len()] as char,
                    alphabet[index % alphabet.len()] as char,
                );
                row(&id, index as i64 + 1, 1_000 - index as i64)
            })
            .collect::<Vec<_>>();
        assert_eq!(
            parse_selected_rows(selected, saved_rows(100, rows.clone()))
                .expect("all friends and current Profile")
                .len(),
            101,
        );
        assert!(parse_rows(Value::Array(rows)).is_err());
        assert!(
            parse_selected_rows(selected, saved_rows(0, vec![row("TG-234567", 1, 500)])).is_err()
        );
        assert!(
            parse_selected_rows(
                selected,
                saved_rows(
                    1,
                    vec![
                        row("TG-234567", 1, 500),
                        row("TG-234568", 2, 400),
                        row("TG-234569", 3, 300),
                    ]
                )
            )
            .is_err()
        );
    }

    #[test]
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn remove_is_bound_to_the_current_profile_and_online_gate() {
        let (profile_key, coordinator) = crate::profile::ready_test_coordinator();
        let friend = if profile_key == "TG-234567" {
            "TG-234568"
        } else {
            "TG-234567"
        };
        let transport = Arc::new(CountingTransport::default());
        let coordinator = Arc::new(Mutex::new(coordinator));
        let runtime = DoomerboardRuntime::new(
            coordinator.clone(),
            transport.clone(),
            OnlineFeatureGate::default(),
        );
        assert!(!runtime.remove(&profile_key, "invalid"));
        assert!(!runtime.remove(&profile_key, &profile_key));
        assert!(!runtime.remove(friend, &profile_key));
        assert_eq!(transport.calls.load(Ordering::Relaxed), 0);
        assert!(runtime.remove(&profile_key, friend));
        assert_eq!(transport.calls.load(Ordering::Relaxed), 1);
        let paused =
            DoomerboardRuntime::new(coordinator, transport.clone(), OnlineFeatureGate::paused());
        assert!(!paused.remove(&profile_key, friend));
        assert_eq!(transport.calls.load(Ordering::Relaxed), 1);
    }

    #[test]
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn paused_online_gate_blocks_profile_and_transport_work() {
        let transport = Arc::new(CountingTransport::default());
        let runtime = DoomerboardRuntime::new(
            Arc::new(Mutex::new(crate::profile::production_coordinator(
                crate::lifecycle::DesktopLifecycle::unavailable(),
            ))),
            transport.clone(),
            OnlineFeatureGate::paused(),
        );

        assert_eq!(
            runtime.read(
                "paused-read",
                "TG-234567",
                query(
                    DoomerboardAudienceV1::Global,
                    DoomerboardScopeV1::Combined,
                    1,
                )
            ),
            DoomerboardViewV1::unavailable()
        );
        assert_eq!(transport.calls.load(Ordering::Relaxed), 0);
    }

    #[test]
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn add_validates_the_public_id_and_respects_the_online_gate() {
        let transport = Arc::new(CountingTransport::default());
        let coordinator = Arc::new(Mutex::new(crate::profile::production_coordinator(
            crate::lifecycle::DesktopLifecycle::unavailable(),
        )));
        let runtime = DoomerboardRuntime::new(
            Arc::clone(&coordinator),
            transport.clone(),
            OnlineFeatureGate::default(),
        );

        assert_eq!(
            runtime.add("TG-234567", "private-input"),
            AddTokenmaxxerOutcomeV1::new(AddTokenmaxxerStatusV1::Invalid)
        );
        let paused =
            DoomerboardRuntime::new(coordinator, transport.clone(), OnlineFeatureGate::paused());
        assert_eq!(
            paused.add("TG-234567", "TG-234568"),
            AddTokenmaxxerOutcomeV1::new(AddTokenmaxxerStatusV1::Unavailable)
        );
        assert_eq!(transport.calls.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn rejects_private_fields_malformed_ranks_and_oversized_rows() {
        let mut private_row = match row("TG-234567", 1, 500) {
            Value::Object(object) => object,
            _ => unreachable!(),
        };
        private_row.insert(
            "providerMessageId".to_owned(),
            Value::String("private".to_owned()),
        );
        assert_eq!(
            parse_rows(Value::Array(vec![Value::Object(private_row)])),
            Err(TransportError::Unavailable)
        );
        assert_eq!(
            parse_rows(Value::Array(vec![
                row("TG-234568", 1, 500),
                row("TG-234567", 2, 500),
            ])),
            Err(TransportError::Unavailable)
        );
        assert_eq!(
            parse_rows(Value::Array(vec![
                row("TG-234567", 1, 500),
                row("TG-234568", 1, 500),
            ])),
            Err(TransportError::Unavailable)
        );
        assert_eq!(
            parse_rows(Value::Array(
                (0..=MAX_ROWS).map(|_| row("TG-234567", 1, 500)).collect(),
            )),
            Err(TransportError::Unavailable)
        );
    }

    #[test]
    fn rejects_private_cost_material() {
        let mut hostile = match row("TG-234567", 1, 500) {
            Value::Object(object) => object,
            _ => unreachable!(),
        };
        let mut hostile_cost = match hostile.remove("apiEquivalentCost") {
            Some(Value::Object(object)) => object,
            _ => unreachable!(),
        };
        hostile_cost.insert(
            "privatePath".to_owned(),
            Value::String("/private".to_owned()),
        );
        hostile.insert("apiEquivalentCost".to_owned(), Value::Object(hostile_cost));
        assert_eq!(
            parse_rows(Value::Array(vec![Value::Object(hostile)])),
            Err(TransportError::Unavailable)
        );
    }
}
