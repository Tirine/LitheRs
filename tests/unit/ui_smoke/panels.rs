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
fn smoke_automation_editor_rows_stay_in_window_at_panel_width() {
    // Regression (2026-11-22 wrapping sweep): side-panel rows with
    // intrinsic-width widgets (long names, paths, ComboBox selections) must
    // wrap so trailing controls like Delete stay inside the panel instead of
    // being clipped off its right edge.
    let (_dir, mut app) = test_app();
    app.panel_visibility.workspace = false;
    app.panel_visibility.sessions = false;
    app.panel_visibility.automations = true;
    let long_name = "a very long automation name that spans far beyond the panel width".to_string();
    app.automation.list = vec![lithe_rs::proxy::automation::Automation {
        id:                "a1".to_string(),
        name:              long_name,
        enabled:           true,
        interval_secs:     None,
        times:             Vec::new(),
        last_fired_at:     None,
        target_session_id: None,
        target_new:        false,
        target_oldest:     false,
        prompt:            "hi".to_string(),
        mode:              lithe_rs::proxy::automation::AutomationMode::Chat,
    }];

    let mut harness = egui_kittest::Harness::builder()
        .with_size(eframe::egui::vec2(700.0, 640.0))
        .with_context_setup(|ctx| {
            super::install_fonts(ctx, &[], None);
            ctx.set_missing_glyph_policy(eframe::egui::MissingGlyphPolicy::Tofu);
        })
        .allow_missing_glyphs()
        .with_accessibility_check(false)
        .build_ui_state(|ui, app: &mut super::LitheApp| app.ui_body(ui), app);
    harness.run_steps(6);

    let delete = harness
        .query_by_label("Delete")
        .expect("automation Delete button");
    assert!(
        delete.rect().right() <= 300.0,
        "Delete stays within the side panel width, got {:?}",
        delete.rect()
    );
}

#[test]
fn smoke_workspace_empty_state_hints_next_action() {
    // 74.5.2: empty working-set and diffs sections should state the next
    // action instead of a dead-end label.
    let (dir, mut app) = test_app();
    // Pin the git scan so the harness run cannot populate diffs from the live
    // repo (the test asserts the empty states deterministically).
    app.workspace.was_visible = true;
    app.workspace.next_scan_at = std::time::Instant::now() + std::time::Duration::from_secs(3600);
    app.workspace.root = dir.path().to_path_buf();
    app.panel_visibility.workspace = true;
    let mut harness = create_harness(app);
    harness.run_steps(4);
    assert!(
        harness
            .query_by_label("Open a file to add it to the working set")
            .is_some(),
        "working-set empty state should hint the next action"
    );
    harness
        .query_by_label("Diffs (0)")
        .expect("diffs section")
        .click_accesskit();
    harness.run_steps(2);
    assert!(
        harness
            .query_all_by_label_contains("No tracked changes")
            .next()
            .is_some(),
        "diffs empty state should hint the next action"
    );
}

#[test]
fn smoke_session_list_shows_last_message_preview() {
    // 74.5.3: session rows must be distinguishable — show a short preview of
    // the session's last message under the title.
    let (_dir, mut app) = test_app();
    app.panel_visibility.sessions = true;
    // The bootstrap created "Default Session"; add a second session that has a
    // message so its row gets a preview line.
    let id = app.store.create("Alpha");
    app.store.save(
        &id,
        &[lithe_rs::proxy::session_store::SessionMessage {
            role:       "user".to_string(),
            content:    "hello alpha from the latest turn".to_string(),
            reasoning:  None,
            tool_calls: None,
        }],
    );

    let mut harness = create_harness(app);
    harness.run_steps(6);
    assert!(
        harness
            .query_all_by_label_contains("hello alpha")
            .next()
            .is_some(),
        "session row should show the last-message preview"
    );
}

#[test]
fn smoke_panel_toggles_are_keyboard_focusable() {
    // 74.7.3: toolbar panel toggles must be keyboard-operable (focus + Space
    // toggles visibility), not mouse-only.
    let (_dir, mut app) = test_app();
    assert!(
        !app.panel_visibility.sessions,
        "precondition: sessions hidden"
    );
    let mut harness = create_harness(app);
    harness.run_steps(4);

    // Panel toggles use the selectable-toggle style (74.5.4), which egui
    // exposes with a button role; query by that role + label.
    let sessions = harness
        .query_by_role_and_label(eframe::egui::accesskit::Role::Button, "Sessions")
        .expect("Sessions toggle");
    sessions.focus();
    harness.key_press(eframe::egui::Key::Space);
    harness.run_steps(2);
    assert!(
        harness.state().panel_visibility.sessions,
        "Space activates the focused Sessions toggle"
    );

    let sessions = harness
        .query_by_role_and_label(eframe::egui::accesskit::Role::Button, "Sessions")
        .expect("Sessions toggle");
    sessions.focus();
    harness.key_press(eframe::egui::Key::Space);
    harness.run_steps(2);
    assert!(
        !harness.state().panel_visibility.sessions,
        "Space deactivates the focused Sessions toggle"
    );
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
            super::install_fonts(ctx, &[], None);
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
            super::install_fonts(ctx, &[], None);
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
            super::install_fonts(ctx, &[], None);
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
fn smoke_automation_target_combo_selects_newest_oldest_and_titles() {
    let (_dir, mut app) = test_app();
    app.panel_visibility.workspace = false;
    app.panel_visibility.sessions = false;
    app.panel_visibility.automations = true;
    let alpha = app.store.create("Alpha");
    app.store.create("Beta");
    app.automation.editor = Some(super::AutomationDraft::new());

    let mut harness = create_harness(app);
    harness.run_steps(4);

    // Default: newest (target_oldest = false), no fixed session.
    let draft = &harness.state().automation.editor.as_ref().unwrap();
    assert!(!draft.target_oldest, "default target must be newest");
    assert_eq!(draft.target_session_id, None);

    // Open the combo and pick (oldest): it must clear any session and set
    // target_oldest.
    harness
        .query_by_value("(newest)")
        .expect("combo shows (newest)")
        .click();
    harness.run();
    harness
        .query_by_label("(oldest)")
        .expect("oldest option")
        .click();
    harness.run();
    let draft = &harness.state().automation.editor.as_ref().unwrap();
    assert!(
        draft.target_oldest,
        "oldest selection must set target_oldest"
    );
    assert_eq!(draft.target_session_id, None);

    // Pick a session title: it must be recorded by id.
    harness
        .query_by_value("(oldest)")
        .expect("combo shows (oldest)")
        .click();
    harness.run();
    harness
        .query_by_label("Alpha")
        .expect("alpha session option")
        .click();
    harness.run();
    let draft = &harness.state().automation.editor.as_ref().unwrap();
    assert_eq!(
        draft.target_session_id.as_deref(),
        Some(alpha.as_str()),
        "session selection must be stored by id"
    );
}

#[test]
fn smoke_automation_datetime_prefills_valid_utc_on_enable() {
    let (_dir, mut app) = test_app();
    app.panel_visibility.workspace = false;
    app.panel_visibility.sessions = false;
    app.panel_visibility.automations = true;
    app.automation.editor = Some(super::AutomationDraft::new());

    let mut harness = create_harness(app);
    harness.run_steps(2);

    harness
        .query_by_label("At UTC datetime:")
        .expect("datetime checkbox")
        .click_accesskit();
    harness.run_steps(2);

    let draft = &harness.state().automation.editor.as_ref().unwrap();
    assert!(draft.use_datetime, "checkbox toggles use_datetime");
    assert!(
        !draft.datetime.is_empty(),
        "enabling datetime must prefill the current UTC time"
    );
    assert!(
        lithe_rs::proxy::scheduler::parse_utc_datetime(&draft.datetime).is_some(),
        "prefill must be a valid datetime, got {:?}",
        draft.datetime
    );
}
