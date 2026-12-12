pub mod admin;
pub mod agent;
pub mod automation;
pub mod chat_session;
pub mod compaction;
pub mod config_edit;
pub mod config_view;
pub mod delay;
pub mod delta;
pub mod forward;
pub mod limits;
pub mod markdown;
pub mod metrics;
pub mod openapi;
pub mod paging;
pub mod panels;
pub mod prometheus;
pub mod reserve;
pub mod retry;
pub mod sample;
pub mod scheduler;
pub mod search;
pub mod session_store;
pub mod sse;
pub mod status;
pub mod tools;
pub mod ui_state;
pub mod validate;

#[allow(unused_imports)]
use {
    self::forward::*,
    self::limits::*,
    self::reserve::*,
    self::sample::*,
    self::sse::*,
    self::tools::*,
    self::validate::*,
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
    http_body_util::BodyExt,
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
pub use {
    admin::{admin_dashboard, admin_signatures, admin_status, healthz, list_models},
    openapi::openapi_json,
    prometheus::metrics_scrape,
};

static REQ_COUNTER: AtomicU64 = AtomicU64::new(0);
const DEDUP_RESPONSE_CAP: usize = 1 << 23;
const DEDUP_CACHE_TTL: Duration = Duration::from_secs(30);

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
                metrics::request_finished();
                Poll::Ready(None)
            },
            Poll::Pending => Poll::Pending,
        }
    }
}

impl Drop for DeduplicatedResponseStream {
    fn drop(&mut self) {
        if self.permit.is_some() {
            metrics::request_finished();
        }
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

/// Token estimate for the conversation portion of a chat request: all
/// Character count of one message's `content` (string or array of text parts).
fn message_chars(msg: &Value) -> usize {
    let Some(content) = msg.get("content") else {
        return 0;
    };
    match content {
        Value::String(s) => s.len(),
        Value::Array(parts) => {
            parts
                .iter()
                .filter_map(|part| part.get("text").and_then(|t| t.as_str()))
                .map(str::len)
                .sum()
        },
        _ => 0,
    }
}

/// messages except the `system`/`developer` head, which compaction always
/// preserves verbatim and never summarizes. Used by the compaction threshold
/// so a huge instruction block alone does not trigger compaction.
fn estimate_conversation_tokens(body: &Value) -> u64 {
    let mut chars = 0usize;
    if let Some(messages) = body.get("messages").and_then(|m| m.as_array()) {
        for msg in messages {
            let role = msg.get("role").and_then(|r| r.as_str());
            if role == Some("system") || role == Some("developer") {
                continue;
            }
            chars += message_chars(msg);
        }
    }
    let reserve = body
        .get("max_tokens")
        .and_then(|v| v.as_u64())
        .unwrap_or(512);
    (chars as u64 / 4).saturating_add(reserve.min(4096))
}

/// Rough token estimate for a chat request: prompt chars/4 + output reserve.
fn estimate_tokens(body: &Value) -> u64 {
    let mut chars = 0usize;
    if let Some(messages) = body.get("messages").and_then(|m| m.as_array()) {
        for msg in messages {
            chars += message_chars(msg);
        }
    }
    let reserve = body
        .get("max_tokens")
        .and_then(|v| v.as_u64())
        .unwrap_or(512);
    (chars as u64 / 4).saturating_add(reserve.min(4096))
}

/// Token estimate for an array of chat messages (all roles), using the proxy
/// chars/4 heuristic. Public so the UI can render context-window usage.
pub fn estimate_messages_tokens(messages: &[Value]) -> u64 {
    messages.iter().map(|m| (message_chars(m) as u64) / 4).sum()
}

fn upstream_url(base: &str) -> String { format!("{}/chat/completions", base.trim_end_matches('/')) }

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

/// Outcome of an in-process chat completion. `Json` carries the full response
/// (or error) body; `Sse` carries raw SSE body chunks, which the caller may
/// parse into deltas. No HTTP framing or socket is involved.
#[derive(Debug)]
pub enum ChatOutcome {
    Json(Value),
    Sse(tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>),
}

/// Run a chat completion in-process, reusing the exact proxy pipeline
/// (validation, dedup, slot acquisition, routing, forwarding, streaming).
/// The UI and the HTTP handler share this single code path.
pub async fn complete_chat(state: &Arc<AppState>, body: Value) -> ChatOutcome {
    let response = chat_completions_inner(state, body).await;
    let is_sse = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("text/event-stream"));
    if is_sse {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let mut body = response.into_body();
        tokio::spawn(async move {
            while let Some(frame) = body.frame().await {
                match frame {
                    Ok(frame) => {
                        if let Ok(bytes) = frame.into_data()
                            && tx.send(bytes.to_vec()).is_err()
                        {
                            break;
                        }
                    },
                    Err(_) => break,
                }
            }
        });
        ChatOutcome::Sse(rx)
    } else {
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap_or_default();
        ChatOutcome::Json(serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }
}

pub async fn chat_completions(
    State(state): State<SharedState>,
    Json(body): Json<Value>,
) -> Response {
    chat_completions_inner(&state.0, body).await
}

/// Decide whether a tool-carrying request must be steered toward deployments
/// that can repair its echoed function calls. A request is steered when it
/// carries tool calls missing a usable stored thought signature and no
/// deployment in the routed pool supplies a fallback signature. The
/// `enable_tool_steering` config switch gates this entirely: when disabled,
/// no steering happens regardless of the request.
fn should_steer_only_capable(
    tool_steering: bool,
    body: &Value,
    signatures: &HashMap<String, String>,
    has_fallback_signature: bool,
) -> bool {
    if !tool_steering {
        return false;
    }
    let has_tools = has_tool_calls(body);
    let missing = missing_echo_signatures(body, signatures);
    tracing::debug!(
        has_tool_calls = has_tools,
        missing_echo_signatures = missing,
        has_fallback_signature,
        "tool-capability steering"
    );
    has_tools && missing && !has_fallback_signature
}

async fn chat_completions_inner(state: &Arc<AppState>, body: Value) -> Response {
    let request_id = new_request_id();
    let span = tracing::info_span!(
        "request",
        request_id = %request_id,
        model = tracing::field::Empty,
        stream = tracing::field::Empty,
    );
    async move {
        // Snapshot config flags into owned locals inside an inner block so the
        // read lock is released before any await (holding it across a
        // suspension would make this future !Send).
        let (strict_validation, tool_steering, context_buffer_size_turns) = {
            let cfg = state.cfg();
            (
                cfg.strict_request_validation,
                cfg.enable_tool_steering,
                cfg.context_buffer_size_turns,
            )
        };

        if let Err(message) = validate_chat_request(&body, strict_validation) {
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
            match state.deduplicated_requests.claim(request_key.clone()) {
                DedupClaim::Leader(leader) => break leader,
                DedupClaim::Existing(call) => {
                    tracing::debug!("duplicate chat request waiting on in-flight leader");
                    let Some(response) = call.response().await else {
                        tracing::debug!("duplicate leader became unshareable; re-claiming");
                        continue;
                    };
                    tracing::info!(
                        status = %response.status,
                        bytes = response.body.len(),
                        "reused response for duplicate chat request"
                    );
                    return cached_response(response);
                },
            }
        };

        let queued_at = Instant::now();
        let was_queued = state.active_requests.available_permits() == 0;
        if was_queued {
            tracing::info!("waiting for active request slot");
        }
        let permit = match state.active_requests.clone().acquire_owned().await {
            Ok(permit) => permit,
            Err(_) => {
                return error_response(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "chat request gate is closed",
                );
            },
        };
        metrics::request_started();
        if was_queued {
            tracing::info!(
                queued_ms = queued_at.elapsed().as_millis() as u64,
                "active request slot acquired"
            );
        }

        let model = body.get("model").and_then(|m| m.as_str());
        let streaming = body
            .get("stream")
            .and_then(|s| s.as_bool())
            .unwrap_or(false);
        tracing::Span::current().record("model", model);
        tracing::Span::current().record("stream", streaming);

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
            state.cfg().sample_every_n,
            state.cfg().sample_rate,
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
        let only_capable = should_steer_only_capable(
            tool_steering,
            &body,
            &state.signatures.lock().unwrap(),
            state.router().has_fallback_signature(routed_model),
        );

        // For mix mode, when the request exceeds every response deployment's
        // context window, compact the history with a compaction-only model and
        // forward the rebuilt request instead. Explicit model requests are
        // never rewritten onto another model. When compaction fails or still
        // does not fit (e.g. the compactor hit its quota), fall back to the
        // original request and route it exactly like a regular request.
        let conversation_tokens = estimate_conversation_tokens(&body);
        let router = state.router();
        let compaction_eligible = routed_model.is_none()
            && router.has_compactor_any()
            && router.needs_compaction_mix(estimated_tokens, conversation_tokens);
        // Turn-window buffering: when configured, send only the system prompt,
        // the most recent turns, and a running summary of older context —
        // regardless of mix/explicit routing (both Chat and Agent modes).
        let buffer_eligible =
            !compaction_eligible && context_buffer_size_turns > 0 && router.has_compactor_any();
        if compaction_eligible || buffer_eligible {
            metrics::compaction_trigger();
        }
        tracing::debug!(
            request_id,
            mix = routed_model.is_none(),
            estimated_tokens,
            conversation_tokens,
            threshold = ?router.compaction_threshold_tokens(),
            compaction_eligible,
            buffer_eligible,
            "compaction decision"
        );
        let request_body = if compaction_eligible || buffer_eligible {
            match crate::proxy::compaction::compact_history(
                state,
                &body,
                estimated_tokens,
                &request_id,
            )
            .await
            {
                Ok(rebuilt) => {
                    if compaction_eligible {
                        let rebuilt_tokens = estimate_tokens(&rebuilt);
                        if state.router().fits_any_mix_response(rebuilt_tokens) {
                            rebuilt
                        } else {
                            tracing::warn!(
                                request_id,
                                "compaction result still exceeds response context; forwarding \
                                 original request"
                            );
                            body.clone()
                        }
                    } else {
                        let rebuilt_tokens = estimate_tokens(&rebuilt);
                        let fits = match &routed_model {
                            Some(m) => state.router().fits_model(m, rebuilt_tokens),
                            None => state.router().fits_any_mix_response(rebuilt_tokens),
                        };
                        if fits {
                            rebuilt
                        } else {
                            tracing::warn!(
                                request_id,
                                "buffer result still exceeds response context; forwarding \
                                 original request"
                            );
                            body.clone()
                        }
                    }
                },
                Err(_) => {
                    tracing::warn!(request_id, "compaction failed; forwarding original request");
                    body.clone()
                },
            }
        } else {
            body.clone()
        };
        let estimated_tokens = estimate_tokens(&request_body);

        tracing::info!(
            model = ?model,
            mix = routed_model.is_none(),
            tokens = estimated_tokens,
            sampled,
            "handling chat completion request"
        );
        let start = Instant::now();
        let deadline = start + Duration::from_secs(state.cfg().max_wait_secs);
        let response = match acquire_model(
            state,
            routed_model,
            estimated_tokens,
            only_capable,
            Duration::ZERO,
            deadline,
        )
        .await
        {
            Ok((deployment, probe_waited, spacing_slept)) => {
                forward_completion(
                    state,
                    &deployment,
                    CompletionCtx {
                        body: &request_body,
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
                        deadline,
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
    include!("../../tests/unit/proxy.rs");
}
