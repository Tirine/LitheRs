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
fn harness_workspace_shows_git_staged_section() {
    let (dir, mut app) = test_app();
    // Pin the injected state: mark the panel as already visible and push the
    // next auto-scan far out, so `sync_workspace_scan` does not start a real
    // scan that would overwrite the fake git status below.
    app.workspace.was_visible = true;
    app.workspace.next_scan_at = std::time::Instant::now() + std::time::Duration::from_secs(3600);
    app.workspace.root = dir.path().to_path_buf();
    app.panel_visibility.workspace = true;
    let status = lithe_rs::proxy::agent::git_status::GitStatus {
        is_repo: true,
        entries: std::iter::once((
            std::path::PathBuf::from("staged.rs"),
            lithe_rs::proxy::agent::git_status::FileStatus {
                staged:    true,
                modified:  false,
                untracked: false,
            },
        ))
        .collect(),
    };
    app.workspace.git_entries = std::sync::Arc::new(status.entries.clone());
    app.workspace.git_status = status;
    let mut harness = create_harness(app);
    harness.run();
    assert!(
        harness.query_by_label("Staged (git) (1)").is_some(),
        "expected the staged section heading with a count"
    );
    harness
        .query_by_label("Staged (git) (1)")
        .expect("staged section")
        .click_accesskit();
    harness.run();
    assert!(
        harness.query_by_label("staged.rs").is_some(),
        "expected the staged file row after expanding"
    );
}

#[test]
fn workspace_scan_populates_git_entries_snapshot() {
    // Regression: `apply_workspace_scan_if_ready` refreshed `git_status` but
    // never the `git_entries` Arc the tree renders from, so markers stayed
    // stale/empty after a scan (including manual "Refresh git status").
    let (_dir, mut app) = test_app();
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let status = lithe_rs::proxy::agent::git_status::GitStatus {
        is_repo: true,
        entries: std::iter::once((
            std::path::PathBuf::from("a.rs"),
            lithe_rs::proxy::agent::git_status::FileStatus {
                staged:    true,
                modified:  false,
                untracked: false,
            },
        ))
        .collect(),
    };
    tx.send((status, Vec::new())).unwrap();
    app.workspace.rx = Some(rx);
    app.apply_workspace_scan_if_ready();
    let entries = app.workspace.git_entries.clone();
    let staged = entries
        .get(&std::path::PathBuf::from("a.rs"))
        .expect("staged entry should be in the snapshot");
    assert!(staged.staged);
    assert!(app.workspace.rx.is_none(), "scan channel should be cleared");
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
    app.timeline.show = true;
    app.timeline.events.push_overwrite(AgentEvent::ToolCallStarted {
        call_id:   "1".into(),
        name:      "read_file".into(),
        arguments: json!({ "path": "a.rs" }),
    });
    app.timeline.events.push_overwrite(AgentEvent::ToolCallFinished {
        call_id: "1".into(),
        name:    "read_file".into(),
        result:  "ok".into(),
    });
    app.timeline.events.push_overwrite(AgentEvent::AgentFinished {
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
    app.timeline.show = true;
    app.timeline.events.push_overwrite(AgentEvent::ToolCallStarted {
        call_id:   "2".into(),
        name:      "run_command".into(),
        arguments: json!({ "cmd": "ls" }),
    });
    app.timeline.events.push_overwrite(AgentEvent::AgentError {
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
    app.timeline.show = true;
    app.timeline.events.push_overwrite(AgentEvent::ToolCallStarted {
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
    app.timeline.show = true;
    app.timeline.raw = true;
    app.timeline.events.push_overwrite(AgentEvent::AgentError {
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
    app.timeline.events.push_overwrite(AgentEvent::ToolCallStarted {
        call_id:   "1".into(),
        name:      "read_file".into(),
        arguments: json!({ "path": "a.rs" }),
    });
    app.timeline.events.push_overwrite(AgentEvent::ToolCallStarted {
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
    app.timeline.events.push_overwrite(AgentEvent::ToolCallStarted {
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
    assert_eq!(
        state.editor.open_file.as_deref(),
        Some("src/sub/touched.txt")
    );
    assert_eq!(
        state.editor.highlight_path.as_deref(),
        Some("src/sub/touched.txt")
    );
    assert!(
        state.editor.expanded_dirs.contains("src"),
        "expected src expanded"
    );
    assert!(
        state.editor.expanded_dirs.contains("src/sub"),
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
fn harness_session_new_button_creates_and_switches() {
    let (_dir, mut app) = test_app();
    app.panel_visibility.sessions = true;
    let before_id = app.current_session_id.clone().unwrap();
    let before_count = app.store.list().len();
    let mut harness = create_harness(app);
    harness.run();
    harness
        .query_by_label("New")
        .expect("new session button")
        .click_accesskit();
    harness.run();
    assert_ne!(
        harness.state().current_session_id.as_deref(),
        Some(before_id.as_str()),
        "New must switch to the created session"
    );
    assert_eq!(
        harness.state().store.list().len(),
        before_count + 1,
        "New must create a session"
    );
}

#[test]
fn harness_session_delete_removes_and_switches() {
    let (_dir, mut app) = test_app();
    app.panel_visibility.sessions = true;
    let before_id = app.current_session_id.clone().unwrap();
    let deleted_title = app
        .store
        .list()
        .into_iter()
        .find(|m| m.id == before_id)
        .map(|m| m.title)
        .unwrap();
    let mut harness = create_harness(app);
    harness.run();
    assert!(harness.query_by_label(&deleted_title).is_some());
    harness
        .query_by_label("Delete")
        .expect("delete button")
        .click_accesskit();
    harness.run();
    assert!(
        !harness.state().store.list().iter().any(|m| m.id == before_id),
        "deleted session must leave the store"
    );
    assert!(
        harness.query_by_label(&deleted_title).is_none(),
        "deleted session must disappear from the rendered list"
    );
    assert!(
        harness.state().current_session_id.is_some(),
        "delete must leave a current session"
    );
}

#[test]
fn harness_session_switch_reorders_list_to_mru() {
    let (_dir, mut app) = test_app();
    app.panel_visibility.sessions = true;
    let alpha = app.store.create("Alpha");
    let beta = app.store.create("Beta");
    let mut harness = create_harness(app);
    harness.run();
    harness
        .query_by_label("Beta")
        .expect("beta session row")
        .click_accesskit();
    harness.run();
    assert_eq!(
        harness.state().current_session_id.as_deref(),
        Some(beta.as_str())
    );
    let metas = harness.state().store.list();
    assert_eq!(metas[0].id, beta, "clicked session must sort first");
    let ids: Vec<String> = metas.iter().map(|m| m.id.clone()).collect();
    let pos_beta = ids.iter().position(|i| *i == beta).unwrap();
    let pos_alpha = ids.iter().position(|i| *i == alpha).unwrap();
    assert!(pos_beta < pos_alpha, "Beta must stay above Alpha");
}

#[test]
fn harness_session_rename_is_rendered() {
    let (_dir, mut app) = test_app();
    app.panel_visibility.sessions = true;
    let id = app.current_session_id.clone().unwrap();
    let old_title = app.store.list()[0].title.clone();
    app.store.rename(&id, "Renamed");
    let mut harness = create_harness(app);
    harness.run();
    assert!(
        harness.query_by_label("Renamed").is_some(),
        "renamed title must render in the session list"
    );
    assert!(
        harness.query_by_label(&old_title).is_none(),
        "old title must be gone"
    );
}
