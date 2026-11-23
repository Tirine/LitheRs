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
fn smoke_footer_shows_explicit_served_labels() {
    // 74.4.1: each footer summary metric has its own explicitly-labelled
    // segment instead of one pipe-joined line.
    let (_dir, app) = test_app();
    let mut harness = create_harness(app);
    harness.run_steps(4);
    for probe in ["Requests:", "Tokens:", "Deployments:"] {
        assert!(
            harness.query_all_by_label_contains(probe).next().is_some(),
            "{probe} footer label missing"
        );
    }
}

#[test]
fn smoke_chat_input_stays_in_window_at_small_height() {
    // 74.6.3 / 74.7.2: on small or low-resolution windows the chat input's
    // grown editor and the action row must stay inside the window so typing a
    // long draft never pushes Send off-screen.
    let (_dir, mut app) = test_app();
    app.input = (0..40)
        .map(|i| format!("line {i}"))
        .collect::<Vec<_>>()
        .join("\n");

    let mut harness = egui_kittest::Harness::builder()
        .with_size(eframe::egui::vec2(700.0, 480.0))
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
        send.rect().bottom() <= 480.0,
        "Send stays reachable at small height, got {:?}",
        send.rect()
    );
    // Every painted chat-input line stays clipped inside the window (the
    // unclipped accesskit node rect legitimately extends above the viewport
    // when the stick-to-bottom scroll is at its end, so assert on the paint
    // clip instead).
    for s in harness.output().shapes.iter() {
        if let eframe::egui::epaint::Shape::Text(t) = &s.shape {
            if !t.galley.text().starts_with("line ") {
                continue;
            }
            assert!(
                s.clip_rect.max.y <= 480.0 + 0.5 && s.clip_rect.min.y >= -0.5,
                "chat input paints outside the window, clip {:?}",
                s.clip_rect
            );
        }
    }
}

#[test]
fn smoke_send_later_form_stays_in_window_when_open() {
    // User report (2026-11-22): the "Send later" form offers delay/UTC
    // selectors but the Schedule trigger was unreachable at narrow widths —
    // the single horizontal row overflowed the central pane and clipped the
    // button off-screen (same wrapping bug as the status footer). The form
    // must wrap so every control, including Schedule, stays in-window.
    let (_dir, mut app) = test_app();
    app.input = "schedule me".to_string();

    let mut harness = egui_kittest::Harness::builder()
        .with_size(eframe::egui::vec2(700.0, 600.0))
        .with_context_setup(|ctx| {
            super::install_fonts(ctx, &[], None);
            ctx.set_missing_glyph_policy(eframe::egui::MissingGlyphPolicy::Tofu);
        })
        .allow_missing_glyphs()
        .with_accessibility_check(false)
        .build_ui_state(|ui, app: &mut super::LitheApp| app.ui_body(ui), app);
    harness.run_steps(4);

    // Open the schedule form from the input row.
    harness
        .query_by_label("Send later…")
        .expect("Send later… toggle")
        .click_accesskit();
    harness.run_steps(2);

    let schedule = harness.query_by_label("Schedule").expect("Schedule button");
    assert!(
        schedule.rect().right() <= 700.0,
        "Schedule stays within the window width, got {:?}",
        schedule.rect()
    );
    assert!(
        schedule.rect().bottom() <= 600.0,
        "Schedule stays within the window height, got {:?}",
        schedule.rect()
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
    app.editor.selection = Some("fn main() {}".to_string());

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
    let captured = harness.state().editor.selection.clone();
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

#[test]
fn smoke_alt_enter_steers_running_agent() {
    // 2026-11-22 (user): Alt+Enter steers a running agent — the draft is
    // injected into the active run and shows up in the conversation
    // immediately, instead of being queued behind it. The mock upstream only
    // finishes once it sees the steering marker, proving the message reached
    // the loop mid-run.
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
    app.input = "USE_RUN_COMMAND work hard".to_string();

    let mut harness = create_harness(app);
    harness.run();
    harness
        .query_by_label("Send")
        .expect("Send button")
        .click_accesskit();

    // Wait until the loop is inside the blocking `sleep 5` tool call, so the
    // run is still live when we steer.
    pump_until(&mut harness, |st| !st.pending_tool_calls.is_empty());
    assert!(harness.state().loading, "the run must be active");

    harness.state_mut().input = "STEER_NOW".to_string();
    harness.run_steps(2);
    let editor = harness
        .query_all_by_role(eframe::egui::accesskit::Role::MultilineTextInput)
        .next()
        .expect("chat input");
    editor.click();
    harness.run_steps(2);
    harness.key_press_modifiers(eframe::egui::Modifiers::ALT, eframe::egui::Key::Enter);
    harness.run_steps(4);

    assert!(
        harness.state().input.is_empty(),
        "draft clears after steering"
    );
    assert_eq!(harness.state().queue.len(), 0, "steering must not queue");
    assert!(harness.state().loading, "the run keeps going, no restart");
    assert!(
        harness
            .state()
            .messages
            .iter()
            .any(|m| { m.role == "user" && m.content.contains("STEER_NOW") }),
        "steering message appears in the conversation immediately"
    );

    // The mock only finishes once it saw the steering message, so completion
    // proves the loop consumed it mid-run.
    pump_until(&mut harness, |st| {
        !st.loading
            && st
                .messages
                .last()
                .is_some_and(|m| m.role == "assistant" && !m.content.is_empty())
    });
    let app = harness.into_state();
    let last = app.messages.last().expect("assistant message");
    assert!(
        last.content.contains("Steered ok"),
        "expected the steering message to reach the loop, got {:?}",
        last.content
    );
}
