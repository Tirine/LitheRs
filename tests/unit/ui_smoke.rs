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

    let has_tool_result = body["messages"]
        .as_array()
        .map(|msgs| {
            msgs.iter()
                .any(|m| m.get("role").and_then(|r| r.as_str()) == Some("tool"))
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

#[test]
fn smoke_no_widget_id_clash_in_workspace_tree() {
    // Regression guard for the user-reported file-open red overlay (NEXT_STEPS
    // "Resolved — file-open overlay", 2026-11-21): rendering the full UI
    // (workspace tree, message list with tool steps, open file editor) must
    // not produce egui's painted widget-ID clash warnings. Before the fix the
    // message list and file editor each made a vertical `ScrollArea` on the
    // same `Ui` with the default `"scroll_area"` salt, so they shared an `Id`
    // and this test failed with 4 warnings.
    let (_dir, mut app) = test_app_with_config(
        r#"{
            "listen_addr": "127.0.0.1:0",
            "models": [
                { "id": "ep", "base_url": "http://127.0.0.1:9/v1",
                  "upstream_models": [ { "id": "m" } ] }
            ]
        }"#,
    );
    for i in 0..3 {
        app.messages.push(super::Message {
            role:       "assistant".to_string(),
            content:    format!("answer {i}"),
            reasoning:  None,
            tool_calls: vec![json!({
                "id": format!("call_{i}"),
                "function": { "name": "read_file", "arguments": "{}" },
                "result": format!("fn main() {{}}\n// line {i}\n")
            })],
        });
    }
    app.open_file_by_path("Cargo.toml");
    let mut harness = create_harness(app);
    harness.run_steps(8);
    let clashes = count_id_clash_warnings(&harness);
    if clashes > 0 {
        for s in harness.output().shapes.iter() {
            if let eframe::egui::epaint::Shape::Text(t) = &s.shape {
                let text = t.galley.text();
                if text.contains("use of widget ID") {
                    eprintln!("CLASH-GALLEY: {text:?}");
                }
            }
        }
    }
    assert_eq!(
        clashes, 0,
        "expected no widget-ID clash warnings, found {clashes}"
    );
}

#[test]
fn smoke_chat_send_streams_reply() {
    let (_rt, addr) = start_mock();
    let (_dir, mut app) = test_app_with_config(&format!(
        r#"{{
            "listen_addr": "127.0.0.1:0",
            "models": [
                {{ "id": "ep", "base_url": "http://{addr}/v1",
                   "upstream_models": [ {{ "id": "m" }} ] }}
            ]
        }}"#
    ));
    assert!(matches!(app.mode, Mode::Chat));

    app.input = "hello mock".to_string();
    let mut harness = create_harness(app);
    harness.run();
    harness
        .query_by_label("Send")
        .expect("Send button")
        .click_accesskit();

    pump_until(&mut harness, |st| {
        !st.loading
            && st.messages.len() >= 2
            && st.messages.last().is_some_and(|m| !m.content.is_empty())
    });

    let app = harness.into_state();
    let last = app.messages.last().expect("assistant message");
    assert_eq!(last.role, "assistant");
    assert!(
        last.content.contains("Hello from mock!"),
        "unexpected assistant content: {:?}",
        last.content
    );
}

#[test]
fn smoke_agent_run_roundtrip_produces_tool_step() {
    let (_rt, addr) = start_mock();
    let (_dir, mut app) = test_app_with_config(&format!(
        r#"{{
            "listen_addr": "127.0.0.1:0",
            "show_tool_calls_in_conversation": true,
            "models": [
                {{ "id": "ep", "base_url": "http://{addr}/v1",
                   "upstream_models": [ {{ "id": "m", "tool_calling": true }} ] }}
            ]
        }}"#
    ));
    app.mode = Mode::Agent;
    app.model = "m".to_string();
    app.input = "read Cargo.toml".to_string();

    let mut harness = create_harness(app);
    harness.run();
    harness
        .query_by_label("Send")
        .expect("Send button")
        .click_accesskit();

    pump_until(&mut harness, |st| {
        !st.loading
            && st.messages.len() >= 2
            && st.messages.last().is_some_and(|m| !m.content.is_empty())
    });

    let app = harness.into_state();
    let last = app.messages.last().expect("assistant message");
    assert!(
        last.content.contains("Agent finished ok"),
        "content: {:?}",
        last.content
    );

    // The tool step surfaced into the conversation (70.2 record path).
    let steps: Vec<_> = last
        .tool_calls
        .iter()
        .filter(|c| c["function"]["name"].as_str() == Some("read_file"))
        .collect();
    assert!(
        !steps.is_empty(),
        "expected a read_file step in the conversation"
    );
    let result = steps[0]["result"].as_str().expect("tool result");
    assert!(
        result.contains("[package]"),
        "expected real Cargo.toml content, got: {result:?}"
    );

    // The timeline recorded the tool call lifecycle and a successful finish.
    assert!(
        app.agent_events
            .iter()
            .any(|e| matches!(e, AgentEvent::ToolCallStarted { .. }))
    );
    assert!(
        app.agent_events
            .iter()
            .any(|e| matches!(e, AgentEvent::ToolCallFinished { .. }))
    );
    assert!(
        app.agent_events
            .iter()
            .any(|e| matches!(e, AgentEvent::AgentFinished { .. }))
    );
    // The preserved history for resume/retry is populated.
    assert!(
        app.last_agent_history.is_some(),
        "expected preserved agent history"
    );
}

#[test]
fn smoke_hide_older_paging_toggles() {
    let (_dir, mut app) = test_app_with_config(
        r#"{
            "listen_addr": "127.0.0.1:0",
            "models": [
                { "id": "ep", "base_url": "http://127.0.0.1:9/v1",
                  "upstream_models": [ { "id": "m" } ] }
            ]
        }"#,
    );
    // Seed a long conversation; paging starts at `visible` (30) of 40 messages.
    for i in 0..20 {
        app.messages.push(super::Message {
            role:       "user".to_string(),
            content:    format!("user {i}"),
            reasoning:  None,
            tool_calls: Vec::new(),
        });
        app.messages.push(super::Message {
            role:       "assistant".to_string(),
            content:    format!("answer {i}"),
            reasoning:  None,
            tool_calls: Vec::new(),
        });
    }
    app.visible = 30;

    let mut harness = create_harness(app);
    harness.run();

    // "See older…" reveals more messages.
    let see_older_label = format!(
        "See older… ({} more)",
        harness.state().messages.len() - harness.state().visible
    );
    let see_older = harness
        .query_by_label(&see_older_label)
        .expect("See older button");
    see_older.click_accesskit();
    harness.run();
    let visible_after_expand = harness.state().visible;
    assert!(
        visible_after_expand > 30,
        "expected expand to reveal older messages"
    );

    // "Hide older" collapses back to the window.
    harness
        .query_by_label("Hide older")
        .expect("Hide older button")
        .click_accesskit();
    harness.run();
    assert_eq!(
        harness.state().visible,
        30,
        "expected collapse back to the window"
    );
}

#[test]
fn smoke_tool_calls_toggle_gates_visibility() {
    let (_dir, mut app) = test_app_with_config(
        r#"{
            "listen_addr": "127.0.0.1:0",
            "models": [
                { "id": "ep", "base_url": "http://127.0.0.1:9/v1",
                  "upstream_models": [ { "id": "m" } ] }
            ]
        }"#,
    );
    app.show_tool_calls = false;
    app.messages.push(super::Message {
        role:       "assistant".to_string(),
        content:    String::new(),
        reasoning:  None,
        tool_calls: vec![json!({
            "id": "call_a",
            "function": { "name": "read_file", "arguments": "{}" },
            "result": "ok"
        })],
    });
    app.visible = 1;

    let mut harness = create_harness(app);
    harness.run();
    // Toggle on.
    harness
        .query_by_label("Tool calls")
        .expect("Tool calls toggle")
        .click_accesskit();
    harness.run();
    assert!(
        harness.state().show_tool_calls,
        "expected toggle to enable tool calls"
    );
    assert!(
        harness.query_by_label("Tools (1)").is_some(),
        "expected a Tools (1) section when enabled"
    );

    // Toggle off again.
    harness
        .query_by_label("Tool calls")
        .expect("Tool calls toggle")
        .click_accesskit();
    harness.run();
    assert!(
        !harness.state().show_tool_calls,
        "expected toggle to disable tool calls"
    );
}
