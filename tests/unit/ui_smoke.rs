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

#[test]
fn smoke_pending_tool_row_visible_while_running() {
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
    app.input = "USE_RUN_COMMAND".to_string();

    let mut harness = create_harness(app);
    harness.run();
    harness
        .query_by_label("Send")
        .expect("Send button")
        .click_accesskit();

    // The `run_command` (sleep 5) starts; the pending row must be visible
    // before it finishes (61.6.1).
    pump_until(&mut harness, |st| !st.pending_tool_calls.is_empty());
    assert!(
        harness.query_by_label("Running tools").is_some(),
        "expected a pending 'Running tools' row while the tool is executing"
    );

    // Let the turn finish so the spawned sleep process is reaped.
    pump_until(&mut harness, |st| !st.loading);
}

#[test]
fn smoke_stop_terminates_blocking_tool_and_suppresses_late_step() {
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
    app.input = "USE_RUN_COMMAND".to_string();

    let mut harness = create_harness(app);
    harness.run();
    harness
        .query_by_label("Send")
        .expect("Send button")
        .click_accesskit();

    // Wait until the blocking tool is visibly running, then Stop it.
    pump_until(&mut harness, |st| !st.pending_tool_calls.is_empty());
    harness
        .query_by_label("Stop")
        .expect("Stop button")
        .click_accesskit();

    // Drain frames so a late ToolCallFinished from the aborted run would have
    // been processed by now.
    for _ in 0..20 {
        harness.run_steps(4);
        std::thread::sleep(Duration::from_millis(100));
    }

    let app = harness.into_state();
    assert!(app.run_stopped, "expected the run to be marked stopped");
    // The started-but-unfinished tool row must survive Stop, marked interrupted,
    // so the user sees what was cut off (61.6).
    assert_eq!(
        app.pending_tool_calls.iter().count(),
        1,
        "expected the pending tool row to remain after Stop"
    );
    assert!(
        app.pending_tool_calls.iter().all(|(_, c)| c.interrupted),
        "expected the remaining row to be marked interrupted"
    );
    let last = app.messages.last().expect("assistant placeholder");
    assert_eq!(last.role, "assistant");
    assert!(
        last.tool_calls.is_empty(),
        "no late tool step should land after Stop, got {:?}",
        last.tool_calls
    );
}

#[test]
fn smoke_open_file_keeps_editor_controls_and_message_input_visible_at_900px() {
    let (_dir, mut app) = test_app();
    app.open_file_by_path("Cargo.toml");
    let mut harness = egui_kittest::Harness::builder()
        .with_size(eframe::egui::vec2(900.0, 700.0))
        .with_context_setup(|ctx| {
            super::install_fonts(ctx, &[]);
            ctx.set_missing_glyph_policy(eframe::egui::MissingGlyphPolicy::Tofu);
        })
        .allow_missing_glyphs()
        .with_accessibility_check(false)
        .build_ui_state(|ui, app: &mut super::LitheApp| app.ui_body(ui), app);
    harness.run_steps(8);

    for label in ["Close", "Save", "Send"] {
        let control = harness
            .query_by_label(label)
            .unwrap_or_else(|| panic!("{label} control should be visible with a file open"));
        let rect = control.rect();
        assert!(
            rect.left() >= 0.0 && rect.right() <= 900.0,
            "{label} control should fit horizontally in the window, got {rect:?}"
        );
        assert!(
            rect.top() >= 0.0 && rect.bottom() <= 700.0,
            "{label} control should fit vertically in the window, got {rect:?}"
        );
    }
}

#[test]
fn smoke_open_file_editor_fills_pane_height() {
    // Regression: the open file editor must occupy most of the central pane
    // (readable), not a thin strip above the input.
    let (_dir, mut app) = test_app();
    app.open_file_by_path("Cargo.toml");
    let mut harness = egui_kittest::Harness::builder()
        .with_size(eframe::egui::vec2(900.0, 700.0))
        .with_context_setup(|ctx| {
            super::install_fonts(ctx, &[]);
            ctx.set_missing_glyph_policy(eframe::egui::MissingGlyphPolicy::Tofu);
        })
        .allow_missing_glyphs()
        .with_accessibility_check(false)
        .build_ui_state(|ui, app: &mut super::LitheApp| app.ui_body(ui), app);
    harness.run_steps(8);

    let editor = harness
        .query_all_by_role(eframe::egui::accesskit::Role::MultilineTextInput)
        .into_iter()
        .find(|n| n.value().is_some_and(|v| !v.trim().is_empty()))
        .expect("file editor TextEdit node");
    assert!(
        editor.rect().height() >= 250.0,
        "open file editor should fill the pane, got height {:?}",
        editor.rect().height()
    );
    assert!(harness.query_by_label("Close").is_some(), "Close should be reachable");
    assert!(harness.query_by_label("Send").is_some(), "Send should be reachable");
}

#[test]
fn smoke_toolbar_stop_reachable_at_narrow_width() {
    // Regression (Phase 54 / manual-smoke follow-up): the top toolbar must wrap
    // onto multiple rows when the window is narrow so every control (including
    // Stop) stays inside the window instead of overflowing off the right edge.
    let (_rt, addr) = start_mock();
    let (_dir, mut app) = test_app_with_config(&format!(
        r#"{{
            "listen_addr": "127.0.0.1:0",
            "models": [
                {{ "id": "ep", "base_url": "http://{addr}/v1",
                   "upstream_models": [ {{ "id": "m", "tool_calling": true }} ] }}
            ]
        }}"#
    ));
    app.mode = Mode::Agent;
    app.model = "m".to_string();
    app.input = "USE_RUN_COMMAND".to_string();

    let mut harness = egui_kittest::Harness::builder()
        .with_size(eframe::egui::vec2(700.0, 640.0))
        .with_context_setup(|ctx| {
            super::install_fonts(ctx, &[]);
            ctx.set_missing_glyph_policy(eframe::egui::MissingGlyphPolicy::Tofu);
        })
        .allow_missing_glyphs()
        .with_accessibility_check(false)
        .build_ui_state(|ui, app: &mut super::LitheApp| app.ui_body(ui), app);
    harness.run();

    harness
        .query_by_label("Send")
        .expect("Send button")
        .click_accesskit();

    // Wait until a blocking tool is visibly running so Stop is present.
    pump_until(&mut harness, |st| !st.pending_tool_calls.is_empty());

    let stop = harness.query_by_label("Stop").expect("Stop button").rect();
    assert!(
        stop.left() >= 0.0 && stop.right() <= 700.0,
        "Stop should fit within the 700px window, got {stop:?}"
    );
}

#[test]
fn smoke_message_wraps_at_available_width_and_does_not_clip() {
    // Regression (2026-11-21 user report): message text wrapped at a width
    // narrower than the visible area and the wrap did not track side-panel
    // width. The message group collapsed to its content width; it now fills the
    // pane (`set_min_width(available_width())`), so long tokens wrap at the
    // true available width and no row extends past its clip rect.
    let mut runs = Vec::new();
    for (panels_closed, width) in [(false, 900.0), (true, 900.0), (false, 1200.0)] {
        let (dir, mut app) = test_app();
        for content in [
            "a".repeat(200),
            format!("inline `{}` end", "b".repeat(120)),
            format!("```rust\n{}\n```", "c".repeat(120)),
        ] {
            app.messages.push(super::Message {
                role: "assistant".to_string(),
                content,
                reasoning: None,
                tool_calls: Vec::new(),
            });
        }
        app.visible = app.messages.len();
        if panels_closed {
            app.panel_visibility.workspace = false;
            app.panel_visibility.sessions = false;
            app.panel_visibility.skills = false;
            app.panel_visibility.automations = false;
            app.panel_visibility.scratchpad = false;
        }
        let mut harness = egui_kittest::Harness::builder()
            .with_size(eframe::egui::vec2(width, 700.0))
            .with_context_setup(|ctx| {
                super::install_fonts(ctx, &[]);
                ctx.set_missing_glyph_policy(eframe::egui::MissingGlyphPolicy::Tofu);
            })
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .build_ui_state(|ui, app: &mut super::LitheApp| app.ui_body(ui), app);
        harness.run_steps(8);
        let shapes = harness.output().shapes.clone();
        runs.push((dir, shapes));
    }

    let default_shapes = &runs[0].1;
    let closed_shapes = &runs[1].1;
    let wide_shapes = &runs[2].1;

    let mut default_galley_w = f32::MIN;
    let mut closed_galley_w = f32::MIN;
    let mut wide_galley_w = f32::MIN;
    for (shapes, probe) in [
        (default_shapes.as_slice(), 0),
        (closed_shapes.as_slice(), 1),
        (wide_shapes.as_slice(), 2),
    ] {
        for s in shapes {
            if let eframe::egui::epaint::Shape::Text(t) = &s.shape {
                let n = t.galley.text().chars().count();
                if n < 100 {
                    continue;
                }
                let max_row_right = t
                    .galley
                    .rows
                    .iter()
                    .map(|r| r.rect().max.x)
                    .fold(f32::MIN, f32::max);
                let rightmost = t.pos.x + max_row_right;
                assert!(
                    rightmost <= s.clip_rect.max.x + 0.5,
                    "text row extends past clip right edge: rightmost={rightmost} clip={:?}",
                    s.clip_rect
                );
                if t.galley.text().starts_with('a') {
                    // Galley-local width is the wrap width; it must be near the
                    // pane width (not collapsed to content) and must grow when
                    // side panels are closed (the wrap tracks pane width).
                    match probe {
                        0 => default_galley_w = max_row_right,
                        1 => closed_galley_w = max_row_right,
                        _ => wide_galley_w = max_row_right,
                    }
                }
            }
        }
    }

    assert!(
        default_galley_w > 500.0,
        "paragraph should wrap near the pane width, got {default_galley_w}"
    );
    assert!(
        closed_galley_w > default_galley_w + 200.0,
        "wrap should track available width: default={default_galley_w} closed={closed_galley_w}"
    );
    // A wider window must widen the wrap even with the same side panels open
    // (proxy for the user's panel-resize report).
    assert!(
        wide_galley_w > default_galley_w + 200.0,
        "wrap should track window width: default={default_galley_w} wide={wide_galley_w}"
    );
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
                super::install_fonts(ctx, &[]);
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

#[test]
fn smoke_list_item_wraps_at_pane_width_and_does_not_widen_scroll() {
    // Regression (2026-11-21 user report): long markdown bullet-list items were
    // rendered with `ui.label` inside `ui.horizontal`, which never wraps, so a
    // long item kept its full natural width (up to ~3300px). That widened the
    // message group and therefore the whole scroll content (the ScrollArea
    // keeps horizontal auto-shrink disabled), clipping everything to its right
    // and pushing the chat input off-window. Items must wrap at the pane width.
    let item = |n: usize| format!("- {}", "word ".repeat(n));
    let (_dir, app) = test_app_with_messages(vec![
        super::Message {
            role: "assistant".to_string(),
            content: item(120),
            reasoning: None,
            tool_calls: Vec::new(),
        },
        super::Message {
            role: "assistant".to_string(),
            content: format!("- `{}` and `{}` and {} ", "a".repeat(80), "b".repeat(80), "c".repeat(200)),
            reasoning: None,
            tool_calls: Vec::new(),
        },
    ]);
    let (content, inner) = msg_scroll_geometry(app);
    // Tolerate small layout residuals (~10px bullet offset / galley rounding);
    // the regression this guards is the unbroken ~1000s-px widening.
    assert!(
        content <= inner + 32.0,
        "list-item text should wrap at the pane width, scroll content {content}px exceeds viewport {inner}px"
    );
}

#[test]
fn smoke_tool_call_snippet_does_not_widen_scroll() {
    // The tool-call section renders long `arguments`/`result` JSON; a long
    // unbroken JSON value must not widen the message-list scroll content.
    let long_args = format!("{{\"path\":\"{}\"}}", "x".repeat(300));
    let (_dir, app) = test_app_with_messages(vec![super::Message {
        role: "assistant".to_string(),
        content: String::new(),
        reasoning: None,
        tool_calls: vec![
            serde_json::json!({
                "id": "t1",
                "function": { "name": "read_file", "arguments": long_args },
                "result": format!("file contents {}", "y".repeat(300)),
            }),
        ],
    }]);
    let (content, inner) = msg_scroll_geometry(app);
    assert!(
        content <= inner + 32.0,
        "tool-call snippet should wrap, scroll content {content}px exceeds viewport {inner}px"
    );
}

/// Build an app with the given messages (workspace panel is open by default).
fn test_app_with_messages(msgs: Vec<super::Message>) -> (tempfile::TempDir, super::LitheApp) {
    let (_dir, mut app) = test_app();
    app.messages = msgs;
    app.visible = app.messages.len();
    (_dir, app)
}

#[test]
fn smoke_chat_input_grows_with_draft_and_stays_in_window() {
    // Regression (2026-11-21 user report): typing past ~2-3 lines in the chat
    // input was invisible — the fixed-height multiline TextEdit clips overflow
    // without scrolling. The editor must auto-grow with the draft (up to a row
    // cap) inside a stick-to-bottom scroll area, so content stays within the
    // window and Send remains reachable.
    let (_dir, mut app) = test_app();
    app.input = (0..30)
        .map(|i| format!("line {i}"))
        .collect::<Vec<_>>()
        .join("\n");

    let mut harness = egui_kittest::Harness::builder()
        .with_size(eframe::egui::vec2(900.0, 700.0))
        .with_context_setup(|ctx| {
            super::install_fonts(ctx, &[]);
            ctx.set_missing_glyph_policy(eframe::egui::MissingGlyphPolicy::Tofu);
        })
        .allow_missing_glyphs()
        .with_accessibility_check(false)
        .build_ui_state(|ui, app: &mut super::LitheApp| app.ui_body(ui), app);
    harness.run_steps(8);

    let editor = harness
        .query_all_by_role(eframe::egui::accesskit::Role::MultilineTextInput)
        .into_iter()
        .find(|n| n.value().is_some_and(|v| !v.trim().is_empty()))
        .expect("chat input TextEdit node");
    // With 30 hard lines the editor must grow well past the old fixed 3-row
    // box (pre-fix height was ~70px).
    assert!(
        editor.rect().height() >= 150.0,
        "chat input should auto-grow with the draft, got height {:?}",
        editor.rect().height()
    );
    assert!(
        editor.rect().right() <= 900.0,
        "chat input should stay within the window width, got {:?}",
        editor.rect()
    );
    let send = harness.query_by_label("Send").expect("Send button");
    assert!(
        send.rect().top() >= 0.0 && send.rect().bottom() <= 700.0,
        "Send stays reachable with a long draft, got {:?}",
        send.rect()
    );
}

#[test]
fn smoke_central_area_keeps_minimum_width_with_all_panels_open() {
    // Regression (2026-11-21 user report): opening several side panels crushed
    // the central pane into a sliver that clipped conversation/input controls;
    // the side panels must yield so the central pane keeps a usable width.
    let (_dir, mut app) = test_app();
    app.panel_visibility.sessions = true;
    app.panel_visibility.workspace = true;
    app.panel_visibility.skills = true;
    app.panel_visibility.automations = true;
    app.input = "hello".to_string();

    let mut harness = egui_kittest::Harness::builder()
        .with_size(eframe::egui::vec2(900.0, 700.0))
        .with_context_setup(|ctx| {
            super::install_fonts(ctx, &[]);
            ctx.set_missing_glyph_policy(eframe::egui::MissingGlyphPolicy::Tofu);
        })
        .allow_missing_glyphs()
        .with_accessibility_check(false)
        .build_ui_state(|ui, app: &mut super::LitheApp| app.ui_body(ui), app);
    harness.run_steps(8);

    let editor = harness
        .query_all_by_role(eframe::egui::accesskit::Role::MultilineTextInput)
        .into_iter()
        .find(|n| n.value().is_some_and(|v| !v.trim().is_empty()))
        .expect("chat input TextEdit node");
    assert!(
        editor.rect().width() >= 300.0,
        "central pane should keep a usable width with all panels open, got {:?}",
        editor.rect()
    );
    assert!(
        editor.rect().right() <= 900.0,
        "chat input should stay within the window, got {:?}",
        editor.rect()
    );
    let send = harness.query_by_label("Send").expect("Send button");
    assert!(
        send.rect().right() <= 900.0 && send.rect().left() >= 0.0,
        "Send stays reachable with all panels open, got {:?}",
        send.rect()
    );
}

#[test]
fn smoke_message_input_remains_visible_with_default_panels_at_900px() {
    let (_dir, app) = test_app();
    let mut harness = egui_kittest::Harness::builder()
        .with_size(eframe::egui::vec2(900.0, 700.0))
        .with_context_setup(|ctx| {
            super::install_fonts(ctx, &[]);
            ctx.set_missing_glyph_policy(eframe::egui::MissingGlyphPolicy::Tofu);
        })
        .allow_missing_glyphs()
        .with_accessibility_check(false)
        .build_ui_state(|ui, app: &mut super::LitheApp| app.ui_body(ui), app);
    harness.run_steps(8);

    let send = harness.query_by_label("Send").expect("Send button");
    assert!(
        send.rect().right() <= 900.0,
        "Send button should fit in the 900px window with default panels, got {:?}",
        send.rect()
    );
}

#[test]
fn smoke_selection_button_appends_selected_text_to_input() {
    // User report (2026-11-21): in agent mode with a file open, the
    // "+ Selection" button becomes clickable but appends nothing to the
    // draft input. The button's enabled state depends on `editor_selection`
    // being populated, so seed that exactly as `file_editor` does and verify
    // the click path appends the snippet.
    let (_dir, mut app) = test_app();
    app.mode = Mode::Agent;
    app.open_file_by_path("Cargo.toml");
    app.editor_selection = Some("fn main() {}".to_string());

    let mut harness = create_harness(app);
    harness.run();

    let btn = harness
        .query_by_label("+ Selection")
        .expect("+ Selection button should be present in agent mode with a file open");
    btn.click_accesskit();
    harness.run();

    let app = harness.into_state();
    assert!(
        app.input.contains("fn main() {}"),
        "expected the editor selection to be appended to the draft input, got {:?}",
        app.input
    );
}

#[test]
fn smoke_selection_button_appends_real_editor_selection() {
    // Faithful reproduction of the user report (2026-11-21): open a file in
    // agent mode, select text in the editor (focus + Ctrl+A), then click the
    // "+ Selection" button. The selection must be captured and appended to
    // the draft input.
    use egui_kittest::kittest::Queryable;

    let (_dir, mut app) = test_app();
    app.mode = Mode::Agent;
    app.open_file_by_path("Cargo.toml");
    let mut harness = create_harness(app);
    harness.run();

    // Focus the editor and select its whole content.
    let editor = harness
        .query_all_by_role(eframe::egui::accesskit::Role::MultilineTextInput)
        .into_iter()
        .find(|n| n.value().is_some_and(|v| !v.trim().is_empty()))
        .expect("file editor TextEdit node");
    editor.focus();
    harness.key_combination_modifiers(eframe::egui::Modifiers::COMMAND, &[eframe::egui::Key::A]);
    harness.run();

    // The live selection must have been captured by `file_editor`.
    let captured = harness.state().editor_selection.clone();
    assert!(
        captured.as_ref().is_some_and(|s| !s.trim().is_empty()),
        "expected the editor selection to be captured, got {captured:?}"
    );

    // Click the "+ Selection" button with a real pointer click (press +
    // release), which exercises egui's pointer/focus pipeline the same way a
    // user's click does.
    harness
        .query_by_label("+ Selection")
        .expect("+ Selection button")
        .click();
    harness.run();

    let app = harness.into_state();
    assert!(
        app.input.contains("[selection]"),
        "expected the selection snippet to be appended to the draft input, got {:?}",
        app.input
    );
}
