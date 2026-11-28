// Unit and harness tests for the lithe-ui binary, split by source module.
// All files are include!d into `mod tests` in src/bin/lithe-ui/main.rs, so
// `super::` refers to the binary's crate root and helpers are module-scoped.

use {
    super::{Message, TOOL_RESULT_SNIPPET_LEN, build_tool_step, chat_input_hint, truncate_chars},
    crate::util::MAX_STORED_TOOL_RESULT_LEN,
    eframe::egui::MissingGlyphPolicy,
    egui_kittest::kittest::Queryable,
    lithe_rs::proxy::agent::AgentEvent,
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
    let mut cfg: serde_json::Value = serde_json::from_str(config_json).expect("valid test config");
    // Isolate history/session storage in the temp dir; without these the
    // new `&Config` constructor falls back to repo-root defaults and tests
    // would share (and clobber) each other's state.
    cfg["history_file"] = serde_json::Value::String(
        dir.path()
            .join("history.json")
            .to_string_lossy()
            .into_owned(),
    );
    cfg["session_dir"] =
        serde_json::Value::String(dir.path().join("sessions").to_string_lossy().into_owned());
    let cfg_path = dir.path().join("config.json");
    std::fs::write(&cfg_path, serde_json::to_string_pretty(&cfg).unwrap()).unwrap();
    let config = lithe_rs::config::Config::load(&cfg_path).unwrap();
    let boot = lithe_rs::bootstrap::build_state(&config).unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let mut app = super::LitheApp::new(boot, runtime, &config, cfg_path);
    // The live file watcher watches the real workspace root and would trigger
    // scans non-deterministically during tests; disable it for hermeticity
    // (76.1). Watcher logic is covered by dedicated unit tests.
    app.workspace.watcher = None;
    app.workspace.watcher_rx = None;
    (dir, app)
}

/// Build a harness around the real `ui_body`, installing the same fallback
/// fonts the production app installs at startup (61.7.4).
fn create_harness(app: super::LitheApp) -> egui_kittest::Harness<'static, super::LitheApp> {
    egui_kittest::Harness::builder()
        .with_context_setup(|ctx| {
            super::install_fonts(ctx, &[], None);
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
fn load_skills_from_dir_reads_only_valid_skill_dirs() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("good")).unwrap();
    std::fs::write(
        dir.path().join("good/SKILL.md"),
        "---\nname: good-skill\ndescription: A good skill.\n---\nDo things well.",
    )
    .unwrap();
    std::fs::create_dir_all(dir.path().join("bad")).unwrap();
    std::fs::write(dir.path().join("bad/SKILL.md"), "no frontmatter").unwrap();
    std::fs::write(dir.path().join("stray.txt"), "x").unwrap();

    let skills = super::setup::load_skills_from_dir(dir.path());
    assert_eq!(skills.len(), 1);
    assert_eq!(skills[0].name(), "good-skill");
}


/// Phase 80.3.1: the serialized tool payload is a fixed per-request cost of
/// every agent run. Assert it stays under a budget so verbose schemas or new
/// tools trigger a conscious review instead of silently growing context
/// overhead. Measured 2026-11-28: 3,544 B for the 7-tool registry after the
/// board/claim tool merges and wait/queue actions (Phase 80/77 follow-ups);
/// the ceiling keeps ~5% headroom.
/// Raise deliberately, never casually.
#[test]
fn tools_payload_stays_under_budget() {
    let (state, _skills) = super::LitheApp::setup_agent_state(None, 30);
    let bytes: usize = state
        .registry
        .iter()
        .map(|t| serde_json::to_string(&lithe_rs::proxy::agent::to_openai_tool(t.as_ref())).unwrap().len())
        .sum();
    assert!(
        bytes <= 3720,
        "tool payload grew to {bytes} B; review tool schemas before raising the budget"
    );
}

