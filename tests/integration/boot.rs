// Boot-level gate test (NEXT_STEPS "Boot-level gate test" open item).
//
// Launches the real `lithe-proxy` binary (built by cargo for this test
// profile, via `CARGO_BIN_EXE_lithe-proxy`) against a temp config and an
// in-test mock upstream, then asserts the served HTTP surface works end to
// end: `/healthz`, `/v1/models`, `/v1/admin/*` auth, chat (stream + non-
// stream), and hot-reload. This closes the route-table duplication between
// `main.rs` and the in-process axum-app integration tests: if the binary's
// route wiring drifts from the lib's, this test catches it.

use {
    axum::{
        Json,
        body::Body,
        extract::State,
        http::StatusCode,
        response::{IntoResponse, Response},
        routing::post,
    },
    futures::StreamExt,
    serde_json::{Value, json},
    std::{
        net::TcpListener,
        path::{Path, PathBuf},
        process::{Child, Command},
        time::{Duration, Instant},
    },
};

/// A toy OpenAI-compatible upstream in-process.
#[derive(Clone)]
struct MockUpstream;

async fn mock_chat(State(_mock): State<MockUpstream>, Json(body): Json<Value>) -> Response {
    let streaming = body
        .get("stream")
        .and_then(|s| s.as_bool())
        .unwrap_or(false);
    if streaming {
        let chunks: Vec<Result<bytes::Bytes, std::convert::Infallible>> = vec![
            Ok(bytes::Bytes::from_static(
                b"data: {\"id\":\"1\",\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n",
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
        (
            StatusCode::OK,
            Json(json!({
                "id": "cmpl-boot",
                "object": "chat.completion",
                "model": "up",
                "choices": [{"index": 0, "message": {"role": "assistant",
                             "content": "hi"}, "finish_reason": "stop"}],
                "usage": {"prompt_tokens": 5, "completion_tokens": 7},
            })),
        )
            .into_response()
    }
}

/// Bind an ephemeral port to reserve it, then report the number.
fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// Start the mock upstream on the current tokio runtime; returns `host:port`.
async fn start_mock() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = axum::Router::new()
        .route("/v1/chat/completions", post(mock_chat))
        .with_state(MockUpstream);
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    format!("127.0.0.1:{}", addr.port())
}

/// Write a proxy config with `n` model pools (each with its own model id)
/// all pointing at the mock upstream.
fn write_proxy_config(dir: &Path, listen_port: u16, upstream: &str, n: usize) -> PathBuf {
    let mut models = Vec::new();
    for i in 0..n {
        models.push(json!({
            "id": format!("ep{i}"),
            "base_url": format!("http://{upstream}/v1"),
            "upstream_models": [ { "id": format!("m{i}") } ],
        }));
    }
    let cfg = json!({
        "listen_addr": format!("127.0.0.1:{listen_port}"),
        "admin_token": "boot-secret",
        "models": models,
    });
    let path = dir.join("config.json");
    std::fs::write(&path, serde_json::to_string_pretty(&cfg).unwrap()).unwrap();
    path
}

fn spawn_proxy(cfg: &Path) -> Child {
    Command::new(env!("CARGO_BIN_EXE_lithe-proxy"))
        .arg(cfg)
        .spawn()
        .expect("spawn lithe-proxy binary")
}

/// Kill the proxy when the test ends (including on panic).
struct ProxyGuard(Child);

impl Drop for ProxyGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Wait until `/healthz` answers 200 or the process exits.
async fn wait_for_health(base: &str, child: &mut Child) {
    let client = reqwest::Client::new();
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if child.try_wait().ok().flatten().is_some() {
            panic!("lithe-proxy exited before becoming healthy");
        }
        if let Ok(r) = client.get(format!("{base}/healthz")).send().await
            && r.status().is_success()
        {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "lithe-proxy did not become healthy on {base}"
        );
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

/// Extract `data[*].id` strings from a `/v1/models` response body.
fn model_ids(v: &Value) -> Vec<String> {
    v["data"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|m| m["id"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::test]
async fn boot_gate_routes_and_hot_reload() {
    let dir = tempfile::tempdir().unwrap();
    let upstream = start_mock().await;
    let listen_port = free_port();
    let cfg = write_proxy_config(dir.path(), listen_port, &upstream, 1);
    let base = format!("http://127.0.0.1:{listen_port}");
    let child = spawn_proxy(&cfg);
    let mut guard = ProxyGuard(child);
    wait_for_health(&base, &mut guard.0).await;

    let client = reqwest::Client::new();

    // /v1/models advertises the configured model.
    let models = client
        .get(format!("{base}/v1/models"))
        .send()
        .await
        .unwrap();
    assert_eq!(models.status(), StatusCode::OK);
    let body: Value = models.json().await.unwrap();
    let ids = model_ids(&body);
    assert!(
        ids.iter().any(|id| id == "m0"),
        "model list contains m0, got {ids:?}"
    );

    // Admin routes require the token.
    let unauth = client
        .get(format!("{base}/v1/admin/status"))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);
    let auth = client
        .get(format!("{base}/v1/admin/status"))
        .header("Authorization", "Bearer boot-secret")
        .send()
        .await
        .unwrap();
    assert_eq!(auth.status(), StatusCode::OK);
    let unauth_sig = client
        .get(format!("{base}/v1/admin/signatures"))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth_sig.status(), StatusCode::UNAUTHORIZED);

    // Non-streaming chat round-trips through the real proxy to the mock.
    let chat = client
        .post(format!("{base}/v1/chat/completions"))
        .json(&json!({
            "model": "m0",
            "messages": [{"role": "user", "content": "hello"}],
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(chat.status(), StatusCode::OK);
    let chat_body: Value = chat.json().await.unwrap();
    assert_eq!(
        chat_body["choices"][0]["message"]["content"], "hi",
        "proxied chat reply"
    );

    // Streaming round-trip.
    let stream_resp = client
        .post(format!("{base}/v1/chat/completions"))
        .json(&json!({
            "model": "m0",
            "stream": true,
            "messages": [{"role": "user", "content": "hello"}],
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(stream_resp.status(), StatusCode::OK);
    let stream_text = stream_resp.text().await.unwrap();
    assert!(
        stream_text.contains("data:") && stream_text.contains("hi"),
        "SSE stream passes through, got: {stream_text}"
    );

    // /metrics: Prometheus text format, gated by the admin token.
    let unauth_metrics = client.get(format!("{base}/metrics")).send().await.unwrap();
    assert_eq!(unauth_metrics.status(), StatusCode::UNAUTHORIZED);
    let metrics = client
        .get(format!("{base}/metrics"))
        .header("Authorization", "Bearer boot-secret")
        .send()
        .await
        .unwrap();
    assert_eq!(metrics.status(), StatusCode::OK);
    let metrics_text = metrics.text().await.unwrap();
    for family in [
        "# TYPE lithe_chat_requests_total counter",
        "# TYPE lithe_upstream_responses_total counter",
        "# TYPE lithe_deployment_requests_total counter",
        "# TYPE lithe_deployment_tokens_total counter",
    ] {
        assert!(
            metrics_text.contains(family),
            "missing {family} in /metrics:\n{metrics_text}"
        );
    }
    // The non-stream and stream chats both round-tripped to the mock, so at
    // least two 2xx upstream responses were recorded.
    let twoxx = metrics_text
        .lines()
        .find(|l| l.starts_with("lithe_upstream_responses_total{status=\"2xx\"}"))
        .expect("2xx upstream response line");
    let n: u64 = twoxx.split(' ').next_back().unwrap().parse().unwrap();
    assert!(n >= 2, "expected >=2 2xx upstream responses, got {twoxx}");

    // Hot-reload: extend the config with a second model; it must appear
    // without a restart. Rewriting the config file is exactly what the UI's
    // reload button does.
    let cfg2 = write_proxy_config(dir.path(), listen_port, &upstream, 2);
    std::fs::write(&cfg, std::fs::read_to_string(&cfg2).unwrap()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let models = client
            .get(format!("{base}/v1/models"))
            .send()
            .await
            .unwrap();
        let body: Value = models.json().await.unwrap();
        let ids = model_ids(&body);
        if ids.iter().any(|id| id == "m1") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "hot-reload did not expose m1; last ids {ids:?}"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    // The new model actually routes chat (the reloaded router serves it).
    let chat1 = client
        .post(format!("{base}/v1/chat/completions"))
        .json(&json!({
            "model": "m1",
            "messages": [{"role": "user", "content": "hello"}],
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(chat1.status(), StatusCode::OK);

    // An invalid reload must not kill the server; the previous router keeps
    // serving.
    std::fs::write(&cfg, "{ not json !").unwrap();
    tokio::time::sleep(Duration::from_millis(2500)).await;
    let still_up = client.get(format!("{base}/healthz")).send().await.unwrap();
    assert_eq!(still_up.status(), StatusCode::OK);
    let models_after = client
        .get(format!("{base}/v1/models"))
        .send()
        .await
        .unwrap();
    let body_after: Value = models_after.json().await.unwrap();
    let ids_after = model_ids(&body_after);
    assert!(
        ids_after.iter().any(|id| id == "m1"),
        "invalid reload keeps the previous router (m1 still listed), got {ids_after:?}"
    );
}
