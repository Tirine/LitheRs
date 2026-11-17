use {
    crate::{
        config::Config,
        router::{Deployment, RouteError, Router},
    },
    axum::{
        Json,
        body::Body,
        extract::State,
        http::{HeaderMap, HeaderValue, StatusCode, header},
        response::{IntoResponse, Response},
    },
    futures::{Stream, StreamExt},
    serde_json::{Value, json},
    std::{
        collections::{HashMap, hash_map::DefaultHasher},
        hash::{Hash, Hasher},
        pin::Pin,
        sync::{
            Arc,
            atomic::{AtomicU64, Ordering},
        },
        task::{Context, Poll},
        time::{Duration, Instant},
    },
    tokio::{
        sync::{Mutex, OwnedSemaphorePermit, Semaphore},
        task::AbortHandle,
    },
    tokio_stream::wrappers::ReceiverStream,
    tracing::Instrument,
};

static REQ_COUNTER: AtomicU64 = AtomicU64::new(0);
const DEDUP_RESPONSE_CAP: usize = 1 << 23;
const DEDUP_CACHE_TTL: Duration = Duration::from_secs(30);
const ADMIN_DASHBOARD_HTML: &str = include_str!("../admin.html");

/// Short per-request id for correlating log lines across hops.
fn new_request_id() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let n = REQ_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{secs:x}-{n:x}")
}

pub struct AppState {
    /// Active router. Wrapped in a lock so a config hot-reload can swap it
    /// atomically; per-request code clones the `Arc` once and uses a stable
    /// router for the whole request, so in-flight requests are never dropped.
    pub router:                Arc<std::sync::RwLock<Arc<Router>>>,
    pub http:                  reqwest::Client,
    pub config:                std::sync::RwLock<Config>,
    /// Tool-call `id` -> Gemini `thought_signature`, captured from upstream
    /// responses and re-injected into echoed function calls (the relay).
    /// Bounded, oldest-evicted cache (see `sigcache::SignatureCache`).
    pub signatures:            Arc<std::sync::Mutex<crate::sigcache::SignatureCache>>,
    /// Global chat-request limit. The permit remains held until the response
    /// body finishes or the client disconnects.
    pub active_requests:       Arc<Semaphore>,
    /// Coalesces exact duplicate chat request bodies and retains one bounded
    /// recent response for short client retry loops.
    pub deduplicated_requests: Arc<DeduplicatedRequests>,
    /// Abort handles for in-flight SSE upstream forwarders. Graceful shutdown
    /// aborts these after a short grace period so a single Ctrl+C drains
    /// within a bounded time instead of waiting for providers to finish.
    pub inflight_sse:          Arc<InflightSseRegistry>,
}

impl AppState {
    /// The currently active router.
    pub fn router(&self) -> Arc<Router> { self.router.read().unwrap().clone() }

    /// The currently active top-level config. Hot-reload swaps the whole
    /// config; per-request fields are read through this snapshot.
    pub fn cfg(&self) -> std::sync::RwLockReadGuard<'_, Config> {
        self.config.read().expect("config lock poisoned")
    }
}

/// Registry of abort handles for in-flight SSE upstream forwarders.
#[derive(Default)]
pub struct InflightSseRegistry {
    handles: std::sync::Mutex<Vec<AbortHandle>>,
}

#[derive(Default)]
pub struct DeduplicatedRequests {
    state: std::sync::Mutex<DeduplicatedRequestsState>,
}

#[derive(Default)]
struct DeduplicatedRequestsState {
    running: HashMap<Arc<Vec<u8>>, Arc<DeduplicatedCall>>,
    recent:  Option<(Arc<Vec<u8>>, Arc<DeduplicatedCall>, Instant)>,
}

struct DeduplicatedCall {
    state:   std::sync::Mutex<DeduplicatedCallState>,
    changed: tokio::sync::watch::Sender<bool>,
}

enum DeduplicatedCallState {
    Running,
    Complete(CachedResponse),
    Unshareable,
}

#[derive(Clone)]
struct CachedResponse {
    status:  StatusCode,
    version: axum::http::Version,
    headers: HeaderMap,
    body:    axum::body::Bytes,
}

enum DedupClaim {
    Leader(DedupLeader),
    Existing(Arc<DeduplicatedCall>),
}

struct DedupLeader {
    registry: Arc<DeduplicatedRequests>,
    key:      Option<Arc<Vec<u8>>>,
    call:     Arc<DeduplicatedCall>,
}

impl DeduplicatedRequests {
    fn claim(self: &Arc<Self>, key: Arc<Vec<u8>>) -> DedupClaim {
        let mut state = self.state.lock().unwrap();
        if state
            .recent
            .as_ref()
            .is_some_and(|(_, _, completed_at)| completed_at.elapsed() >= DEDUP_CACHE_TTL)
        {
            state.recent = None;
        }
        if let Some((recent_key, call, _)) = &state.recent
            && recent_key == &key
        {
            return DedupClaim::Existing(call.clone());
        }
        if let Some(call) = state.running.get(&key) {
            return DedupClaim::Existing(call.clone());
        }

        let call = Arc::new(DeduplicatedCall {
            state:   std::sync::Mutex::new(DeduplicatedCallState::Running),
            changed: tokio::sync::watch::channel(false).0,
        });
        state.running.insert(key.clone(), call.clone());
        DedupClaim::Leader(DedupLeader {
            registry: self.clone(),
            key: Some(key),
            call,
        })
    }

    fn complete(&self, key: Arc<Vec<u8>>, call: Arc<DeduplicatedCall>, response: CachedResponse) {
        *call.state.lock().unwrap() = DeduplicatedCallState::Complete(response);
        call.changed.send_replace(true);
        let mut state = self.state.lock().unwrap();
        state.running.remove(&key);
        state.recent = Some((key, call, Instant::now()));
    }

    fn unshareable(&self, key: &Arc<Vec<u8>>, call: &Arc<DeduplicatedCall>) {
        *call.state.lock().unwrap() = DeduplicatedCallState::Unshareable;
        call.changed.send_replace(true);
        let mut state = self.state.lock().unwrap();
        if state
            .running
            .get(key)
            .is_some_and(|running| Arc::ptr_eq(running, call))
        {
            state.running.remove(key);
        }
    }
}

impl DeduplicatedCall {
    async fn response(&self) -> Option<CachedResponse> {
        let mut changed = self.changed.subscribe();
        loop {
            let result = {
                match &*self.state.lock().unwrap() {
                    DeduplicatedCallState::Running => None,
                    DeduplicatedCallState::Complete(response) => Some(Some(response.clone())),
                    DeduplicatedCallState::Unshareable => Some(None),
                }
            };
            if let Some(result) = result {
                return result;
            }
            if changed.changed().await.is_err() {
                return None;
            }
        }
    }
}

impl Drop for DedupLeader {
    fn drop(&mut self) {
        if let Some(key) = self.key.take() {
            self.registry.unshareable(&key, &self.call);
        }
    }
}

impl DedupLeader {
    fn capture_response(mut self, response: Response, permit: OwnedSemaphorePermit) -> Response {
        let key = self.key.take().expect("leader key is present");
        let (parts, body) = response.into_parts();
        let shareable = parts.status.is_success();
        if !shareable {
            self.registry.unshareable(&key, &self.call);
        }
        let stream = DeduplicatedResponseStream {
            inner: Box::pin(body.into_data_stream()),
            registry: self.registry.clone(),
            key,
            call: self.call.clone(),
            status: parts.status,
            version: parts.version,
            headers: parts.headers.clone(),
            captured: Vec::new(),
            shareable,
            permit: Some(permit),
        };
        Response::from_parts(parts, Body::from_stream(stream))
    }
}

struct DeduplicatedResponseStream {
    inner:     Pin<Box<dyn Stream<Item = Result<axum::body::Bytes, axum::Error>> + Send>>,
    registry:  Arc<DeduplicatedRequests>,
    key:       Arc<Vec<u8>>,
    call:      Arc<DeduplicatedCall>,
    status:    StatusCode,
    version:   axum::http::Version,
    headers:   HeaderMap,
    captured:  Vec<u8>,
    shareable: bool,
    permit:    Option<OwnedSemaphorePermit>,
}

impl Stream for DeduplicatedResponseStream {
    type Item = Result<axum::body::Bytes, axum::Error>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        match this.inner.as_mut().poll_next(cx) {
            Poll::Ready(Some(Ok(chunk))) => {
                if this.shareable {
                    if this.captured.len().saturating_add(chunk.len()) <= DEDUP_RESPONSE_CAP {
                        this.captured.extend_from_slice(&chunk);
                    } else {
                        this.shareable = false;
                        this.registry.unshareable(&this.key, &this.call);
                    }
                }
                Poll::Ready(Some(Ok(chunk)))
            },
            Poll::Ready(Some(Err(error))) => {
                if this.shareable {
                    this.shareable = false;
                    this.registry.unshareable(&this.key, &this.call);
                }
                Poll::Ready(Some(Err(error)))
            },
            Poll::Ready(None) => {
                if this.shareable {
                    this.registry.complete(
                        this.key.clone(),
                        this.call.clone(),
                        CachedResponse {
                            status:  this.status,
                            version: this.version,
                            headers: this.headers.clone(),
                            body:    axum::body::Bytes::from(std::mem::take(&mut this.captured)),
                        },
                    );
                    this.shareable = false;
                }
                this.permit.take();
                Poll::Ready(None)
            },
            Poll::Pending => Poll::Pending,
        }
    }
}

impl Drop for DeduplicatedResponseStream {
    fn drop(&mut self) {
        if self.shareable {
            self.registry.unshareable(&self.key, &self.call);
        }
    }
}

fn cached_response(response: CachedResponse) -> Response {
    let mut output = Response::new(Body::from(response.body));
    *output.status_mut() = response.status;
    *output.version_mut() = response.version;
    *output.headers_mut() = response.headers;
    output
}

impl InflightSseRegistry {
    /// Track a forwarder so shutdown can abort it.
    pub fn register(&self, handle: AbortHandle) { self.handles.lock().unwrap().push(handle); }

    /// Forget a forwarder once it has finished on its own.
    pub fn unregister(&self, handle: &AbortHandle) {
        self.handles
            .lock()
            .unwrap()
            .retain(|h| h.id() != handle.id());
    }

    /// Abort every tracked forwarder, returning how many were aborted.
    pub fn abort_all(&self) -> usize {
        let handles = std::mem::take(&mut *self.handles.lock().unwrap());
        let n = handles.len();
        for handle in handles {
            handle.abort();
        }
        n
    }
}

/// Wraps the channel receiver feeding axum's SSE body. When the body is
/// dropped (client disconnected, or the response finished) it flags the
/// forwarder so the upstream stream is cancelled even while it is idle
/// between chunks.
struct ClientGoneStream {
    inner:       ReceiverStream<Result<axum::body::Bytes, axum::Error>>,
    client_gone: tokio::sync::watch::Sender<bool>,
}

impl Drop for ClientGoneStream {
    fn drop(&mut self) { let _ = self.client_gone.send(true); }
}

impl Stream for ClientGoneStream {
    type Item = Result<axum::body::Bytes, axum::Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        Pin::new(&mut self.inner).poll_next(cx)
    }
}

#[derive(Clone)]
pub struct SharedState(pub Arc<AppState>);

/// Rough token estimate for a chat request: prompt chars/4 + output reserve.
fn estimate_tokens(body: &Value) -> u64 {
    let mut chars = 0usize;
    if let Some(messages) = body.get("messages").and_then(|m| m.as_array()) {
        for msg in messages {
            if let Some(content) = msg.get("content") {
                match content {
                    Value::String(s) => chars += s.len(),
                    Value::Array(parts) => {
                        for part in parts {
                            if let Some(t) = part.get("text").and_then(|t| t.as_str()) {
                                chars += t.len();
                            }
                        }
                    },
                    _ => {},
                }
            }
        }
    }
    let reserve = body
        .get("max_tokens")
        .and_then(|v| v.as_u64())
        .unwrap_or(512);
    (chars as u64 / 4).saturating_add(reserve.min(4096))
}

fn upstream_url(base: &str) -> String { format!("{}/chat/completions", base.trim_end_matches('/')) }

pub async fn healthz() -> impl IntoResponse { (StatusCode::OK, Json(json!({"status": "ok"}))) }

pub async fn list_models(State(state): State<SharedState>) -> impl IntoResponse {
    let mut model_ids = state.0.router().model_ids();
    if !model_ids.iter().any(|id| id == "mix") {
        model_ids.push("mix".to_owned());
    }
    model_ids.sort_unstable();
    let data: Vec<Value> = model_ids
        .into_iter()
        .map(|id| json!({"id": id, "object": "model", "owned_by": "lithe-proxy"}))
        .collect();
    (
        StatusCode::OK,
        Json(json!({"object": "list", "data": data})),
    )
}

/// Serve the static dashboard shell. Data remains protected by the admin API
/// endpoints, which require the configured bearer token.
pub async fn admin_dashboard(State(state): State<SharedState>) -> Response {
    if state.0.cfg().admin_token.is_none() {
        return error_response(
            StatusCode::NOT_FOUND,
            "admin endpoints not enabled (no admin_token configured)",
        );
    }
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        ADMIN_DASHBOARD_HTML,
    )
        .into_response()
}

/// Check the `Authorization: Bearer <token>` header against the config's
/// `admin_token`. When no token is configured the admin endpoints are
/// disabled (404).
fn authorize_admin(state: &AppState, headers: &HeaderMap) -> Result<(), Box<Response>> {
    let Some(token) = &state.cfg().admin_token else {
        return Err(Box::new(error_response(
            StatusCode::NOT_FOUND,
            "admin endpoints not enabled (no admin_token configured)",
        )));
    };
    let provided = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .map(|v| v.trim_start_matches("Bearer ").trim());
    if provided == Some(token.as_str()) {
        Ok(())
    } else {
        Err(Box::new(error_response(
            StatusCode::UNAUTHORIZED,
            "missing or invalid admin token",
        )))
    }
}

/// Seconds remaining until `until` from `now`, or null when `until` is None.
fn secs_remaining(until: Option<Instant>, now: Instant) -> Option<f64> {
    until.map(|t| t.saturating_duration_since(now).as_secs_f64())
}

pub async fn admin_status(State(state): State<SharedState>, headers: HeaderMap) -> Response {
    if let Err(resp) = authorize_admin(&state.0, &headers) {
        return *resp;
    }
    let router = state.0.router();
    let now = Instant::now();
    let deployments: Vec<Value> = router
        .deployments()
        .into_iter()
        .map(|d| {
            let windows: Vec<Value> = d
                .window_summary(now)
                .into_iter()
                .map(|w| {
                    json!({
                        "kind": w.kind,
                        "used": w.used,
                        "max": w.max,
                        "period_secs": w.period_secs,
                        "clears_in_secs": secs_remaining(w.next_slot, now),
                    })
                })
                .collect();
            let cooldown_secs = secs_remaining(router.cooldown_until(&d.key), now);
            let relay_failed_secs = secs_remaining(router.relay_failed_until(now, &d.key), now);
            let limit_requests: Vec<Value> = d
                .limits
                .requests
                .iter()
                .map(|l| json!({"value": l.value, "time_secs": l.time}))
                .collect();
            let limit_tokens: Vec<Value> = d
                .limits
                .tokens
                .iter()
                .map(|l| json!({"value": l.value, "time_secs": l.time}))
                .collect();
            json!({
                "deployment": d.key,
                "model": d.id,
                "upstream_model": d.upstream_model,
                "base_url": d.base_url,
                "unlimited": d.is_unlimited(),
                "tool_calling": d.tool_calling,
                "spacing_secs": d.spacing.as_secs_f64(),
                "reasoning_effort": d.reasoning_effort,
                "requests_served": d.requests_served.load(Ordering::Relaxed),
                "tokens_served": d.tokens_served.load(Ordering::Relaxed),
                "limits_requests": limit_requests,
                "limits_tokens": limit_tokens,
                "cooldown_until_secs": cooldown_secs,
                "relay_failed_until_secs": relay_failed_secs,
                "windows": windows,
            })
        })
        .collect();
    (StatusCode::OK, Json(json!({"deployments": deployments}))).into_response()
}

pub async fn admin_signatures(State(state): State<SharedState>, headers: HeaderMap) -> Response {
    if let Err(resp) = authorize_admin(&state.0, &headers) {
        return *resp;
    }
    let sigs = state.0.signatures.lock().unwrap();
    (
        StatusCode::OK,
        Json(json!({
            "size": sigs.len(),
            "capacity": sigs.capacity(),
            "recent_keys_masked": sigs.recent_keys_masked(5),
        })),
    )
        .into_response()
}

fn error_response_with_retry(
    status: StatusCode,
    message: &str,
    retry_after: Option<Duration>,
) -> Response {
    let mut builder = (
        status,
        Json(json!({"error": {"message": message, "type": "proxy_error"}})),
    )
        .into_response();
    if let Some(d) = retry_after {
        let secs = d.as_millis().div_ceil(1000);
        builder
            .headers_mut()
            .insert("Retry-After", secs.to_string().parse().unwrap());
    }
    builder
}

fn error_response(status: StatusCode, message: &str) -> Response {
    error_response_with_retry(status, message, None)
}

/// Compute the wait before retrying a blocked deployment. The wait is the time
/// until the earliest `, capped at `cap` (the max-wait deadline). For
/// long-window (probe) blocks it is further capped at `probe_interval`.
/// Returns the wait and whether it was probe-capped.
fn blocked_sleep(
    retry_at: Instant,
    now: Instant,
    cap: Duration,
    probe: bool,
    probe_interval: Duration,
) -> (Duration, bool) {
    let sleep_for = retry_at.saturating_duration_since(now).min(cap);
    if probe && sleep_for > probe_interval {
        (probe_interval, true)
    } else {
        (sleep_for, false)
    }
}

/// Wait until `router.select` yields a deployment, sleeping dynamically when
/// all models are blocked. Returns the picked deployment (plus whether the
/// wait was probe-capped against a long rate-limit window) or an HTTP error
/// response. Long windows are probe-capped so a daily/monthly block does not
/// stall the client for the full window; the caller resets those windows if
/// the subsequent request succeeds.
async fn acquire_model(
    state: &AppState,
    model: Option<&str>,
    estimated_tokens: u64,
    only_capable: bool,
    mut spacing_slept: Duration,
) -> Result<(Arc<crate::router::Deployment>, bool, Duration), Box<Response>> {
    let deadline = Instant::now() + Duration::from_secs(state.cfg().max_wait_secs);
    let mut waited = Duration::ZERO;
    let waited_probe = false;
    loop {
        let now = Instant::now();
        let result = match model {
            Some(m) => state.router().select(m, now, estimated_tokens).await,
            None => {
                state
                    .router()
                    .select_any(now, estimated_tokens, only_capable)
                    .await
            },
        };
        match result {
            Ok(d) => {
                if !waited.is_zero() {
                    tracing::info!(
                        selected = %d.id,
                        waited_ms = waited.as_millis() as u64,
                        "deployment selected after waiting"
                    );
                }
                spacing_slept = wait_for_spacing(&d, spacing_slept).await;
                return Ok((d, waited_probe, spacing_slept));
            },
            Err(RouteError::UnknownModel(m)) => {
                return Err(Box::new(error_response(
                    StatusCode::NOT_FOUND,
                    &format!("unknown model '{}'", m),
                )));
            },
            Err(RouteError::Blocked { retry_at, probe }) => {
                if state.cfg().non_blocking_429 {
                    let (sleep_for, _) = blocked_sleep(
                        retry_at,
                        now,
                        Duration::from_secs(state.cfg().max_wait_secs),
                        probe,
                        Duration::from_secs(state.cfg().probe_interval_secs),
                    );
                    tracing::warn!(
                        model = ?model,
                        ?sleep_for,
                        "all models blocked; returning 429 immediately (non-blocking mode)"
                    );
                    return Err(Box::new(error_response_with_retry(
                        StatusCode::TOO_MANY_REQUESTS,
                        "all models are at their rate limits",
                        Some(sleep_for),
                    )));
                }
                if now >= deadline {
                    tracing::warn!(
                        model = ?model,
                        waited_secs = state.cfg().max_wait_secs,
                        "all models blocked until the wait deadline; returning 429"
                    );
                    return Err(Box::new(error_response_with_retry(
                        StatusCode::TOO_MANY_REQUESTS,
                        "all models are at their rate limits and the wait timed out",
                        Some(retry_at.saturating_duration_since(now)),
                    )));
                }
                let (sleep_for, probed) = blocked_sleep(
                    retry_at,
                    now,
                    deadline - now,
                    probe,
                    Duration::from_secs(state.cfg().probe_interval_secs),
                );
                tracing::debug!(
                    model = ?model,
                    ?sleep_for,
                    probe = probed,
                    "all models blocked; sleeping"
                );
                tokio::time::sleep(sleep_for).await;
                waited += sleep_for;
                // After a probe-capped wait, try a long-blocked backend
                // directly: the provider may have reset its quota before our
                // local window ages out. A successful probe clears the long
                // window; a 429 falls through the normal cooldown/reselect
                // path.
                if probed
                    && let Some(d) = state
                        .router()
                        .probe_candidate(model, Instant::now(), estimated_tokens, only_capable)
                        .await
                {
                    spacing_slept = wait_for_spacing(&d, spacing_slept).await;
                    return Ok((d, true, spacing_slept));
                }
            },
        }
    }
}

fn remaining_spacing(required: Duration, already_slept: Duration) -> Duration {
    required.saturating_sub(already_slept)
}

async fn wait_for_spacing(
    deployment: &crate::router::Deployment,
    already_slept: Duration,
) -> Duration {
    let spacing_to_wait = remaining_spacing(deployment.spacing, already_slept);
    if !spacing_to_wait.is_zero() {
        tracing::debug!(
            selected = %deployment.id,
            spacing_ms = spacing_to_wait.as_millis() as u64,
            "waiting inter-call spacing"
        );
        tokio::time::sleep(spacing_to_wait).await;
    }
    already_slept.max(deployment.spacing)
}

/// Routing context needed to re-select a deployment after an upstream error.
#[derive(Clone, Copy)]
struct ReselectCtx<'a> {
    routed_model: Option<&'a str>,
    only_capable: bool,
}

/// Result of one upstream attempt.
#[derive(Debug)]
enum UpstreamOutcome {
    /// Final response for the client (success or non-retryable error).
    Done(Response),
    /// Non-success status worth retrying on another deployment. Carries the
    /// response to return if retries are exhausted, plus the upstream's
    /// stated rate-limit reset time (when parseable) so the cooldown can
    /// honor it instead of the fixed base.
    Retry {
        status:            StatusCode,
        response:          Response,
        upstream_message:  Option<String>,
        rate_limit_until:  Option<Instant>,
        rate_limit_source: Option<&'static str>,
    },
}

/// Send the request to one deployment once. Returns `Done` on success (or a
/// non-retryable error) and `Retry` on statuses the caller may want to route
/// around (429/404/5xx/connection errors).
/// Whether the client request itself already sets a thinking/reasoning
/// parameter. If so, the per-model reasoning_effort config is not injected
/// (client wins).
fn client_has_thinking_param(body: &Value) -> bool {
    ["thinkingConfig", "reasoning_effort", "internal_reasoning"]
        .iter()
        .any(|key| body.get(key).is_some())
}

/// Inject the deployment's configured reasoning effort as the OpenAI-standard
/// `reasoning_effort` field (Gemini's OpenAI-compat endpoint maps it to its
/// `thinking_level`). Returns true when something was injected.
fn apply_effort_level(upstream_body: &mut Value, deployment: &Deployment) -> bool {
    if client_has_thinking_param(upstream_body) {
        return false;
    }
    let mut injected = false;
    if let Some(effort) = &deployment.reasoning_effort {
        upstream_body["reasoning_effort"] = Value::String(effort.clone());
        injected = true;
    } else if deployment.request_thinking {
        upstream_body["reasoning_effort"] = Value::String("medium".to_string());
        injected = true;
    }
    injected
}

#[allow(clippy::too_many_arguments)]
async fn send_once(
    state: &Arc<AppState>,
    deployment: &Arc<crate::router::Deployment>,
    body: &Value,
    estimated_tokens: u64,
    start: Instant,
    request_id: &str,
    inject_thinking: bool,
    drop_n: bool,
    sampled: bool,
) -> UpstreamOutcome {
    let mut upstream_body = body.clone();
    upstream_body["model"] = Value::String(deployment.upstream_model.clone());
    if drop_n && let Some(object) = upstream_body.as_object_mut() {
        object.remove("n");
    }

    if inject_thinking && apply_effort_level(&mut upstream_body, deployment) {
        tracing::debug!(
            request_id,
            upstream = %deployment.id,
            effort = %deployment.reasoning_effort.as_deref().unwrap_or_default(),
            "injected configured reasoning effort"
        );
    }

    // Relay: re-inject stored Gemini thought signatures into echoed function
    // calls before forwarding. Stored signatures (by id or function name) are
    // preferred; missing ones get the deployment's fallback signature so
    // Gemini does not reject the call with a 400.
    let (injected, fallback_injected) = {
        let signatures = state.signatures.lock().unwrap();
        inject_thought_signatures(
            &mut upstream_body,
            &signatures,
            deployment.fallback_thought_signature.as_deref(),
        )
    };
    if injected > 0 || fallback_injected > 0 {
        tracing::debug!(
            request_id,
            upstream = %deployment.id,
            injected,
            fallback_injected,
            "re-injected thought signatures"
        );
    }

    if has_tool_calls(body) && tracing::enabled!(tracing::Level::DEBUG) {
        tracing::debug!(
            request_id,
            upstream = %deployment.id,
            body = %serde_json::to_string(&upstream_body).unwrap_or_else(|_| String::new()),
            "upstream tool request body"
        );
    }

    let mut req = state
        .http
        .post(upstream_url(&deployment.base_url))
        .json(&upstream_body);
    if let Some(key) = &deployment.api_key {
        req = req.bearer_auth(key);
    }

    let response = match req.send().await {
        Ok(r) => r,
        Err(e) => {
            let ttfb_ms = start.elapsed().as_millis() as u64;
            tracing::warn!(
                request_id,
                upstream = %deployment.id,
                ttfb_ms,
                error = %e,
                "upstream request failed"
            );
            return UpstreamOutcome::Retry {
                status:            StatusCode::BAD_GATEWAY,
                response:          error_response(
                    StatusCode::BAD_GATEWAY,
                    &format!("upstream error: {e}"),
                ),
                upstream_message:  None,
                rate_limit_until:  None,
                rate_limit_source: None,
            };
        },
    };

    let ttfb_ms = start.elapsed().as_millis() as u64;
    let status = response.status();
    let is_stream = body
        .get("stream")
        .and_then(|s| s.as_bool())
        .unwrap_or(false);

    if is_stream {
        if !status.is_success() {
            let headers = response.headers().clone();
            let bytes = match response.bytes().await {
                Ok(b) => b.to_vec(),
                Err(_) => Vec::new(),
            };
            let msg = serde_json::from_slice::<Value>(&bytes)
                .ok()
                .and_then(|v| extract_error_message(&v))
                .unwrap_or_else(|| "<non-JSON error body>".to_string());
            let raw_snippet = String::from_utf8_lossy(&bytes[..bytes.len().min(160)]).into_owned();
            tracing::warn!(
                request_id,
                upstream = %deployment.id,
                %status,
                message = %msg,
                body_bytes = bytes.len(),
                raw_snippet = %raw_snippet,
                "upstream returned an error for a streaming request"
            );
            let body_value = serde_json::from_slice::<Value>(&bytes).ok();
            let (rate_limit_until, rate_limit_source) =
                limit_reset_time(&headers, body_value.as_ref())
                    .map(|(d, source, scheme)| {
                        tracing::debug!(
                            request_id,
                            upstream = %deployment.id,
                            %status,
                            source,
                            scheme,
                            secs = d.as_secs(),
                            "parsed upstream rate-limit reset"
                        );
                        (Some(Instant::now() + d), Some(source))
                    })
                    .unwrap_or((None, None));
            return UpstreamOutcome::Retry {
                status,
                response: (
                    status,
                    [(
                        header::CONTENT_TYPE,
                        HeaderValue::from_static("application/json"),
                    )],
                    bytes,
                )
                    .into_response(),
                upstream_message: Some(msg),
                rate_limit_until,
                rate_limit_source,
            };
        }
        return UpstreamOutcome::Done(stream_response(
            state.clone(),
            deployment.clone(),
            response,
            estimated_tokens,
            start,
            request_id,
            sampled,
        ));
    }

    let headers = response.headers().clone();
    let bytes = match response.bytes().await {
        Ok(b) => b,
        Err(e) => {
            tracing::warn!(
                request_id,
                upstream = %deployment.id,
                error = %e,
                "failed reading upstream body"
            );
            return UpstreamOutcome::Retry {
                status:            StatusCode::BAD_GATEWAY,
                response:          error_response(
                    StatusCode::BAD_GATEWAY,
                    &format!("failed reading upstream body: {e}"),
                ),
                upstream_message:  None,
                rate_limit_until:  None,
                rate_limit_source: None,
            };
        },
    };
    let payload: Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| {
        json!({
            "error": {
                "message": "upstream returned non-JSON response",
                "type": "proxy_error",
            }
        })
    });

    if !status.is_success() {
        let msg = extract_error_message(&payload).unwrap_or_else(|| "no error body".to_string());
        let raw_snippet = String::from_utf8_lossy(&bytes[..bytes.len().min(160)]).into_owned();
        tracing::warn!(
            request_id,
            upstream = %deployment.id,
            %status,
            message = %msg,
            raw_snippet = %raw_snippet,
            "upstream returned an error"
        );
        let (rate_limit_until, rate_limit_source) = limit_reset_time(&headers, Some(&payload))
            .map(|(d, source, scheme)| {
                tracing::debug!(
                    request_id,
                    upstream = %deployment.id,
                    %status,
                    source,
                    scheme,
                    secs = d.as_secs(),
                    "parsed upstream rate-limit reset"
                );
                (Some(Instant::now() + d), Some(source))
            })
            .unwrap_or((None, None));
        return UpstreamOutcome::Retry {
            status,
            response: (status, Json(payload)).into_response(),
            upstream_message: Some(msg),
            rate_limit_until,
            rate_limit_source,
        };
    }

    capture_thought_signatures(&payload, state);

    let tokens_opt = usage_tokens(&payload);
    let tokens = tokens_opt.unwrap_or(estimated_tokens);
    state
        .router()
        .record_tokens(deployment, start, tokens)
        .await;

    let total_ms = start.elapsed().as_millis() as u64;
    tracing::debug!(
        request_id,
        upstream = %deployment.id,
        %status,
        ttfb_ms,
        total_ms,
        body_bytes = bytes.len(),
        tokens,
        token_source = if tokens_opt.is_some() { "usage" } else { "estimate" },
        "upstream round-trip"
    );

    // Response summary at INFO (always shown); full response body at DEBUG
    // (shown only when RUST_LOG includes lithe_proxy=debug).
    let first_choice = payload
        .get("choices")
        .and_then(|c| c.as_array())
        .and_then(|a| a.first());
    let finish_reason = first_choice
        .and_then(|c| c.get("finish_reason"))
        .and_then(|f| f.as_str())
        .unwrap_or("unknown");
    let tool_calls = first_choice
        .and_then(|c| c.get("message"))
        .and_then(|m| m.get("tool_calls"))
        .and_then(|t| t.as_array())
        .map_or(0, |a| a.len());
    tracing::info!(
        request_id,
        upstream = %deployment.id,
        %status,
        total_ms,
        tokens,
        finish_reason,
        tool_calls,
        "upstream response summary"
    );
    tracing::debug!(
        request_id,
        upstream = %deployment.id,
        response = %serde_json::to_string(&payload).unwrap_or_else(|_| String::new()),
        "upstream full response"
    );

    if sampled {
        log_sampled_transcript(
            request_id,
            Some(&deployment.id),
            &serde_json::to_vec(&payload).unwrap_or_default(),
        );
    }

    UpstreamOutcome::Done((status, Json(payload)).into_response())
}

/// Context for one completion forward: the original body plus routing/retry
/// state used across upstream attempts.
struct CompletionCtx<'a> {
    body:             &'a Value,
    estimated_tokens: u64,
    start:            Instant,
    request_id:       &'a str,
    reselect:         ReselectCtx<'a>,
    spacing_slept:    Duration,
    probe_waited:     bool,
    sampled:          bool,
}

async fn forward_completion(
    state: &Arc<AppState>,
    deployment: &Arc<crate::router::Deployment>,
    ctx: CompletionCtx<'_>,
) -> Response {
    let deadline = Instant::now() + Duration::from_secs(state.cfg().max_wait_secs);
    let cooldown = Duration::from_secs(state.cfg().upstream_cooldown_secs.max(1));
    let mut deployment = deployment.clone();
    let mut dropped_thinking = false;
    let mut dropped_n = false;
    let mut spacing_slept = ctx.spacing_slept;
    let mut probe_waited = ctx.probe_waited;

    loop {
        let inject_thinking = !dropped_thinking
            && (deployment.reasoning_effort.is_some() || deployment.request_thinking)
            && !client_has_thinking_param(ctx.body);
        match send_once(
            state,
            &deployment,
            ctx.body,
            ctx.estimated_tokens,
            ctx.start,
            ctx.request_id,
            inject_thinking,
            dropped_n,
            ctx.sampled,
        )
        .await
        {
            UpstreamOutcome::Done(response) => {
                // A successful response resets the exponential-backoff state
                // for this deployment.
                if response.status().is_success() {
                    state.router().record_success(&deployment);
                }
                // A successful request after a probe-capped wait means the
                // provider has accepted traffic again; drop stale long-window
                // events so a restarted/cleared limit cannot keep the model
                // blocked.
                if probe_waited {
                    let cleared =
                        deployment.clear_long_limits(state.cfg().long_limit_min_secs as f64);
                    tracing::info!(
                        request_id = ctx.request_id,
                        upstream = %deployment.id,
                        cleared,
                        "probe succeeded; cleared long limit windows"
                    );
                }
                return response;
            },
            UpstreamOutcome::Retry {
                status,
                response,
                upstream_message,
                rate_limit_until,
                rate_limit_source,
            } => {
                let code = status.as_u16();
                if !dropped_n
                    && code == 422
                    && ctx.body.get("n").is_some()
                    && upstream_message.as_deref().is_some_and(|message| {
                        message.to_ascii_lowercase().contains("n is not supported")
                    })
                {
                    dropped_n = true;
                    tracing::warn!(
                        request_id = ctx.request_id,
                        upstream = %deployment.id,
                        %status,
                        "upstream rejected n; retrying without it"
                    );
                    continue;
                }
                // Thinking-level safety net: if the backend rejected the
                // injected parameter, retry the same deployment once without
                // it before falling into cooldown/reselect.
                if inject_thinking && (code == 400 || code == 422) {
                    dropped_thinking = true;
                    tracing::warn!(
                        request_id = ctx.request_id,
                        upstream = %deployment.id,
                        %status,
                        "upstream rejected injected reasoning effort; retrying without it"
                    );
                    continue;
                }
                let retryable = code == 429
                    || code == 404
                    || code >= 500
                    || (code == 400 && has_tool_calls(ctx.body));
                if !retryable || Instant::now() >= deadline {
                    return response;
                }
                // Gemini rejects unrepairable tool echoes with 400; remember
                // that so we stop steering this class of
                // request to it.
                if code == 400 && has_tool_calls(ctx.body) {
                    state.router().mark_relay_failed(&deployment);
                }
                // Cooldown duration: exponential backoff (base × factor per
                // consecutive failure, capped at `max_wait_secs`), with the
                // upstream's stated reset honored when present.
                let cooldown_until = state.router().cooldown_exp(
                    &deployment,
                    cooldown,
                    state.cfg().upstream_backoff_factor,
                    Duration::from_secs(state.cfg().max_wait_secs),
                    rate_limit_until,
                    Instant::now(),
                );
                let cooldown_secs = cooldown_until
                    .saturating_duration_since(Instant::now())
                    .as_secs()
                    .max(1);
                tracing::warn!(
                    request_id = ctx.request_id,
                    upstream = %deployment.id,
                    %status,
                    cooldown_secs,
                    source = rate_limit_source.unwrap_or("fallback"),
                    "cooldown and re-selecting another deployment"
                );
                match acquire_model(
                    state,
                    ctx.reselect.routed_model,
                    ctx.estimated_tokens,
                    ctx.reselect.only_capable,
                    spacing_slept,
                )
                .await
                {
                    Ok((next, probe, updated_spacing_slept)) => {
                        deployment = next;
                        spacing_slept = updated_spacing_slept;
                        probe_waited |= probe;
                    },
                    Err(err) => return *err,
                }
            },
        }
    }
}

/// Largest duration we accept from a rate-limit reset value (7 days). Windows
/// beyond this are probe-capped anyway, so treating anything larger as
/// unparseable is safe.
const MAX_PLAUSIBLE_RESET_SECS: u64 = 7 * 24 * 3600;

fn unix_now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Decode a numeric rate-limit reset header value into a duration, reporting
/// which encoding it matched. Providers disagree on units: some send seconds
/// until reset, some milliseconds, some an absolute epoch timestamp (again in
/// seconds or milliseconds). Each interpretation is checked against a
/// plausibility window so at most one survives in practice; the small
/// ambiguous mid-range (delta-seconds vs delta-ms for the same magnitude) is
/// resolved toward delta-seconds, which the `max_wait_secs` cap keeps safe.
fn normalize_reset(value: u64) -> Option<(Duration, &'static str)> {
    let now_s = unix_now_secs();
    // Absolute epoch seconds: value - now.
    if let Some(d) = value.checked_sub(now_s)
        && d <= MAX_PLAUSIBLE_RESET_SECS
    {
        return Some((Duration::from_secs(d), "epoch-seconds"));
    }
    // Absolute epoch milliseconds: value / 1000 - now.
    if let Some(d) = (value / 1000).checked_sub(now_s)
        && d <= MAX_PLAUSIBLE_RESET_SECS
    {
        return Some((Duration::from_secs(d), "epoch-millis"));
    }
    // Relative seconds.
    if value <= MAX_PLAUSIBLE_RESET_SECS {
        return Some((Duration::from_secs(value), "delta-seconds"));
    }
    // Relative milliseconds.
    if value <= MAX_PLAUSIBLE_RESET_SECS * 1000 {
        return Some((Duration::from_secs(value / 1000), "delta-millis"));
    }
    None
}

/// Extract the upstream's stated rate-limit reset time from a 429/503
/// response. Returns (duration until reset, source label, encoding scheme).
/// Sources, in preference order: `Retry-After` header (integer seconds or
/// HTTP-date), provider reset headers (`x-ratelimit-reset` and friends,
/// normalized for seconds/millis/epoch ambiguity), and numeric
/// `retry_after`/`reset` fields in the JSON error body. `None` when nothing
/// parseable is present.
fn limit_reset_time(
    headers: &header::HeaderMap,
    body: Option<&Value>,
) -> Option<(Duration, &'static str, &'static str)> {
    if let Some(value) = headers.get("retry-after").and_then(|v| v.to_str().ok()) {
        let value = value.trim();
        if let Ok(secs) = value.parse::<u64>() {
            return Some((Duration::from_secs(secs), "retry-after", "delta-seconds"));
        }
        if let Ok(secs) = value.parse::<f64>()
            && secs.is_finite()
            && secs >= 0.0
        {
            return Some((
                Duration::from_secs_f64(secs),
                "retry-after",
                "fractional-seconds",
            ));
        }
        if let Ok(date) = httpdate::parse_http_date(value) {
            let now = std::time::SystemTime::now();
            if let Ok(d) = date.duration_since(now) {
                return Some((d, "retry-after", "http-date"));
            }
        }
    }
    for name in [
        "x-ratelimit-reset",
        "ratelimit-reset",
        "x-ratelimit-reset-seconds",
    ] {
        let Some(value) = headers.get(name).and_then(|v| v.to_str().ok()) else {
            continue;
        };
        let Ok(parsed) = value.trim().parse::<u64>() else {
            continue;
        };
        if let Some((d, scheme)) = normalize_reset(parsed) {
            return Some((d, "header-reset", scheme));
        }
    }
    if let Some(body) = body {
        for key in ["retry_after", "retry-after", "reset", "retryAfter"] {
            let field = body
                .pointer(&format!("/error/{key}"))
                .or_else(|| body.get(key));
            if let Some(value) = field.and_then(|v| v.as_u64()) {
                return Some((Duration::from_secs(value), "body-reset", "delta-seconds"));
            }
        }
    }
    None
}

/// Best-effort extraction of an upstream `error.message` string, tolerating
/// both `{"error": {...}}` and `[{"error": {...}}]` shapes (Gemini uses the
/// latter).
fn extract_error_message(value: &Value) -> Option<String> {
    match value {
        Value::Object(_) => {
            value
                .get("error")
                .and_then(|e| e.get("message"))
                .and_then(|m| m.as_str())
                .map(str::to_string)
        },
        Value::Array(items) => items.iter().find_map(extract_error_message),
        _ => None,
    }
}

fn usage_tokens(payload: &Value) -> Option<u64> {
    let usage = payload.get("usage")?;
    let prompt = usage
        .get("prompt_tokens")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let completion = usage
        .get("completion_tokens")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    Some(prompt.saturating_add(completion))
}

/// Whether a request carries tool-calling intent (a `tools` declaration or any
/// `tool_calls` / `content` function_call part / `role: tool` message).
fn has_tool_calls(body: &Value) -> bool {
    if body
        .get("tools")
        .and_then(|t| t.as_array())
        .is_some_and(|tools| !tools.is_empty())
    {
        return true;
    }
    body.get("messages")
        .and_then(|m| m.as_array())
        .is_some_and(|msgs| {
            msgs.iter().any(|msg| {
                msg.get("tool_calls").is_some()
                    || msg
                        .get("content")
                        .and_then(|c| c.as_array())
                        .is_some_and(|parts| {
                            parts.iter().any(|p| {
                                p.get("type").and_then(|t| t.as_str()) == Some("function_call")
                            })
                        })
                    || msg.get("role").and_then(|r| r.as_str()) == Some("tool")
            })
        })
}

/// Key under which a thought signature is stored for a function name. Uses a
/// distinct namespace so a client-rewritten call id can still be resolved via
/// the function name of the echoed call.
fn signature_key_for_function(name: &str) -> String { format!("fn:{name}") }

/// Whether an echoed function call already carries an acceptable
/// `thought_signature`. Only signatures the relay itself captured (stored by
/// id or by function name) are trusted: inline signatures supplied by the
/// client were minted by some other tool or model and Gemini rejects them,
/// so they are never treated as usable.
fn call_has_usable_signature(call: &Value, signatures: &HashMap<String, String>) -> bool {
    if let Some(id) = call.get("id").and_then(|i| i.as_str())
        && signatures.contains_key(id)
    {
        return true;
    }
    if let Some(name) = call
        .get("function")
        .and_then(|f| f.get("name"))
        .and_then(|n| n.as_str())
        && signatures.contains_key(&signature_key_for_function(name))
    {
        return true;
    }
    false
}

/// Iterate all function-call objects in a message: the legacy `tool_calls`
/// array plus any `content` array parts typed `function_call`.
fn message_call_objects<'a>(msg: &'a Value) -> Box<dyn Iterator<Item = &'a Value> + 'a> {
    let tc = msg
        .get("tool_calls")
        .and_then(|c| c.as_array())
        .map(|a| a.iter().collect::<Vec<_>>())
        .unwrap_or_default();
    let cp = msg
        .get("content")
        .and_then(|c| c.as_array())
        .map(|a| {
            a.iter()
                .filter(|p| p.get("type").and_then(|t| t.as_str()) == Some("function_call"))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    Box::new(tc.into_iter().chain(cp))
}

/// Whether any echoed function call lacks a `thought_signature` that the relay
/// could supply. When true and no fallback signature is configured, tool
/// requests must be steered away from Gemini.
fn missing_echo_signatures(body: &Value, signatures: &HashMap<String, String>) -> bool {
    let Some(messages) = body.get("messages").and_then(|m| m.as_array()) else {
        return false;
    };
    for msg in messages {
        for call in message_call_objects(msg) {
            if !call_has_usable_signature(call, signatures) {
                return true;
            }
        }
    }
    false
}

/// Re-inject Gemini `thought_signature`s into echoed function calls. Stored
/// signatures (matched by call id, then by function name) are preferred; when
/// no stored signature exists, `fallback` (e.g. Google's documented
/// skip-validation value) is injected so Gemini does not reject the call with
/// a 400. Returns `(stored_count, fallback_count)`.
fn inject_thought_signatures(
    body: &mut Value,
    signatures: &HashMap<String, String>,
    fallback: Option<&str>,
) -> (usize, usize) {
    let Some(messages) = body.get_mut("messages").and_then(|m| m.as_array_mut()) else {
        return (0, 0);
    };
    let mut stored_patched = 0;
    let mut fallback_patched = 0;
    for msg in messages {
        // Patch call objects found in `tool_calls` or `content` array parts.
        let mut idx = 0usize;
        while idx
            < msg
                .get("tool_calls")
                .and_then(|c| c.as_array())
                .map_or(0, |a| a.len())
        {
            match patch_call_signature(&mut msg["tool_calls"][idx], signatures, fallback) {
                Src::Stored(_) => stored_patched += 1,
                Src::Fallback(_) => fallback_patched += 1,
                Src::None => {},
            }
            idx += 1;
        }
        if let Some(content) = msg.get_mut("content").and_then(|c| c.as_array_mut()) {
            for part in content.iter_mut() {
                if part.get("type").and_then(|t| t.as_str()) != Some("function_call") {
                    continue;
                }
                match patch_call_signature(part, signatures, fallback) {
                    Src::Stored(_) => stored_patched += 1,
                    Src::Fallback(_) => fallback_patched += 1,
                    Src::None => {},
                }
            }
        }
    }
    (stored_patched, fallback_patched)
}

enum Src {
    Stored(String),
    Fallback(String),
    None,
}

/// Write a thought signature onto a single call object.
fn patch_call_signature(
    call: &mut Value,
    signatures: &HashMap<String, String>,
    fallback: Option<&str>,
) -> Src {
    let stored = call
        .get("id")
        .and_then(|i| i.as_str())
        .and_then(|id| signatures.get(id))
        .or_else(|| {
            call.get("function")
                .and_then(|f| f.get("name"))
                .and_then(|n| n.as_str())
                .and_then(|name| signatures.get(&signature_key_for_function(name)))
        });
    let src = if let Some(sig) = stored {
        Src::Stored(sig.clone())
    } else if let Some(fb) = fallback {
        Src::Fallback(fb.to_string())
    } else {
        return Src::None;
    };
    let sig = match &src {
        Src::Stored(s) | Src::Fallback(s) => s.clone(),
        Src::None => unreachable!(),
    };
    // Gemini's OpenAI-compatible wrapper reads the signature from the
    // function-call part. Its own responses nest it under
    // `extra_content.google.thought_signature`; write it there and at the
    // tool-call item and `function` levels to cover whichever mapping the
    // gateway uses.
    call["thought_signature"] = Value::String(sig.clone());
    if let Some(function) = call.get_mut("function") {
        function["thought_signature"] = Value::String(sig.clone());
    }
    if let Some(obj) = call.as_object_mut() {
        let ec = obj.entry("extra_content".to_string()).or_insert(json!({}));
        if let Some(ec_obj) = ec.as_object_mut() {
            let google = ec_obj.entry("google".to_string()).or_insert(json!({}));
            google["thought_signature"] = Value::String(sig);
        }
    }
    src
}

/// Store a captured signature under both its tool-call id and its function
/// name, so echoed calls with a client-rewritten id can still be repaired.
fn store_signature(
    map: &mut HashMap<String, String>,
    id: Option<&str>,
    name: Option<&str>,
    sig: &str,
) {
    if let Some(id) = id {
        map.insert(id.to_string(), sig.to_string());
    }
    if let Some(name) = name {
        map.insert(signature_key_for_function(name), sig.to_string());
    }
}

/// Store Gemini `thought_signature`s from a completed non-streaming response.
fn capture_thought_signatures(payload: &Value, state: &Arc<AppState>) {
    let mut found: Vec<(Option<String>, Option<String>, String)> = Vec::new();
    if let Some(choices) = payload.get("choices").and_then(|c| c.as_array()) {
        for choice in choices {
            let Some(msg) = choice.get("message") else {
                continue;
            };
            let Some(calls) = msg.get("tool_calls").and_then(|c| c.as_array()) else {
                continue;
            };
            let msg_sig = msg
                .get("extra_content")
                .and_then(|e| e.get("google"))
                .and_then(|g| g.get("thought_signature"))
                .and_then(|s| s.as_str());
            for call in calls {
                let id = call.get("id").and_then(|i| i.as_str()).map(str::to_string);
                let name = call
                    .get("function")
                    .and_then(|f| f.get("name"))
                    .and_then(|n| n.as_str())
                    .map(str::to_string);
                let sig = call
                    .get("function")
                    .and_then(|f| f.get("thought_signature"))
                    .and_then(|s| s.as_str())
                    .or(msg_sig);
                if let Some(sig) = sig {
                    found.push((id, name, sig.to_string()));
                }
            }
        }
    }
    if found.is_empty() {
        return;
    }
    tracing::debug!(captured = found.len(), "captured thought signatures");
    let mut cache = state.signatures.lock().unwrap();
    for (id, name, sig) in found {
        store_signature(&mut cache, id.as_deref(), name.as_deref(), &sig);
    }
}

/// Extract a JSON string value starting at `start` (which must be immediately
/// before the opening quote).
fn extract_string_value(text: &str, start: usize) -> Option<String> {
    let q = text[start..].find('"')?;
    let s = start + q + 1;
    let qe = text[s..].find('"')?;
    Some(text[s..s + qe].to_string())
}

/// Collect every `"id": "..."` value in `s`.
fn extract_ids(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut p = 0usize;
    while let Some(r) = s[p..].find("\"id\":") {
        let ip = p + r + "\"id\":".len();
        match s[ip..].find('"') {
            Some(q) => {
                let is = ip + q + 1;
                match s[is..].find('"') {
                    Some(qe) => {
                        out.push(s[is..is + qe].to_string());
                        p = is + qe;
                    },
                    None => break,
                }
            },
            None => break,
        }
    }
    out
}

/// Best-effort scan of the SSE tail for `{id, name, thought_signature}`
/// triples. Gemini puts the tool-call `id` in the same delta object as the
/// signature (sometimes before, sometimes after), so candidate ids are
/// collected in a window around each signature, preferring `call_*`
/// tool-call ids. Function names are read from the same window.
fn parse_thought_signatures_from_sse(text: &str) -> Vec<(String, Option<String>, String)> {
    const MARKER: &str = "\"thought_signature\"";
    const WINDOW: usize = 800;
    let mut out: Vec<(String, Option<String>, String)> = Vec::new();
    let mut from = 0usize;
    while let Some(rel) = text[from..].find(MARKER) {
        let abs = from + rel;
        let Some(sig) = extract_string_value(text, abs + MARKER.len()) else {
            break;
        };

        let lo = abs.saturating_sub(WINDOW);
        let hi = (abs + WINDOW).min(text.len());
        let mut ids = extract_ids(&text[abs..hi]);
        let mut pre_ids = extract_ids(&text[lo..abs]);
        pre_ids.reverse();
        ids.extend(pre_ids);

        // Find the first function name in the same window.
        let name = extract_function_name(&text[lo..hi]);

        let mut seen = std::collections::HashSet::new();
        let mut paired = 0usize;
        for id in ids {
            if id.starts_with("call_") || paired == 0 {
                if seen.insert(id.clone()) {
                    out.push((id, name.clone(), sig.clone()));
                    paired += 1;
                }
                if paired >= 8 {
                    break;
                }
            }
        }
        from = abs + MARKER.len();
    }
    out
}

/// Extract a `"name": "..."` value from a snippet (used to recover the
/// function name of a tool call from an SSE window).
fn extract_function_name(s: &str) -> Option<String> {
    let needle = "\"name\":";
    let mut from = 0usize;
    while let Some(rel) = s[from..].find(needle) {
        let p = from + rel + needle.len();
        if let Some(q) = s[p..].find('"') {
            let is = p + q + 1;
            if let Some(qe) = s[is..].find('"') {
                let name = s[is..is + qe].to_string();
                // Skip generic fields that also carry "name" (e.g. tool
                // declaration blocks are not present in deltas, but model
                // names may appear in the stream).
                if !name.is_empty() && name != "gpt-4" {
                    return Some(name);
                }
            }
        }
        from = p + 1;
    }
    None
}

/// Append bytes keeping only the most recent `cap` bytes (sliding tail).
fn push_capped_tail(buf: &mut Vec<u8>, bytes: &[u8], cap: usize) {
    if bytes.len() >= cap {
        // A single chunk at/over cap: keep only its newest `cap` bytes.
        buf.clear();
        buf.extend_from_slice(&bytes[bytes.len() - cap..]);
        return;
    }
    if buf.len() + bytes.len() > cap {
        let drop = buf.len() + bytes.len() - cap;
        buf.drain(0..drop);
    }
    buf.extend_from_slice(bytes);
}

/// Append bytes to a bounded full-capture buffer. Once `cap` is reached,
/// further bytes are dropped and the returned flag stays true (truncated).
fn push_full_capture(buf: &mut Vec<u8>, bytes: &[u8], cap: usize) -> bool {
    if buf.len() >= cap {
        return true;
    }
    let room = cap - buf.len();
    let take = room.min(bytes.len());
    buf.extend_from_slice(&bytes[..take]);
    bytes.len() > take
}

/// Forward an upstream byte stream to the client as SSE. Tee bytes into a
/// bounded buffer so token usage can be recovered from the final chunk.
fn stream_response(
    state: Arc<AppState>,
    deployment: Arc<crate::router::Deployment>,
    response: reqwest::Response,
    estimated_tokens: u64,
    start: Instant,
    request_id: &str,
    sampled: bool,
) -> Response {
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<axum::body::Bytes, axum::Error>>(64);
    let (client_gone_tx, client_gone_rx) = tokio::sync::watch::channel(false);
    let buffer = Arc::new(Mutex::new(Vec::new()));
    let request_id = request_id.to_string();

    tracing::info!(request_id, upstream = %deployment.id, "forwarding SSE upstream");
    let reg_state = state.clone();
    let task = tokio::spawn(async move {
        const BUF_CAP: usize = 1 << 23; // 8 MiB tail cap
        let capture_cap = state.cfg().capture_stream_cap_bytes.max(1);
        let mut gone = client_gone_rx;
        let mut stream = response.bytes_stream();
        let mut complete = false;
        let mut client_gone = false;
        let mut full_capture: Vec<u8> = Vec::new();
        let mut capture_truncated = false;
        loop {
            tokio::select! {
                biased;
                // Client disconnect (body stream dropped) cancels upstream even
                // while it is idle between chunks.
                _ = gone.changed() => {
                    tracing::debug!("client dropped stream; cancelling upstream");
                    // Drop the upstream stream now, not at scope end, so the
                    // provider sees the connection close promptly even while
                    // local token/log work below still runs.
                    drop(stream);
                    client_gone = true;
                    break;
                }
                chunk = stream.next() => {
                    let Some(chunk) = chunk else { break };
                    match chunk {
                        Ok(bytes) => {
                            if tx.send(Ok(bytes.clone())).await.is_err() {
                                tracing::debug!("client dropped stream; cancelling upstream");
                                drop(stream);
                                client_gone = true;
                                break;
                            }
                            {
                                let mut buf = buffer.lock().await;
                                push_capped_tail(&mut buf, &bytes, BUF_CAP);
                            }
                            if state.cfg().capture_full_stream {
                                capture_truncated |=
                                    push_full_capture(&mut full_capture, &bytes, capture_cap);
                            }
                        },
                        Err(e) => {
                            let _ = tx
                                .send(Err(axum::Error::new(format!("upstream stream error: {e}"))))
                                .await;
                            complete = true;
                            break;
                        },
                    }
                }
            }
        }
        if !complete && !client_gone {
            let _ = tx
                .send(Ok(axum::body::Bytes::from_static(b"data: [DONE]\n\n")))
                .await;
        }
        drop(tx);

        let buf = buffer.lock().await;
        let text = String::from_utf8_lossy(&buf).into_owned();
        if sampled {
            // Prefer the full capture when available; otherwise the capped
            // tail.
            let sample_bytes = if state.cfg().capture_full_stream && !full_capture.is_empty() {
                full_capture.as_slice()
            } else {
                text.as_bytes()
            };
            log_sampled_transcript(&request_id, Some(&deployment.id), sample_bytes);
        }
        let tokens_opt = parse_usage_from_sse(&text);
        let tokens = tokens_opt.unwrap_or(estimated_tokens);
        state
            .router()
            .record_tokens(&deployment, start, tokens)
            .await;

        let found = parse_thought_signatures_from_sse(&text);
        let captured = found.len();
        if captured > 0 {
            let mut cache = state.signatures.lock().unwrap();
            for (id, name, sig) in found {
                store_signature(&mut cache, Some(&id), name.as_deref(), &sig);
            }
            tracing::debug!(
                request_id,
                captured,
                "captured thought signatures from stream"
            );
        }
        let total_ms = start.elapsed().as_millis() as u64;
        tracing::debug!(
            request_id,
            upstream = %deployment.id,
            total_ms,
            tokens,
            token_source = if tokens_opt.is_some() { "usage" } else { "estimate" },
            "stream completed"
        );
        // Stream summary at INFO (always shown); the captured SSE tail at
        // DEBUG.
        tracing::info!(
            request_id,
            upstream = %deployment.id,
            total_ms,
            tokens,
            token_source = if tokens_opt.is_some() { "usage" } else { "estimate" },
            captured,
            "stream response summary"
        );
        if state.cfg().capture_full_stream {
            let capture_text = String::from_utf8_lossy(&full_capture).into_owned();
            tracing::debug!(
                request_id,
                upstream = %deployment.id,
                capture_len = capture_text.len(),
                capture_truncated,
                capture = %capture_text,
                "stream full capture"
            );
        }
        tracing::debug!(
            request_id,
            upstream = %deployment.id,
            sse_tail_len = text.len(),
            sse_tail = %text,
            "stream response SSE tail"
        );
    });

    // Track the forwarder so graceful shutdown can abort it after a grace
    // period; forget it once it finishes on its own.
    let handle = task.abort_handle();
    reg_state.inflight_sse.register(handle.clone());
    tokio::spawn(async move {
        let _ = task.await;
        reg_state.inflight_sse.unregister(&handle);
    });

    let stream = Box::pin(ClientGoneStream {
        inner:       ReceiverStream::new(rx),
        client_gone: client_gone_tx,
    });
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream")
        .header(header::CACHE_CONTROL, "no-cache")
        .body(Body::from_stream(stream))
        .unwrap()
}

fn parse_usage_from_sse(text: &str) -> Option<u64> {
    let needle = "\"usage\":";
    let idx = text.rfind(needle)?;
    let rest = text[idx + needle.len()..].trim_start();
    if !rest.starts_with('{') {
        return None;
    }
    let mut depth = 0i32;
    let mut end = None;
    for (i, ch) in rest.char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    end = Some(i);
                    break;
                }
            },
            _ => {},
        }
    }
    let end = end?;
    let usage: Value = serde_json::from_str(&rest[..=end]).ok()?;
    let prompt = usage
        .get("prompt_tokens")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let completion = usage
        .get("completion_tokens")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    Some(prompt.saturating_add(completion))
}

/// Validate an OpenAI-compatible `/v1/chat/completions` body before proxying.
/// Returns a description of the first problem found, or `Ok` when the shape is
/// acceptable (values are forwarded unaltered).
fn validate_chat_request(body: &Value) -> Result<(), String> {
    let obj = body
        .as_object()
        .ok_or("request body must be a JSON object")?;

    if let Some(model) = obj.get("model") {
        match model {
            Value::String(s) if !s.is_empty() => {},
            _ => return Err("'model' must be a non-empty string".into()),
        }
    }

    match obj.get("messages") {
        None => return Err("missing required field 'messages'".into()),
        Some(Value::Array(messages)) if !messages.is_empty() => {
            for (i, msg) in messages.iter().enumerate() {
                let m = msg
                    .as_object()
                    .ok_or_else(|| format!("messages[{i}] must be an object"))?;
                let role = m
                    .get("role")
                    .and_then(|r| r.as_str())
                    .ok_or_else(|| format!("messages[{i}].role must be a string"))?;
                const ROLES: &[&str] = &["system", "user", "assistant", "tool", "developer"];
                if !ROLES.contains(&role) {
                    return Err(format!("messages[{i}].role '{role}' is not allowed"));
                }
                if let Some(content) = m.get("content") {
                    match content {
                        Value::Null | Value::String(_) => {},
                        Value::Array(parts) => {
                            for (j, part) in parts.iter().enumerate() {
                                if !part.is_object() {
                                    return Err(format!(
                                        "messages[{i}].content[{j}] must be an object"
                                    ));
                                }
                            }
                        },
                        _ => {
                            return Err(format!(
                                "messages[{i}].content must be a string, array, or null"
                            ));
                        },
                    }
                }
            }
        },
        Some(_) => return Err("'messages' must be a non-empty array".into()),
    }

    if let Some(stream) = obj.get("stream")
        && !stream.is_boolean()
    {
        return Err("'stream' must be a boolean".into());
    }

    if let Some(tools) = obj.get("tools") {
        let arr = tools.as_array().ok_or("'tools' must be an array")?;
        for (i, tool) in arr.iter().enumerate() {
            let t = tool
                .as_object()
                .ok_or_else(|| format!("tools[{i}] must be an object"))?;
            if t.get("type").and_then(|v| v.as_str()) != Some("function") {
                return Err(format!("tools[{i}].type must be \"function\""));
            }
            let f = t
                .get("function")
                .and_then(|v| v.as_object())
                .ok_or_else(|| format!("tools[{i}].function must be an object"))?;
            match f.get("name") {
                Some(Value::String(name)) if !name.is_empty() => {},
                _ => {
                    return Err(format!(
                        "tools[{i}].function.name must be a non-empty string"
                    ));
                },
            }
        }
    }

    if let Some(choice) = obj.get("tool_choice") {
        match choice {
            Value::String(s) if matches!(s.as_str(), "auto" | "none" | "required") => {},
            Value::Object(c) => {
                let name = c
                    .get("function")
                    .and_then(|v| v.as_object())
                    .and_then(|f| f.get("name"))
                    .and_then(|v| v.as_str());
                if name.is_none_or(|n| n.is_empty()) {
                    return Err("'tool_choice' function must have a non-empty name".into());
                }
            },
            _ => {
                return Err(
                    "'tool_choice' must be \"auto\", \"none\", \"required\", or an object".into(),
                );
            },
        }
    }

    for field in ["max_tokens", "max_completion_tokens", "n", "seed"] {
        if let Some(v) = obj.get(field)
            && !v.is_number()
        {
            return Err(format!("'{field}' must be a number"));
        }
    }
    for field in [
        "temperature",
        "top_p",
        "presence_penalty",
        "frequency_penalty",
    ] {
        if let Some(v) = obj.get(field)
            && !v.is_number()
        {
            return Err(format!("'{field}' must be a number"));
        }
    }

    if let Some(stop) = obj.get("stop") {
        match stop {
            Value::String(_) => {},
            Value::Array(arr) if arr.iter().all(Value::is_string) => {},
            _ => return Err("'stop' must be a string or an array of strings".into()),
        }
    }

    if let Some(rf) = obj.get("response_format")
        && !rf.is_object()
    {
        return Err("'response_format' must be an object".into());
    }
    if let Some(so) = obj.get("stream_options")
        && !so.is_object()
    {
        return Err("'stream_options' must be an object".into());
    }

    Ok(())
}

/// Cap (bytes) on the truncated request/response transcript logged for a
/// sampled request.
const SAMPLE_TRANSCRIPT_CAP: usize = 8192;

/// Decide whether a request is sampled for detailed logging. Counter-based
/// when `every_n > 0` (takes precedence); otherwise a deterministic
/// pseudo-random draw derived from the counter is compared to `rate`, so
/// sampling needs no entropy source and reproduces for the same counter.
fn should_sample(counter: u64, every_n: u32, rate: f64) -> bool {
    if every_n > 0 {
        return counter.is_multiple_of(every_n as u64);
    }
    if rate > 0.0 {
        let mut h = DefaultHasher::new();
        counter.hash(&mut h);
        let frac = (h.finish() >> 11) as f64 / (1u64 << 53) as f64;
        return frac < rate;
    }
    false
}

/// Stable (in-process) hash of arbitrary bytes, used to correlate a sampled
/// request with its response.
fn hash_bytes(bytes: &[u8]) -> u64 {
    let mut h = DefaultHasher::new();
    bytes.hash(&mut h);
    h.finish()
}

/// Cap `bytes` to the sample-transcript cap, keeping the newest bytes.
/// Returns the transcript and whether truncation occurred.
fn sample_transcript(bytes: &[u8]) -> (Vec<u8>, bool) {
    let mut transcript = Vec::new();
    push_capped_tail(&mut transcript, bytes, SAMPLE_TRANSCRIPT_CAP);
    let truncated = transcript.len() < bytes.len();
    (transcript, truncated)
}

/// Log a sampled request/response body: canonical bytes hashed and transcript
/// truncated to `SAMPLE_TRANSCRIPT_CAP`. DEBUG level, only when `sampled`.
fn log_sampled_transcript(request_id: &str, upstream: Option<&str>, bytes: &[u8]) {
    let hash = hash_bytes(bytes);
    let (transcript, truncated) = sample_transcript(bytes);
    tracing::debug!(
        request_id,
        upstream,
        hash,
        transcript_len = transcript.len(),
        truncated,
        transcript = %String::from_utf8_lossy(&transcript),
        "sampled transcript"
    );
}

pub async fn chat_completions(
    State(state): State<SharedState>,
    Json(body): Json<Value>,
) -> Response {
    let request_id = new_request_id();
    let span = tracing::info_span!("request", request_id = %request_id);
    async move {
        if let Err(message) = validate_chat_request(&body) {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "error": {
                        "message": message,
                        "type": "invalid_request_error",
                        "param": null,
                        "code": null,
                    }
                })),
            )
                .into_response();
        }

        let request_key = Arc::new(serde_json::to_vec(&body).unwrap_or_default());
        let dedup_leader = loop {
            match state.0.deduplicated_requests.claim(request_key.clone()) {
                DedupClaim::Leader(leader) => break leader,
                DedupClaim::Existing(call) => {
                    if let Some(response) = call.response().await {
                        tracing::info!("reused response for duplicate chat request");
                        return cached_response(response);
                    }
                },
            }
        };

        let queued_at = Instant::now();
        let was_queued = state.0.active_requests.available_permits() == 0;
        if was_queued {
            tracing::info!("waiting for active request slot");
        }
        let permit = match state.0.active_requests.clone().acquire_owned().await {
            Ok(permit) => permit,
            Err(_) => {
                return error_response(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "chat request gate is closed",
                );
            },
        };
        if was_queued {
            tracing::info!(
                queued_ms = queued_at.elapsed().as_millis() as u64,
                "active request slot acquired"
            );
        }

        let model = body.get("model").and_then(|m| m.as_str());
        // `model: "mix"`, `model: "any"`, or no model field triggers mix mode:
        // route to whichever deployment is available across all models,
        // cycling by rate-limit usage.
        let routed_model = match model {
            Some("mix" | "any") | None => None,
            Some(m) => Some(m),
        };

        let estimated_tokens = estimate_tokens(&body);
        // Sampling: deterministic, counter-based (no entropy). Counter-based
        // `sample_every_n` takes precedence over `sample_rate`.
        let sampled = should_sample(
            REQ_COUNTER.load(Ordering::Relaxed),
            state.0.cfg().sample_every_n,
            state.0.cfg().sample_rate,
        );
        if sampled {
            log_sampled_transcript(
                &request_id,
                None,
                &serde_json::to_vec(&body).unwrap_or_default(),
            );
        }

        // Steer tool requests away from Gemini only when the relay cannot
        // repair them: an echoed function call with no stored/inline
        // thought signature AND no fallback signature configured for
        // the deployment.
        let has_tools = has_tool_calls(&body);
        let only_capable = {
            let signatures = state.0.signatures.lock().unwrap();
            let missing = missing_echo_signatures(&body, &signatures);
            let has_fallback = state.0.router().has_fallback_signature(routed_model);
            tracing::debug!(
                has_tool_calls = has_tools,
                missing_echo_signatures = missing,
                has_fallback_signature = has_fallback,
                "tool-capability steering"
            );
            has_tools && missing && !has_fallback
        };

        tracing::info!(
            model = ?model,
            mix = routed_model.is_none(),
            tokens = estimated_tokens,
            sampled,
            "handling chat completion request"
        );
        let start = Instant::now();
        let response = match acquire_model(
            &state.0,
            routed_model,
            estimated_tokens,
            only_capable,
            Duration::ZERO,
        )
        .await
        {
            Ok((deployment, probe_waited, spacing_slept)) => {
                forward_completion(
                    &state.0,
                    &deployment,
                    CompletionCtx {
                        body: &body,
                        estimated_tokens,
                        start,
                        request_id: &request_id,
                        reselect: ReselectCtx {
                            routed_model,
                            only_capable,
                        },
                        spacing_slept,
                        probe_waited,
                        sampled,
                    },
                )
                .await
            },
            Err(response) => *response,
        };

        dedup_leader.capture_response(response, permit)
    }
    .instrument(span)
    .await
}

#[cfg(test)]
mod tests {
    use {super::*, crate::router::cooldown_until};

    #[test]
    fn remaining_spacing_covers_only_additional_delay() {
        assert_eq!(
            remaining_spacing(Duration::from_secs(1), Duration::from_secs(2)),
            Duration::ZERO
        );
        assert_eq!(
            remaining_spacing(Duration::from_secs(3), Duration::from_secs(2)),
            Duration::from_secs(1)
        );
    }

    #[tokio::test]
    async fn inflight_registry_aborts_tracked_tasks() {
        let registry = InflightSseRegistry::default();
        let task = tokio::spawn(std::future::pending::<()>());
        let handle = task.abort_handle();
        registry.register(handle.clone());
        assert_eq!(registry.abort_all(), 1);
        assert!(task.await.is_err(), "task should be aborted");
    }

    #[tokio::test]
    async fn inflight_registry_unregister_stops_tracking() {
        let registry = InflightSseRegistry::default();
        let task = tokio::spawn(std::future::pending::<()>());
        let handle = task.abort_handle();
        registry.register(handle.clone());
        registry.unregister(&handle);
        assert_eq!(
            registry.abort_all(),
            0,
            "unregistered task must not be aborted"
        );
        handle.abort();
        let _ = task.await;
    }

    #[tokio::test]
    async fn graceful_shutdown_aborts_idle_forwarder() {
        // A forwarder that never finishes on its own (idle upstream) must be
        // cancelled by the shutdown abort path.
        let registry = InflightSseRegistry::default();
        let release = Arc::new(tokio::sync::Notify::new());
        let task = tokio::spawn({
            let release = release.clone();
            async move {
                release.notified().await;
            }
        });
        registry.register(task.abort_handle());

        tokio::time::sleep(Duration::from_millis(10)).await;
        assert_eq!(registry.abort_all(), 1);
        let result = task.await;
        assert!(result.is_err(), "task should be aborted after grace period");
    }

    #[test]
    fn should_sample_counter_modulo_is_exact() {
        assert!(!should_sample(0, 0, 0.0), "both disabled -> never sample");
        assert!(should_sample(0, 3, 0.0));
        assert!(!should_sample(1, 3, 0.0));
        assert!(!should_sample(2, 3, 0.0));
        assert!(should_sample(3, 3, 0.0));
        assert!(!should_sample(10, 3, 0.0));
        assert!(should_sample(30, 3, 0.0));
    }

    #[test]
    fn should_sample_rate_is_bounded_deterministic_and_deferred_to_every_n() {
        for c in 0..64u64 {
            // Rate bounds: non-positive never, >=1 always.
            assert!(!should_sample(c, 0, 0.0));
            assert!(!should_sample(c, 0, -0.5));
            assert!(should_sample(c, 0, 1.0));
            assert!(should_sample(c, 0, 2.0));
            // Deterministic: same inputs, same decision.
            assert_eq!(should_sample(c, 0, 0.5), should_sample(c, 0, 0.5));
            // every_n takes precedence over a nonzero rate.
            assert_eq!(should_sample(c, 4, 1.0), c % 4 == 0);
        }
        // A 50% rate samples some but not all counters.
        let sampled: Vec<u64> = (0..64u64).filter(|&c| should_sample(c, 0, 0.5)).collect();
        assert!(!sampled.is_empty());
        assert!(sampled.len() < 64);
    }

    #[test]
    fn hash_bytes_is_stable_and_sensitive() {
        assert_eq!(hash_bytes(b"abc"), hash_bytes(b"abc"));
        assert_ne!(hash_bytes(b"abc"), hash_bytes(b"abd"));
        assert_ne!(hash_bytes(b""), hash_bytes(b"a"));
        assert_eq!(hash_bytes(&[1, 2, 3]), hash_bytes(&[1, 2, 3]));
    }

    #[test]
    fn sample_transcript_caps_and_flags_truncation() {
        let small = b"{\"model\":\"m\"}";
        let (t, truncated) = sample_transcript(small);
        assert!(!truncated);
        assert_eq!(t, small);

        let big = vec![b'x'; SAMPLE_TRANSCRIPT_CAP * 4];
        let (t, truncated) = sample_transcript(&big);
        assert!(truncated);
        assert!(t.len() <= SAMPLE_TRANSCRIPT_CAP);
        // Newest bytes survive (tail kept).
        assert_eq!(t, big[big.len() - t.len()..]);
    }

    #[test]
    fn estimate_counts_prompt_and_reserve() {
        let body = json!({
            "model": "m",
            "messages": [{"role": "user", "content": "hello world"}],
            "max_tokens": 100
        });
        // 11 chars / 4 = 2, + reserve 100
        assert_eq!(estimate_tokens(&body), 102);
    }

    #[test]
    fn estimate_defaults_reserve() {
        let body = json!({"model": "m", "messages": [{"role": "user", "content": "abcd"}]});
        assert_eq!(estimate_tokens(&body), 1 + 512);
    }

    #[test]
    fn usage_tokens_sums_fields() {
        let payload = json!({"usage": {"prompt_tokens": 10, "completion_tokens": 20}});
        assert_eq!(usage_tokens(&payload), Some(30));
    }

    #[test]
    fn usage_tokens_none_when_absent() {
        assert_eq!(usage_tokens(&json!({"id": "x"})), None);
    }

    #[test]
    fn extract_error_message_handles_gemini_array_body() {
        assert_eq!(
            extract_error_message(&json!({"error": {"message": "boom"}})),
            Some("boom".to_string())
        );
        assert_eq!(
            extract_error_message(
                &json!([{"error": {"message": "Function call is missing a thought_signature"}}])
            ),
            Some("Function call is missing a thought_signature".to_string())
        );
        assert_eq!(extract_error_message(&json!([{"foo": 1}])), None);
    }

    #[test]
    fn parse_usage_from_sse_finds_usage() {
        let sse = "data: {\"choices\":[]}\n\ndata: \
                   {\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":7}}\n\n";
        assert_eq!(parse_usage_from_sse(sse), Some(12));
    }

    #[test]
    fn parse_usage_from_sse_none_when_absent() {
        assert_eq!(parse_usage_from_sse("data: {\"choices\":[]}\n\n"), None);
    }

    #[test]
    fn chat_request_validation_accepts_valid_bodies() {
        let valid = json!({
            "model": "gemini-3.5-flash-lite",
            "messages": [
                {"role": "system", "content": "be brief"},
                {"role": "user", "content": [{"type": "text", "text": "hi"}]},
                {"role": "assistant", "content": null,
                 "tool_calls": [{"id": "call_1", "type": "function",
                                 "function": {"name": "get_weather", "arguments": "{}"}}]},
                {"role": "tool", "content": "sunny", "tool_call_id": "call_1"}
            ],
            "stream": true,
            "tools": [{"type": "function", "function": {"name": "get_weather",
                        "description": "w", "parameters": {}}}],
            "tool_choice": "auto",
            "temperature": 0.7,
            "max_tokens": 512,
            "stop": ["\n\n"],
            "response_format": {"type": "json_object"},
            "stream_options": {"include_usage": true}
        });
        assert_eq!(validate_chat_request(&valid), Ok(()));

        let minimal = json!({"messages": [{"role": "user", "content": "hi"}]});
        assert_eq!(validate_chat_request(&minimal), Ok(()));
    }

    #[test]
    fn chat_request_validation_rejects_invalid_bodies() {
        let cases = [
            (json!([1, 2]), "request body must be a JSON object"),
            (
                json!({"model": 5, "messages": [{"role": "user", "content": "x"}]}),
                "'model' must be a non-empty string",
            ),
            (
                json!({"messages": []}),
                "'messages' must be a non-empty array",
            ),
            (json!({}), "missing required field 'messages'"),
            (
                json!({"messages": [{"role": "system", "content": "x"},
                                 {"role": "klingon", "content": "x"}]}),
                "role 'klingon' is not allowed",
            ),
            (
                json!({"messages": [{"role": "user", "content": 3}]}),
                "must be a string, array, or null",
            ),
            (
                json!({"messages": [{"role": "user", "content": "x"}], "stream": "yes"}),
                "'stream' must be a boolean",
            ),
            (
                json!({"messages": [{"role": "user", "content": "x"}],
                    "tools": [{"type": "web_search"}]}),
                "tools[0].type must be \"function\"",
            ),
            (
                json!({"messages": [{"role": "user", "content": "x"}],
                    "tools": [{"type": "function", "function": {}}]}),
                "tools[0].function.name must be a non-empty string",
            ),
            (
                json!({"messages": [{"role": "user", "content": "x"}],
                    "tool_choice": {"function": {}}}),
                "'tool_choice' function must have a non-empty name",
            ),
            (
                json!({"messages": [{"role": "user", "content": "x"}],
                    "max_tokens": "lots"}),
                "'max_tokens' must be a number",
            ),
            (
                json!({"messages": [{"role": "user", "content": "x"}],
                    "stop": [1, 2]}),
                "'stop' must be a string or an array of strings",
            ),
        ];
        for (body, expected) in cases {
            let err = validate_chat_request(&body).unwrap_err();
            assert!(
                err.contains(expected),
                "body {body}: got '{err}', expected '{expected}'"
            );
        }
    }

    #[test]
    fn has_tool_calls_detects_tools_and_calls() {
        assert!(has_tool_calls(&json!({
            "model": "m",
            "tools": [{"type": "function", "function": {"name": "bash"}}]
        })));
        assert!(has_tool_calls(&json!({
            "model": "m",
            "messages": [
                {"role": "assistant", "tool_calls": [
                    {"id": "call_1", "type": "function", "function": {"name": "bash"}}
                ]},
                {"role": "tool", "tool_call_id": "call_1", "content": "ok"}
            ]
        })));
        assert!(!has_tool_calls(&json!({
            "model": "m",
            "messages": [{"role": "user", "content": "hi"}]
        })));
    }

    #[test]
    fn missing_echo_signatures_detects_unrepairable_calls() {
        let empty = HashMap::new();
        // Fresh tool request (no echoes) -> repairable/none needed.
        assert!(!missing_echo_signatures(
            &json!({
                "model": "m",
                "tools": [{"type": "function", "function": {"name": "bash"}}],
                "messages": [{"role": "user", "content": "hi"}]
            }),
            &empty
        ));
        // Echo with a stored signature -> repairable.
        let sigs = HashMap::from([("call_1".to_string(), "ts-1".to_string())]);
        assert!(!missing_echo_signatures(
            &json!({
                "messages": [
                    {"role": "assistant", "tool_calls": [
                        {"id": "call_1", "type": "function",
                         "function": {"name": "bash", "arguments": "{}"}}
                    ]}
                ]
            }),
            &sigs
        ));
        // Echo with an inline (client-supplied) signature -> NOT trusted:
        // unrepairable when not stored.
        assert!(missing_echo_signatures(
            &json!({
                "messages": [
                    {"role": "assistant", "tool_calls": [
                        {"id": "call_2", "type": "function",
                         "function": {"name": "bash", "arguments": "{}",
                                      "thought_signature": "inline"}}
                    ]}
                ]
            }),
            &empty
        ));
        // Echo missing both stored and inline -> unrepairable.
        assert!(missing_echo_signatures(
            &json!({
                "messages": [
                    {"role": "assistant", "tool_calls": [
                        {"id": "call_9", "type": "function",
                         "function": {"name": "bash", "arguments": "{}"}}
                    ]},
                    {"role": "tool", "tool_call_id": "call_9", "content": "ok"}
                ]
            }),
            &empty
        ));
    }

    #[test]
    fn inject_thought_signatures_patches_echoed_calls() {
        let mut body = json!({
            "model": "m",
            "messages": [
                {"role": "assistant", "tool_calls": [
                    {"id": "call_1", "type": "function",
                     "function": {"name": "bash", "arguments": "{}"}},
                    {"id": "call_2", "type": "function",
                     "function": {"name": "ls", "arguments": "{}",
                                  "thought_signature": "already"}},
                    {"id": "call_3", "type": "function",
                     "function": {"name": "curl", "arguments": "{}"}}
                ]}
            ]
        });
        let sigs = HashMap::from([("call_1".to_string(), "sig-1".to_string())]);
        let (stored, fallback) = inject_thought_signatures(&mut body, &sigs, Some("fb-sig"));
        // call_1 patched from stored sig; call_2 (inline) and call_3 patched
        // from fallback.
        assert_eq!(stored, 1);
        assert_eq!(fallback, 2);
        let calls = body["messages"][0]["tool_calls"].as_array().unwrap();
        assert_eq!(calls[0]["function"]["thought_signature"], "sig-1");
        assert_eq!(calls[0]["thought_signature"], "sig-1");
        // Stored signature also lands in the `extra_content.google` nesting
        // that Gemini itself uses for responses.
        assert_eq!(
            calls[0]["extra_content"]["google"]["thought_signature"],
            "sig-1"
        );
        // Inline (client-supplied) signatures are overwritten: call_2 has no
        // stored signature, so it falls back to the fallback value.
        assert_eq!(calls[1]["function"]["thought_signature"], "fb-sig");
        assert_eq!(calls[1]["thought_signature"], "fb-sig");
        // Unknown id with no fallback -> untouched; with fallback -> patched.
        assert_eq!(calls[2]["function"]["thought_signature"], "fb-sig");
        assert_eq!(calls[2]["thought_signature"], "fb-sig");
    }

    #[test]
    fn inject_thought_signatures_patches_content_function_call_parts() {
        // Some clients express tool calls as `content` array parts typed
        // `function_call` instead of `tool_calls`; these must be patched too,
        // otherwise Gemini still 400s on a call it sees but we never touched.
        let mut body = json!({
            "model": "m",
            "messages": [
                {"role": "assistant", "content": [
                    {"type": "text", "text": "let me check"},
                    {"type": "function_call", "id": "call_1",
                     "function": {"name": "bash", "arguments": "{}"}},
                    {"type": "function_call", "id": "call_x",
                     "function": {"name": "view", "arguments": "{}"}}
                ]}
            ]
        });
        let sigs = HashMap::from([("call_1".to_string(), "sig-1".to_string())]);
        let (stored, fallback) = inject_thought_signatures(&mut body, &sigs, Some("fb"));
        assert_eq!(stored, 1);
        assert_eq!(fallback, 1);
        let parts = body["messages"][0]["content"].as_array().unwrap();
        assert_eq!(parts[1]["function"]["thought_signature"], "sig-1");
        assert_eq!(parts[2]["function"]["thought_signature"], "fb");
    }

    #[test]
    fn inject_thought_signatures_matches_by_function_name() {
        // Client rewrote the call id; only the function name matches a stored
        // signature.
        let mut body = json!({
            "model": "m",
            "messages": [
                {"role": "assistant", "tool_calls": [
                    {"id": "client_xyz", "type": "function",
                     "function": {"name": "bash", "arguments": "{}"}}
                ]}
            ]
        });
        let sigs = HashMap::from([
            ("call_1".to_string(), "sig-by-id".to_string()),
            ("fn:bash".to_string(), "sig-by-name".to_string()),
        ]);
        let (stored, fallback) = inject_thought_signatures(&mut body, &sigs, Some("fb"));
        assert_eq!(stored, 1);
        assert_eq!(fallback, 0);
        assert_eq!(
            body["messages"][0]["tool_calls"][0]["function"]["thought_signature"],
            "sig-by-name"
        );
    }

    #[test]
    fn inject_thought_signatures_no_fallback_leaves_unknown_untouched() {
        let mut body = json!({
            "model": "m",
            "messages": [
                {"role": "assistant", "tool_calls": [
                    {"id": "call_9", "type": "function",
                     "function": {"name": "bash", "arguments": "{}"}}
                ]}
            ]
        });
        let sigs = HashMap::new();
        let (stored, fallback) = inject_thought_signatures(&mut body, &sigs, None);
        assert_eq!((stored, fallback), (0, 0));
        assert!(
            body["messages"][0]["tool_calls"][0]
                .get("thought_signature")
                .is_none()
        );
    }

    #[test]
    fn parse_thought_signatures_from_sse_pairs_id_and_signature() {
        // id before the signature.
        let sse = "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"id\":\"call_x\",\"function\"\
                   :{\"name\":\"bash\",\"thought_signature\":\"ts-abc\"}}]}}]}\n\n";
        let found = parse_thought_signatures_from_sse(sse);
        assert_eq!(
            found,
            vec![(
                "call_x".to_string(),
                Some("bash".to_string()),
                "ts-abc".to_string()
            )]
        );

        // Gemini shape: signature before the id in the same delta object.
        let gemini = "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\",\"tool_calls\":[{\"\
                      extra_content\":{\"google\":{\"thought_signature\":\"ts-g\"}},\"function\":\
                      {\"name\":\"bash\"},\"id\":\"call_y\",\"index\":0,\"type\":\"function\"\
                      }]}}]}\n\n";
        let found = parse_thought_signatures_from_sse(gemini);
        assert_eq!(
            found,
            vec![(
                "call_y".to_string(),
                Some("bash".to_string()),
                "ts-g".to_string()
            )]
        );
    }

    fn deployment_with_effort(effort: Option<&str>) -> Deployment {
        deployment_with_options(effort, false)
    }

    fn deployment_with_options(effort: Option<&str>, request_thinking: bool) -> Deployment {
        let model = crate::config::UpstreamModel {
            id:                         "m".to_string(),
            upstream_model:             None,
            tool_calling:               None,
            rpm_limit:                  None,
            tpm_limit:                  None,
            rpd_limit:                  None,
            tpd_limit:                  None,
            request_limits:             vec![],
            token_limits:               vec![],
            request_thinking:           Some(request_thinking),
            spacing_ratio:              None,
            sleep_between_calls_secs:   None,
            reasoning_effort:           effort.map(str::to_string),
            fallback_thought_signature: None,
            extra:                      HashMap::new(),
        };
        let endpoint = crate::config::ModelConfig {
            id:              "e".to_string(),
            base_url:        "http://127.0.0.1:9/v1".to_string(),
            api_key:         None,
            upstream_models: vec![model.clone()],
            extra:           HashMap::new(),
        };
        Deployment::new(&endpoint, &model)
    }

    #[test]
    fn apply_effort_level_injects_reasoning_effort() {
        let deployment = deployment_with_effort(Some("high"));
        let mut body = json!({"model": "m", "messages": []});
        assert!(apply_effort_level(&mut body, &deployment));
        assert_eq!(body["reasoning_effort"], "high");
    }

    #[test]
    fn apply_effort_level_without_config_injects_nothing() {
        let deployment = deployment_with_effort(None);
        let mut body = json!({"model": "m", "messages": []});
        assert!(!apply_effort_level(&mut body, &deployment));
        assert!(body.get("reasoning_effort").is_none());
    }

    #[test]
    fn client_thinking_param_wins_over_config() {
        let deployment = deployment_with_effort(Some("high"));
        let mut body =
            json!({"model": "m", "messages": [], "thinkingConfig": {"thinkingLevel": "LOW"}});
        assert!(!apply_effort_level(&mut body, &deployment));
        assert_eq!(body["thinkingConfig"]["thinkingLevel"], "LOW");
    }

    #[test]
    fn client_reasoning_effort_wins_over_config() {
        let deployment = deployment_with_effort(Some("high"));
        let mut body = json!({"model": "m", "messages": [], "reasoning_effort": "low"});
        assert!(!apply_effort_level(&mut body, &deployment));
        assert_eq!(body["reasoning_effort"], "low");
    }

    #[test]
    fn client_internal_reasoning_wins_over_config() {
        let deployment = deployment_with_effort(Some("high"));
        let mut body = json!({"model": "m", "messages": [], "internal_reasoning": true});
        assert!(!apply_effort_level(&mut body, &deployment));
        assert!(body.get("reasoning_effort").is_none());
    }

    #[test]
    fn request_thinking_injects_default_effort_when_none_configured() {
        let deployment = deployment_with_options(None, true);
        let mut body = json!({"model": "m", "messages": []});
        assert!(apply_effort_level(&mut body, &deployment));
        assert_eq!(body["reasoning_effort"], "medium");
    }

    #[test]
    fn request_thinking_uses_configured_effort_when_present() {
        let deployment = deployment_with_options(Some("high"), true);
        let mut body = json!({"model": "m", "messages": []});
        assert!(apply_effort_level(&mut body, &deployment));
        assert_eq!(body["reasoning_effort"], "high");
    }

    #[test]
    fn request_thinking_respects_client_thinking_param() {
        let deployment = deployment_with_options(None, true);
        let mut body = json!({"model": "m", "messages": [], "reasoning_effort": "low"});
        assert!(!apply_effort_level(&mut body, &deployment));
        assert_eq!(body["reasoning_effort"], "low");
    }

    #[test]
    fn limit_reset_time_parses_integer_retry_after() {
        let mut headers = header::HeaderMap::new();
        headers.insert("retry-after", HeaderValue::from_static("90"));
        let (d, src, scheme) = limit_reset_time(&headers, None).unwrap();
        assert_eq!(d.as_secs(), 90);
        assert_eq!(src, "retry-after");
        assert_eq!(scheme, "delta-seconds");
    }

    #[test]
    fn limit_reset_time_parses_fractional_retry_after() {
        let mut headers = header::HeaderMap::new();
        headers.insert("retry-after", HeaderValue::from_static("1.5"));
        let (d, src, scheme) = limit_reset_time(&headers, None).unwrap();
        assert_eq!(src, "retry-after");
        assert_eq!(scheme, "fractional-seconds");
        assert!((d.as_secs_f64() - 1.5).abs() < 1e-6);
    }

    #[test]
    fn limit_reset_time_parses_http_date_retry_after() {
        let future = std::time::SystemTime::now() + Duration::from_secs(3600);
        let date = httpdate::fmt_http_date(future);
        let mut headers = header::HeaderMap::new();
        headers.insert("retry-after", HeaderValue::from_str(&date).unwrap());
        let (d, src, scheme) = limit_reset_time(&headers, None).unwrap();
        assert_eq!(src, "retry-after");
        assert_eq!(scheme, "http-date");
        assert!((3595..3605).contains(&d.as_secs()));
    }

    #[test]
    fn limit_reset_time_parses_epoch_seconds_header_reset() {
        let future_epoch = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            + 120;
        let mut headers = header::HeaderMap::new();
        headers.insert(
            "x-ratelimit-reset",
            HeaderValue::from_str(&future_epoch.to_string()).unwrap(),
        );
        let (d, src, scheme) = limit_reset_time(&headers, None).unwrap();
        assert_eq!(src, "header-reset");
        assert_eq!(scheme, "epoch-seconds");
        assert!((115..125).contains(&d.as_secs()));
    }

    #[test]
    fn limit_reset_time_parses_epoch_millis_header_reset() {
        // Providers disagree on units: epoch milliseconds (as OpenRouter sends)
        // must decode to a sane duration, not ~57k years.
        let future_epoch_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis()
            + 120_000;
        let mut headers = header::HeaderMap::new();
        headers.insert(
            "x-ratelimit-reset",
            HeaderValue::from_str(&future_epoch_ms.to_string()).unwrap(),
        );
        let (d, src, scheme) = limit_reset_time(&headers, None).unwrap();
        assert_eq!(src, "header-reset");
        assert_eq!(scheme, "epoch-millis");
        assert!((115..125).contains(&d.as_secs()));
    }

    #[test]
    fn normalize_reset_parses_delta_seconds() {
        let (d, scheme) = normalize_reset(300).unwrap();
        assert_eq!(d.as_secs(), 300);
        assert_eq!(scheme, "delta-seconds");
    }

    #[test]
    fn normalize_reset_parses_delta_millis() {
        // 3,000,000 ms = 3000 s is above the delta-seconds plausibility
        // window (7 days), so only the delta-millis interpretation survives.
        let (d, scheme) = normalize_reset(3_000_000).unwrap();
        assert_eq!(d.as_secs(), 3000);
        assert_eq!(scheme, "delta-millis");
    }

    #[test]
    fn normalize_reset_parses_epoch_seconds() {
        let now_s = unix_now_secs();
        let (d, scheme) = normalize_reset(now_s + 120).unwrap();
        assert_eq!(d.as_secs(), 120);
        assert_eq!(scheme, "epoch-seconds");
    }

    #[test]
    fn normalize_reset_parses_epoch_millis() {
        let now_s = unix_now_secs();
        let (d, scheme) = normalize_reset((now_s + 120) * 1000).unwrap();
        assert_eq!(d.as_secs(), 120);
        assert_eq!(scheme, "epoch-millis");
    }

    #[test]
    fn normalize_reset_rejects_past_or_absurd_values() {
        let now_s = unix_now_secs();
        // Epoch in the past.
        assert!(normalize_reset(now_s - 10).is_none());
        // Epoch milliseconds in the past.
        assert!(normalize_reset((now_s - 10) * 1000).is_none());
        // Beyond every plausibility window (delta-ms included).
        assert!(normalize_reset(MAX_PLAUSIBLE_RESET_SECS * 1000 + 1).is_none());
        assert!(normalize_reset(u64::MAX).is_none());
    }

    #[test]
    fn limit_reset_time_parses_body_reset_field() {
        let body = json!({"error": {"message": "quota", "retry_after": 300}});
        let headers = header::HeaderMap::new();
        let (d, src, scheme) = limit_reset_time(&headers, Some(&body)).unwrap();
        assert_eq!(d.as_secs(), 300);
        assert_eq!(src, "body-reset");
        assert_eq!(scheme, "delta-seconds");
    }

    #[test]
    fn limit_reset_time_none_when_nothing_parseable() {
        assert!(limit_reset_time(&header::HeaderMap::new(), None).is_none());
        let mut headers = header::HeaderMap::new();
        headers.insert("retry-after", HeaderValue::from_static("not-a-date"));
        assert!(limit_reset_time(&headers, None).is_none());
    }

    #[test]
    fn limit_reset_time_rejects_nonfinite_or_negative_retry_after() {
        for value in ["nan", "-5", "inf", "-inf"] {
            let mut headers = header::HeaderMap::new();
            headers.insert("retry-after", HeaderValue::from_static(value));
            assert!(
                limit_reset_time(&headers, None).is_none(),
                "expected None for Retry-After = {value}"
            );
        }
    }

    #[test]
    fn error_response_with_retry_sets_ceiled_header() {
        // 1.9s must ceil to "2" so clients do not retry before clear.
        let resp = error_response_with_retry(
            StatusCode::TOO_MANY_REQUESTS,
            "blocked",
            Some(Duration::from_millis(1900)),
        );
        assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(resp.headers().get("Retry-After").unwrap(), "2");

        // Whole seconds pass through unchanged.
        let resp = error_response_with_retry(
            StatusCode::TOO_MANY_REQUESTS,
            "blocked",
            Some(Duration::from_secs(5)),
        );
        assert_eq!(resp.headers().get("Retry-After").unwrap(), "5");
    }

    #[test]
    fn error_response_with_retry_omits_header_when_none() {
        let resp = error_response_with_retry(StatusCode::TOO_MANY_REQUESTS, "blocked", None);
        assert!(resp.headers().get("Retry-After").is_none());
    }

    #[test]
    fn blocked_sleep_short_window_within_cap_is_unchanged() {
        let now = Instant::now();
        let retry_at = now + Duration::from_secs(10);
        let (sleep, probed) = blocked_sleep(
            retry_at,
            now,
            Duration::from_secs(300),
            false,
            Duration::from_secs(300),
        );
        assert_eq!(sleep, Duration::from_secs(10));
        assert!(!probed);
    }

    #[test]
    fn blocked_sleep_long_window_probe_is_capped_and_flagged() {
        let now = Instant::now();
        let retry_at = now + Duration::from_secs(86400);
        let (sleep, probed) = blocked_sleep(
            retry_at,
            now,
            Duration::from_secs(300),
            true,
            Duration::from_secs(60),
        );
        assert_eq!(sleep, Duration::from_secs(60));
        assert!(probed);
    }

    #[test]
    fn blocked_sleep_non_probe_caps_at_cap() {
        let now = Instant::now();
        let retry_at = now + Duration::from_secs(86400);
        let (sleep, probed) = blocked_sleep(
            retry_at,
            now,
            Duration::from_secs(300),
            false,
            Duration::from_secs(60),
        );
        assert_eq!(sleep, Duration::from_secs(300));
        assert!(!probed);
    }

    #[test]
    fn blocked_sleep_past_retry_at_is_zero() {
        let now = Instant::now();
        let retry_at = now - Duration::from_secs(5);
        let (sleep, probed) = blocked_sleep(
            retry_at,
            now,
            Duration::from_secs(300),
            true,
            Duration::from_secs(60),
        );
        assert_eq!(sleep, Duration::ZERO);
        assert!(!probed);
    }

    #[test]
    fn cooldown_until_floors_at_base_and_caps_at_max_wait() {
        let max_wait = Duration::from_secs(300);
        let now = Instant::now();

        // Parsed sooner than the base -> base wins (floor).
        let parsed = now + Duration::from_secs(1);
        let eff = cooldown_until(Duration::from_secs(30), Some(parsed), max_wait, now);
        assert!(eff >= now + Duration::from_secs(30));

        // Parsed far out -> honored but capped at max_wait.
        let parsed = now + Duration::from_secs(86400);
        let eff = cooldown_until(Duration::from_secs(30), Some(parsed), max_wait, now);
        let slack = Duration::from_millis(50);
        assert!(eff <= now + max_wait + slack);
        assert!(eff > now + Duration::from_secs(290));

        // No parsed value -> base only.
        let eff = cooldown_until(Duration::from_secs(30), None, max_wait, now);
        assert!(eff >= now + Duration::from_secs(30));
    }

    #[test]
    fn capped_tail_keeps_only_newest_bytes() {
        let mut buf = Vec::new();
        for i in 0..10u8 {
            push_capped_tail(&mut buf, &[i; 100], 256);
        }
        assert_eq!(buf.len(), 256);
        assert_eq!(*buf.first().unwrap(), 7); // oldest surviving chunk
        assert_eq!(*buf.last().unwrap(), 9);
    }

    #[test]
    fn full_capture_no_truncation_within_cap() {
        let mut buf = Vec::new();
        let mut truncated = false;
        truncated |= push_full_capture(&mut buf, b"ab", 8);
        truncated |= push_full_capture(&mut buf, b"cdef", 8);
        assert!(!truncated);
        assert_eq!(buf, b"abcdef");
    }

    #[test]
    fn full_capture_stops_at_cap_and_flags_truncation() {
        let cap = 250usize;
        let mut buf = Vec::new();
        let mut truncated = false;
        for i in 0..5u8 {
            truncated |= push_full_capture(&mut buf, &[i; 100], cap);
        }
        assert_eq!(buf.len(), cap);
        assert!(truncated);
        assert_eq!(*buf.first().unwrap(), 0);
        assert_eq!(*buf.last().unwrap(), 2);
    }
}
