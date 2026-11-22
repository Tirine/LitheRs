#[test]
fn start_summarize_clears_preview_and_arms_background() {
    let (_dir, mut app) = test_app();
    app.summarize_preview = Some((
        lithe_rs::proxy::compaction::BufferPreview {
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
fn file_context_snippet_reflects_open_file() {
    let (_dir, mut app) = test_app();
    assert!(app.file_context_snippet().is_none());
    app.editor.open_file = Some("src/main.rs".to_string());
    assert_eq!(
        app.file_context_snippet().as_deref(),
        Some("[file: src/main.rs]")
    );
}

#[test]
fn selection_context_snippet_wraps_selection() {
    let (_dir, mut app) = test_app();
    assert!(app.selection_context_snippet().is_none());
    app.editor.selection = Some("fn main() {}".to_string());
    assert_eq!(
        app.selection_context_snippet().as_deref(),
        Some("[selection]\n```\nfn main() {}\n```")
    );
    app.editor.selection = Some("   ".to_string());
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
    app.editor.open_file = Some("src/main.rs".to_string());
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
