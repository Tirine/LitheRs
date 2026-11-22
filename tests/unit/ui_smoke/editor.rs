#[test]
fn smoke_open_file_keeps_editor_controls_and_message_input_visible_at_900px() {
    let (_dir, mut app) = test_app();
    app.open_file_by_path("Cargo.toml");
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
        .expect("file editor TextEdit node");
    assert!(
        editor.rect().height() >= 250.0,
        "open file editor should fill the pane, got height {:?}",
        editor.rect().height()
    );
    assert!(harness.query_by_label("Close").is_some(), "Close should be reachable");
    assert!(harness.query_by_label("Send").is_some(), "Send should be reachable");
}
