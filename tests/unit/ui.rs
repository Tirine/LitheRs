use {
    super::{
        MAX_STORED_TOOL_RESULT_LEN,
        Message,
        TOOL_RESULT_SNIPPET_LEN,
        build_tool_step,
        truncate_chars,
    },
    eframe::egui::MissingGlyphPolicy,
    egui_kittest::kittest::Queryable,
    lithe_proxy::proxy::agent::AgentEvent,
    serde_json::json,
};

/// Build a `LitheApp` against a minimal proxy config on an ephemeral port,
/// with history/session storage isolated in a temp dir (61.7.3).
fn test_app() -> (tempfile::TempDir, super::LitheApp) {
    test_app_with_config(
        r#"{
        "listen_addr": "127.0.0.1:0",
        "models": [
            { "id": "ep", "base_url": "http://localhost/v1",
              "upstream_models": [ { "id": "m" } ] }
        ]
    }"#,
    )
}

/// Same as [`test_app`] but with the given raw config text, so tests can vary
/// the model pool (e.g. enable reasoning effort).
fn test_app_with_config(config_json: &str) -> (tempfile::TempDir, super::LitheApp) {
    let dir = tempfile::tempdir().unwrap();
    let cfg_path = dir.path().join("config.json");
    std::fs::write(&cfg_path, config_json).unwrap();
    let config = lithe_proxy::config::Config::load(&cfg_path).unwrap();
    let boot = lithe_proxy::bootstrap::build_state(&config).unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let app = super::LitheApp::new(
        boot,
        runtime,
        10,
        30,
        30,
        10,
        dir.path()
            .join("history.json")
            .to_string_lossy()
            .into_owned(),
        dir.path().join("sessions").to_string_lossy().into_owned(),
        cfg_path,
    );
    (dir, app)
}

/// Build a harness around the real `ui_body`, installing the same fallback
/// fonts the production app installs at startup (61.7.4).
fn create_harness(app: super::LitheApp) -> egui_kittest::Harness<'static, super::LitheApp> {
    egui_kittest::Harness::builder()
        .with_context_setup(|ctx| {
            super::install_fonts(ctx, &[]);
            ctx.set_missing_glyph_policy(MissingGlyphPolicy::Tofu);
        })
        .allow_missing_glyphs()
        .with_accessibility_check(false)
        .build_ui_state(|ui, app: &mut super::LitheApp| app.ui_body(ui), app)
}

/// 61.7.4: drive the real `ui_body` under an `egui_kittest` harness for a
/// few frames; the test fails if the UI panics or a build error occurs.
#[test]
fn harness_drives_real_ui_idle_render() {
    let (_dir, app) = test_app();
    let mut harness = create_harness(app);
    harness.run_steps(5);
    // The harness ran the real UI code for 5 frames without panicking.
}

#[test]
fn harness_ui_has_toolbar_heading() {
    let (_dir, app) = test_app();
    let mut harness = create_harness(app);
    harness.run();
    // The toolbar renders `ui.heading("Lithe UI")`; query via the accesskit
    // tree the harness builds each frame (R19).
    let found = harness.query_by_label("Lithe UI").is_some();
    assert!(found, "expected the toolbar heading to be present");
}

#[test]
fn line_start_byte_index_finds_line_boundaries() {
    assert_eq!(super::line_start_byte_index("a\nb\nc", 1), 0);
    assert_eq!(super::line_start_byte_index("a\nb\nc", 2), 2);
    assert_eq!(super::line_start_byte_index("a\nb\nc", 3), 4);
    // Past the last line clamps to the end.
    assert_eq!(super::line_start_byte_index("a\nb\nc", 9), 5);
    // Multibyte content: index is a byte offset, never splitting a scalar.
    assert_eq!(super::line_start_byte_index("é\nha", 2), 3);
}

#[test]
fn truncate_short_string_is_unchanged() {
    assert_eq!(truncate_chars("hello", 10), "hello");
}

#[test]
fn truncate_long_string_is_capped_at_max_chars() {
    let long = "x".repeat(1000);
    let cut = truncate_chars(&long, TOOL_RESULT_SNIPPET_LEN);
    assert_eq!(cut.chars().count(), TOOL_RESULT_SNIPPET_LEN);
}

#[test]
fn truncate_never_splits_a_multibyte_scalar() {
    // "é" is two bytes; cutting at a char boundary must not split it.
    let cut = truncate_chars("ééé", 2);
    assert_eq!(cut, "éé");
    assert_eq!(cut.len(), 4);
}

#[test]
fn build_tool_step_caps_stored_result_length() {
    let long = "z".repeat(10_000);
    let step = build_tool_step("call_1", "read_file", &json!({ "path": "a.rs" }), &long);
    assert_eq!(step["id"], "call_1");
    assert_eq!(step["function"]["name"], "read_file");
    assert_eq!(step["function"]["arguments"], r#"{"path":"a.rs"}"#);
    let result = step["result"].as_str().unwrap();
    assert_eq!(result.chars().count(), MAX_STORED_TOOL_RESULT_LEN);
}

#[test]
fn build_tool_step_preserves_short_results() {
    let step = build_tool_step("call_2", "search", &json!([1]), "done");
    assert_eq!(step["id"], "call_2");
    assert_eq!(step["result"], "done");
}

#[test]
fn conversation_messages_includes_extra_fields() {
    let (_dir, mut app) = test_app();
    app.messages.push(super::Message {
        role:       "assistant".to_string(),
        content:    "hi".to_string(),
        reasoning:  Some("think".to_string()),
        tool_calls: vec![json!({"id": "x", "function": {"name": "f", "arguments": "{}"}})],
    });
    let vals = app.conversation_messages();
    assert_eq!(vals.len(), 1);
    assert_eq!(vals[0]["role"], "assistant");
    assert_eq!(vals[0]["content"], "hi");
    assert_eq!(vals[0]["reasoning"], "think");
    assert_eq!(vals[0]["tool_calls"][0]["id"], "x");
}

#[test]
fn conversation_tokens_matches_direct_estimate() {
    let (_dir, mut app) = test_app();
    app.messages.push(super::Message {
        role:       "user".to_string(),
        content:    "word ".repeat(200),
        reasoning:  None,
        tool_calls: Vec::new(),
    });
    app.mark_messages_changed();
    let cached = app.conversation_tokens();
    let msgs = app.conversation_messages();
    assert_eq!(cached, lithe_proxy::proxy::estimate_messages_tokens(&msgs));
}

#[test]
fn conversation_tokens_cache_tracks_message_version() {
    let (_dir, mut app) = test_app();
    assert_eq!(app.conversation_tokens(), 0);
    assert_eq!(app.cached_token_estimate_version, app.messages_version);

    app.messages.push(super::Message {
        role:       "assistant".to_string(),
        content:    "hello".to_string(),
        reasoning:  None,
        tool_calls: Vec::new(),
    });
    app.mark_messages_changed();
    assert!(app.conversation_tokens() > 0);
    assert_eq!(app.cached_token_estimate_version, app.messages_version);

    // A second read with no change reuses the cached value.
    let v = app.conversation_tokens();
    assert_eq!(v, app.conversation_tokens());
}

#[test]
fn start_summarize_clears_preview_and_arms_background() {
    let (_dir, mut app) = test_app();
    app.summarize_preview = Some((
        lithe_proxy::proxy::compaction::BufferPreview {
            head:    0,
            history: 1,
            tail:    0,
        },
        0,
    ));
    app.summarize_status = "previous failure".to_string();
    app.start_summarize();
    assert!(app.summarize_preview.is_none());
    assert!(app.summarize_rx.is_some());
    assert!(app.summarize_status.is_empty());
}

#[test]
fn find_file_references_finds_existing_relative_file_with_line() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(root.join("main.rs"), "// hi").unwrap();
    let refs = super::find_file_references("check main.rs:12 please", root);
    assert_eq!(refs.len(), 1);
    assert_eq!(refs[0].path, "main.rs");
    assert_eq!(refs[0].line, Some(12));
}

#[test]
fn find_file_references_finds_nested_and_absolute_paths() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("src/lib.rs"), "").unwrap();
    let abs = root.join("src/lib.rs");
    std::fs::write(&abs, "").unwrap();
    let text = format!("see src/lib.rs:3 and {}", abs.display());
    let refs = super::find_file_references(&text, root);
    assert_eq!(refs.len(), 2);
    assert_eq!(refs[0].path, "src/lib.rs");
    assert_eq!(refs[0].line, Some(3));
    assert_eq!(refs[1].path, abs.to_string_lossy());
    assert_eq!(refs[1].line, None);
}

#[test]
fn find_file_references_skips_missing_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let refs = super::find_file_references("nope.rs:3 and also.txt", root);
    assert!(refs.is_empty());
}

#[test]
fn find_file_references_returns_empty_for_plain_text() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(root.join("a.rs"), "").unwrap();
    let refs = super::find_file_references("no references here", root);
    assert!(refs.is_empty());
}

#[test]
fn harness_renders_pending_changes_panel() {
    let (_dir, app) = test_app();
    // Stage an edit the way the agent's write_file tool does (66.3); the
    // harness renders the Pending Changes panel for a few frames without
    // panicking.
    {
        let agent_state = app.agent_state.lock().unwrap();
        let pending = agent_state.pending_edits.clone();
        let root = agent_state.workspace_root.clone();
        pending.stage("proposal.txt", "staged content", &root);
    }
    let mut harness = create_harness(app);
    harness.run_steps(5);
}

#[test]
fn reasoning_summary_keeps_short_text_unchanged() {
    assert_eq!(super::reasoning_summary("step-by-step"), "step-by-step");
}

#[test]
fn reasoning_summary_truncates_long_text_with_ellipsis() {
    let long = "x".repeat(super::REASONING_SUMMARY_LEN + 10);
    let summary = super::reasoning_summary(&long);
    assert!(summary.ends_with('…'), "expected ellipsis suffix");
    assert_eq!(summary.chars().count(), super::REASONING_SUMMARY_LEN + 1);
}

#[test]
fn harness_renders_reasoning_block_when_shown() {
    let (_dir, mut app) = test_app();
    app.messages.push(super::Message {
        role:       "assistant".to_string(),
        content:    "hi".to_string(),
        reasoning:  Some("step-by-step".to_string()),
        tool_calls: vec![],
    });
    // Production submissions grow the visible window as messages are added; the
    // harness must do the same so the message is rendered.
    app.visible = app.messages.len();
    let mut harness = create_harness(app);
    harness.run();
    assert!(
        harness.query_by_label("Thinking · step-by-step").is_some(),
        "expected the reasoning block header to be rendered"
    );
}

#[test]
fn harness_hides_reasoning_block_when_toggle_off() {
    let (_dir, mut app) = test_app();
    app.show_reasoning = false;
    app.messages.push(super::Message {
        role:       "assistant".to_string(),
        content:    "hi".to_string(),
        reasoning:  Some("step-by-step".to_string()),
        tool_calls: vec![],
    });
    app.visible = app.messages.len();
    let mut harness = create_harness(app);
    harness.run();
    assert!(
        harness.query_by_label("Thinking · step-by-step").is_none(),
        "expected the reasoning block to be hidden when the toggle is off"
    );
}

#[test]
fn build_chat_body_injects_reasoning_effort_when_set() {
    let (_dir, mut app) = test_app();
    app.reasoning_effort = Some("high".to_string());
    let body = app.build_chat_body("hello");
    assert_eq!(body["reasoning_effort"], "high");
    assert_eq!(body["messages"][0]["role"], "user");
    assert_eq!(body["messages"][0]["content"], "hello");
}

#[test]
fn build_chat_body_omits_effort_and_model_in_mix_mode() {
    let (_dir, app) = test_app();
    let body = app.build_chat_body("hi");
    assert!(body.get("reasoning_effort").is_none());
    assert!(
        body.get("model").is_none(),
        "mix mode omits the model field"
    );
    assert_eq!(body["stream"], true);
}

#[test]
fn build_chat_body_sets_model_when_not_mix() {
    let (_dir, mut app) = test_app();
    app.model = "ep".to_string();
    let body = app.build_chat_body("hi");
    assert_eq!(body["model"], "ep");
}

#[test]
fn harness_hides_effort_selector_when_deployment_lacks_reasoning() {
    let (_dir, app) = test_app();
    let mut harness = create_harness(app);
    harness.run();
    assert!(
        harness.query_by_label("Effort").is_none(),
        "expected the effort selector to be hidden when no deployment supports reasoning"
    );
}

#[test]
fn harness_timeline_shows_summary_when_run_finished() {
    let (_dir, mut app) = test_app();
    app.show_agent_events = true;
    app.agent_events.push_back(AgentEvent::ToolCallStarted {
        call_id:   "1".into(),
        name:      "read_file".into(),
        arguments: json!({ "path": "a.rs" }),
    });
    app.agent_events.push_back(AgentEvent::ToolCallFinished {
        call_id: "1".into(),
        name:    "read_file".into(),
        result:  "ok".into(),
    });
    app.agent_events.push_back(AgentEvent::AgentFinished {
        content: "done".into(),
    });
    let mut harness = create_harness(app);
    harness.run();
    assert!(
        harness
            .query_all_by_label_contains("1 tool call")
            .next()
            .is_some(),
        "expected tool-call count in the summary"
    );
    assert!(
        harness
            .query_all_by_label_contains("1 file touched")
            .next()
            .is_some(),
        "expected files-touched count in the summary"
    );
    assert!(
        harness
            .query_all_by_label_contains("finished")
            .next()
            .is_some(),
        "expected finish outcome in the summary"
    );
}

#[test]
fn harness_timeline_summary_expands_to_full_detail() {
    let (_dir, mut app) = test_app();
    app.show_agent_events = true;
    app.agent_events.push_back(AgentEvent::ToolCallStarted {
        call_id:   "2".into(),
        name:      "run_command".into(),
        arguments: json!({ "cmd": "ls" }),
    });
    app.agent_events.push_back(AgentEvent::AgentError {
        message: "boom".into(),
    });
    let mut harness = create_harness(app);
    harness.run();
    assert!(
        harness
            .query_all_by_label_contains("1 tool call")
            .next()
            .is_some(),
        "expected summary before expanding"
    );
    assert!(
        harness
            .query_all_by_label_contains("run_command")
            .next()
            .is_none(),
        "detail rows hidden when collapsed"
    );
    harness
        .query_by_label("Show details")
        .expect("show details button")
        .click_accesskit();
    harness.run();
    assert!(
        harness
            .query_all_by_label_contains("run_command")
            .next()
            .is_some(),
        "expected the command row after expanding"
    );
}

#[test]
fn harness_timeline_rows_show_kind_badges() {
    let (_dir, mut app) = test_app();
    app.show_agent_events = true;
    app.agent_events.push_back(AgentEvent::ToolCallStarted {
        call_id:   "3".into(),
        name:      "read_file".into(),
        arguments: json!({ "path": "a.rs" }),
    });
    let mut harness = create_harness(app);
    harness.run();
    assert!(
        harness.query_all_by_label_contains("READ").next().is_some(),
        "expected the READ badge"
    );
    assert!(
        harness
            .query_all_by_label_contains("read_file")
            .next()
            .is_some(),
        "expected the read_file row"
    );
}

#[test]
fn harness_timeline_raw_log_shows_raw_lines() {
    let (_dir, mut app) = test_app();
    app.show_agent_events = true;
    app.agent_timeline_raw = true;
    app.agent_events.push_back(AgentEvent::AgentError {
        message: "boom".into(),
    });
    let mut harness = create_harness(app);
    harness.run();
    assert!(
        harness
            .query_all_by_label_contains("agent error: boom")
            .next()
            .is_some(),
        "expected the raw log line"
    );
}

#[test]
fn harness_workspace_shows_working_set_rows() {
    let (_dir, mut app) = test_app();
    app.agent_events.push_back(AgentEvent::ToolCallStarted {
        call_id:   "1".into(),
        name:      "read_file".into(),
        arguments: json!({ "path": "a.rs" }),
    });
    app.agent_events.push_back(AgentEvent::ToolCallStarted {
        call_id:   "2".into(),
        name:      "write_file".into(),
        arguments: json!({ "path": "src/b.rs", "content": "x" }),
    });
    let mut harness = create_harness(app);
    harness.run();
    assert!(
        harness
            .query_all_by_label_contains("Working Set (2)")
            .next()
            .is_some(),
        "expected the working-set heading with both files"
    );
    assert!(
        harness.query_all_by_label_contains("a.rs").next().is_some(),
        "expected the read file in the working set"
    );
    assert!(
        harness
            .query_all_by_label_contains("src/b.rs")
            .next()
            .is_some(),
        "expected the written file in the working set"
    );
}

#[test]
fn harness_workspace_working_set_row_opens_editor_and_expands_tree() {
    let (_dir, mut app) = test_app();
    app.agent_events.push_back(AgentEvent::ToolCallStarted {
        call_id:   "1".into(),
        name:      "read_file".into(),
        arguments: json!({ "path": "src/sub/touched.txt" }),
    });
    let mut harness = create_harness(app);
    harness.run();
    harness
        .query_by_label("src/sub/touched.txt")
        .expect("working set row")
        .click_accesskit();
    harness.run();
    let state = harness.state();
    assert_eq!(state.open_file.as_deref(), Some("src/sub/touched.txt"));
    assert_eq!(state.highlight_path.as_deref(), Some("src/sub/touched.txt"));
    assert!(state.expanded_dirs.contains("src"), "expected src expanded");
    assert!(
        state.expanded_dirs.contains("src/sub"),
        "expected src/sub expanded"
    );
}

#[test]
fn harness_scratchpad_panel_renders() {
    let (_dir, mut app) = test_app();
    app.panel_visibility.scratchpad = true;
    let mut harness = create_harness(app);
    harness.run();
    // The panel is uniquely identified by its "Feed to agent" checkbox (the
    // panel heading and toolbar toggle share the "Scratchpad" label).
    assert!(
        harness.query_by_label("Feed to agent").is_some(),
        "expected the Scratchpad panel to render"
    );
}

#[test]
fn agent_request_messages_includes_scratchpad_system_context() {
    let (_dir, mut app) = test_app();
    app.include_scratchpad_in_context = true;
    app.scratchpad = "Remember: keep commits small".to_string();
    app.messages.push(super::Message {
        role:       "user".to_string(),
        content:    "first".to_string(),
        reasoning:  None,
        tool_calls: Vec::new(),
    });
    app.messages.push(super::Message {
        role:       "assistant".to_string(),
        content:    "reply".to_string(),
        reasoning:  None,
        tool_calls: Vec::new(),
    });
    let msgs = app.agent_request_messages("hi");
    assert_eq!(msgs[0]["role"], "system");
    assert_eq!(msgs[0]["content"], "Remember: keep commits small");
    assert_eq!(msgs[1]["role"], "user");
    assert_eq!(msgs[1]["content"], "first");
    assert_eq!(msgs[2]["role"], "user");
    assert_eq!(msgs[2]["content"], "hi");
}

#[test]
fn agent_request_messages_omits_empty_or_disabled_scratchpad() {
    let (_dir, mut app) = test_app();
    // Disabled flag → no system message.
    app.include_scratchpad_in_context = false;
    app.scratchpad = "notes".to_string();
    let msgs = app.agent_request_messages("hi");
    assert!(!msgs.iter().any(|m| m["role"] == "system"));

    // Enabled but blank notes → no system message.
    app.include_scratchpad_in_context = true;
    app.scratchpad = "   ".to_string();
    let msgs = app.agent_request_messages("hi");
    assert!(!msgs.iter().any(|m| m["role"] == "system"));
}

#[test]
fn save_history_persists_scratchpad_when_dirty() {
    let (_dir, mut app) = test_app();
    let id = app.current_session_id.clone().expect("session");
    app.scratchpad = "plan".to_string();
    app.scratchpad_dirty = true;
    app.save_history();
    assert_eq!(app.store.load_scratchpad(&id), "plan");
    assert!(!app.scratchpad_dirty);
}

#[test]
fn switch_session_loads_target_scratchpad() {
    let (_dir, mut app) = test_app();
    let first = app.current_session_id.clone().unwrap();
    app.scratchpad = "first notes".to_string();
    app.scratchpad_dirty = true;
    let second = app.store.create("second");
    app.store.save_scratchpad(&second, "second notes");
    app.switch_session(&second);
    assert_eq!(app.scratchpad, "second notes");
    assert!(!app.scratchpad_dirty);
    // Switching back restores the first session's notes.
    app.switch_session(&first);
    assert_eq!(app.scratchpad, "first notes");
}

#[test]
fn file_context_snippet_reflects_open_file() {
    let (_dir, mut app) = test_app();
    assert!(app.file_context_snippet().is_none());
    app.open_file = Some("src/main.rs".to_string());
    assert_eq!(
        app.file_context_snippet().as_deref(),
        Some("[file: src/main.rs]")
    );
}

#[test]
fn selection_context_snippet_wraps_selection() {
    let (_dir, mut app) = test_app();
    assert!(app.selection_context_snippet().is_none());
    app.editor_selection = Some("fn main() {}".to_string());
    assert_eq!(
        app.selection_context_snippet().as_deref(),
        Some("[selection]\n```\nfn main() {}\n```")
    );
    app.editor_selection = Some("   ".to_string());
    assert!(app.selection_context_snippet().is_none());
}

#[test]
fn append_context_appends_to_input() {
    let (_dir, mut app) = test_app();
    app.append_context("[file: a.rs]".to_string());
    assert_eq!(app.input, "[file: a.rs]");
    app.append_context("[directory: src]".to_string());
    assert_eq!(app.input, "[file: a.rs]\n[directory: src]");
}

#[test]
fn harness_agent_mode_context_buttons_append_file() {
    let (_dir, mut app) = test_app();
    app.mode = super::Mode::Agent;
    app.open_file = Some("src/main.rs".to_string());
    let mut harness = create_harness(app);
    harness.run();
    harness
        .query_by_label("+ File")
        .expect("+ File button")
        .click_accesskit();
    harness.run();
    assert!(
        harness.state().input.contains("[file: src/main.rs]"),
        "expected the + File button to append the open file path"
    );
}

#[test]
fn pending_turn_token_estimate_includes_input_and_scratchpad() {
    let (_dir, mut app) = test_app();
    app.input = "word ".repeat(40);
    let mut msgs = app.conversation_messages();
    msgs.push(json!({"role": "user", "content": app.input.clone()}));
    assert_eq!(
        app.pending_turn_token_estimate(),
        lithe_proxy::proxy::estimate_messages_tokens(&msgs)
    );

    app.include_scratchpad_in_context = true;
    app.scratchpad = "notes".to_string();
    let mut msgs = app.conversation_messages();
    msgs.push(json!({"role": "user", "content": app.input.clone()}));
    msgs.insert(0, json!({"role": "system", "content": "notes"}));
    assert_eq!(
        app.pending_turn_token_estimate(),
        lithe_proxy::proxy::estimate_messages_tokens(&msgs)
    );
}

#[test]
fn truncated_history_for_retry_cuts_before_issuing_assistant() {
    let history = vec![
        json!({"role": "user", "content": "hi"}),
        json!({"role": "assistant", "content": null, "tool_calls": [
            {"id": "call_a", "function": {"name": "read_file", "arguments": "{}"}}
        ]}),
        json!({"role": "tool", "tool_call_id": "call_a",
               "content": "Error executing tool 'read_file': nope"}),
        json!({"role": "assistant", "content": "try again"}),
    ];
    let cut = super::truncated_history_for_retry(&history, "call_a").unwrap();
    assert_eq!(cut.len(), 1);
    assert_eq!(cut[0]["role"], "user");
}

#[test]
fn truncated_history_for_retry_returns_none_when_id_missing() {
    let history = vec![json!({"role": "user", "content": "hi"})];
    assert!(super::truncated_history_for_retry(&history, "call_x").is_none());
}

#[test]
fn harness_renders_error_tool_step_with_retry_button() {
    let (_dir, mut app) = test_app();
    app.show_tool_calls = true;
    app.messages.push(super::Message {
        role:       "assistant".to_string(),
        content:    String::new(),
        reasoning:  None,
        tool_calls: vec![json!({
            "id": "call_a",
            "function": { "name": "read_file", "arguments": r#"{"path":"a.rs"}"# },
            "result": "Error executing tool 'read_file': nope"
        })],
    });
    app.visible = app.messages.len();
    let mut harness = create_harness(app);
    harness.run();
    // The error step's Retry button renders without panicking.
    assert!(
        harness.query_all_by_label("Retry").next().is_some(),
        "expected a Retry button on the failed tool step"
    );
}

#[test]
fn harness_conversation_tool_call_path_navigates_editor() {
    let (_dir, mut app) = test_app();
    app.show_tool_calls = true;
    app.messages.push(Message {
        role:       "assistant".into(),
        content:    String::new(),
        reasoning:  None,
        tool_calls: vec![json!({
            "function": { "name": "read_file", "arguments": r#"{"path":"src/main.rs"}"# },
            "result": "file contents"
        })],
    });
    app.visible = app.messages.len();
    let mut harness = create_harness(app);
    harness.run();
    harness
        .query_by_label("Tools (1)")
        .expect("tools header")
        .click_accesskit();
    harness.run();
    harness
        .query_by_label("src/main.rs")
        .expect("file link")
        .click_accesskit();
    harness.run_steps(5);
    assert_eq!(
        harness.state().open_file.as_deref(),
        Some("src/main.rs"),
        "expected the tool-call path to open the editor"
    );
}
