// End-to-end UI smoke tests (Phase 61.7.4 / manual-smoke follow-ups), split by
// source module. They drive the real `ui_body` under an `egui_kittest` harness
// while the in-process proxy talks to a local mock upstream.

// End-to-end UI smoke tests (Phase 61.7.4 / manual-smoke follow-ups).
//
// These drive the real `ui_body` under an `egui_kittest` harness while the
// in-process proxy talks to a local mock upstream, so chat sends and agent
// runs are exercised for real — no external network, no API keys.

use {
    super::Mode,
    axum::{Json, http::header},
    serde_json::Value,
    std::time::{Duration, Instant},
};

/// Start a minimal OpenAI-compatible mock upstream on an ephemeral port.
///
/// Behavior:
/// - `stream: true` requests get an SSE completion ("Hello from mock!").
/// - Non-stream requests whose messages already carry a `tool` result return a
///   final text answer; otherwise they return a single `read_file` tool call
///   for `Cargo.toml` (an existing file in the workspace root).
fn start_mock() -> (tokio::runtime::Runtime, std::net::SocketAddr) {
    let rt = tokio::runtime::Runtime::new().expect("mock runtime");
    let app = axum::Router::new().route("/v1/chat/completions", axum::routing::post(mock_handler));
    // Bind inside the runtime: converting a blocking socket created on the test
    // thread to a tokio listener panics ("unsupported").
    let (tx, rx) = tokio::sync::oneshot::channel();
    rt.spawn(async move {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock");
        let addr = listener.local_addr().expect("mock addr");
        let _ = tx.send(addr);
        axum::serve(listener, app).await.expect("mock server");
    });
    let addr = rx.blocking_recv().expect("mock addr channel");
    (rt, addr)
}

async fn mock_handler(
    axum::extract::Json(body): axum::extract::Json<Value>,
) -> axum::response::Response {
    use axum::{body::Body, response::IntoResponse};

    let stream = body
        .get("stream")
        .and_then(|s| s.as_bool())
        .unwrap_or(false);
    if stream {
        let sse = concat!(
            "data: {\"id\":\"c\",\"object\":\"chat.completion.chunk\",\"created\":0,",
            "\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":",
            "{\"role\":\"assistant\",\"content\":\"Hello from \
             mock!\"},\"finish_reason\":null}]}\n\n",
            "data: {\"id\":\"c\",\"object\":\"chat.completion.chunk\",\"created\":0,",
            "\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\\
             \
             n\n",
            "data: [DONE]\n\n",
        );
        return axum::response::Response::builder()
            .header(header::CONTENT_TYPE, "text/event-stream")
            .body(Body::from(sse))
            .expect("sse body");
    }

    // Steering marker (Alt+Enter smoke test): a user message carrying
    // `STEER_NOW` tells the mock to finish. Without it the loop keeps getting
    // tool calls, so the mid-run steering injection can be observed.
    let wants_steer = body["messages"]
        .as_array()
        .map(|msgs| {
            msgs.iter().any(|m| {
                m.get("role").and_then(|r| r.as_str()) == Some("user")
                    && m.get("content")
                        .and_then(|c| c.as_str())
                        .is_some_and(|c| c.contains("STEER_NOW"))
            })
        })
        .unwrap_or(false);
    if wants_steer {
        return axum::Json(json!({
            "id": "c",
            "object": "chat.completion",
            "created": 0,
            "model": "m",
            "choices": [{
                "index": 0,
                "message": {"role": "assistant", "content": "Steered ok"}
            }]
        }))
        .into_response();
    }

    let has_tool_result = body["messages"]
        .as_array()
        .map(|msgs| {
            msgs.iter()
                .any(|m| m.get("role").and_then(|r| r.as_str()) == Some("tool"))
        })
        .unwrap_or(false);
    // Tests signal a blocking `run_command` tool call by putting this marker in
    // the user prompt; it exercises the pending-tool row while the command runs.
    let wants_run_command = !has_tool_result
        && body["messages"]
            .as_array()
            .map(|msgs| {
                msgs.iter()
                    .rev()
                    .find_map(|m| {
                        if m.get("role").and_then(|r| r.as_str()) == Some("user") {
                            m.get("content").and_then(|c| c.as_str())
                        } else {
                            None
                        }
                    })
                    .is_some_and(|c| c.contains("USE_RUN_COMMAND"))
            })
            .unwrap_or(false);
    let value = if has_tool_result {
        json!({
            "id": "c",
            "object": "chat.completion",
            "created": 0,
            "model": "m",
            "choices": [{
                "index": 0,
                "message": {"role": "assistant", "content": "Agent finished ok"}
            }]
        })
    } else if wants_run_command {
        json!({
            "id": "c",
            "object": "chat.completion",
            "created": 0,
            "model": "m",
            "choices": [{
                "index": 0,
                "message": {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [{
                        "id": "call_rc",
                        "type": "function",
                        "function": {"name": "run_command", "arguments": "{\"command\":\"sleep 5\"}"}
                    }]
                }
            }]
        })
    } else {
        json!({
            "id": "c",
            "object": "chat.completion",
            "created": 0,
            "model": "m",
            "choices": [{
                "index": 0,
                "message": {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [{
                        "id": "call_1",
                        "type": "function",
                        "function": {"name": "read_file", "arguments": "{\"path\":\"Cargo.toml\"}"}
                    }]
                }
            }]
        })
    };
    Json(value).into_response()
}

/// Pump the harness until `predicate` holds or `timeout` elapses.
fn pump_until<F>(harness: &mut egui_kittest::Harness<'static, super::LitheApp>, mut predicate: F)
where
    F: FnMut(&super::LitheApp) -> bool,
{
    let deadline = Instant::now() + Duration::from_secs(25);
    loop {
        harness.run_steps(4);
        if predicate(harness.state()) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out pumping the UI (loading={})",
            harness.state().loading
        );
        std::thread::sleep(Duration::from_millis(120));
    }
}

/// Count egui's painted widget-ID clash warnings ("First/Second use of widget
/// ID", "Double use of widget ID", and the painted 🔥 marker) in the last
/// rendered frame's shapes. These are painted by `Context::check_for_id_clash`
/// when two widgets share an `Id`; they show up as red overlay text in the UI
/// but are not logged and do not panic.
fn count_id_clash_warnings(harness: &egui_kittest::Harness<'static, super::LitheApp>) -> usize {
    harness
        .output()
        .shapes
        .iter()
        .filter(|s| {
            matches!(&s.shape, eframe::egui::epaint::Shape::Text(t) if {
                let text = t.galley.text();
                text.contains("use of widget ID") || text.contains('🔥')
            })
        })
        .count()
}

/// Run the UI for a conversation and return the message-list scroll geometry
/// (`content_width`, `inner_width`) captured from the geometry traces.
fn msg_scroll_geometry(app: super::LitheApp) -> (f32, f32) {
    let writer = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
    let writer2 = writer.clone();
    #[derive(Clone)]
    struct VecWriter(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
    impl std::io::Write for VecWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> { Ok(()) }
    }
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(move || VecWriter(writer2.clone()))
        .with_ansi(false)
        .finish();
    let mut content = 0.0f32;
    let mut inner = 0.0f32;
    tracing::subscriber::with_default(subscriber, || {
        let mut harness = egui_kittest::Harness::builder()
            .with_size(eframe::egui::vec2(900.0, 700.0))
            .with_context_setup(|ctx| {
                super::install_fonts(ctx, &[], None);
                ctx.set_missing_glyph_policy(eframe::egui::MissingGlyphPolicy::Tofu);
            })
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .build_ui_state(|ui, app: &mut super::LitheApp| app.ui_body(ui), app);
        harness.run_steps(8);
        let binding = writer.lock().unwrap().clone();
        let text = String::from_utf8_lossy(&binding);
        for line in text.lines() {
            if let Some(idx) = line.find("message_list scroll geometry") {
                let (c, i) = parse_geometry(&line[idx..]);
                content = c;
                inner = i;
            }
        }
    });
    (content, inner)
}

/// Extract `content_width` and `inner_width` from a geometry trace line.
fn parse_geometry(line: &str) -> (f32, f32) {
    let field = |name: &str| -> f32 {
        let key = format!("{name}=");
        let Some(idx) = line.find(&key) else { return 0.0 };
        let rest = &line[idx + key.len()..];
        let end = rest.find(' ').unwrap_or(rest.len());
        rest[..end].parse().unwrap_or(0.0)
    };
    (field("content_width"), field("inner_width"))
}

/// Build an app with the given messages (workspace panel is open by default).
fn test_app_with_messages(msgs: Vec<super::Message>) -> (tempfile::TempDir, super::LitheApp) {
    let (_dir, mut app) = test_app();
    app.messages = msgs;
    app.visible = app.messages.len();
    (_dir, app)
}
