// Baseline visual snapshots (Phase 61.7.5) and the multi-state widget-ID
// audit (Phase 61.8.1).
//
// Snapshots render the real `ui_body` headless through egui_kittest's wgpu
// renderer (software Vulkan via lavapipe). Baselines live in
// Baselines live in
// `tests/snapshots/*.png`; regenerate them with:
//
//   UPDATE_SNAPSHOTS=1 cargo test --bin lithe-ui
//
// Regenerate with the *full* UI bin suite, not only the `snapshot_` tests:
// a few harness-level glyphs render only when the whole suite shares the
// process (texture-atlas reuse), so baselines written by an isolated
// `snapshot_` run can mismatch the full gate run.
//
// Note: all `include!`d test files share one module, so `Mode`, `json!`, and
// `MissingGlyphPolicy` come from sibling files (`ui/harness.rs`).

/// Build a 900×700 harness for snapshot rendering with the app's fonts.
fn snapshot_harness(app: super::LitheApp) -> egui_kittest::Harness<'static, super::LitheApp> {
    egui_kittest::Harness::builder()
        .with_size(eframe::egui::vec2(900.0, 700.0))
        .with_render_cursor(false)
        .with_context_setup(|ctx| {
            super::install_fonts(ctx, &[], None);
            ctx.set_missing_glyph_policy(MissingGlyphPolicy::Tofu);
        })
        .allow_missing_glyphs()
        .with_accessibility_check(false)
        .build_ui_state(|ui, app: &mut super::LitheApp| app.ui_body(ui), app)
}

fn user_msg(text: &str) -> super::Message {
    super::Message {
        role:       "user".to_string(),
        content:    text.to_string(),
        reasoning:  None,
        tool_calls: Vec::new(),
    }
}

fn assistant_msg(text: &str) -> super::Message {
    super::Message {
        role:       "assistant".to_string(),
        content:    text.to_string(),
        reasoning:  None,
        tool_calls: Vec::new(),
    }
}

/// An assistant message carrying a completed `read_file` tool step, as the
/// agent loop records it (58.2 shape: id + function name/arguments + result).
fn tool_step_msg() -> super::Message {
    super::Message {
        role:       "assistant".to_string(),
        content:    "".to_string(),
        reasoning:  None,
        tool_calls: vec![json!({
            "id": "call_1",
            "function": { "name": "read_file", "arguments": "{\"path\":\"Cargo.toml\"}" },
            "result": "fn main() {}\n// snapshot line\n"
        })],
    }
}

#[test]
fn snapshot_default_chat_conversation() {
    let (_dir, mut app) = test_app();
    app.messages = vec![
        user_msg("Explain what this proxy does in one sentence."),
        assistant_msg(
            "It routes chat-completion requests across model deployments with rate-limit-aware \
             selection, streaming relay, and tool-call repair.",
        ),
    ];
    app.visible = app.messages.len();
    let mut harness = snapshot_harness(app);
    harness.run_steps(8);
    harness.snapshot("chat_default");
}

#[test]
fn snapshot_agent_tool_steps_in_conversation() {
    let (_dir, mut app) = test_app();
    app.mode = Mode::Agent;
    app.show_tool_calls = true;
    app.messages = vec![
        user_msg("Read Cargo.toml and summarize it."),
        tool_step_msg(),
        assistant_msg("The workspace manifest targets edition 2024 with the lithe-rs package."),
    ];
    app.visible = app.messages.len();
    let mut harness = snapshot_harness(app);
    harness.run_steps(8);
    harness.snapshot("agent_tool_steps");
}

#[test]
fn snapshot_workspace_tree_with_open_file_editor() {
    let (_dir, mut app) = test_app();
    app.open_file_by_path("Cargo.toml");
    let mut harness = snapshot_harness(app);
    harness.run_steps(8);
    harness.snapshot("workspace_open_file_editor");
}

/// 61.8.1: render the main UI states and assert none paints an egui widget-ID
/// clash warning. This extends the workspace-tree-only guard
/// (`smoke_no_widget_id_clash_in_workspace_tree`) to the whole surface: chat,
/// agent tool steps, all panels with the automation editor, and the open file
/// editor.
#[test]
fn smoke_widget_id_audit_across_states() {
    let mut states: Vec<(&str, super::LitheApp)> = Vec::new();

    let (_d1, mut app) = test_app();
    app.messages = vec![user_msg("hi"), assistant_msg("hello")];
    app.visible = app.messages.len();
    states.push(("chat", app));

    let (_d2, mut app) = test_app();
    app.mode = Mode::Agent;
    app.show_tool_calls = true;
    app.messages = vec![
        user_msg("read Cargo.toml"),
        tool_step_msg(),
        assistant_msg("done"),
    ];
    app.visible = app.messages.len();
    states.push(("agent_tool_steps", app));

    let (_d3, mut app) = test_app();
    app.panel_visibility.workspace = true;
    app.panel_visibility.sessions = true;
    app.panel_visibility.skills = true;
    app.panel_visibility.automations = true;
    app.automation.editor = Some(super::AutomationDraft::new());
    states.push(("all_panels_automation", app));

    let (_d4, mut app) = test_app();
    app.open_file_by_path("Cargo.toml");
    states.push(("open_file_editor", app));

    for (name, app) in states {
        let mut harness = snapshot_harness(app);
        harness.run_steps(8);
        let clashes = count_id_clash_warnings(&harness);
        assert_eq!(
            clashes, 0,
            "{name}: expected no widget-ID clash warnings, found {clashes}"
        );
    }
}
