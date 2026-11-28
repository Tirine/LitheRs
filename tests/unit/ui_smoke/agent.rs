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
        app.timeline.events
            .iter()
            .any(|e| matches!(e, AgentEvent::ToolCallStarted { .. }))
    );
    assert!(
        app.timeline.events
            .iter()
            .any(|e| matches!(e, AgentEvent::ToolCallFinished { .. }))
    );
    assert!(
        app.timeline.events
            .iter()
            .any(|e| matches!(e, AgentEvent::AgentFinished { .. }))
    );
    // The preserved history for resume/retry is populated.
    assert!(
        app.timeline.history.is_some(),
        "expected preserved agent history"
    );
}

#[test]
fn smoke_agent_picker_and_config_window_render() {
    // Phase 79: in agent mode the toolbar shows the Agent picker and the
    // Manage button; with definitions loaded, the config window renders
    // without panicking or producing widget-ID clashes.
    let (_dir, mut app) = test_app();
    app.mode = Mode::Agent;
    app.agents.push(super::AgentDefinition {
        id:            "a".to_string(),
        name:          "Builder A".to_string(),
        model:         None,
        skills:        vec![],
        tools:         None,
        system_prompt: Some("Be concise.".to_string()),
    });
    app.selected_agent = Some("a".to_string());
    app.agent_config_open = true;

    let mut harness = create_harness(app);
    harness.run_steps(8);

    harness.query_by_label("Manage…").expect("Manage button");
    // The picker shows the selected agent's name.
    harness.query_by_label("Builder A").expect("agent picker label");
    // The config window is open and shows its heading.
    harness.query_by_label("Agents").expect("Agents window heading");
    harness.query_by_label("System prompt").expect("system prompt label");
    harness.query_by_label("Save").expect("Save button");
    let clashes = count_id_clash_warnings(&harness);
    assert_eq!(clashes, 0, "expected no widget-ID clash warnings");
}

#[test]
fn smoke_agent_config_save_persists_and_selects() {
    let (_dir, mut app) = test_app();
    app.mode = Mode::Agent;
    app.agent_draft = super::AgentDraft {
        editing_id:    None,
        name:          "Tidy".to_string(),
        model:         String::new(),
        use_all_tools: true,
        tools:         std::collections::HashSet::new(),
        skills:        std::collections::HashSet::new(),
        system_prompt: String::new(),
    };
    app.save_agent_draft();
    assert_eq!(app.agents.len(), 1);
    assert_eq!(app.agents[0].name, "Tidy");
    assert_eq!(app.selected_agent.as_deref(), Some(app.agents[0].id.as_str()));
    // Persisted to the session dir; a fresh store reads it back.
    let store = super::AgentStore::new(std::path::PathBuf::from(&app.session_dir));
    let loaded = store.load().unwrap();
    assert_eq!(loaded.len(), 1);
    assert_eq!(loaded[0].name, "Tidy");
}
