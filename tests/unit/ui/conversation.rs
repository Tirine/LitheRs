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
    assert_eq!(cached, lithe_rs::proxy::estimate_messages_tokens(&msgs));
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
fn harness_renders_markdown_heading() {
    let (_dir, mut app) = test_app();
    app.messages.push(super::Message {
        role:       "assistant".to_string(),
        content:    "# Headline\nplain body".to_string(),
        reasoning:  None,
        tool_calls: Vec::new(),
    });
    app.visible = app.messages.len();
    let mut harness = create_harness(app);
    harness.run();
    assert!(
        harness.query_by_label("Headline").is_some(),
        "expected the markdown heading text to render"
    );
}

#[test]
fn harness_renders_markdown_heading_with_inline_code() {
    let (_dir, mut app) = test_app();
    app.messages.push(super::Message {
        role:       "assistant".to_string(),
        content:    "## Steps — `cargo build`".to_string(),
        reasoning:  None,
        tool_calls: Vec::new(),
    });
    app.visible = app.messages.len();
    let mut harness = create_harness(app);
    harness.run();
    assert!(
        harness
            .query_all_by_label_contains("Steps")
            .next()
            .is_some(),
        "expected the heading text before inline code to render"
    );
    assert!(
        harness
            .query_all_by_label_contains("cargo build")
            .next()
            .is_some(),
        "expected inline code inside the heading to render"
    );
}

#[test]
fn switch_session_loads_target_scratchpad() {
    let (_dir, mut app) = test_app();
    let first = app.current_session_id.clone().unwrap();
    app.scratchpad = "first notes".to_string();
    app.scratchpad_dirty = true;
    let second = app.store.create("second").unwrap();
    app.store.save_scratchpad(&second, "second notes");
    app.switch_session(&second);
    assert_eq!(app.scratchpad, "second notes");
    assert!(!app.scratchpad_dirty);
    // Switching back restores the first session's notes.
    app.switch_session(&first);
    assert_eq!(app.scratchpad, "first notes");
}

#[test]
fn pending_turn_token_estimate_includes_input_and_scratchpad() {
    let (_dir, mut app) = test_app();
    app.input = "word ".repeat(40);
    let mut msgs = app.conversation_messages();
    msgs.push(json!({"role": "user", "content": app.input.clone()}));
    assert_eq!(
        app.pending_turn_token_estimate(),
        lithe_rs::proxy::estimate_messages_tokens(&msgs)
    );

    app.include_scratchpad_in_context = true;
    app.scratchpad = "notes".to_string();
    let mut msgs = app.conversation_messages();
    msgs.push(json!({"role": "user", "content": app.input.clone()}));
    msgs.insert(0, json!({"role": "system", "content": "notes"}));
    assert_eq!(
        app.pending_turn_token_estimate(),
        lithe_rs::proxy::estimate_messages_tokens(&msgs)
    );
}

#[test]
fn pending_turn_token_estimate_tracks_conversation_cache() {
    // H2: the estimate is the cached conversation base plus the draft delta;
    // it must track message changes through the version gate and stay stable
    // across frames while nothing changed.
    let (_dir, mut app) = test_app();
    app.input = "word ".repeat(40);
    let before = app.pending_turn_token_estimate();
    app.messages.push(super::Message {
        role:       "user".to_string(),
        content:    "word ".repeat(200),
        reasoning:  None,
        tool_calls: Vec::new(),
    });
    app.mark_messages_changed();
    let after = app.pending_turn_token_estimate();
    assert!(
        after > before,
        "expected the estimate to grow with the conversation"
    );
    assert_eq!(
        after,
        app.pending_turn_token_estimate(),
        "expected a stable estimate between frames"
    );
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
        harness.state().editor.open_file.as_deref(),
        Some("src/main.rs"),
        "expected the tool-call path to open the editor"
    );
}


#[test]
fn harness_thinking_streaming_spinner_only_in_running_session() {
    let msg = || super::Message {
        role: "assistant".to_string(),
        content: "".to_string(),
        reasoning: None,
        tool_calls: Vec::new(),
    };

    // No active run session: the spinner must not render in any session.
    let (_dir, mut app) = test_app();
    app.messages.push(msg());
    app.visible = app.messages.len();
    app.loading = true;
    let mut harness = create_harness(app);
    harness.run_steps(3);
    assert!(
        harness.query_by_label("Thinking / streaming...").is_none(),
        "spinner must not show when no session owns the run"
    );

    // Active run session matches the current session: spinner renders.
    let (_dir, mut app) = test_app();
    app.messages.push(msg());
    app.visible = app.messages.len();
    app.loading = true;
    app.active_run_session = app.current_session_id.clone();
    let mut harness = create_harness(app);
    harness.run_steps(3);
    assert!(
        harness.query_by_label("Thinking / streaming...").is_some(),
        "spinner should show in the session owning the run"
    );
}
