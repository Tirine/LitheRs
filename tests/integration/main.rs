mod boot;
mod mcp;

use {
    axum::{
        Json,
        Router as AxumRouter,
        body::Body,
        extract::State,
        http::StatusCode,
        response::{IntoResponse, Response},
        routing::post,
    },
    futures::StreamExt,
    lithe_rs::{
        config::{Config, ModelConfig, UpstreamModel},
        limiter::RateLimit,
        proxy::{
            AppState,
            InflightSseRegistry,
            SharedState,
            admin_dashboard,
            admin_signatures,
            admin_status,
            chat_completions,
            healthz,
            list_models,
            openapi_json,
        },
        router::Router,
    },
    serde_json::{Value, json},
    std::{
        collections::HashMap,
        fs,
        path::PathBuf,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
        time::{Duration, SystemTime},
    },
    tokio::sync::Mutex,
};

/// A toy OpenAI-compatible upstream. Reports which port served the request by
/// embedding it in the response; counts requests; supports stream mode.
#[derive(Clone)]
struct MockUpstream {
    port: u16,
    hits: Arc<AtomicUsize>,
}

async fn mock_chat(State(mock): State<MockUpstream>, Json(body): Json<Value>) -> Response {
    mock.hits.fetch_add(1, Ordering::SeqCst);
    let streaming = body
        .get("stream")
        .and_then(|s| s.as_bool())
        .unwrap_or(false);

    if streaming {
        let chunks: Vec<Result<bytes::Bytes, std::convert::Infallible>> = vec![
            Ok(bytes::Bytes::from_static(
                b"data: {\"id\":\"1\",\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n",
            )),
            Ok(bytes::Bytes::from_static(
                b"data: {\"id\":\"1\",\"choices\":[],",
            )),
            Ok(bytes::Bytes::from_static(
                b"\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":7}}\n\n",
            )),
            Ok(bytes::Bytes::from_static(b"data: [DONE]\n\n")),
        ];
        let stream =
            futures::stream::iter(chunks).map(|c| c.map_err(|_| axum::Error::new("never")));
        Response::builder()
            .status(StatusCode::OK)
            .header("content-type", "text/event-stream")
            .body(Body::from_stream(stream))
            .unwrap()
    } else {
        let payload = json!({
            "id": "cmpl-1",
            "object": "chat.completion",
            "model": "up",
            "choices": [{"index": 0, "message": {"role": "assistant", "content": "hi"},
                         "finish_reason": "stop"}],
            "usage": {"prompt_tokens": 5, "completion_tokens": 7},
            "x_upstream": mock.port,
        });
        (StatusCode::OK, Json(payload)).into_response()
    }
}

async fn start_mock_upstream() -> (u16, Arc<AtomicUsize>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let hits = Arc::new(AtomicUsize::new(0));
    let mock = MockUpstream {
        port,
        hits: hits.clone(),
    };
    let app = AxumRouter::new()
        .route("/v1/chat/completions", post(mock_chat))
        .with_state(mock);
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (port, hits)
}

/// Records every request body it receives and answers a minimal completion.
#[derive(Clone)]
struct RecordingUpstream {
    bodies: Arc<Mutex<Vec<Value>>>,
}

/// Upstream that sleeps 30 s before answering, for cancellation tests.
async fn slow_chat() -> Response {
    tokio::time::sleep(Duration::from_secs(30)).await;
    (
        StatusCode::OK,
        Json(json!({
            "id": "cmpl-slow",
            "object": "chat.completion",
            "model": "up",
            "choices": [{"index": 0, "message": {"role": "assistant",
                                                 "content": "done"},
                         "finish_reason": "stop"}],
            "usage": {"prompt_tokens": 1, "completion_tokens": 1},
        })),
    )
        .into_response()
}

async fn recording_chat(
    State(mock): State<RecordingUpstream>,
    Json(body): Json<Value>,
) -> Response {
    mock.bodies.lock().await.push(body);
    let payload = json!({
        "id": "cmpl-r",
        "object": "chat.completion",
        "model": "up",
        "choices": [{"index": 0, "message": {"role": "assistant", "content": "hi"},
                     "finish_reason": "stop"}],
        "usage": {"prompt_tokens": 5, "completion_tokens": 7},
    });
    (StatusCode::OK, Json(payload)).into_response()
}

async fn start_recording_upstream() -> (u16, Arc<Mutex<Vec<Value>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let bodies = Arc::new(Mutex::new(Vec::new()));
    let app = AxumRouter::new()
        .route("/v1/chat/completions", post(recording_chat))
        .with_state(RecordingUpstream {
            bodies: bodies.clone(),
        });
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (port, bodies)
}

/// Rejects the first request that carries an injected `reasoning_effort` with
/// a 400, then accepts everything. Records bodies and counts hits.
#[derive(Clone)]
struct Conditional400Upstream {
    hits:   Arc<AtomicUsize>,
    bodies: Arc<Mutex<Vec<Value>>>,
}

async fn conditional400_chat(
    State(mock): State<Conditional400Upstream>,
    Json(body): Json<Value>,
) -> Response {
    let n = mock.hits.fetch_add(1, Ordering::SeqCst);
    mock.bodies.lock().await.push(body.clone());
    if n == 0 && body.get("reasoning_effort").is_some() {
        let error = json!({
            "error": {"message": "bad thinking level", "type": "invalid_request_error"}
        });
        return (StatusCode::BAD_REQUEST, Json(error)).into_response();
    }
    let payload = json!({
        "id": "cmpl-r",
        "object": "chat.completion",
        "model": "up",
        "choices": [{"index": 0, "message": {"role": "assistant", "content": "hi"},
                     "finish_reason": "stop"}],
        "usage": {"prompt_tokens": 5, "completion_tokens": 7},
    });
    (StatusCode::OK, Json(payload)).into_response()
}

async fn start_conditional400_upstream() -> (u16, Arc<AtomicUsize>, Arc<Mutex<Vec<Value>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let hits = Arc::new(AtomicUsize::new(0));
    let bodies = Arc::new(Mutex::new(Vec::new()));
    let app = AxumRouter::new()
        .route("/v1/chat/completions", post(conditional400_chat))
        .with_state(Conditional400Upstream {
            hits:   hits.clone(),
            bodies: bodies.clone(),
        });
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (port, hits, bodies)
}

/// Answers every request with a 429 quota error, so the proxy's compactor
/// attempts fail with an upstream rate-limit refusal.
#[derive(Clone)]
struct QuotaUpstream {
    hits: Arc<AtomicUsize>,
}

async fn quota_chat(State(mock): State<QuotaUpstream>, Json(_body): Json<Value>) -> Response {
    mock.hits.fetch_add(1, Ordering::SeqCst);
    let message = "You exceeded your current quota, please check your plan and billing details.";
    let error = json!({
        "error": {
            "message": message,
            "type": "rate_limit_error",
        }
    });
    (StatusCode::TOO_MANY_REQUESTS, Json(error)).into_response()
}

async fn start_quota_upstream() -> (u16, Arc<AtomicUsize>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let hits = Arc::new(AtomicUsize::new(0));
    let app = AxumRouter::new()
        .route("/v1/chat/completions", post(quota_chat))
        .with_state(QuotaUpstream { hits: hits.clone() });
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (port, hits)
}

struct RunningProxy {
    base: String,
}

async fn start_proxy(config: Config) -> RunningProxy {
    let router = Arc::new(Router::from_config(&config));
    let http = reqwest::Client::builder().build().unwrap();
    let active_requests = Arc::new(tokio::sync::Semaphore::new(config.max_concurrent_requests));
    let state = SharedState(Arc::new(AppState {
        router: Arc::new(std::sync::RwLock::new(router)),
        http,
        signatures: Arc::new(std::sync::Mutex::new(
            lithe_rs::sigcache::SignatureCache::new(),
        )),
        active_requests,
        deduplicated_requests: Arc::new(lithe_rs::proxy::DeduplicatedRequests::default()),
        inflight_sse: Arc::new(InflightSseRegistry::default()),
        config: std::sync::RwLock::new(config),
    }));
    let app = AxumRouter::new()
        .route("/healthz", axum::routing::get(healthz))
        .route("/openapi.json", axum::routing::get(openapi_json))
        .route("/v1/models", axum::routing::get(list_models))
        .route("/v1/admin/", axum::routing::get(admin_dashboard))
        .route("/v1/admin/status", axum::routing::get(admin_status))
        .route("/v1/admin/signatures", axum::routing::get(admin_signatures))
        .route("/v1/chat/completions", post(chat_completions))
        .with_state(state);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    RunningProxy {
        base: format!("http://127.0.0.1:{port}"),
    }
}

async fn start_proxy_with_reload(config: Config, path: std::path::PathBuf) -> RunningProxy {
    let router = Arc::new(Router::from_config(&config));
    let http = reqwest::Client::builder().build().unwrap();
    let active_requests = Arc::new(tokio::sync::Semaphore::new(config.max_concurrent_requests));
    let state = SharedState(Arc::new(AppState {
        router: Arc::new(std::sync::RwLock::new(router)),
        http,
        signatures: Arc::new(std::sync::Mutex::new(
            lithe_rs::sigcache::SignatureCache::new(),
        )),
        active_requests,
        deduplicated_requests: Arc::new(lithe_rs::proxy::DeduplicatedRequests::default()),
        inflight_sse: Arc::new(InflightSseRegistry::default()),
        config: std::sync::RwLock::new(config),
    }));
    lithe_rs::reload::spawn_config_watcher(state.0.clone(), path, Duration::from_millis(150));

    let app = AxumRouter::new()
        .route("/healthz", axum::routing::get(healthz))
        .route("/openapi.json", axum::routing::get(openapi_json))
        .route("/v1/models", axum::routing::get(list_models))
        .route("/v1/admin/", axum::routing::get(admin_dashboard))
        .route("/v1/admin/status", axum::routing::get(admin_status))
        .route("/v1/admin/signatures", axum::routing::get(admin_signatures))
        .route("/v1/chat/completions", post(chat_completions))
        .with_state(state);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    RunningProxy {
        base: format!("http://127.0.0.1:{port}"),
    }
}

async fn list_model_ids(proxy: &RunningProxy) -> Vec<String> {
    let resp = reqwest::Client::new()
        .get(format!("{}/v1/models", proxy.base))
        .send()
        .await
        .unwrap();
    let v: Value = resp.json().await.unwrap();
    v["data"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|m| m["id"].as_str().map(str::to_string))
        .collect()
}

fn model(id: &str, base_url: &str, rpm: Option<u32>, tpm: Option<u64>) -> ModelConfig {
    ModelConfig {
        id:                format!("endpoint-{id}"),
        base_url:          base_url.to_string(),
        api_key:           None,
        reasoning_efforts: None,
        upstream_models:   vec![UpstreamModel {
            quota_group:                None,
            id:                         id.to_string(),
            upstream_model:             None,
            tool_calling:               None,
            rpm_limit:                  rpm,
            tpm_limit:                  tpm,
            rpd_limit:                  None,
            tpd_limit:                  None,
            request_limits:             vec![],
            token_limits:               vec![],
            request_thinking:           None,
            spacing_ratio:              None,
            sleep_between_calls_secs:   None,
            reasoning_effort:           None,
            reasoning_efforts:          None,
            inject_thought_signatures:  true,
            fallback_thought_signature: None,
            context_window_tokens:      None,
            compaction_only:            false,
            extra:                      HashMap::new(),
        }],
        extra:             HashMap::new(),
    }
}

fn model_ctx(id: &str, base_url: &str, ctx: Option<u64>, compaction: bool) -> ModelConfig {
    ModelConfig {
        id:                format!("endpoint-{id}"),
        base_url:          base_url.to_string(),
        api_key:           None,
        reasoning_efforts: None,
        upstream_models:   vec![UpstreamModel {
            quota_group:                None,
            id:                         id.to_string(),
            upstream_model:             None,
            tool_calling:               None,
            rpm_limit:                  None,
            tpm_limit:                  None,
            rpd_limit:                  None,
            tpd_limit:                  None,
            request_limits:             vec![],
            token_limits:               vec![],
            request_thinking:           None,
            spacing_ratio:              None,
            sleep_between_calls_secs:   None,
            reasoning_effort:           None,
            reasoning_efforts:          None,
            inject_thought_signatures:  true,
            fallback_thought_signature: None,
            context_window_tokens:      ctx,
            compaction_only:            compaction,
            extra:                      HashMap::new(),
        }],
        extra:             HashMap::new(),
    }
}

/// Like [`model`] but with a configured per-model reasoning effort.
fn model_with_effort(id: &str, base_url: &str, effort: &str) -> ModelConfig {
    ModelConfig {
        id:                format!("endpoint-{id}"),
        base_url:          base_url.to_string(),
        api_key:           None,
        reasoning_efforts: None,
        upstream_models:   vec![UpstreamModel {
            quota_group:                None,
            id:                         id.to_string(),
            upstream_model:             None,
            tool_calling:               None,
            rpm_limit:                  Some(10),
            tpm_limit:                  None,
            rpd_limit:                  None,
            tpd_limit:                  None,
            request_limits:             vec![],
            token_limits:               vec![],
            request_thinking:           None,
            spacing_ratio:              None,
            sleep_between_calls_secs:   None,
            reasoning_effort:           Some(effort.to_string()),
            reasoning_efforts:          None,
            inject_thought_signatures:  true,
            fallback_thought_signature: None,
            context_window_tokens:      None,
            compaction_only:            false,
            extra:                      HashMap::new(),
        }],
        extra:             HashMap::new(),
    }
}

fn config_with(models: Vec<ModelConfig>, max_wait_secs: u64) -> Config {
    Config {
        retry_jitter_secs: 0.0,
        quota_groups: HashMap::new(),
        listen_addr: "127.0.0.1:0".to_string(),
        max_wait_secs,
        max_concurrent_requests: 1,
        non_blocking_429: false,
        upstream_timeout_secs: 10,
        upstream_cooldown_secs: 2,
        upstream_backoff_factor: 2.0,
        relay_failed_ttl_secs: 300,
        limits_state_path: None,
        limits_persist_interval_secs: 5,
        signatures_state_path: None,
        long_limit_min_secs: 600,
        probe_interval_secs: 300,
        shutdown_grace_secs: 5,
        admin_token: None,
        capture_full_stream: false,
        capture_stream_cap_bytes: 8 << 20,
        sample_every_n: 0,
        sample_rate: 0.0,
        compaction_threshold_tokens: None,
        extra_fonts: Vec::new(),
        font_dir: None,
        max_agent_iterations: 10,
        visible_messages: 30,
        show_more_increment: 30,
        session_list_page_size: 10,
        history_file: ".lithe_ui_history.json".to_string(),
        session_dir: ".lithe_sessions".to_string(),
        skill_overrides: HashMap::new(),
        allowed_run_commands: None,
        run_command_timeout_secs: 30,
        workspace_refresh_interval_secs: 30.0,
        show_tool_calls_in_conversation: false,
        show_reasoning_in_conversation: true,
        auto_fold_reasoning: true,
        context_buffer_size_turns: 0,
        otel_exporter_otlp_endpoint: None,
        remove_none_reasoning: false,
        compaction_summarize_instruction: lithe_rs::config::SUMMARIZE_INSTRUCTION.to_string(),
        tool_elision_placeholder: lithe_rs::config::TOOL_ELISION_PLACEHOLDER.to_string(),
        compact_tool_payloads: false,
        normalize_finish_reason: true,
        treat_content_filter_as_terminal: true,
        enable_tool_steering: true,
        inject_active_skill_instructions: true,
        strict_request_validation: true,
        models,
        extra: HashMap::new(),
    }
}

async fn chat(proxy: &RunningProxy, model: &str, streaming: bool) -> (StatusCode, Value) {
    let (status, value, _) = chat_with_headers(proxy, model, streaming).await;
    (status, value)
}

async fn chat_with_content(
    proxy: &RunningProxy,
    model: &str,
    content: &str,
    streaming: bool,
) -> (StatusCode, Value) {
    let (status, value, _) = send_chat_with_headers(proxy, model, content, streaming).await;
    (status, value)
}

async fn chat_with_headers(
    proxy: &RunningProxy,
    model: &str,
    streaming: bool,
) -> (StatusCode, Value, reqwest::header::HeaderMap) {
    send_chat_with_headers(proxy, model, "hello", streaming).await
}

async fn send_chat_with_headers(
    proxy: &RunningProxy,
    model: &str,
    content: &str,
    streaming: bool,
) -> (StatusCode, Value, reqwest::header::HeaderMap) {
    let body = json!({
        "model": model,
        "stream": streaming,
        "messages": [{"role": "user", "content": content}],
    });
    let resp = reqwest::Client::new()
        .post(format!("{}/v1/chat/completions", proxy.base))
        .json(&body)
        .send()
        .await
        .unwrap();
    let status = resp.status();
    let headers = resp.headers().clone();
    let text = resp.text().await.unwrap();
    let value = serde_json::from_str(&text).unwrap_or_else(|_| json!({"raw": text}));
    (status, value, headers)
}

#[tokio::test(flavor = "multi_thread")]
async fn rejects_invalid_chat_bodies_with_400() {
    let (p1, _hits) = start_mock_upstream().await;
    let cfg = config_with(
        vec![model(
            "m",
            &format!("http://127.0.0.1:{p1}/v1"),
            Some(10),
            None,
        )],
        5,
    );
    let proxy = start_proxy(cfg).await;

    let invalid = json!({"model": "m", "messages": [{"role": "wizard", "content": "hi"}]});
    let resp = reqwest::Client::new()
        .post(format!("{}/v1/chat/completions", proxy.base))
        .json(&invalid)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let value: Value = resp.json().await.unwrap();
    assert_eq!(value["error"]["type"], "invalid_request_error");
    assert!(value["error"]["message"].as_str().unwrap().contains("role"));

    // A valid body still routes upstream.
    let (status, _) = chat(&proxy, "m", false).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test(flavor = "multi_thread")]
async fn non_strict_validation_forwards_request_with_invalid_optional_field() {
    // Opt-out case for `strict_request_validation: false`: a malformed
    // optional field (`stream` not a boolean) is ignored and the request is
    // forwarded upstream instead of returning 400.
    let (p1, hits) = start_mock_upstream().await;
    let mut cfg = config_with(
        vec![model("m", &format!("http://127.0.0.1:{p1}/v1"), None, None)],
        5,
    );
    cfg.strict_request_validation = false;
    let proxy = start_proxy(cfg).await;

    let body = json!({
        "model": "m",
        "messages": [{"role": "user", "content": "hello"}],
        "stream": "not-a-bool",
    });
    let resp = reqwest::Client::new()
        .post(format!("{}/v1/chat/completions", proxy.base))
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        hits.load(Ordering::SeqCst),
        1,
        "request must reach upstream in non-strict mode"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn routes_across_two_limited_deployments() {
    let (p1, hits1) = start_mock_upstream().await;
    let (p2, hits2) = start_mock_upstream().await;
    let cfg = config_with(
        vec![
            model("m", &format!("http://127.0.0.1:{p1}/v1"), Some(10), None),
            model("m", &format!("http://127.0.0.1:{p2}/v1"), Some(10), None),
        ],
        5,
    );
    let proxy = start_proxy(cfg).await;

    let (s1, v1) = chat_with_content(&proxy, "m", "first request", false).await;
    let (s2, v2) = chat_with_content(&proxy, "m", "second request", false).await;
    assert_eq!(s1, StatusCode::OK);
    assert_eq!(s2, StatusCode::OK);
    // Load-based cycling: second request must hit the other deployment.
    assert_ne!(v1["x_upstream"], v2["x_upstream"]);
    assert_eq!(
        hits1.load(Ordering::SeqCst) + hits2.load(Ordering::SeqCst),
        2
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn falls_back_to_unlimited_when_limited_deployment_exhausted() {
    let (p1, _) = start_mock_upstream().await;
    let (p2, hits2) = start_mock_upstream().await;
    let cfg = config_with(
        vec![
            model("m", &format!("http://127.0.0.1:{p1}/v1"), Some(1), None),
            model("m", &format!("http://127.0.0.1:{p2}/v1"), None, None),
        ],
        5,
    );
    let proxy = start_proxy(cfg).await;

    // First request uses the limited deployment.
    let (s1, v1) = chat_with_content(&proxy, "m", "first request", false).await;
    assert_eq!(s1, StatusCode::OK);
    assert_eq!(v1["x_upstream"], Value::from(p1));

    // Limited slot exhausted; second immediately goes to the unlimited
    // fallback.
    let (s2, v2) = chat_with_content(&proxy, "m", "second request", false).await;
    assert_eq!(s2, StatusCode::OK);
    assert_eq!(v2["x_upstream"], Value::from(p2));
    assert_eq!(hits2.load(Ordering::SeqCst), 1);
}

/// Build an endpoint whose single model has one request limit `{value, time}`
/// and an inter-call spacing ratio.
fn spaced_model(
    id: &str,
    base_url: &str,
    value: u64,
    time: f64,
    spacing_ratio: f64,
) -> ModelConfig {
    ModelConfig {
        id:                format!("endpoint-{id}"),
        base_url:          base_url.to_string(),
        api_key:           None,
        reasoning_efforts: None,
        upstream_models:   vec![UpstreamModel {
            quota_group:                None,
            id:                         id.to_string(),
            upstream_model:             None,
            tool_calling:               None,
            rpm_limit:                  None,
            tpm_limit:                  None,
            rpd_limit:                  None,
            tpd_limit:                  None,
            request_limits:             vec![RateLimit { value, time }],
            token_limits:               vec![],
            request_thinking:           None,
            spacing_ratio:              Some(spacing_ratio),
            sleep_between_calls_secs:   None,
            reasoning_effort:           None,
            reasoning_efforts:          None,
            inject_thought_signatures:  true,
            fallback_thought_signature: None,
            context_window_tokens:      None,
            compaction_only:            false,
            extra:                      HashMap::new(),
        }],
        extra:             HashMap::new(),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn inter_call_spacing_delays_requests_to_the_model() {
    let (p1, hits1) = start_mock_upstream().await;
    // 1 request per 1s period × 0.2 ratio → 200ms sleep per call.
    let cfg = config_with(
        vec![spaced_model(
            "m",
            &format!("http://127.0.0.1:{p1}/v1"),
            1,
            1.0,
            0.2,
        )],
        5,
    );
    let proxy = start_proxy(cfg).await;

    let started = std::time::Instant::now();
    let (s, _) = chat(&proxy, "m", false).await;
    let elapsed = started.elapsed();
    assert_eq!(s, StatusCode::OK);
    assert_eq!(hits1.load(Ordering::SeqCst), 1);
    // The 200ms spacing must show up in the round-trip (tolerance below it to
    // avoid flakiness).
    assert!(
        elapsed >= Duration::from_millis(150),
        "expected spacing delay, elapsed={elapsed:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn fixed_sleep_between_calls_on_unlimited_deployment() {
    let (p1, hits1) = start_mock_upstream().await;
    // No rate limits at all; a 200ms fixed sleep paces calls regardless.
    let mut m = model("m", &format!("http://127.0.0.1:{p1}/v1"), None, None);
    m.upstream_models[0].sleep_between_calls_secs = Some(0.2);
    let proxy = start_proxy(config_with(vec![m], 5)).await;

    let started = std::time::Instant::now();
    let (s, _) = chat(&proxy, "m", false).await;
    let elapsed = started.elapsed();
    assert_eq!(s, StatusCode::OK);
    assert_eq!(hits1.load(Ordering::SeqCst), 1);
    assert!(
        elapsed >= Duration::from_millis(150),
        "expected fixed sleep delay, elapsed={elapsed:?}"
    );
}

/// An upstream that fails with 429 for the first `failures` requests, then
/// succeeds. Used to exercise the upstream-error fallback.
#[derive(Clone)]
struct FlakyUpstream {
    port:          u16,
    failures_left: Arc<AtomicUsize>,
    hits:          Arc<AtomicUsize>,
}

async fn flaky_chat(State(mock): State<FlakyUpstream>, Json(_body): Json<Value>) -> Response {
    mock.hits.fetch_add(1, Ordering::SeqCst);
    if mock.failures_left.fetch_sub(1, Ordering::SeqCst) > 0 {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({"error": {"message": "quota exceeded", "type": "rate_limit_error"}})),
        )
            .into_response();
    }
    let payload = json!({
        "id": "cmpl-1",
        "object": "chat.completion",
        "model": "up",
        "choices": [{"index": 0, "message": {"role": "assistant", "content": "hi"},
                     "finish_reason": "stop"}],
        "usage": {"prompt_tokens": 5, "completion_tokens": 7},
        "x_upstream": mock.port,
    });
    (StatusCode::OK, Json(payload)).into_response()
}

async fn start_flaky_upstream(failures: usize) -> (u16, Arc<AtomicUsize>, Arc<AtomicUsize>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let hits = Arc::new(AtomicUsize::new(0));
    let failures_left = Arc::new(AtomicUsize::new(failures));
    let mock = FlakyUpstream {
        port,
        failures_left: failures_left.clone(),
        hits: hits.clone(),
    };
    let app = AxumRouter::new()
        .route("/v1/chat/completions", post(flaky_chat))
        .with_state(mock);
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (port, hits, failures_left)
}

/// An upstream that always refuses with a content-filter error at status 502,
/// mimicking a provider gateway that wraps safety refusals as 5xx.
#[derive(Clone)]
struct ContentFilterUpstream {
    hits: Arc<AtomicUsize>,
}

async fn content_filter_chat(
    State(mock): State<ContentFilterUpstream>,
    Json(_body): Json<Value>,
) -> Response {
    mock.hits.fetch_add(1, Ordering::SeqCst);
    let error = json!({
        "error": {
            "message": "I'm sorry, but I can't help with this because it involves \
                        potentially dangerous or harmful content.",
            "type": "content_filter_error",
            "param": null,
            "code": "content_filter",
        }
    });
    (StatusCode::BAD_GATEWAY, Json(error)).into_response()
}

async fn start_content_filter_upstream() -> (u16, Arc<AtomicUsize>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let hits = Arc::new(AtomicUsize::new(0));
    let app = AxumRouter::new()
        .route("/v1/chat/completions", post(content_filter_chat))
        .with_state(ContentFilterUpstream { hits: hits.clone() });
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (port, hits)
}

#[tokio::test(flavor = "multi_thread")]
async fn upstream_error_falls_back_to_another_deployment() {
    let (p_flaky, hits_flaky, left_flaky) = start_flaky_upstream(2).await;
    let (p_ok, hits_ok) = start_mock_upstream().await;
    let cfg = config_with(
        vec![
            model(
                "m",
                &format!("http://127.0.0.1:{p_flaky}/v1"),
                Some(100),
                None,
            ),
            model("m", &format!("http://127.0.0.1:{p_ok}/v1"), None, None),
        ],
        5,
    );
    let proxy = start_proxy(cfg).await;

    // First request hits the limited deployment, gets 429, then falls back to
    // the healthy unlimited one.
    let (status, value) = chat(&proxy, "m", false).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(value["x_upstream"], Value::from(p_ok));
    assert_eq!(hits_flaky.load(Ordering::SeqCst), 1);
    assert_eq!(hits_ok.load(Ordering::SeqCst), 1);
    assert_eq!(left_flaky.load(Ordering::SeqCst), 1);

    // Second request must also avoid the cooling-down deployment.
    let (status2, value2) = chat(&proxy, "m", false).await;
    assert_eq!(status2, StatusCode::OK);
    assert_eq!(value2["x_upstream"], Value::from(p_ok));
}

#[tokio::test(flavor = "multi_thread")]
async fn fallback_spacing_only_waits_for_the_remaining_request_delay() {
    let (p_flaky, ..) = start_flaky_upstream(1).await;
    let (p_ok, _) = start_mock_upstream().await;
    let mut first = model(
        "m",
        &format!("http://127.0.0.1:{p_flaky}/v1"),
        Some(100),
        None,
    );
    first.upstream_models[0].sleep_between_calls_secs = Some(0.2);
    let mut second = model("m", &format!("http://127.0.0.1:{p_ok}/v1"), None, None);
    second.upstream_models[0].sleep_between_calls_secs = Some(0.4);
    let proxy = start_proxy(config_with(vec![first, second], 5)).await;

    let started = std::time::Instant::now();
    let (status, _) = chat(&proxy, "m", false).await;
    let elapsed = started.elapsed();

    assert_eq!(status, StatusCode::OK);
    assert!(
        elapsed >= Duration::from_millis(350),
        "both attempts should satisfy the 400ms largest spacing, elapsed={elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_millis(550),
        "fallback should wait only the extra 200ms, elapsed={elapsed:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn content_filter_refusal_returns_400_immediately_without_retries() {
    let (p_filter, hits_filter) = start_content_filter_upstream().await;
    let cfg = config_with(
        vec![model(
            "m",
            &format!("http://127.0.0.1:{p_filter}/v1"),
            None,
            None,
        )],
        30,
    );
    let proxy = start_proxy(cfg).await;

    for streaming in [false, true] {
        let started = std::time::Instant::now();
        let (status, value) = chat(&proxy, "m", streaming).await;
        let elapsed = started.elapsed();

        // Terminal 400, not the upstream's 502, and no retry loop.
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(value["error"]["type"], "content_filter_error");
        assert_eq!(value["error"]["code"], "content_filter");
        assert!(
            elapsed < Duration::from_secs(2),
            "content-filter refusal must fail fast, elapsed={elapsed:?}"
        );
    }
    assert_eq!(
        hits_filter.load(Ordering::SeqCst),
        2,
        "each request must hit upstream exactly once (no retries)"
    );
}

/// An upstream that refuses its first request with a content-filter error
/// (502), then serves normal completions. Used to show the retry/cooldown
/// path recovers when `treat_content_filter_as_terminal` is off.
#[derive(Clone)]
struct ContentFilterThenOkUpstream {
    port: u16,
    hits: Arc<AtomicUsize>,
}

async fn content_filter_then_ok_chat(
    State(mock): State<ContentFilterThenOkUpstream>,
    Json(_body): Json<Value>,
) -> Response {
    let n = mock.hits.fetch_add(1, Ordering::SeqCst);
    if n == 0 {
        let error = json!({
            "error": {
                "message": "I'm sorry, but I can't help with this because it involves \
                            potentially dangerous or harmful content.",
                "type": "content_filter_error",
                "param": null,
                "code": "content_filter",
            }
        });
        return (StatusCode::BAD_GATEWAY, Json(error)).into_response();
    }
    let payload = json!({
        "id": "cmpl-1",
        "object": "chat.completion",
        "model": "up",
        "choices": [{"index": 0, "message": {"role": "assistant", "content": "hi"},
                     "finish_reason": "stop"}],
        "usage": {"prompt_tokens": 5, "completion_tokens": 7},
        "x_upstream": mock.port,
    });
    (StatusCode::OK, Json(payload)).into_response()
}

async fn start_content_filter_then_ok_upstream() -> (u16, Arc<AtomicUsize>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let hits = Arc::new(AtomicUsize::new(0));
    let mock = ContentFilterThenOkUpstream {
        port,
        hits: hits.clone(),
    };
    let app = AxumRouter::new()
        .route("/v1/chat/completions", post(content_filter_then_ok_chat))
        .with_state(mock);
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (port, hits)
}

#[tokio::test(flavor = "multi_thread")]
async fn content_filter_opt_out_retries_and_recovers() {
    // `treat_content_filter_as_terminal: false`: the first refusal goes
    // through the retry/cooldown path and the follow-up attempt succeeds,
    // instead of the terminal-400 shortcut.
    let (p_filter, hits_filter) = start_content_filter_then_ok_upstream().await;
    let mut cfg = config_with(
        vec![model(
            "m",
            &format!("http://127.0.0.1:{p_filter}/v1"),
            None,
            None,
        )],
        5,
    );
    cfg.treat_content_filter_as_terminal = false;
    cfg.upstream_cooldown_secs = 1;
    let proxy = start_proxy(cfg).await;

    let (status, value) = chat(&proxy, "m", false).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(value["x_upstream"], Value::from(p_filter));
    assert_eq!(
        hits_filter.load(Ordering::SeqCst),
        2,
        "must retry once after the refusal"
    );
}

/// An upstream that rejects tool-calling requests with 400 (like Gemini when
/// a thought_signature is missing), but serves plain requests fine.
#[derive(Clone)]
struct Tool400Upstream {
    port: u16,
    hits: Arc<AtomicUsize>,
}

async fn tool400_chat(State(mock): State<Tool400Upstream>, Json(body): Json<Value>) -> Response {
    mock.hits.fetch_add(1, Ordering::SeqCst);
    let has_tools = body.get("tools").is_some()
        || body
            .get("messages")
            .and_then(|m| m.as_array())
            .is_some_and(|msgs| msgs.iter().any(|m| m.get("tool_calls").is_some()));
    if has_tools {
        let message = "Function call is missing a thought_signature";
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": {"message": message, "type": "invalid_argument"}})),
        )
            .into_response();
    }
    let payload = json!({
        "id": "cmpl-1",
        "object": "chat.completion",
        "model": "up",
        "choices": [{"index": 0, "message": {"role": "assistant", "content": "hi"},
                     "finish_reason": "stop"}],
        "usage": {"prompt_tokens": 5, "completion_tokens": 7},
        "x_upstream": mock.port,
    });
    (StatusCode::OK, Json(payload)).into_response()
}

async fn start_tool400_upstream() -> (u16, Arc<AtomicUsize>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let hits = Arc::new(AtomicUsize::new(0));
    let mock = Tool400Upstream {
        port,
        hits: hits.clone(),
    };
    let app = AxumRouter::new()
        .route("/v1/chat/completions", post(tool400_chat))
        .with_state(mock);
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (port, hits)
}

/// An upstream that mimics Gemini's strict thought-signature validation:
/// tool echoes are rejected with 400 unless the echoed function call carries
/// a `thought_signature`.
#[derive(Clone)]
struct SigCheckingUpstream {
    seen: Arc<std::sync::Mutex<Vec<Value>>>,
}

async fn sig_checking_chat(
    State(mock): State<SigCheckingUpstream>,
    Json(body): Json<Value>,
) -> Response {
    mock.seen.lock().unwrap().push(body.clone());
    let echo_has_sig = body
        .get("messages")
        .and_then(|m| m.as_array())
        .and_then(|msgs| {
            msgs.iter().find_map(|m| {
                m.get("tool_calls")
                    .and_then(|c| c.as_array())
                    .and_then(|calls| {
                        calls.iter().find_map(|call| {
                            call.get("thought_signature")
                                .and_then(|s| s.as_str())
                                .or_else(|| {
                                    call.get("function")
                                        .and_then(|f| f.get("thought_signature"))
                                        .and_then(|s| s.as_str())
                                })
                        })
                    })
            })
        })
        .is_some();
    if echo_has_sig {
        let payload = json!({
            "id": "1", "object": "chat.completion", "model": "g",
            "choices": [{"index": 0, "message": {"role": "assistant", "content": "ok"},
                         "finish_reason": "stop"}],
            "usage": {"prompt_tokens": 1, "completion_tokens": 1}
        });
        (StatusCode::OK, Json(payload)).into_response()
    } else {
        (
            StatusCode::BAD_REQUEST,
            Json(json!([{"error": {"code": 400,
                "message": "Function call is missing a thought_signature in functionCall parts",
                "status": "INVALID_ARGUMENT"}}])),
        )
            .into_response()
    }
}

async fn start_sig_checking_upstream() -> (u16, Arc<std::sync::Mutex<Vec<Value>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mock = SigCheckingUpstream { seen: seen.clone() };
    let app = AxumRouter::new()
        .route("/v1/chat/completions", post(sig_checking_chat))
        .with_state(mock);
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (port, seen)
}

#[tokio::test(flavor = "multi_thread")]
async fn tool_echo_with_missing_signature_is_repaired_with_fallback() {
    // Gemini-like upstream that enforces a thought_signature on echoed calls.
    let (p_g, seen_g) = start_sig_checking_upstream().await;
    // Fallback left unset -> built-in skip-validation signature is injected.
    let gemini = model("g", &format!("http://127.0.0.1:{p_g}/v1"), Some(10), None);
    let cfg = config_with(vec![gemini], 5);
    let proxy = start_proxy(cfg).await;

    // Echo a tool call with no thought_signature at all. The relay cannot
    // find a stored signature, so it injects the fallback; Gemini accepts.
    let body = json!({
        "model": "any",
        "messages": [
            {"role": "user", "content": "list files"},
            {"role": "assistant", "content": null, "tool_calls": [
                {"id": "client_rewritten_1", "type": "function",
                 "function": {"name": "bash", "arguments": "{\"command\":\"ls\"}"}}
            ]},
            {"role": "tool", "tool_call_id": "client_rewritten_1", "content": "a.txt"}
        ]
    });
    let resp = reqwest::Client::new()
        .post(format!("{}/v1/chat/completions", proxy.base))
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let seen = seen_g.lock().unwrap();
    assert_eq!(seen.len(), 1);
    let sent = &seen[0];
    let call = &sent["messages"][1]["tool_calls"][0];
    let sig = call["function"]["thought_signature"]
        .as_str()
        .or_else(|| call["thought_signature"].as_str());
    assert_eq!(sig, Some("skip_thought_signature_validator"));
}

#[tokio::test(flavor = "multi_thread")]
async fn tool_400_marks_relay_failed_and_skips_next_time() {
    let (p_bad, hits_bad) = start_tool400_upstream().await;
    let (p_ok, hits_ok) = start_mock_upstream().await;
    let cfg = config_with(
        vec![
            model(
                "m",
                &format!("http://127.0.0.1:{p_bad}/v1"),
                Some(100),
                None,
            ),
            model("m", &format!("http://127.0.0.1:{p_ok}/v1"), None, None),
        ],
        5,
    );
    let proxy = start_proxy(cfg).await;

    // An unrepairable tool echo (no stored thought_signature): `only_capable`
    // steering is active, so the bad deployment is tried first, 400s, and is
    // marked relay-failed before falling back. Each echo carries distinct
    // content so request deduplication does not coalesce them.
    let make_echo = |content: &str| {
        json!({
            "model": "any",
            "messages": [
                {"role": "assistant", "tool_calls": [
                    {"id": "call_x", "type": "function",
                     "function": {"name": "bash", "arguments": "{}"}}
                ]},
                {"role": "tool", "tool_call_id": "call_x", "content": content}
            ],
        })
    };
    let client = reqwest::Client::new();
    let url = format!("{}/v1/chat/completions", proxy.base);

    let resp = client
        .post(&url)
        .json(&make_echo("ok one"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let v: Value = resp.json().await.unwrap();
    assert_eq!(v["x_upstream"], Value::from(p_ok));
    assert_eq!(hits_bad.load(Ordering::SeqCst), 1);
    assert_eq!(hits_ok.load(Ordering::SeqCst), 1);

    // Second echo: the bad deployment is excluded (sticky), so only the
    // healthy one is hit again.
    let resp2 = client
        .post(&url)
        .json(&make_echo("ok two"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp2.status(), StatusCode::OK);
    assert_eq!(hits_bad.load(Ordering::SeqCst), 1);
    assert_eq!(hits_ok.load(Ordering::SeqCst), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn tool_400_relay_exclusion_decays_after_ttl() {
    let (p_bad, hits_bad) = start_tool400_upstream().await;
    let (p_ok, hits_ok) = start_mock_upstream().await;
    let mut cfg = config_with(
        vec![
            model(
                "m",
                &format!("http://127.0.0.1:{p_bad}/v1"),
                Some(100),
                None,
            ),
            model("m", &format!("http://127.0.0.1:{p_ok}/v1"), None, None),
        ],
        5,
    );
    // Short exclusion window (relay TTL + cooldown both 2s) so the test does
    // not take 5 minutes.
    cfg.relay_failed_ttl_secs = 2;
    let proxy = start_proxy(cfg).await;

    // Distinct content per echo so request deduplication does not coalesce
    // the repeated tool echo bodies.
    let make_echo = |content: &str| {
        json!({
            "model": "any",
            "messages": [
                {"role": "assistant", "tool_calls": [
                    {"id": "call_x", "type": "function",
                     "function": {"name": "bash", "arguments": "{}"}}
                ]},
                {"role": "tool", "tool_call_id": "call_x", "content": content}
            ],
        })
    };
    let client = reqwest::Client::new();
    let url = format!("{}/v1/chat/completions", proxy.base);

    // First echo: bad tried (400), marked relay-failed, falls back to healthy.
    let resp = client
        .post(&url)
        .json(&make_echo("ok one"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(hits_bad.load(Ordering::SeqCst), 1);
    assert_eq!(hits_ok.load(Ordering::SeqCst), 1);

    // Immediately after: bad excluded, only healthy hit.
    let resp2 = client
        .post(&url)
        .json(&make_echo("ok two"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp2.status(), StatusCode::OK);
    assert_eq!(hits_bad.load(Ordering::SeqCst), 1);
    assert_eq!(hits_ok.load(Ordering::SeqCst), 2);

    // After both the relay TTL and cooldown elapse, bad is tried again.
    tokio::time::sleep(std::time::Duration::from_millis(2500)).await;
    let resp3 = client
        .post(&url)
        .json(&make_echo("ok three"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp3.status(), StatusCode::OK);
    assert_eq!(hits_bad.load(Ordering::SeqCst), 2);
    assert_eq!(hits_ok.load(Ordering::SeqCst), 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn limiter_state_roundtrips_through_disk() {
    use lithe_rs::{
        persist::{load_state, write_state},
        router::RouteError,
    };

    let (p1, _hits) = start_mock_upstream().await;
    let cfg = config_with(
        vec![model(
            "m",
            &format!("http://127.0.0.1:{p1}/v1"),
            Some(1),
            None,
        )],
        5,
    );
    let path = std::env::temp_dir().join(format!("lithe-limits-test-{}.json", std::process::id()));
    let _ = std::fs::remove_file(&path);

    // Consume the only RPM slot, then snapshot + write to disk.
    let router = Arc::new(Router::with_relay_failed_ttl(
        &cfg.models,
        std::time::Duration::from_secs(300),
    ));
    router
        .select("m", std::time::Instant::now(), 0)
        .await
        .unwrap();
    let snapshots = router.limiter_snapshot();
    assert_eq!(snapshots.len(), 1);
    assert!(!snapshots[0].1.request_windows[0].events.is_empty());
    write_state(&path, &snapshots).unwrap();

    // Load from disk and restore into a fresh router: the consumed slot must
    // still block selection.
    let loaded = load_state(&path).unwrap();
    assert_eq!(loaded.len(), 1);
    assert_eq!(loaded[0].0, snapshots[0].0);
    let router2 = Arc::new(Router::with_relay_failed_ttl(
        &cfg.models,
        std::time::Duration::from_secs(300),
    ));
    router2.restore_limiter_snapshots(&loaded);
    match router2.select("m", std::time::Instant::now(), 0).await {
        Err(RouteError::Blocked { .. }) => {},
        other => panic!("expected Blocked after restore, got {other:?}"),
    }

    let _ = std::fs::remove_file(&path);
}

#[test]
fn signature_cache_roundtrips_through_disk() {
    use lithe_rs::{
        persist::{load_signatures, write_signatures},
        sigcache::SignatureCache,
    };

    let path =
        std::env::temp_dir().join(format!("lithe-sigcache-test-{}.json", std::process::id()));
    let _ = std::fs::remove_file(&path);

    let mut cache = SignatureCache::with_capacity(4096);
    cache.insert("call-1".into(), "sig-1".into());
    cache.insert("call-2".into(), "sig-2".into());
    let snap = cache.snapshot();
    write_signatures(&path, &snap).unwrap();

    let loaded = load_signatures(&path).unwrap();
    assert_eq!(loaded.len(), 2);
    let mut restored = SignatureCache::new();
    restored.restore(&loaded);
    assert_eq!(restored.get("call-1").map(String::as_str), Some("sig-1"));
    assert_eq!(restored.get("call-2").map(String::as_str), Some("sig-2"));

    let _ = std::fs::remove_file(&path);
}

#[tokio::test(flavor = "multi_thread")]
async fn blocks_and_waits_until_slot_clears() {
    // Single limited deployment with a short period (0.4s): the second request
    // must sleep until the first request ages out, then succeed.
    let (p1, hits1) = start_mock_upstream().await;
    let mut limited = model("m", &format!("http://127.0.0.1:{p1}/v1"), None, None);
    limited.upstream_models[0].request_limits = vec![RateLimit {
        value: 1,
        time:  0.4,
    }];
    let cfg = config_with(vec![limited], 5);
    let proxy = start_proxy(cfg).await;

    let (s1, _) = chat_with_content(&proxy, "m", "first request", false).await;
    assert_eq!(s1, StatusCode::OK);

    // Immediately after, all limits are hit. The proxy should sleep and retry.
    let start = std::time::Instant::now();
    let (s2, v2) = chat_with_content(&proxy, "m", "second request", false).await;
    assert_eq!(s2, StatusCode::OK);
    assert!(start.elapsed() >= Duration::from_millis(300));
    assert_eq!(hits1.load(Ordering::SeqCst), 2);
    assert!(v2["x_upstream"].is_number());
}

#[tokio::test(flavor = "multi_thread")]
async fn long_limit_block_is_probe_capped_and_recovers_on_success() {
    // A single deployment with a long (daily-like) window. Once exhausted,
    // the wait must be probe-capped (~2s) rather than sleeping the whole
    // window; a probe request then succeeds and clears the long window, so an
    // immediate follow-up request does not block.
    let (p1, hits1) = start_mock_upstream().await;
    let mut limited = model("m", &format!("http://127.0.0.1:{p1}/v1"), None, None);
    limited.upstream_models[0].request_limits = vec![RateLimit {
        value: 1,
        time:  86400.0,
    }];
    let mut cfg = config_with(vec![limited], 10);
    cfg.probe_interval_secs = 2;

    let proxy = start_proxy(cfg).await;

    let (s1, _) = chat_with_content(&proxy, "m", "first request", false).await;
    assert_eq!(s1, StatusCode::OK);

    let start = std::time::Instant::now();
    let (s2, _) = chat_with_content(&proxy, "m", "second request", false).await;
    assert_eq!(s2, StatusCode::OK);
    let elapsed2 = start.elapsed();
    assert!(
        elapsed2 >= Duration::from_millis(1500),
        "expected probe-capped wait, got {elapsed2:?}"
    );
    assert!(
        elapsed2 < Duration::from_secs(6),
        "probe wait exceeded bound: {elapsed2:?}"
    );
    assert_eq!(hits1.load(Ordering::SeqCst), 2);

    // A third immediate request must not block: the probe success cleared the
    // long window.
    let start = std::time::Instant::now();
    let (s3, _) = chat_with_content(&proxy, "m", "third request", false).await;
    assert_eq!(s3, StatusCode::OK);
    let elapsed3 = start.elapsed();
    assert!(
        elapsed3 < Duration::from_secs(1),
        "long window not cleared after probe success: {elapsed3:?}"
    );
    assert_eq!(hits1.load(Ordering::SeqCst), 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn exponential_backoff_spaces_retries_and_recovers() {
    // A deployment that fails twice (429) then succeeds. Base cooldown 1s,
    // factor 2: attempts land at ~0s (fail), ~1s (fail), ~3s (success). The
    // wait between attempts must follow the escalating cooldown (not a fixed
    // short spin).
    let (p1, hits, _left) = start_flaky_upstream(2).await;
    let cfg = Config {
        retry_jitter_secs:                0.0,
        quota_groups:                     HashMap::new(),
        listen_addr:                      "127.0.0.1:0".to_string(),
        max_wait_secs:                    30,
        max_concurrent_requests:          1,
        upstream_timeout_secs:            10,
        upstream_cooldown_secs:           1,
        upstream_backoff_factor:          2.0,
        non_blocking_429:                 false,
        relay_failed_ttl_secs:            300,
        limits_state_path:                None,
        limits_persist_interval_secs:     5,
        signatures_state_path:            None,
        long_limit_min_secs:              600,
        probe_interval_secs:              300,
        shutdown_grace_secs:              5,
        admin_token:                      None,
        capture_full_stream:              false,
        sample_every_n:                   0,
        sample_rate:                      0.0,
        compaction_threshold_tokens:      None,
        capture_stream_cap_bytes:         8 << 20,
        extra_fonts:                      Vec::new(),
        font_dir:                         None,
        max_agent_iterations:             10,
        visible_messages:                 30,
        show_more_increment:              30,
        session_list_page_size:           10,
        history_file:                     ".lithe_ui_history.json".to_string(),
        session_dir:                      ".lithe_sessions".to_string(),
        skill_overrides:                  HashMap::new(),
        allowed_run_commands:             None,
        run_command_timeout_secs:         30,
        workspace_refresh_interval_secs:  30.0,
        show_tool_calls_in_conversation:  false,
        show_reasoning_in_conversation:   true,
        auto_fold_reasoning:              true,
        context_buffer_size_turns:        0,
        otel_exporter_otlp_endpoint:      None,
        remove_none_reasoning:            false,
        compaction_summarize_instruction: lithe_rs::config::SUMMARIZE_INSTRUCTION.to_string(),
        tool_elision_placeholder:         lithe_rs::config::TOOL_ELISION_PLACEHOLDER.to_string(),
        compact_tool_payloads:            false,
        normalize_finish_reason:          true,
        treat_content_filter_as_terminal: true,
        enable_tool_steering:             true,
        inject_active_skill_instructions: true,
        strict_request_validation:        true,
        models:                           vec![model(
            "m",
            &format!("http://127.0.0.1:{p1}/v1"),
            None,
            None,
        )],
        extra:                            HashMap::new(),
    };
    let proxy = start_proxy(cfg).await;

    let start = std::time::Instant::now();
    let (s, _) = chat(&proxy, "m", false).await;
    assert_eq!(s, StatusCode::OK);
    let elapsed = start.elapsed();
    assert!(
        elapsed >= Duration::from_secs(2),
        "expected escalating backoff spacing, got {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_secs(20),
        "backoff recovery took too long: {elapsed:?}"
    );
    assert_eq!(hits.load(Ordering::SeqCst), 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn compaction_flow_mix_oversized_triggers_compaction() {
    let (up_port, _) = start_recording_upstream().await;
    let (compactor_port, compactor_bodies) = start_recording_upstream().await;

    let proxy = start_proxy(config_with(
        vec![
            model_ctx(
                "m",
                &format!("http://127.0.0.1:{up_port}/v1"),
                Some(2000),
                false,
            ),
            model_ctx(
                "c",
                &format!("http://127.0.0.1:{compactor_port}/v1"),
                None,
                true,
            ),
        ],
        10,
    ))
    .await;

    // Mix-mode oversized request (estimated tokens > 2000).
    let content = "a".repeat(20_000);
    let (status, body) = chat_with_content(&proxy, "any", &content, false).await;
    assert_eq!(status, StatusCode::OK, "body: {body}");

    // Compactor should have been called.
    let bodies = compactor_bodies.lock().await;
    assert_eq!(bodies.len(), 1);
    assert!(bodies[0]["messages"].as_array().unwrap().len() > 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn compaction_flow_explicit_model_never_compacts() {
    let (up_port, up_bodies) = start_recording_upstream().await;
    let (compactor_port, compactor_bodies) = start_recording_upstream().await;

    let proxy = start_proxy(config_with(
        vec![
            model_ctx(
                "m",
                &format!("http://127.0.0.1:{up_port}/v1"),
                Some(2000),
                false,
            ),
            model_ctx(
                "c",
                &format!("http://127.0.0.1:{compactor_port}/v1"),
                None,
                true,
            ),
        ],
        2,
    ))
    .await;

    // Explicit model request: must never touch the compactor, regardless of
    // size. Without compaction the request exceeds the 2000 cap, so routing
    // blocks; assert the compactor stayed untouched and the request was not
    // rewritten.
    let content = "a".repeat(20_000);
    let (status, _) = chat_with_content(&proxy, "m", &content, false).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    let compactor = compactor_bodies.lock().await;
    assert!(compactor.is_empty(), "compactor called for explicit model");
    let up = up_bodies.lock().await;
    assert!(up.is_empty(), "request must not be forwarded when blocked");
}

#[tokio::test(flavor = "multi_thread")]
async fn compaction_flow_mix_forwarded_body_contains_summary() {
    let (up_port, up_bodies) = start_recording_upstream().await;
    let (compactor_port, _compactor_bodies) = start_recording_upstream().await;

    let proxy = start_proxy(config_with(
        vec![
            model_ctx(
                "m",
                &format!("http://127.0.0.1:{up_port}/v1"),
                Some(2000),
                false,
            ),
            model_ctx(
                "c",
                &format!("http://127.0.0.1:{compactor_port}/v1"),
                None,
                true,
            ),
        ],
        10,
    ))
    .await;

    let content = "a".repeat(20_000);
    let (status, _) = chat_with_content(&proxy, "any", &content, false).await;
    assert_eq!(status, StatusCode::OK);

    // The response model must receive a rebuilt request whose first message is
    // the summary produced by the compactor ("hi" from the mock).
    let up = up_bodies.lock().await;
    assert_eq!(up.len(), 1);
    let messages = up[0]["messages"].as_array().unwrap();
    assert_eq!(messages[0]["role"], "user");
    assert_eq!(messages[0]["content"], "hi");
}

#[tokio::test(flavor = "multi_thread")]
async fn compaction_flow_mix_in_budget_skips_compactor() {
    let (up_port, _) = start_recording_upstream().await;
    let (compactor_port, compactor_bodies) = start_recording_upstream().await;

    let proxy = start_proxy(config_with(
        vec![
            model_ctx(
                "m",
                &format!("http://127.0.0.1:{up_port}/v1"),
                Some(2000),
                false,
            ),
            model_ctx(
                "c",
                &format!("http://127.0.0.1:{compactor_port}/v1"),
                None,
                true,
            ),
        ],
        10,
    ))
    .await;

    // Mix-mode in-budget request: must not touch the compactor.
    let (status, _) = chat_with_content(&proxy, "any", "hello", false).await;
    assert_eq!(status, StatusCode::OK);
    let bodies = compactor_bodies.lock().await;
    assert!(bodies.is_empty(), "compactor called for in-budget request");
}

#[tokio::test(flavor = "multi_thread")]
async fn compaction_sanitizes_tool_messages_before_summarizing() {
    let (up_port, up_bodies) = start_recording_upstream().await;
    let (compactor_port, compactor_bodies) = start_recording_upstream().await;

    let mut cfg = config_with(
        vec![
            model_ctx(
                "m",
                &format!("http://127.0.0.1:{up_port}/v1"),
                Some(10_000),
                false,
            ),
            model_ctx(
                "c",
                &format!("http://127.0.0.1:{compactor_port}/v1"),
                None,
                true,
            ),
        ],
        10,
    );
    cfg.compaction_threshold_tokens = Some(100);
    let proxy = start_proxy(cfg).await;

    // A long tool-heavy history: several assistant tool-call/tool-result
    // exchanges, so at least one summarization chunk contains tool messages.
    let mut messages: Vec<Value> = Vec::new();
    for i in 0..4 {
        messages.push(json!({
            "role": "assistant",
            "content": null,
            "tool_calls": [json!({
                "id": format!("t{i}"),
                "type": "function",
                "function": {"name": "bash", "arguments": "ls"}
            })]
        }));
        messages.push(json!({
            "role": "tool",
            "tool_call_id": format!("t{i}"),
            "content": "x".repeat(6000),
        }));
    }
    messages.push(json!({"role": "user", "content": "wrap up"}));

    let resp = reqwest::Client::new()
        .post(format!("{}/v1/chat/completions", proxy.base))
        .json(&json!({"model": "any", "stream": false, "messages": messages}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // The compactor (recording upstream) must receive a sanitized body: no
    // tool_calls, no tool role, and the elision placeholder.
    let bodies = compactor_bodies.lock().await;
    assert!(!bodies.is_empty(), "compactor must be called");
    let flat = serde_json::to_string(&bodies[0]).unwrap();
    assert!(
        !flat.contains("tool_calls"),
        "tool_calls leaked to compactor"
    );
    assert!(
        !flat.contains("tool_call_id"),
        "tool_call_id leaked to compactor"
    );
    assert!(flat.contains("[tool result omitted]"));

    // The response model receives the rebuilt body with the summary.
    let up = up_bodies.lock().await;
    assert_eq!(up.len(), 1);
    let messages = up[0]["messages"].as_array().unwrap();
    assert_eq!(messages[0]["content"], "hi");
}

#[tokio::test(flavor = "multi_thread")]
async fn compaction_summarizes_tool_payloads_when_flag_set() {
    let (up_port, _up_bodies) = start_recording_upstream().await;
    let (compactor_port, compactor_bodies) = start_recording_upstream().await;

    let mut cfg = config_with(
        vec![
            model_ctx(
                "m",
                &format!("http://127.0.0.1:{up_port}/v1"),
                Some(10_000),
                false,
            ),
            model_ctx(
                "c",
                &format!("http://127.0.0.1:{compactor_port}/v1"),
                None,
                true,
            ),
        ],
        10,
    );
    cfg.compaction_threshold_tokens = Some(100);
    cfg.compact_tool_payloads = true;
    let proxy = start_proxy(cfg).await;

    let mut messages: Vec<Value> = Vec::new();
    for i in 0..2 {
        messages.push(json!({
            "role": "assistant",
            "content": null,
            "tool_calls": [json!({
                "id": format!("t{i}"),
                "type": "function",
                "function": {"name": "bash", "arguments": "ls"}
            })]
        }));
        messages.push(json!({
            "role": "tool",
            "tool_call_id": format!("t{i}"),
            "content": "payload-".repeat(1000),
        }));
    }
    messages.push(json!({"role": "user", "content": "wrap up"}));

    let resp = reqwest::Client::new()
        .post(format!("{}/v1/chat/completions", proxy.base))
        .json(&json!({"model": "any", "stream": false, "messages": messages}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // The compactor receives the raw tool payloads as user text (no tool
    // machinery, no elision placeholder).
    let bodies = compactor_bodies.lock().await;
    assert!(!bodies.is_empty(), "compactor must be called");
    let flat = serde_json::to_string(&bodies[0]).unwrap();
    assert!(
        !flat.contains("tool_calls"),
        "tool_calls leaked to compactor"
    );
    assert!(
        !flat.contains("tool_call_id"),
        "tool_call_id leaked to compactor"
    );
    assert!(
        !flat.contains("[tool result omitted]"),
        "payload was elided"
    );
    assert!(
        flat.contains("payload-"),
        "payload missing from compactor body"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn compaction_flow_mix_threshold_triggers_before_context_cap() {
    let (up_port, up_bodies) = start_recording_upstream().await;
    let (compactor_port, compactor_bodies) = start_recording_upstream().await;

    // Response model with a context cap (10k) the request fits: the trigger
    // must come from the configured threshold (2k), not from cap overflow.
    let mut cfg = config_with(
        vec![
            model_ctx(
                "m",
                &format!("http://127.0.0.1:{up_port}/v1"),
                Some(10_000),
                false,
            ),
            model_ctx(
                "c",
                &format!("http://127.0.0.1:{compactor_port}/v1"),
                None,
                true,
            ),
        ],
        10,
    );
    cfg.compaction_threshold_tokens = Some(2000);

    let proxy = start_proxy(cfg).await;

    let content = "a".repeat(20_000);
    let (status, _) = chat_with_content(&proxy, "any", &content, false).await;
    assert_eq!(status, StatusCode::OK);

    let compactors = compactor_bodies.lock().await;
    assert_eq!(compactors.len(), 1);
    let up = up_bodies.lock().await;
    assert_eq!(up.len(), 1);
    let messages = up[0]["messages"].as_array().unwrap();
    assert_eq!(messages[0]["role"], "user");
    assert_eq!(messages[0]["content"], "hi");
}

#[tokio::test(flavor = "multi_thread")]
async fn compaction_flow_mix_large_cap_still_summarizes() {
    // Response model with a huge window (240k, like the live Gemini models):
    // the request fits it, so only the threshold fires; the tail cap must
    // ensure the older history is actually chunked and summarized rather than
    // forwarded whole.
    let (up_port, up_bodies) = start_recording_upstream().await;
    let (compactor_port, compactor_bodies) = start_recording_upstream().await;

    let mut cfg = config_with(
        vec![
            model_ctx(
                "m",
                &format!("http://127.0.0.1:{up_port}/v1"),
                Some(240_000),
                false,
            ),
            model_ctx(
                "c",
                &format!("http://127.0.0.1:{compactor_port}/v1"),
                None,
                true,
            ),
        ],
        10,
    );
    cfg.compaction_threshold_tokens = Some(2000);

    let proxy = start_proxy(cfg).await;

    // ~50k estimated tokens: over the threshold, well under the 240k cap.
    let content = "a".repeat(200_000);
    let (status, _) = chat_with_content(&proxy, "any", &content, false).await;
    assert_eq!(status, StatusCode::OK);

    // The compactor must have been called at least once.
    let compactors = compactor_bodies.lock().await;
    assert!(!compactors.is_empty(), "compactor was never called");

    // The response model must receive the rebuilt body (summary first), not
    // the original conversation. The oversized single message is chunked, so
    // one compactor call per piece contributes a summary; they arrive merged.
    let up = up_bodies.lock().await;
    assert_eq!(up.len(), 1);
    let messages = up[0]["messages"].as_array().unwrap();
    assert_eq!(messages[0]["role"], "user");
    let expected = vec!["hi"; compactors.len()].join("\n\n");
    assert_eq!(messages[0]["content"], expected);
}

#[tokio::test(flavor = "multi_thread")]
async fn compaction_flow_mix_quota_failure_falls_back_to_regular_routing() {
    let (small_port, _) = start_recording_upstream().await;
    let (big_port, up_bodies) = start_recording_upstream().await;
    let (compactor_port, compactor_hits) = start_quota_upstream().await;

    let mut cfg = config_with(
        vec![
            model_ctx(
                "small",
                &format!("http://127.0.0.1:{small_port}/v1"),
                Some(2000),
                false,
            ),
            model_ctx(
                "big",
                &format!("http://127.0.0.1:{big_port}/v1"),
                None,
                false,
            ),
            model_ctx(
                "c",
                &format!("http://127.0.0.1:{compactor_port}/v1"),
                None,
                true,
            ),
        ],
        10,
    );
    // Threshold triggers compaction for the oversized request (the response
    // model alone would fit, so cap overflow no longer fires).
    cfg.compaction_threshold_tokens = Some(1000);
    let proxy = start_proxy(cfg).await;

    // Oversized mix request: compaction attempts the compactor, which refuses
    // with 429 quota. The proxy must fall back to regular mix routing instead
    // of failing the request: the original body reaches the response model.
    let content = "a".repeat(20_000);
    let (status, _) = chat_with_content(&proxy, "any", &content, false).await;
    assert_eq!(status, StatusCode::OK);

    let bodies = up_bodies.lock().await;
    assert_eq!(bodies.len(), 1, "response model must receive the request");
    let messages = bodies[0]["messages"].as_array().unwrap();
    assert_eq!(messages[0]["role"], "user");
    assert_eq!(messages[0]["content"].as_str().unwrap().len(), 20_000);
    drop(bodies);

    // The compactor's 429 cooled it down; a second (distinct) request must
    // skip it and route straight to the response model.
    let content2 = "b".repeat(20_000);
    let (status, _) = chat_with_content(&proxy, "any", &content2, false).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(compactor_hits.load(Ordering::SeqCst), 1);

    let bodies = up_bodies.lock().await;
    assert_eq!(bodies.len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn non_blocking_429_returns_immediately_with_retry_after() {
    // Single limited deployment with a short period (0.4s).
    // First request succeeds, second request hits limit and must return 429
    // immediately.
    let (p1, _hits1) = start_mock_upstream().await;
    let mut limited = model("m", &format!("http://127.0.0.1:{p1}/v1"), None, None);
    limited.upstream_models[0].request_limits = vec![RateLimit {
        value: 1,
        time:  1.0,
    }];
    let mut cfg = config_with(vec![limited], 5);
    cfg.non_blocking_429 = true;
    let proxy = start_proxy(cfg).await;

    let (s1, _) = chat_with_content(&proxy, "m", "first request", false).await;
    assert_eq!(s1, StatusCode::OK);

    // Immediately after, all limits are hit. The proxy should return 429
    // immediately.
    let start = std::time::Instant::now();
    let (s2, _, headers) = send_chat_with_headers(&proxy, "m", "second request", false).await;
    assert_eq!(s2, StatusCode::TOO_MANY_REQUESTS);
    assert!(start.elapsed() < Duration::from_millis(200));
    assert_eq!(headers.get("Retry-After").unwrap(), "1");
}

#[tokio::test(flavor = "multi_thread")]
async fn hot_reload_adds_model_and_rejects_invalid_config() {
    let (p1, _h1) = start_mock_upstream().await;
    let (p2, _h2) = start_mock_upstream().await;

    let path = std::env::temp_dir().join(format!(
        "lithe-reload-{}-{}.json",
        std::process::id(),
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let bump_mtime = || {
        let f = fs::OpenOptions::new().write(true).open(&path).unwrap();
        let _ = f.set_modified(SystemTime::now());
    };
    let write_cfg = |models: &str| {
        let s = format!(
            r#"{{
  "listen_addr": "127.0.0.1:0",
  "max_wait_secs": 5,
  "upstream_timeout_secs": 10,
  "upstream_cooldown_secs": 2,
  "upstream_backoff_factor": 2.0,
  "relay_failed_ttl_secs": 300,
  "long_limit_min_secs": 600,
  "probe_interval_secs": 300,
  "models": [ {models} ]
}}"#
        );
        fs::write(&path, s).unwrap();
        bump_mtime();
    };

    let endpoint_json = |id: &str, url: &str| {
        serde_json::to_string(&json!({
            "id": format!("endpoint-{id}"),
            "base_url": url,
            "api_key": "",
            "upstream_models": [{
                "id": id,
                "upstream_model": format!("{id}-up"),
                "tool_calling": true,
            }],
        }))
        .unwrap()
    };
    let cfg_a = endpoint_json("a", &format!("http://127.0.0.1:{p1}/v1"));
    write_cfg(&cfg_a);

    let proxy = start_proxy_with_reload(Config::load(&path).unwrap(), path.clone()).await;

    // Initial model is served.
    let models = list_model_ids(&proxy).await;
    assert!(
        models.contains(&"a".to_string()),
        "expected model a, got {models:?}"
    );

    // Rewrite with an added model; it must appear without restart.
    let cfg_b = endpoint_json("b", &format!("http://127.0.0.1:{p2}/v1"));
    write_cfg(&format!("{cfg_a}, {cfg_b}"));
    tokio::time::sleep(Duration::from_millis(800)).await;
    let models = list_model_ids(&proxy).await;
    assert!(
        models.contains(&"a".to_string()) && models.contains(&"b".to_string()),
        "expected both a and b after reload, got {models:?}"
    );
    let (s, _) = chat(&proxy, "b", false).await;
    assert_eq!(s, StatusCode::OK);

    // Invalid config is rejected: the previous set keeps serving.
    fs::write(&path, "{ this is not json").unwrap();
    bump_mtime();
    tokio::time::sleep(Duration::from_millis(800)).await;
    let models = list_model_ids(&proxy).await;
    assert!(
        models.contains(&"a".to_string()) && models.contains(&"b".to_string()),
        "old config should keep serving after invalid edit, got {models:?}"
    );
    let (s, _) = chat(&proxy, "a", false).await;
    assert_eq!(s, StatusCode::OK);

    let _ = fs::remove_file(&path);
}

/// Write a full top-level config JSON (with selectable hot-swappable fields)
/// to `path` and bump its mtime so the reload watcher picks it up.
fn write_reload_config_json(
    path: &PathBuf,
    admin_token: Option<&str>,
    max_wait_secs: u64,
    non_blocking_429: bool,
    models_json: &str,
) {
    let token_line = match admin_token {
        Some(token) => format!("  \"admin_token\": \"{token}\","),
        None => "  \"admin_token\": null,".to_string(),
    };
    let content = format!(
        r#"{{
  "listen_addr": "127.0.0.1:0",
  "max_wait_secs": {max_wait_secs},
  "upstream_timeout_secs": 10,
  "upstream_cooldown_secs": 2,
  "upstream_backoff_factor": 2.0,
  "relay_failed_ttl_secs": 300,
  "long_limit_min_secs": 600,
  "probe_interval_secs": 300,
  "non_blocking_429": {non_blocking_429},
  {token_line}
  "models": [ {models_json} ]
}}"#
    );
    fs::write(path, content).unwrap();
    let f = fs::OpenOptions::new().write(true).open(path).unwrap();
    let _ = f.set_modified(SystemTime::now());
}

fn reload_test_path() -> PathBuf {
    std::env::temp_dir().join(format!(
        "lithe-reload-top-{}-{}.json",
        std::process::id(),
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ))
}

fn reload_endpoint_json(port: u16, limits: Option<Value>) -> String {
    let upstream_model = match limits {
        Some(limits) => {
            json!({
                "id": "m",
                "upstream_model": "m-up",
                "tool_calling": true,
                "request_limits": limits,
            })
        },
        None => {
            json!({
                "id": "m",
                "upstream_model": "m-up",
                "tool_calling": true,
            })
        },
    };
    serde_json::to_string(&json!({
        "id": "endpoint-m",
        "base_url": format!("http://127.0.0.1:{port}/v1"),
        "api_key": "",
        "upstream_models": [upstream_model],
    }))
    .unwrap()
}

async fn admin_status_code(base: &str, token: &str) -> StatusCode {
    reqwest::Client::new()
        .get(format!("{base}/v1/admin/status"))
        .bearer_auth(token)
        .send()
        .await
        .unwrap()
        .status()
}

/// Reload hot-swaps the `admin_token` used to gate the admin endpoints.
#[tokio::test(flavor = "multi_thread")]
async fn hot_reload_swaps_admin_token() {
    let (p1, _h1) = start_mock_upstream().await;
    let path = reload_test_path();
    let endpoint = reload_endpoint_json(p1, None);
    write_reload_config_json(&path, Some("token-one"), 5, false, &endpoint);
    let proxy = start_proxy_with_reload(Config::load(&path).unwrap(), path.clone()).await;

    assert_eq!(
        admin_status_code(&proxy.base, "token-one").await,
        StatusCode::OK
    );

    write_reload_config_json(&path, Some("token-two"), 5, false, &endpoint);
    tokio::time::sleep(Duration::from_millis(800)).await;

    assert_eq!(
        admin_status_code(&proxy.base, "token-one").await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        admin_status_code(&proxy.base, "token-two").await,
        StatusCode::OK
    );

    let _ = fs::remove_file(&path);
}

/// Reload hot-swaps `max_wait_secs`: after reducing it, a blocked request
/// times out much sooner than the previous (larger) wait would allow.
#[tokio::test(flavor = "multi_thread")]
async fn hot_reload_applies_max_wait_secs() {
    let (p1, _h1) = start_mock_upstream().await;
    let path = reload_test_path();
    let endpoint = reload_endpoint_json(p1, Some(json!([{"value": 1, "time": 2.0}])));
    write_reload_config_json(&path, None, 50, false, &endpoint);
    let proxy = start_proxy_with_reload(Config::load(&path).unwrap(), path.clone()).await;

    let (s1, _) = chat_with_content(&proxy, "m", "first request", false).await;
    assert_eq!(s1, StatusCode::OK);

    // Blocked for ~2s, but the old 50s max_wait lets it succeed.
    let start = std::time::Instant::now();
    let (s2, _) = chat_with_content(&proxy, "m", "second request", false).await;
    assert_eq!(s2, StatusCode::OK);
    assert!(
        start.elapsed() >= Duration::from_millis(1500),
        "second request should have waited for its window to clear"
    );

    // Reload with a 1s max_wait: the next blocked request must time out.
    write_reload_config_json(&path, None, 1, false, &endpoint);
    tokio::time::sleep(Duration::from_millis(800)).await;

    let start = std::time::Instant::now();
    let (s3, v3) = chat_with_content(&proxy, "m", "third request", false).await;
    assert_eq!(s3, StatusCode::TOO_MANY_REQUESTS);
    assert!(
        start.elapsed() < Duration::from_millis(1500),
        "reloaded max_wait_secs should cap the wait well under 1.5s"
    );
    let message = v3["error"]["message"].as_str().unwrap();
    assert!(message.contains("timed out"), "unexpected error: {message}");

    let _ = fs::remove_file(&path);
}

/// Reload hot-swaps `non_blocking_429`: after enabling it, a blocked request
/// returns an immediate 429 instead of waiting.
#[tokio::test(flavor = "multi_thread")]
async fn hot_reload_toggles_non_blocking_429() {
    let (p1, _h1) = start_mock_upstream().await;
    let path = reload_test_path();
    let endpoint = reload_endpoint_json(p1, Some(json!([{"value": 1, "time": 1.0}])));
    write_reload_config_json(&path, None, 5, false, &endpoint);
    let proxy = start_proxy_with_reload(Config::load(&path).unwrap(), path.clone()).await;

    let (s1, _) = chat_with_content(&proxy, "m", "first request", false).await;
    assert_eq!(s1, StatusCode::OK);

    // Non-blocking off: the blocked request waits and succeeds.
    let start = std::time::Instant::now();
    let (s2, _) = chat_with_content(&proxy, "m", "second request", false).await;
    assert_eq!(s2, StatusCode::OK);
    assert!(start.elapsed() >= Duration::from_millis(700));

    // Reload with non_blocking_429 on: the next blocked request is refused
    // immediately with Retry-After.
    write_reload_config_json(&path, None, 5, true, &endpoint);
    tokio::time::sleep(Duration::from_millis(800)).await;

    let start = std::time::Instant::now();
    let (s3, _, headers) = send_chat_with_headers(&proxy, "m", "third request", false).await;
    assert_eq!(s3, StatusCode::TOO_MANY_REQUESTS);
    assert!(
        start.elapsed() < Duration::from_millis(200),
        "non-blocking 429 should return immediately"
    );
    assert_eq!(headers.get("Retry-After").unwrap(), "1");

    let _ = fs::remove_file(&path);
}

#[tokio::test(flavor = "multi_thread")]
async fn hot_reload_carries_over_quota_group_state() {
    let (p1, _) = start_mock_upstream().await;
    let path = reload_test_path();
    let config_json = format!(
        r#"{{
            "listen_addr": "127.0.0.1:0",
            "max_wait_secs": 5,
            "non_blocking_429": true,
            "quota_groups": {{
                "g": {{ "requests": [ {{ "value": 1, "time": 60.0 }} ], "tokens": [] }}
            }},
            "models": [
                {{
                    "id": "ep",
                    "base_url": "http://127.0.0.1:{p1}/v1",
                    "upstream_models": [ {{ "id": "m", "quota_group": "g" }} ]
                }}
            ]
        }}"#
    );
    fs::write(&path, &config_json).unwrap();
    let proxy = start_proxy_with_reload(Config::load(&path).unwrap(), path.clone()).await;

    // Consume the group slot
    let (s1, _) = chat_with_content(&proxy, "m", "first request", false).await;
    assert_eq!(s1, StatusCode::OK);

    // Second request fails (group limit 1); distinct content avoids dedup.
    let (s2, _) = chat_with_content(&proxy, "m", "second request", false).await;
    assert_eq!(s2, StatusCode::TOO_MANY_REQUESTS);

    // Reload with same config
    fs::write(&path, &config_json).unwrap();
    tokio::time::sleep(Duration::from_millis(800)).await;

    // Still blocked
    let (s3, _) = chat_with_content(&proxy, "m", "third request", false).await;
    assert_eq!(s3, StatusCode::TOO_MANY_REQUESTS);

    let _ = fs::remove_file(&path);
}

#[tokio::test(flavor = "multi_thread")]
async fn streaming_passthrough_works() {
    let (p1, _) = start_mock_upstream().await;
    let cfg = config_with(
        vec![model("m", &format!("http://127.0.0.1:{p1}/v1"), None, None)],
        5,
    );
    let proxy = start_proxy(cfg).await;

    let (status, value) = chat(&proxy, "m", true).await;
    assert_eq!(status, StatusCode::OK);
    let raw = value["raw"].as_str().unwrap_or("");
    assert!(raw.starts_with("data:"), "SSE body expected, got: {raw}");
    assert!(raw.contains("[DONE]"));
    assert!(raw.contains("\"content\":\"hi\""));
}

#[tokio::test(flavor = "multi_thread")]
async fn streaming_reasoning_delta_passes_through() {
    let (p1, _) = start_reasoning_upstream().await;
    let cfg = config_with(
        vec![model("m", &format!("http://127.0.0.1:{p1}/v1"), None, None)],
        5,
    );
    let proxy = start_proxy(cfg).await;

    let (status, value) = chat(&proxy, "m", true).await;
    assert_eq!(status, StatusCode::OK);
    let raw = value["raw"].as_str().unwrap_or("");
    assert!(raw.contains("\"reasoning\":\"thought\""));
    assert!(raw.contains("\"content\":\"hi\""));
}

const TOOL_CALLS_CHUNK: &str = concat!(
    "data: {\"id\":\"1\",\"choices\":[{\"delta\":{\"tool_calls\":[{\"id\":\"call_1\",",
    "\"type\":\"function\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{}\"}}]}}]}\n\n"
);
const STOP_FINISH_CHUNK: &str =
    "data: {\"id\":\"1\",\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n";

#[tokio::test(flavor = "multi_thread")]
async fn stream_tool_calls_stop_is_rewritten_for_client() {
    // Gemini sends a tool_calls delta then a terminal finish_reason="stop";
    // the proxy must rewrite that "stop" to "tool_calls" in what the client
    // receives so agent loops continue.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let app = AxumRouter::new()
        .route(
            "/v1/chat/completions",
            post(|Json(_body): Json<Value>| {
                async move {
                    let chunks: Vec<Result<bytes::Bytes, std::convert::Infallible>> = vec![
                        Ok(bytes::Bytes::from_static(TOOL_CALLS_CHUNK.as_bytes())),
                        Ok(bytes::Bytes::from_static(STOP_FINISH_CHUNK.as_bytes())),
                        Ok(bytes::Bytes::from_static(b"data: [DONE]\n\n")),
                    ];
                    let stream = futures::stream::iter(chunks)
                        .map(|c| c.map_err(|_| axum::Error::new("never")));
                    Response::builder()
                        .status(StatusCode::OK)
                        .header("content-type", "text/event-stream")
                        .body(Body::from_stream(stream))
                        .unwrap()
                }
            }),
        )
        .with_state(());
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let cfg = config_with(
        vec![model(
            "m",
            &format!("http://127.0.0.1:{port}/v1"),
            None,
            None,
        )],
        5,
    );
    let proxy = start_proxy(cfg).await;
    let (status, value) = chat(&proxy, "m", true).await;
    assert_eq!(status, StatusCode::OK);
    let raw = value["raw"].as_str().unwrap_or("");
    assert!(raw.contains("\"finish_reason\":\"tool_calls\""), "{raw}");
    assert!(!raw.contains("\"finish_reason\":\"stop\""), "{raw}");
}

async fn start_reasoning_upstream() -> (u16, Arc<AtomicUsize>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let hits = Arc::new(AtomicUsize::new(0));
    let mock = MockUpstream {
        port,
        hits: hits.clone(),
    };
    let app = AxumRouter::new()
        .route(
            "/v1/chat/completions",
            post(
                |State(mock): State<MockUpstream>, Json(_body): Json<Value>| {
                    async move {
                        mock.hits.fetch_add(1, Ordering::SeqCst);
                        let chunk1 = concat!(
                            "data: {\"id\":\"1\",\"choices\":[{\"delta\":{\"reasoning\":\"thought",
                            "\"}}]}\n\n",
                        )
                        .as_bytes();
                        let chunks: Vec<Result<bytes::Bytes, std::convert::Infallible>> = vec![
                    Ok(bytes::Bytes::from_static(chunk1)),
                    Ok(bytes::Bytes::from_static(
                        b"data: {\"id\":\"1\",\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n",
                    )),
                    Ok(bytes::Bytes::from_static(b"data: [DONE]\n\n")),
                ];
                        let stream = futures::stream::iter(chunks)
                            .map(|c| c.map_err(|_| axum::Error::new("never")));
                        Response::builder()
                            .status(StatusCode::OK)
                            .header("content-type", "text/event-stream")
                            .body(Body::from_stream(stream))
                            .unwrap()
                    }
                },
            ),
        )
        .with_state(mock);
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (port, hits)
}

/// A hanging upstream: sends one SSE chunk, then blocks forever until the
/// connection is closed. Dropping the response body server-side flips
/// `dropped`, which is how a test observes the proxy closing the connection.
#[derive(Clone)]
struct HangUpstream {
    started: Arc<AtomicUsize>,
    dropped: Arc<AtomicUsize>,
}

struct DropFlag(Arc<AtomicUsize>);

impl Drop for DropFlag {
    fn drop(&mut self) { self.0.fetch_add(1, Ordering::SeqCst); }
}

async fn hang_chat(State(mock): State<HangUpstream>, Json(body): Json<Value>) -> Response {
    let streaming = body
        .get("stream")
        .and_then(|s| s.as_bool())
        .unwrap_or(false);
    if !streaming {
        let payload = json!({
            "id": "cmpl-h",
            "object": "chat.completion",
            "model": "up",
            "choices": [{"index": 0, "message": {"role": "assistant", "content": "hi"},
                         "finish_reason": "stop"}],
            "usage": {"prompt_tokens": 5, "completion_tokens": 7},
        });
        return (StatusCode::OK, Json(payload)).into_response();
    }

    let flag = DropFlag(mock.dropped.clone());
    let started = mock.started.clone();
    let stream = futures::stream::unfold((true, flag, started), |(first, flag, started)| {
        async move {
            if first {
                started.fetch_add(1, Ordering::SeqCst);
                Some((
                    Ok::<_, std::convert::Infallible>(bytes::Bytes::from_static(
                        b"data: {\"id\":\"1\",\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n",
                    )),
                    (false, flag, started),
                ))
            } else {
                // Hold the connection open until hyper drops the body future
                // (client gone), flipping `flag`.
                std::future::pending::<()>().await;
                unreachable!()
            }
        }
    });
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "text/event-stream")
        .body(Body::from_stream(stream))
        .unwrap()
}

async fn start_hang_upstream() -> (u16, Arc<AtomicUsize>, Arc<AtomicUsize>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let started = Arc::new(AtomicUsize::new(0));
    let dropped = Arc::new(AtomicUsize::new(0));
    let app = AxumRouter::new()
        .route("/v1/chat/completions", post(hang_chat))
        .with_state(HangUpstream {
            started: started.clone(),
            dropped: dropped.clone(),
        });
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (port, started, dropped)
}

#[tokio::test(flavor = "multi_thread")]
async fn client_disconnect_closes_upstream_stream_promptly() {
    let (p1, started, dropped) = start_hang_upstream().await;
    let cfg = config_with(
        vec![model("m", &format!("http://127.0.0.1:{p1}/v1"), None, None)],
        5,
    );
    let proxy = start_proxy(cfg).await;

    let body = json!({
        "model": "m",
        "stream": true,
        "messages": [{"role": "user", "content": "hello"}],
    });
    let mut resp = reqwest::Client::new()
        .post(format!("{}/v1/chat/completions", proxy.base))
        .json(&body)
        .send()
        .await
        .unwrap();

    // Read until the first SSE chunk arrives, then drop the client.
    let mut buffer = Vec::new();
    while buffer.is_empty() {
        let chunk = tokio::time::timeout(Duration::from_secs(5), resp.chunk())
            .await
            .expect("timeout waiting for first chunk")
            .expect("body ended before first chunk")
            .expect("stream ended before any data");
        buffer.extend_from_slice(&chunk);
    }
    assert!(buffer.windows(6).any(|w| w == b"data: "));
    let started_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while started.load(Ordering::SeqCst) == 0 {
        assert!(
            tokio::time::Instant::now() < started_deadline,
            "upstream never started"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    drop(resp);

    // Upstream should see the connection close promptly (no further reads).
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        if dropped.load(Ordering::SeqCst) > 0 {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "upstream stream not dropped in time"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn unknown_model_returns_404() {
    let cfg = config_with(vec![model("m", "http://127.0.0.1:9/v1", None, None)], 5);
    let proxy = start_proxy(cfg).await;
    let (status, _) = chat(&proxy, "nope", false).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[derive(Clone)]
struct RelayMock {
    gemini_like: bool,
    seen:        Arc<std::sync::Mutex<Vec<Value>>>,
}

/// Gemini-like upstream: returns a tool call with a `thought_signature` when
/// asked; records every request body it receives.
async fn relay_chat(State(mock): State<RelayMock>, Json(body): Json<Value>) -> Response {
    mock.seen.lock().unwrap().push(body.clone());
    if mock.gemini_like {
        let payload = json!({
            "id": "1", "object": "chat.completion", "model": "g",
            "choices": [{"index": 0, "message": {
                "role": "assistant", "content": null,
                "extra_content": {"google": {"thought_signature": "ts-g-1"}},
                "tool_calls": [{"id": "call_1", "type": "function",
                                "function": {"name": "bash", "arguments": "{\"command\":\"ls\"}"}}]
            }, "finish_reason": "tool_calls"}],
            "usage": {"prompt_tokens": 1, "completion_tokens": 1}
        });
        (StatusCode::OK, Json(payload)).into_response()
    } else {
        let payload = json!({
            "id": "1", "object": "chat.completion", "model": "m",
            "choices": [{"index": 0, "message": {"role": "assistant", "content": "ok"},
                         "finish_reason": "stop"}],
            "usage": {"prompt_tokens": 1, "completion_tokens": 1}
        });
        (StatusCode::OK, Json(payload)).into_response()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn tool_requests_use_gemini_when_relay_can_repair() {
    // g is Gemini-like (tool_calling=false) but limited, so it is preferred
    // while available; m is tool-capable and unlimited (fallback).
    let listener_g = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port_g = listener_g.local_addr().unwrap().port();
    let seen_g = Arc::new(std::sync::Mutex::new(Vec::new()));
    let app_g = AxumRouter::new()
        .route("/v1/chat/completions", post(relay_chat))
        .with_state(RelayMock {
            gemini_like: true,
            seen:        seen_g.clone(),
        });
    tokio::spawn(async move {
        axum::serve(listener_g, app_g).await.unwrap();
    });

    let listener_m = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port_m = listener_m.local_addr().unwrap().port();
    let seen_m = Arc::new(std::sync::Mutex::new(Vec::new()));
    let app_m = AxumRouter::new()
        .route("/v1/chat/completions", post(relay_chat))
        .with_state(RelayMock {
            gemini_like: false,
            seen:        seen_m.clone(),
        });
    tokio::spawn(async move {
        axum::serve(listener_m, app_m).await.unwrap();
    });

    let mut g = model(
        "g",
        &format!("http://127.0.0.1:{port_g}/v1"),
        Some(10),
        None,
    );
    g.upstream_models[0].tool_calling = Some(false);
    let cfg = config_with(
        vec![
            g,
            model("m", &format!("http://127.0.0.1:{port_m}/v1"), None, None),
        ],
        5,
    );
    let proxy = start_proxy(cfg).await;

    // Step 1: fresh tool request (no echo) -> Gemini is eligible, routes there.
    let body1 = json!({
        "model": "any",
        "tools": [{"type": "function", "function": {"name": "bash", "description": "d",
                    "parameters": {"type": "object", "properties": {}}}}],
        "messages": [{"role": "user", "content": "list files"}]
    });
    let r1 = reqwest::Client::new()
        .post(format!("{}/v1/chat/completions", proxy.base))
        .json(&body1)
        .send()
        .await
        .unwrap();
    assert_eq!(r1.status(), StatusCode::OK);
    let v1: Value = r1.json().await.unwrap();
    assert_eq!(v1["choices"][0]["message"]["tool_calls"][0]["id"], "call_1");
    assert_eq!(seen_g.lock().unwrap().len(), 1);
    assert_eq!(seen_m.lock().unwrap().len(), 0);

    // Step 2: echo the call (no signature) + tool result. The proxy stored the
    // signature, so it routes back to Gemini and re-injects it.
    let body2 = json!({
        "model": "any",
        "messages": [
            {"role": "user", "content": "list files"},
            {"role": "assistant", "content": null, "tool_calls": [
                {"id": "call_1", "type": "function",
                 "function": {"name": "bash", "arguments": "{\"command\":\"ls\"}"}}
            ]},
            {"role": "tool", "tool_call_id": "call_1", "content": "a.txt"}
        ]
    });
    let r2 = reqwest::Client::new()
        .post(format!("{}/v1/chat/completions", proxy.base))
        .json(&body2)
        .send()
        .await
        .unwrap();
    assert_eq!(r2.status(), StatusCode::OK);
    let seen = seen_g.lock().unwrap();
    assert_eq!(seen.len(), 2);
    assert_eq!(
        seen[1]["messages"][1]["tool_calls"][0]["function"]["thought_signature"],
        "ts-g-1"
    );
    assert_eq!(seen_m.lock().unwrap().len(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn models_endpoint_lists_ids() {
    let cfg = config_with(vec![model("a", "http://127.0.0.1:9/v1", None, None)], 5);
    let proxy = start_proxy(cfg).await;
    let resp = reqwest::Client::new()
        .get(format!("{}/v1/models", proxy.base))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body: Value = resp.json().await.unwrap();
    let model_ids = body["data"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|model| model["id"].as_str())
        .collect::<Vec<_>>();
    assert!(model_ids.contains(&"a"));
    assert!(model_ids.contains(&"mix"));
}

#[tokio::test(flavor = "multi_thread")]
async fn openapi_spec_is_served_and_covers_endpoints() {
    let cfg = config_with(vec![model("a", "http://127.0.0.1:9/v1", None, None)], 5);
    let proxy = start_proxy(cfg).await;
    let resp = reqwest::Client::new()
        .get(format!("{}/openapi.json", proxy.base))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let spec: Value = resp.json().await.unwrap();
    assert_eq!(spec["openapi"], "3.1.0");
    let paths = spec["paths"].as_object().expect("paths object");
    for p in [
        "/healthz",
        "/v1/models",
        "/v1/chat/completions",
        "/v1/admin/status",
    ] {
        assert!(paths.contains_key(p), "missing path {p}");
    }
    // The chat request schema exposes the fields the proxy validates.
    let props = spec["components"]["schemas"]["ChatRequest"]["properties"]
        .as_object()
        .expect("ChatRequest properties");
    for field in ["model", "messages", "stream", "tools", "tool_choice"] {
        assert!(
            props.contains_key(field),
            "ChatRequest schema missing {field}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn compaction_only_models_are_hidden_from_models_list() {
    let cfg = config_with(
        vec![
            model_ctx("normal", "http://127.0.0.1:9/v1", None, false),
            model_ctx("compactor", "http://127.0.0.1:9/v1", None, true),
        ],
        5,
    );
    let proxy = start_proxy(cfg).await;
    let resp = reqwest::Client::new()
        .get(format!("{}/v1/models", proxy.base))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body: Value = resp.json().await.unwrap();
    let model_ids = body["data"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|model| model["id"].as_str())
        .collect::<Vec<_>>();
    assert!(model_ids.contains(&"normal"));
    assert!(!model_ids.contains(&"compactor"));
    assert!(model_ids.contains(&"mix"));
}

#[tokio::test(flavor = "multi_thread")]
async fn mix_model_selection_routes_across_models() {
    let (p1, hits1) = start_mock_upstream().await;
    let (p2, hits2) = start_mock_upstream().await;
    let cfg = config_with(
        vec![
            model("a", &format!("http://127.0.0.1:{p1}/v1"), Some(10), None),
            model("b", &format!("http://127.0.0.1:{p2}/v1"), Some(10), None),
        ],
        5,
    );
    let proxy = start_proxy(cfg).await;
    let client = reqwest::Client::new();

    for content in ["first mix request", "second mix request"] {
        let response = client
            .post(format!("{}/v1/chat/completions", proxy.base))
            .json(&json!({
                "model": "mix",
                "messages": [{"role": "user", "content": content}],
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }

    assert_eq!(hits1.load(Ordering::SeqCst), 1);
    assert_eq!(hits2.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn any_mode_cycles_across_models() {
    let (p1, hits1) = start_mock_upstream().await;
    let (p2, hits2) = start_mock_upstream().await;
    let cfg = config_with(
        vec![
            model("a", &format!("http://127.0.0.1:{p1}/v1"), Some(10), None),
            model("b", &format!("http://127.0.0.1:{p2}/v1"), Some(10), None),
        ],
        5,
    );
    let proxy = start_proxy(cfg).await;

    let (s1, v1) = chat_with_content(&proxy, "any", "first request", false).await;
    let (s2, v2) = chat_with_content(&proxy, "any", "second request", false).await;
    assert_eq!(s1, StatusCode::OK);
    assert_eq!(s2, StatusCode::OK);
    // Mix mode: second request must land on the other model/deployment.
    assert_ne!(v1["x_upstream"], v2["x_upstream"]);
    assert_eq!(
        hits1.load(Ordering::SeqCst) + hits2.load(Ordering::SeqCst),
        2
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn any_mode_falls_back_to_unlimited() {
    let (p1, _) = start_mock_upstream().await;
    let (p2, hits2) = start_mock_upstream().await;
    let cfg = config_with(
        vec![
            model("a", &format!("http://127.0.0.1:{p1}/v1"), Some(1), None),
            model("u", &format!("http://127.0.0.1:{p2}/v1"), None, None),
        ],
        5,
    );
    let proxy = start_proxy(cfg).await;

    // First mix call uses the limited model.
    let (s1, v1) = chat_with_content(&proxy, "any", "first request", false).await;
    assert_eq!(s1, StatusCode::OK);
    assert_eq!(v1["x_upstream"], Value::from(p1));

    // Limited slot exhausted; the next mix call goes to the unlimited model.
    let (s2, v2) = chat_with_content(&proxy, "any", "second request", false).await;
    assert_eq!(s2, StatusCode::OK);
    assert_eq!(v2["x_upstream"], Value::from(p2));
    assert_eq!(hits2.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn limited_preferred_until_capacity_then_unlimited_then_recovers() {
    // Two models: one limited to 5 requests per 0.4s, one unlimited. The first
    // 5 calls must use the limited model, the next must fall back to the
    // unlimited one, and once the limited window clears it must be preferred
    // again.
    let (p1, hits1) = start_mock_upstream().await;
    let (p2, hits2) = start_mock_upstream().await;
    let mut limited = model("a", &format!("http://127.0.0.1:{p1}/v1"), None, None);
    limited.upstream_models[0].request_limits = vec![RateLimit {
        value: 5,
        time:  0.4,
    }];
    let cfg = config_with(
        vec![
            limited,
            model("u", &format!("http://127.0.0.1:{p2}/v1"), None, None),
        ],
        5,
    );
    let proxy = start_proxy(cfg).await;

    // Preference 1: all five allowance slots go to the limited model.
    for i in 0..5 {
        let (s, v) = chat_with_content(&proxy, "any", &format!("preference {i}"), false).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(v["x_upstream"], Value::from(p1));
    }
    assert_eq!(hits1.load(Ordering::SeqCst), 5);
    assert_eq!(hits2.load(Ordering::SeqCst), 0);

    // Preference 2: window full; the unlimited model handles the next call.
    let (s, v) = chat_with_content(&proxy, "any", "fallback request", false).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["x_upstream"], Value::from(p2));
    assert_eq!(hits2.load(Ordering::SeqCst), 1);

    // Wait for the limited window to clear; it must be preferred again.
    tokio::time::sleep(Duration::from_millis(450)).await;
    let (s, v) = chat_with_content(&proxy, "any", "recovery request", false).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["x_upstream"], Value::from(p1));
    assert_eq!(hits1.load(Ordering::SeqCst), 6);
}

#[tokio::test(flavor = "multi_thread")]
async fn injects_configured_reasoning_effort_unless_client_sets_one() {
    let (port, bodies) = start_recording_upstream().await;
    let cfg = config_with(
        vec![model_with_effort(
            "m",
            &format!("http://127.0.0.1:{port}/v1"),
            "high",
        )],
        5,
    );
    let proxy = start_proxy(cfg).await;

    // Plain request: the configured effort is injected.
    let (status, _) = chat(&proxy, "m", false).await;
    assert_eq!(status, StatusCode::OK);

    // Client-set reasoning parameter wins: nothing injected.
    let body = json!({
        "model": "m",
        "messages": [{"role": "user", "content": "hello"}],
        "reasoning_effort": "low",
    });
    let resp = reqwest::Client::new()
        .post(format!("{}/v1/chat/completions", proxy.base))
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let captured = bodies.lock().await.clone();
    assert_eq!(captured.len(), 2);
    assert_eq!(captured[0]["reasoning_effort"], "high");
    // Client-set value wins: preserved as-is, not overwritten by config.
    assert_eq!(captured[1]["reasoning_effort"], "low");
}

#[tokio::test(flavor = "multi_thread")]
async fn drops_injected_reasoning_effort_when_upstream_rejects_it() {
    let (port, hits, bodies) = start_conditional400_upstream().await;
    let cfg = config_with(
        vec![model_with_effort(
            "m",
            &format!("http://127.0.0.1:{port}/v1"),
            "medium",
        )],
        5,
    );
    let proxy = start_proxy(cfg).await;

    let (status, v) = chat(&proxy, "m", false).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(v["choices"][0]["message"]["content"], "hi");

    // First attempt carried the injected effort and was rejected; the retry
    // without it succeeded.
    assert_eq!(hits.load(Ordering::SeqCst), 2);
    let captured = bodies.lock().await.clone();
    assert!(captured[0].get("reasoning_effort").is_some());
    assert!(captured[1].get("reasoning_effort").is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn admin_status_requires_token_and_reflects_usage() {
    let (p1, _) = start_mock_upstream().await;
    let mut cfg = config_with(
        vec![model(
            "m",
            &format!("http://127.0.0.1:{p1}/v1"),
            Some(10),
            None,
        )],
        5,
    );
    cfg.admin_token = Some("sekrit".to_string());
    let proxy = start_proxy(cfg).await;
    let status_url = format!("{}/v1/admin/status", proxy.base);

    // No token -> 401.
    let resp = reqwest::Client::new()
        .get(&status_url)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    // Wrong token -> 401.
    let resp = reqwest::Client::new()
        .get(&status_url)
        .bearer_auth("wrong")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    // Correct token -> deployment report with zero usage.
    let resp = reqwest::Client::new()
        .get(&status_url)
        .bearer_auth("sekrit")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let v: Value = resp.json().await.unwrap();
    let deployments = v["deployments"].as_array().unwrap();
    assert_eq!(deployments.len(), 1);
    let d = &deployments[0];
    assert_eq!(d["model"], "m");
    assert_eq!(d["unlimited"], json!(false));
    assert_eq!(d["requests_served"], json!(0));
    assert_eq!(d["cooldown_until_secs"], Value::Null);
    let windows = d["windows"].as_array().unwrap();
    let req_window = windows.iter().find(|w| w["kind"] == "requests").unwrap();
    assert_eq!(req_window["used"], json!(0));
    assert_eq!(req_window["max"], json!(10));

    // Record a request; the report reflects it.
    let (s, _) = chat(&proxy, "m", false).await;
    assert_eq!(s, StatusCode::OK);
    let resp = reqwest::Client::new()
        .get(&status_url)
        .bearer_auth("sekrit")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let v: Value = resp.json().await.unwrap();
    let d = &v["deployments"][0];
    assert_eq!(d["requests_served"], json!(1));
    let windows = d["windows"].as_array().unwrap();
    let req_window = windows.iter().find(|w| w["kind"] == "requests").unwrap();
    assert_eq!(req_window["used"], json!(1));
}

#[tokio::test(flavor = "multi_thread")]
async fn admin_dashboard_serves_static_page_without_exposing_data() {
    let (p1, _) = start_mock_upstream().await;
    let mut cfg = config_with(
        vec![model("m", &format!("http://127.0.0.1:{p1}/v1"), None, None)],
        5,
    );
    cfg.admin_token = Some("sekrit".to_string());
    let proxy = start_proxy(cfg).await;

    let resp = reqwest::Client::new()
        .get(format!("{}/v1/admin/", proxy.base))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.headers()["content-type"], "text/html; charset=utf-8");
    let page = resp.text().await.unwrap();
    assert!(page.contains("/v1/admin/status"));
    assert!(page.contains("/v1/admin/signatures"));

    // The page is only a static shell; its data endpoints remain protected.
    let resp = reqwest::Client::new()
        .get(format!("{}/v1/admin/status", proxy.base))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test(flavor = "multi_thread")]
async fn admin_signatures_requires_token_and_reports_size() {
    let (p1, _) = start_mock_upstream().await;
    let mut cfg = config_with(
        vec![model("m", &format!("http://127.0.0.1:{p1}/v1"), None, None)],
        5,
    );
    cfg.admin_token = Some("sekrit".to_string());
    let proxy = start_proxy(cfg).await;
    let url = format!("{}/v1/admin/signatures", proxy.base);

    let resp = reqwest::Client::new().get(&url).send().await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    let resp = reqwest::Client::new()
        .get(&url)
        .bearer_auth("sekrit")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let v: Value = resp.json().await.unwrap();
    assert_eq!(v["size"], json!(0));
    assert!(v["capacity"].is_number());
    assert_eq!(v["recent_keys_masked"].as_array().unwrap().len(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn admin_endpoints_disabled_when_no_token_configured() {
    let (p1, _) = start_mock_upstream().await;
    let cfg = config_with(
        vec![model("m", &format!("http://127.0.0.1:{p1}/v1"), None, None)],
        5,
    );
    let proxy = start_proxy(cfg).await;

    let resp = reqwest::Client::new()
        .get(format!("{}/v1/admin/status", proxy.base))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);

    let resp = reqwest::Client::new()
        .get(format!("{}/v1/admin/signatures", proxy.base))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);

    let resp = reqwest::Client::new()
        .get(format!("{}/v1/admin/", proxy.base))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

/// Build a standalone `SharedState` (no HTTP server) for in-process calls.
fn make_state(config: Config) -> SharedState {
    let router = Arc::new(Router::from_config(&config));
    let http = reqwest::Client::builder().build().unwrap();
    let active_requests = Arc::new(tokio::sync::Semaphore::new(config.max_concurrent_requests));
    SharedState(Arc::new(AppState {
        router: Arc::new(std::sync::RwLock::new(router)),
        http,
        signatures: Arc::new(std::sync::Mutex::new(
            lithe_rs::sigcache::SignatureCache::new(),
        )),
        active_requests,
        deduplicated_requests: Arc::new(lithe_rs::proxy::DeduplicatedRequests::default()),
        inflight_sse: Arc::new(InflightSseRegistry::default()),
        config: std::sync::RwLock::new(config),
    }))
}

#[tokio::test]
async fn complete_chat_in_process_json_matches_http() {
    let (port, _) = start_mock_upstream().await;
    let cfg = config_with(
        vec![model(
            "m",
            &format!("http://127.0.0.1:{port}/v1"),
            None,
            None,
        )],
        5,
    );
    let proxy = start_proxy(cfg.clone()).await;

    let body = json!({"model": "m", "messages": [{"role": "user", "content": "hello"}]});
    let http_text = reqwest::Client::new()
        .post(format!("{}/v1/chat/completions", proxy.base))
        .json(&body)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();

    let state = make_state(cfg);
    match lithe_rs::proxy::complete_chat(&state.0, body).await {
        lithe_rs::proxy::ChatOutcome::Json(value) => {
            let http_json: Value = serde_json::from_str(&http_text).unwrap();
            assert_eq!(value, http_json, "in-process JSON differs from HTTP JSON");
        },
        other => panic!("expected Json outcome, got {other:?}"),
    }
}

#[tokio::test]
async fn complete_chat_in_process_stream_relays_reasoning_and_content_deltas() {
    let (port, _) = start_mock_upstream().await;
    let cfg = config_with(
        vec![model(
            "m",
            &format!("http://127.0.0.1:{port}/v1"),
            None,
            None,
        )],
        5,
    );
    let proxy = start_proxy(cfg.clone()).await;

    let body =
        json!({"model": "m", "stream": true, "messages": [{"role": "user", "content": "hi"}]});
    let http_text = reqwest::Client::new()
        .post(format!("{}/v1/chat/completions", proxy.base))
        .json(&body)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();

    let state = make_state(cfg);
    match lithe_rs::proxy::complete_chat(&state.0, body).await {
        lithe_rs::proxy::ChatOutcome::Sse(mut rx) => {
            let mut collected = String::new();
            while let Some(chunk) = rx.recv().await {
                collected.push_str(&String::from_utf8_lossy(&chunk));
            }
            assert!(
                collected.contains("data: [DONE]"),
                "missing DONE: {collected}"
            );
            assert!(
                collected.contains("\"content\":\"hi\""),
                "missing delta: {collected}"
            );
            assert_eq!(collected, http_text, "in-process SSE differs from HTTP SSE");
        },
        other => panic!("expected Sse outcome, got {other:?}"),
    }
}

#[tokio::test]
async fn routing_info_records_last_served_deployment() {
    let (port, _) = start_mock_upstream().await;
    let cfg = config_with(
        vec![model(
            "m",
            &format!("http://127.0.0.1:{port}/v1"),
            None,
            None,
        )],
        5,
    );
    let state = make_state(cfg);
    assert!(
        state.0.router().last_served("m").is_none(),
        "route should start empty"
    );

    let body = json!({"model": "m", "messages": [{"role": "user", "content": "hi"}]});
    match lithe_rs::proxy::complete_chat(&state.0, body).await {
        lithe_rs::proxy::ChatOutcome::Json(value) => {
            assert_eq!(value["choices"][0]["message"]["content"], "hi");
        },
        other => panic!("expected Json outcome, got {other:?}"),
    }

    let served = state.0.router().last_served("m").expect("route recorded");
    assert!(
        served.contains("::m"),
        "expected deployment key containing ::m, got {served}"
    );
}

/// 57.4.1: Stop cancels a long in-flight upstream chat request cooperatively:
/// the agent run returns promptly with a cancellation error instead of
/// waiting for the upstream to finish (or aborting the task).
#[tokio::test]
async fn agent_stop_cancels_long_upstream_request_promptly() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let app = AxumRouter::new().route("/v1/chat/completions", post(slow_chat));
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let cfg = config_with(
        vec![model(
            "m",
            &format!("http://127.0.0.1:{port}/v1"),
            None,
            None,
        )],
        1,
    );
    let state = make_state(cfg);
    let agent_state = Arc::new(lithe_rs::proxy::agent::AgentState::new(std::env::temp_dir()));
    let mut agent =
        lithe_rs::proxy::agent::AgentLoop::new(state.0.clone(), agent_state, "m".to_string(), 1);
    let cancel = tokio_util::sync::CancellationToken::new();
    let worker_cancel = cancel.clone();
    let start = std::time::Instant::now();
    let worker = tokio::spawn(async move {
        let mut messages = vec![json!({"role": "user", "content": "hi"})];
        agent.run(&mut messages, Some(worker_cancel)).await
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    cancel.cancel();

    let outcome = tokio::time::timeout(Duration::from_secs(5), worker)
        .await
        .expect("agent run did not stop within 5s")
        .expect("agent task join failed");
    match outcome {
        Err(lithe_rs::proxy::agent::AgentRunError::Other(msg)) => {
            assert!(msg.contains("cancelled"), "unexpected error message: {msg}")
        },
        other => panic!("expected cancellation error, got {other:?}"),
    }
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "cancel took {:?}",
        start.elapsed()
    );
}

#[tokio::test]
async fn build_state_creates_routable_state() {
    let (port, _) = start_mock_upstream().await;
    let cfg = config_with(
        vec![model(
            "m",
            &format!("http://127.0.0.1:{port}/v1"),
            None,
            None,
        )],
        5,
    );
    let boot = lithe_rs::bootstrap::build_state(&cfg).unwrap();
    assert!(
        boot.state
            .0
            .router()
            .chat_model_ids()
            .contains(&"m".to_string()),
        "model not routed"
    );

    let body = json!({"model": "m", "messages": [{"role": "user", "content": "hi"}]});
    match lithe_rs::proxy::complete_chat(&boot.state.0, body).await {
        lithe_rs::proxy::ChatOutcome::Json(value) => {
            assert_eq!(value["choices"][0]["message"]["content"], "hi");
        },
        other => panic!("expected Json outcome, got {other:?}"),
    }
}

/// Mock upstream that returns a `read_file` tool call on the first request,
/// then a plain completion on later requests — enough to exercise the agent
/// loop's Think -> Act -> Observe cycle.
#[derive(Clone)]
struct ToolCallingUpstream {
    calls: Arc<AtomicUsize>,
}
async fn tool_calling_chat(
    State(mock): State<ToolCallingUpstream>,
    _body: Json<Value>,
) -> Response {
    let n = mock.calls.fetch_add(1, Ordering::SeqCst);
    if n == 0 {
        let payload = json!({
            "id": "cmpl-tool",
            "object": "chat.completion",
            "model": "up",
            "choices": [{"index": 0, "message": {
                "role": "assistant",
                "content": null,
                "tool_calls": [{
                    "id": "call_read_1",
                    "type": "function",
                    "function": {"name": "read_file", "arguments": "{\"path\":\"hello.txt\"}"}
                }]
            }, "finish_reason": "tool_calls"}],
            "usage": {"prompt_tokens": 5, "completion_tokens": 3},
        });
        (StatusCode::OK, Json(payload)).into_response()
    } else {
        let payload = json!({
            "id": "cmpl-final",
            "object": "chat.completion",
            "model": "up",
            "choices": [{"index": 0, "message": {
                "role": "assistant",
                "content": "finished reading the file"
            }, "finish_reason": "stop"}],
            "usage": {"prompt_tokens": 5, "completion_tokens": 4},
        });
        (StatusCode::OK, Json(payload)).into_response()
    }
}

async fn start_tool_calling_upstream() -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let app = AxumRouter::new()
        .route("/v1/chat/completions", post(tool_calling_chat))
        .with_state(ToolCallingUpstream {
            calls: Arc::new(AtomicUsize::new(0)),
        });
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    port
}

#[tokio::test]
async fn agent_loop_executes_tools_and_returns_final_answer() {
    let port = start_tool_calling_upstream().await;
    let cfg = config_with(
        vec![model(
            "m",
            &format!("http://127.0.0.1:{port}/v1"),
            None,
            None,
        )],
        5,
    );
    let state = make_state(cfg);

    let tmp = tempfile::TempDir::new().unwrap();
    std::fs::write(tmp.path().join("hello.txt"), "hi from workspace").unwrap();

    let mut agent_state = lithe_rs::proxy::agent::AgentState::new(tmp.path().to_path_buf());
    agent_state.register(Arc::new(lithe_rs::proxy::agent::ReadFileTool::new(
        tmp.path().to_path_buf(),
    )));

    let mut agent = lithe_rs::proxy::agent::AgentLoop::new(
        state.0.clone(),
        Arc::new(agent_state),
        "m".to_string(),
        10,
    );

    let mut messages = vec![json!({"role": "user", "content": "read hello.txt"})];
    let answer = agent.run(&mut messages, None).await.unwrap();
    assert_eq!(answer, "finished reading the file");

    // The tool result must have been appended after the assistant's tool call.
    let roles: Vec<&str> = messages
        .iter()
        .map(|m| m["role"].as_str().unwrap())
        .collect();
    assert!(roles.contains(&"tool"));
}

#[tokio::test]
async fn agent_loop_emits_structured_events() {
    let port = start_tool_calling_upstream().await;
    let cfg = config_with(
        vec![model(
            "m",
            &format!("http://127.0.0.1:{port}/v1"),
            None,
            None,
        )],
        5,
    );
    let state = make_state(cfg);

    let tmp = tempfile::TempDir::new().unwrap();
    std::fs::write(tmp.path().join("hello.txt"), "hi from workspace").unwrap();

    let mut agent_state = lithe_rs::proxy::agent::AgentState::new(tmp.path().to_path_buf());
    agent_state.register(Arc::new(lithe_rs::proxy::agent::ReadFileTool::new(
        tmp.path().to_path_buf(),
    )));

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut agent = lithe_rs::proxy::agent::AgentLoop::new(
        state.0.clone(),
        Arc::new(agent_state),
        "m".to_string(),
        10,
    )
    .with_events(tx);

    let mut messages = vec![json!({"role": "user", "content": "read hello.txt"})];
    let answer = agent.run(&mut messages, None).await.unwrap();
    assert_eq!(answer, "finished reading the file");

    let mut events = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        events.push(ev);
    }
    assert!(
        events.iter().any(|ev| {
            matches!(
                ev,
                lithe_rs::proxy::agent::AgentEvent::ToolCallStarted { name, .. }
                    if name == "read_file"
            )
        }),
        "expected ToolCallStarted for read_file, got {events:?}"
    );
    assert!(
        events.iter().any(|ev| {
            matches!(
                ev,
                lithe_rs::proxy::agent::AgentEvent::ToolCallFinished { name, .. }
                    if name == "read_file"
            )
        }),
        "expected ToolCallFinished for read_file, got {events:?}"
    );
    assert!(
        events
            .iter()
            .any(|ev| { matches!(ev, lithe_rs::proxy::agent::AgentEvent::AgentFinished { .. }) }),
        "expected AgentFinished, got {events:?}"
    );
}

/// Mock upstream that always asks for a tool call, so the agent loop hits
/// its iteration cap.
#[derive(Clone)]
struct NeverFinishingUpstream {
    calls: Arc<AtomicUsize>,
}

async fn never_finishing_chat(
    State(mock): State<NeverFinishingUpstream>,
    _body: Json<Value>,
) -> Response {
    mock.calls.fetch_add(1, Ordering::SeqCst);
    let payload = json!({
        "id": "cmpl-loop",
        "object": "chat.completion",
        "model": "up",
        "choices": [{"index": 0, "message": {
            "role": "assistant",
            "content": null,
            "tool_calls": [{
                "id": "call_x",
                "type": "function",
                "function": {"name": "echo", "arguments": "{\"text\":\"again\"}"}
            }]
        }, "finish_reason": "tool_calls"}],
        "usage": {"prompt_tokens": 5, "completion_tokens": 3},
    });
    (StatusCode::OK, Json(payload)).into_response()
}

async fn start_never_finishing_upstream() -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let app = AxumRouter::new()
        .route("/v1/chat/completions", post(never_finishing_chat))
        .with_state(NeverFinishingUpstream {
            calls: Arc::new(AtomicUsize::new(0)),
        });
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    port
}

#[tokio::test]
async fn agent_loop_stops_at_max_iterations() {
    let port = start_never_finishing_upstream().await;
    let cfg = config_with(
        vec![model(
            "m",
            &format!("http://127.0.0.1:{port}/v1"),
            None,
            None,
        )],
        5,
    );
    let state = make_state(cfg);

    let tmp = tempfile::TempDir::new().unwrap();
    let mut agent_state = lithe_rs::proxy::agent::AgentState::new(tmp.path().to_path_buf());
    agent_state.register(Arc::new(EchoTool));

    let mut agent = lithe_rs::proxy::agent::AgentLoop::new(
        state.0.clone(),
        Arc::new(agent_state),
        "m".to_string(),
        3,
    );

    let mut messages = vec![json!({"role": "user", "content": "loop forever"})];
    let result = agent.run(&mut messages, None).await;
    assert!(matches!(
        result,
        Err(lithe_rs::proxy::agent::AgentRunError::CapReached { iterations: 3 })
    ));
    // History is preserved even though the run capped: the user message plus
    // one assistant tool-call message per iteration (with tool results).
    assert!(messages.len() >= 4);
}

#[tokio::test]
async fn agent_loop_resumes_from_preserved_history_after_cap() {
    let port = start_never_finishing_upstream().await;
    let cfg = config_with(
        vec![model(
            "m",
            &format!("http://127.0.0.1:{port}/v1"),
            None,
            None,
        )],
        5,
    );
    let state = make_state(cfg);

    let tmp = tempfile::TempDir::new().unwrap();
    let mut agent_state = lithe_rs::proxy::agent::AgentState::new(tmp.path().to_path_buf());
    agent_state.register(Arc::new(EchoTool));

    // First run caps at 2 iterations.
    let mut agent = lithe_rs::proxy::agent::AgentLoop::new(
        state.0.clone(),
        Arc::new(agent_state.clone()),
        "m".to_string(),
        2,
    );
    let mut messages = vec![json!({"role": "user", "content": "loop forever"})];
    let result = agent.run(&mut messages, None).await;
    assert!(matches!(
        result,
        Err(lithe_rs::proxy::agent::AgentRunError::CapReached { .. })
    ));
    let history_len = messages.len();
    assert!(history_len > 1);

    // Resume the SAME history with a fresh budget; the mock still never
    // finishes, so it caps again — proving the resume begins from preserved
    // history rather than a fresh conversation.
    let mut resumed = lithe_rs::proxy::agent::AgentLoop::new(
        state.0.clone(),
        Arc::new(agent_state),
        "m".to_string(),
        2,
    );
    let result = resumed.run(&mut messages, None).await;
    assert!(matches!(
        result,
        Err(lithe_rs::proxy::agent::AgentRunError::CapReached { .. })
    ));
    // The history grew from the resume, and the skill marker was not
    // re-prepended (still just the original user message at index 0).
    assert!(messages.len() > history_len);
    assert_eq!(messages[0]["role"], "user");
}

/// Mock upstream that errors (200 with an OpenAI error body) on the first
/// call, then answers normally. The error flows straight back to the agent
/// loop without triggering router cooldown/fallback paths.
#[derive(Clone)]
struct AgentFlakyUpstream {
    calls: Arc<AtomicUsize>,
}

async fn agent_flaky_chat(State(mock): State<AgentFlakyUpstream>, _body: Json<Value>) -> Response {
    if mock.calls.fetch_add(1, Ordering::SeqCst) == 0 {
        // Invalid JSON with a 200 status: the router passes the body through
        // untouched, so the agent loop (not the router) sees a malformed
        // response and reports a genuine `Other` error.
        return (StatusCode::OK, "not-json".to_string()).into_response();
    }
    let payload = json!({
        "id": "cmpl-flaky",
        "object": "chat.completion",
        "model": "up",
        "choices": [{"index": 0, "message": {
            "role": "assistant",
            "content": "recovered",
            "tool_calls": null
        }, "finish_reason": "stop"}],
        "usage": {"prompt_tokens": 5, "completion_tokens": 3},
    });
    (StatusCode::OK, Json(payload)).into_response()
}

async fn start_agent_flaky_upstream() -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let app = AxumRouter::new()
        .route("/v1/chat/completions", post(agent_flaky_chat))
        .with_state(AgentFlakyUpstream {
            calls: Arc::new(AtomicUsize::new(0)),
        });
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    port
}

#[tokio::test]
async fn agent_loop_reports_genuine_error_and_recovers_on_rerun() {
    let port = start_agent_flaky_upstream().await;
    let cfg = config_with(
        vec![model(
            "m",
            &format!("http://127.0.0.1:{port}/v1"),
            None,
            None,
        )],
        5,
    );
    let state = make_state(cfg);

    let tmp = tempfile::TempDir::new().unwrap();
    let agent_state = lithe_rs::proxy::agent::AgentState::new(tmp.path().to_path_buf());

    let mut agent = lithe_rs::proxy::agent::AgentLoop::new(
        state.0.clone(),
        Arc::new(agent_state.clone()),
        "m".to_string(),
        5,
    );

    // First attempt hits the upstream error -> typed Other error (not cap).
    let mut messages = vec![json!({"role": "user", "content": "hello"})];
    let result = agent.run(&mut messages, None).await;
    assert!(matches!(
        result,
        Err(lithe_rs::proxy::agent::AgentRunError::Other(_))
    ));

    // Try again: re-run with a distinct prompt so dedup doesn't hit the cache;
    // upstream has recovered, so it succeeds.
    let mut retry = lithe_rs::proxy::agent::AgentLoop::new(
        state.0.clone(),
        Arc::new(agent_state),
        "m".to_string(),
        5,
    );
    let mut retry_messages = vec![json!({"role": "user", "content": "hello again"})];
    let answer = retry.run(&mut retry_messages, None).await.unwrap();
    assert_eq!(answer, "recovered");
}

/// Minimal tool for agent-loop tests: echoes its `text` argument.
struct EchoTool;

impl lithe_rs::proxy::agent::Tool for EchoTool {
    fn name(&self) -> &str { "echo" }

    fn description(&self) -> &str { "Echo text back." }

    fn parameters_schema(&self) -> Value {
        json!({"type": "object", "properties": {"text": {"type": "string"}}})
    }

    fn execute(&self, args: &Value) -> Result<String, String> {
        Ok(args["text"].as_str().unwrap_or_default().to_string())
    }
}

/// Mock upstream that drives a read-modify-write agent turn:
/// call 0 -> read_file("note.txt"), call 1 -> write_file, call 2 -> finish.
#[derive(Clone)]
struct EditUpstream {
    calls: Arc<AtomicUsize>,
}

async fn edit_chat(State(mock): State<EditUpstream>, _body: Json<Value>) -> Response {
    let n = mock.calls.fetch_add(1, Ordering::SeqCst);
    let payload = match n {
        0 => {
            json!({
                "id": "cmpl-e0", "object": "chat.completion", "model": "up",
                "choices": [{"index": 0, "message": {
                    "role": "assistant", "content": null,
                    "tool_calls": [{
                        "id": "call_r", "type": "function",
                        "function": {"name": "read_file", "arguments": "{\"path\":\"note.txt\"}"}
                    }]
                }, "finish_reason": "tool_calls"}],
                "usage": {"prompt_tokens": 5, "completion_tokens": 3},
            })
        },
        1 => {
            json!({
                "id": "cmpl-e1", "object": "chat.completion", "model": "up",
                "choices": [{"index": 0, "message": {
                    "role": "assistant", "content": null,
                    "tool_calls": [{
                        "id": "call_w", "type": "function",
                        "function": {"name": "write_file",
                                     "arguments": "{\"path\":\"note.txt\",\"content\":\"v2\"}"}
                    }]
                }, "finish_reason": "tool_calls"}],
                "usage": {"prompt_tokens": 5, "completion_tokens": 3},
            })
        },
        _ => {
            json!({
                "id": "cmpl-e2", "object": "chat.completion", "model": "up",
                "choices": [{"index": 0, "message": {
                    "role": "assistant", "content": "done editing"
                }, "finish_reason": "stop"}],
                "usage": {"prompt_tokens": 5, "completion_tokens": 4},
            })
        },
    };
    (StatusCode::OK, Json(payload)).into_response()
}

#[tokio::test]
async fn agent_loop_reads_modifies_writes_file() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let app = AxumRouter::new()
        .route("/v1/chat/completions", post(edit_chat))
        .with_state(EditUpstream {
            calls: Arc::new(AtomicUsize::new(0)),
        });
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let cfg = config_with(
        vec![model(
            "m",
            &format!("http://127.0.0.1:{port}/v1"),
            None,
            None,
        )],
        5,
    );
    let state = make_state(cfg);

    let tmp = tempfile::TempDir::new().unwrap();
    std::fs::write(tmp.path().join("note.txt"), "v1").unwrap();

    let mut agent_state = lithe_rs::proxy::agent::AgentState::new(tmp.path().to_path_buf());
    agent_state.register(Arc::new(lithe_rs::proxy::agent::ReadFileTool::new(
        tmp.path().to_path_buf(),
    )));
    agent_state.register(Arc::new(lithe_rs::proxy::agent::WriteFileTool::new(
        tmp.path().to_path_buf(),
    )));

    let mut agent = lithe_rs::proxy::agent::AgentLoop::new(
        state.0.clone(),
        Arc::new(agent_state),
        "m".to_string(),
        5,
    );

    let mut messages = vec![json!({"role": "user", "content": "bump note.txt to v2"})];
    let answer = agent.run(&mut messages, None).await.unwrap();
    assert_eq!(answer, "done editing");
    assert_eq!(
        std::fs::read_to_string(tmp.path().join("note.txt")).unwrap(),
        "v2"
    );
}

/// Mock upstream for native-tool integration: drives one list_dir, one search,
/// and one run_command call, then finishes.
#[derive(Clone)]
struct NativeToolUpstream {
    calls: Arc<AtomicUsize>,
}

async fn native_tool_chat(State(mock): State<NativeToolUpstream>, _body: Json<Value>) -> Response {
    let n = mock.calls.fetch_add(1, Ordering::SeqCst);
    let payload = match n {
        0 => {
            json!({
                "id": "cmpl-n0", "object": "chat.completion", "model": "up",
                "choices": [{"index": 0, "message": {
                    "role": "assistant", "content": null,
                    "tool_calls": [{
                        "id": "call_l", "type": "function",
                        "function": {"name": "list_dir", "arguments": "{}"}
                    }]
                }, "finish_reason": "tool_calls"}],
                "usage": {"prompt_tokens": 5, "completion_tokens": 3},
            })
        },
        1 => {
            json!({
                "id": "cmpl-n1", "object": "chat.completion", "model": "up",
                "choices": [{"index": 0, "message": {
                    "role": "assistant", "content": null,
                    "tool_calls": [{
                        "id": "call_s", "type": "function",
                        "function": {"name": "search",
                                     "arguments": "{\"pattern\":\"hello\"}"}
                    }]
                }, "finish_reason": "tool_calls"}],
                "usage": {"prompt_tokens": 5, "completion_tokens": 3},
            })
        },
        2 => {
            json!({
                "id": "cmpl-n2", "object": "chat.completion", "model": "up",
                "choices": [{"index": 0, "message": {
                    "role": "assistant", "content": null,
                    "tool_calls": [{
                        "id": "call_r", "type": "function",
                        "function": {"name": "run_command",
                                     "arguments": "{\"command\":\"printf cmd-ok\"}"}
                    }]
                }, "finish_reason": "tool_calls"}],
                "usage": {"prompt_tokens": 5, "completion_tokens": 3},
            })
        },
        _ => {
            json!({
                "id": "cmpl-n3", "object": "chat.completion", "model": "up",
                "choices": [{"index": 0, "message": {
                    "role": "assistant", "content": "native tools done"
                }, "finish_reason": "stop"}],
                "usage": {"prompt_tokens": 5, "completion_tokens": 4},
            })
        },
    };
    (StatusCode::OK, Json(payload)).into_response()
}

/// Minimal skill for override-propagation tests.
struct TestSkill(&'static str);

impl lithe_rs::proxy::agent::Skill for TestSkill {
    fn name(&self) -> &str { self.0 }

    fn description(&self) -> &str { "integration test skill" }

    fn instructions(&self) -> Option<&str> { None }
}

#[test]
fn worktree_status_reports_staged_modified_and_untracked() {
    use lithe_rs::proxy::agent::git_status::worktree_status;

    let tmp = tempfile::TempDir::new().unwrap();
    let ok = std::process::Command::new("git")
        .args(["init", "-q"])
        .arg(tmp.path())
        .status()
        .is_ok_and(|s| s.success());
    if !ok {
        // git unavailable in this environment: nothing to assert.
        return;
    }
    std::fs::write(tmp.path().join("a.txt"), "v1").unwrap();
    std::fs::write(tmp.path().join("b.txt"), "new").unwrap();
    let staged = std::process::Command::new("git")
        .arg("-C")
        .arg(tmp.path())
        .args(["add", "a.txt"])
        .status()
        .unwrap();
    assert!(staged.success());
    std::fs::write(tmp.path().join("a.txt"), "v2").unwrap();

    let status = worktree_status(tmp.path());
    assert!(status.is_repo);
    let a = status.entries.get(&PathBuf::from("a.txt")).unwrap();
    assert!(a.staged && a.modified, "a.txt staged then modified");
    let b = status.entries.get(&PathBuf::from("b.txt")).unwrap();
    assert!(b.untracked, "b.txt untracked");
}

#[test]
fn worktree_diffs_reports_modified_files() {
    use lithe_rs::proxy::agent::git_status::worktree_diffs;

    let tmp = tempfile::TempDir::new().unwrap();
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .arg("-C")
            .arg(tmp.path())
            .args(args)
            .output()
    };
    if !git(&["init", "-q"]).is_ok_and(|o| o.status.success()) {
        // git unavailable in this environment: nothing to assert.
        return;
    }
    git(&["config", "user.email", "test@example.com"]).unwrap();
    git(&["config", "user.name", "Test"]).unwrap();
    std::fs::write(tmp.path().join("a.txt"), "v1\n").unwrap();
    assert!(git(&["add", "a.txt"]).unwrap().status.success());
    assert!(
        git(&["commit", "-q", "-m", "init"])
            .unwrap()
            .status
            .success()
    );

    // Modify a tracked file; leave b.txt untracked (no diff against HEAD).
    std::fs::write(tmp.path().join("a.txt"), "v2\n").unwrap();
    std::fs::write(tmp.path().join("b.txt"), "brand new\n").unwrap();

    let diffs = worktree_diffs(tmp.path());
    assert_eq!(diffs.len(), 1, "only the tracked modification is reported");
    assert_eq!(diffs[0].path, PathBuf::from("a.txt"));
    assert!(diffs[0].diff.contains("-v1"), "removed line present");
    assert!(diffs[0].diff.contains("+v2"), "added line present");

    // A non-repository workspace degrades to an empty diff list.
    let plain = tempfile::TempDir::new().unwrap();
    std::fs::write(plain.path().join("x.txt"), "hi\n").unwrap();
    assert!(worktree_diffs(plain.path()).is_empty());
}

#[tokio::test]
async fn agent_loop_applies_active_skill_overrides_to_request_body() {
    let (port, bodies) = start_recording_upstream().await;
    let mut cfg = config_with(
        vec![model(
            "m",
            &format!("http://127.0.0.1:{port}/v1"),
            None,
            None,
        )],
        5,
    );
    cfg.skill_overrides.insert(
        "skill-x".to_string(),
        lithe_rs::config::SkillOverride {
            model:       Some("m".to_string()),
            temperature: Some(0.5),
            max_tokens:  Some(77),
        },
    );
    let state = make_state(cfg);

    let mut agent_state = lithe_rs::proxy::agent::AgentState::new(PathBuf::from("/ws"));
    agent_state.register_skill(Arc::new(TestSkill("skill-x")));
    agent_state.activate_skill("skill-x");

    let mut agent = lithe_rs::proxy::agent::AgentLoop::new(
        state.0.clone(),
        Arc::new(agent_state),
        "default-model".to_string(),
        3,
    );
    let mut messages = vec![json!({"role": "user", "content": "hello"})];
    agent.run(&mut messages, None).await.unwrap();

    let captured = bodies.lock().await.clone();
    assert_eq!(captured.len(), 1);
    assert_eq!(captured[0]["model"], "m");
    assert_eq!(captured[0]["temperature"], 0.5);
    assert_eq!(captured[0]["max_tokens"], 77);
}

#[tokio::test]
async fn agent_loop_no_override_without_active_skill() {
    let (port, bodies) = start_recording_upstream().await;
    let cfg = config_with(
        vec![model(
            "m",
            &format!("http://127.0.0.1:{port}/v1"),
            None,
            None,
        )],
        5,
    );
    let state = make_state(cfg);
    let agent_state = lithe_rs::proxy::agent::AgentState::new(PathBuf::from("/ws"));

    let mut agent = lithe_rs::proxy::agent::AgentLoop::new(
        state.0.clone(),
        Arc::new(agent_state),
        "m".to_string(),
        3,
    );
    let mut messages = vec![json!({"role": "user", "content": "hello"})];
    agent.run(&mut messages, None).await.unwrap();

    let captured = bodies.lock().await.clone();
    assert_eq!(captured.len(), 1);
    assert_eq!(captured[0]["model"], "m");
    assert!(captured[0].get("temperature").is_none());
    assert!(captured[0].get("max_tokens").is_none());
}

#[tokio::test]
async fn agent_loop_uses_native_tools() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let app = AxumRouter::new()
        .route("/v1/chat/completions", post(native_tool_chat))
        .with_state(NativeToolUpstream {
            calls: Arc::new(AtomicUsize::new(0)),
        });
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let cfg = config_with(
        vec![model(
            "m",
            &format!("http://127.0.0.1:{port}/v1"),
            None,
            None,
        )],
        5,
    );
    let state = make_state(cfg);

    let tmp = tempfile::TempDir::new().unwrap();
    std::fs::write(tmp.path().join("hello.txt"), "hello lithe").unwrap();

    let mut agent_state = lithe_rs::proxy::agent::AgentState::new(tmp.path().to_path_buf());
    agent_state.register(Arc::new(lithe_rs::proxy::agent::ListDirTool::new(
        tmp.path().to_path_buf(),
    )));
    agent_state.register(Arc::new(lithe_rs::proxy::agent::SearchTool::new(
        tmp.path().to_path_buf(),
    )));
    agent_state.register(Arc::new(lithe_rs::proxy::agent::RunCommandTool::new(
        tmp.path().to_path_buf(),
    )));

    let mut agent = lithe_rs::proxy::agent::AgentLoop::new(
        state.0.clone(),
        Arc::new(agent_state),
        "m".to_string(),
        5,
    );

    let mut messages = vec![json!({"role": "user", "content": "use native tools"})];
    let answer = agent.run(&mut messages, None).await.unwrap();
    assert_eq!(answer, "native tools done");

    // The tool results must have been appended after each assistant tool call.
    let tool_results: Vec<&str> = messages
        .iter()
        .filter(|m| m["role"].as_str() == Some("tool"))
        .map(|m| m["content"].as_str().unwrap_or(""))
        .collect();
    assert_eq!(tool_results.len(), 3);
    assert!(tool_results[0].contains("hello.txt"));
    assert!(tool_results[1].contains("hello lithe"));
    assert!(tool_results[2].contains("exit code: 0"));
    assert!(tool_results[2].contains("cmd-ok"));
}
