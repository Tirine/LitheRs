#[test]
fn smoke_reference_rendering_cache_memoizes_and_bounds() {
    // R18: rendering a conversation reference populates the reference cache;
    // re-render reuses the entry (no re-run of the regex / file stat), and
    // overflow clears the whole cache before inserting the next key.
    let dir = tempfile::tempdir().unwrap();
    let ref_path = dir.path().join("ref.rs");
    std::fs::write(&ref_path, "pub fn x() {}\n").unwrap();

    let (_dir, app) = test_app_with_messages(vec![super::Message {
        role:       "assistant".to_string(),
        content:    format!("see {}", ref_path.display()),
        reasoning:  None,
        tool_calls: Vec::new(),
    }]);
    let mut harness = create_harness(app);
    harness.run_steps(6);

    {
        let cache = harness.state().reference_cache.borrow_mut();
        assert!(
            cache
                .values()
                .any(|v| v.iter().any(|r| r.path.ends_with("ref.rs"))),
            "cache holds the resolved reference entry"
        );
        let len_before = cache.len();
        drop(cache);
        harness.run_steps(6);
        assert_eq!(
            harness.state().reference_cache.borrow().len(),
            len_before,
            "re-render reuses the cached entry"
        );
    }

    // Overflow resets the whole cache before the next insert.
    let (_dir, app) = test_app_with_messages(vec![super::Message {
        role:       "assistant".to_string(),
        content:    format!("see {}", ref_path.display()),
        reasoning:  None,
        tool_calls: Vec::new(),
    }]);
    {
        let mut cache = app.reference_cache.borrow_mut();
        for i in 0..super::REFERENCE_CACHE_MAX {
            cache.insert(i as u64, std::sync::Arc::new(Vec::new()));
        }
    }
    let mut harness = create_harness(app);
    harness.run_steps(6);
    assert!(
        harness.state().reference_cache.borrow().len() <= 1,
        "overflow clears the cache before inserting"
    );
}

#[test]
fn smoke_hide_older_paging_toggles() {
    let (_dir, mut app) = test_app_with_config(
        r#"{
            "listen_addr": "127.0.0.1:0",
            "models": [
                { "id": "ep", "base_url": "http://127.0.0.1:9/v1",
                  "upstream_models": [ { "id": "m" } ] }
            ]
        }"#,
    );
    // Seed a long conversation; paging starts at `visible` (30) of 40 messages.
    for i in 0..20 {
        app.messages.push(super::Message {
            role:       "user".to_string(),
            content:    format!("user {i}"),
            reasoning:  None,
            tool_calls: Vec::new(),
        });
        app.messages.push(super::Message {
            role:       "assistant".to_string(),
            content:    format!("answer {i}"),
            reasoning:  None,
            tool_calls: Vec::new(),
        });
    }
    app.visible = 30;

    let mut harness = create_harness(app);
    harness.run();

    // "See older…" reveals more messages.
    let see_older_label = format!(
        "See older… ({} more)",
        harness.state().messages.len() - harness.state().visible
    );
    let see_older = harness
        .query_by_label(&see_older_label)
        .expect("See older button");
    see_older.click_accesskit();
    harness.run();
    let visible_after_expand = harness.state().visible;
    assert!(
        visible_after_expand > 30,
        "expected expand to reveal older messages"
    );

    // "Hide older" collapses back to the window.
    harness
        .query_by_label("Hide older")
        .expect("Hide older button")
        .click_accesskit();
    harness.run();
    assert_eq!(
        harness.state().visible,
        30,
        "expected collapse back to the window"
    );
}

/// Minimal skill stub for UI tests: deterministically registerable without
/// depending on the repository's `.agents/skills/` directory.
struct TestSkill;

impl lithe_rs::proxy::agent::Skill for TestSkill {
    fn name(&self) -> &str { "test-skill" }

    fn description(&self) -> &str { "Test skill" }

    fn instructions(&self) -> Option<&str> { Some("Be concise.") }
}

#[test]
fn smoke_active_skills_banner_shown_in_conversation_when_agent_mode() {
    // R20 (2026-11-22): toggling a skill must have a visible effect in the
    // conversation view. In agent mode with active skills, a `[Skills]`
    // banner lists them at the top of the message list.
    let (_dir, mut app) = test_app();
    app.mode = Mode::Agent;
    let skill = std::sync::Arc::new(TestSkill) as std::sync::Arc<dyn lithe_rs::proxy::agent::Skill>;
    {
        let mut agent_state = app.agent_state.lock().unwrap();
        assert!(
            agent_state.register_skill(skill.clone()),
            "register test skill"
        );
        assert!(
            agent_state.activate_skill("test-skill"),
            "activate test skill"
        );
    }
    app.skills.push(skill);

    let mut harness = create_harness(app);
    harness.run();

    let banner = harness
        .query_all_by(|n| n.value().is_some_and(|v| v.contains("[Skills]")))
        .next()
        .expect("active-skills banner");
    assert!(
        banner.value().is_some_and(|v| v.contains("test-skill")),
        "banner lists the active skill, got {:?}",
        banner.value()
    );
}

#[test]
fn smoke_active_skills_banner_hidden_in_chat_mode() {
    // Chat mode never injects skills; the banner must not appear there.
    let (_dir, mut app) = test_app();
    let skill = std::sync::Arc::new(TestSkill) as std::sync::Arc<dyn lithe_rs::proxy::agent::Skill>;
    {
        let mut agent_state = app.agent_state.lock().unwrap();
        assert!(
            agent_state.register_skill(skill.clone()),
            "register test skill"
        );
        assert!(
            agent_state.activate_skill("test-skill"),
            "activate test skill"
        );
    }
    app.skills.push(skill);

    let mut harness = create_harness(app);
    harness.run();

    assert_eq!(
        harness
            .query_all_by(|n| n.value().is_some_and(|v| v.contains("[Skills]")))
            .count(),
        0,
        "no skills banner in chat mode"
    );
}

#[test]
fn smoke_tool_calls_toggle_gates_visibility() {
    let (_dir, mut app) = test_app_with_config(
        r#"{
            "listen_addr": "127.0.0.1:0",
            "models": [
                { "id": "ep", "base_url": "http://127.0.0.1:9/v1",
                  "upstream_models": [ { "id": "m" } ] }
            ]
        }"#,
    );
    app.show_tool_calls = false;
    app.messages.push(super::Message {
        role:       "assistant".to_string(),
        content:    String::new(),
        reasoning:  None,
        tool_calls: vec![json!({
            "id": "call_a",
            "function": { "name": "read_file", "arguments": "{}" },
            "result": "ok"
        })],
    });
    app.visible = 1;

    let mut harness = create_harness(app);
    harness.run();
    // Toggle on.
    harness
        .query_by_label("Tool calls")
        .expect("Tool calls toggle")
        .click_accesskit();
    harness.run();
    assert!(
        harness.state().show_tool_calls,
        "expected toggle to enable tool calls"
    );
    assert!(
        harness.query_by_label("Tools (1)").is_some(),
        "expected a Tools (1) section when enabled"
    );

    // Toggle off again.
    harness
        .query_by_label("Tool calls")
        .expect("Tool calls toggle")
        .click_accesskit();
    harness.run();
    assert!(
        !harness.state().show_tool_calls,
        "expected toggle to disable tool calls"
    );
}

#[test]
fn smoke_pending_tool_row_visible_while_running() {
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
    app.input = "USE_RUN_COMMAND".to_string();

    let mut harness = create_harness(app);
    harness.run();
    harness
        .query_by_label("Send")
        .expect("Send button")
        .click_accesskit();

    // The `run_command` (sleep 5) starts; the pending row must be visible
    // before it finishes (61.6.1).
    pump_until(&mut harness, |st| !st.pending_tool_calls.is_empty());
    assert!(
        harness.query_by_label("Running tools").is_some(),
        "expected a pending 'Running tools' row while the tool is executing"
    );

    // Let the turn finish so the spawned sleep process is reaped.
    pump_until(&mut harness, |st| !st.loading);
}

#[test]
fn smoke_stop_terminates_blocking_tool_and_suppresses_late_step() {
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
    app.input = "USE_RUN_COMMAND".to_string();

    let mut harness = create_harness(app);
    harness.run();
    harness
        .query_by_label("Send")
        .expect("Send button")
        .click_accesskit();

    // Wait until the blocking tool is visibly running, then Stop it.
    pump_until(&mut harness, |st| !st.pending_tool_calls.is_empty());
    harness
        .query_by_label("Stop")
        .expect("Stop button")
        .click_accesskit();

    // Drain frames so a late ToolCallFinished from the aborted run would have
    // been processed by now.
    for _ in 0..20 {
        harness.run_steps(4);
        std::thread::sleep(Duration::from_millis(100));
    }

    let app = harness.into_state();
    assert!(app.run_stopped, "expected the run to be marked stopped");
    // The started-but-unfinished tool row must survive Stop, marked
    // interrupted, so the user sees what was cut off (61.6).
    assert_eq!(
        app.pending_tool_calls.iter().count(),
        1,
        "expected the pending tool row to remain after Stop"
    );
    assert!(
        app.pending_tool_calls.iter().all(|(_, c)| c.interrupted),
        "expected the remaining row to be marked interrupted"
    );
    let last = app.messages.last().expect("assistant placeholder");
    assert_eq!(last.role, "assistant");
    assert!(
        last.tool_calls.is_empty(),
        "no late tool step should land after Stop, got {:?}",
        last.tool_calls
    );
}

#[test]
fn smoke_markdown_headings_lists_and_code_blocks_render() {
    // 74.7.1 (review-flagged): confirm Markdown rendering coverage — headings,
    // dash lists, and fenced code blocks must produce visible content (the
    // parser in `src/proxy/markdown.rs` has been rendering these already; this
    // locks it in against future render regressions).
    let content = concat!(
        "# Project Plan\n",
        "Intro paragraph with **bold** and `inline` code.\n",
        "- first item\n",
        "- second item\n",
        "```rust\n",
        "fn main() { println!(\"hi\"); }\n",
        "```\n",
    );
    let (_dir, app) = test_app_with_messages(vec![super::Message {
        role:       "assistant".to_string(),
        content:    content.to_string(),
        reasoning:  None,
        tool_calls: Vec::new(),
    }]);
    let mut harness = create_harness(app);
    harness.run_steps(6);

    // Heading renders as its own label text.
    assert!(
        harness.query_by_label("Project Plan").is_some(),
        "heading text should be visible"
    );
    // Dash-list items render as labels.
    assert!(
        harness.query_by_label("first item").is_some(),
        "first list item should be visible"
    );
    assert!(
        harness.query_by_label("second item").is_some(),
        "second list item should be visible"
    );
    // Fenced code block renders as a monospace edit containing the code.
    let code = harness
        .query_all_by_role(eframe::egui::accesskit::Role::MultilineTextInput)
        .into_iter()
        .find(|n| n.value().is_some_and(|v| v.contains("fn main()")));
    assert!(code.is_some(), "code block text should be visible");
}

#[test]
fn smoke_message_card_copy_hidden_until_hovered() {
    // 74.1.2: repeated per-message action chrome is reduced — the Copy
    // control only appears when its message row is hovered.
    let (_dir, app) = test_app_with_messages(vec![
        super::Message {
            role:       "assistant".to_string(),
            content:    "first answer".to_string(),
            reasoning:  None,
            tool_calls: Vec::new(),
        },
        super::Message {
            role:       "user".to_string(),
            content:    "follow-up question".to_string(),
            reasoning:  None,
            tool_calls: Vec::new(),
        },
    ]);
    let mut harness = create_harness(app);
    harness.run_steps(4);

    // Idle (pointer parked): no message-card Copy controls.
    assert_eq!(
        harness.query_all_by_label("Copy").count(),
        0,
        "message-card Copy should be hidden until hovered"
    );
    // Hover the first message's role row: its Copy control appears.
    let role = harness.query_by_label("assistant").expect("role label");
    harness.hover_at(role.rect().center());
    harness.run_steps(2);
    assert!(
        harness.query_all_by_label("Copy").next().is_some(),
        "message-card Copy should appear while the row is hovered"
    );
}

#[test]
fn smoke_message_wraps_at_available_width_and_does_not_clip() {
    // Regression (2026-11-21 user report): message text wrapped at a width
    // narrower than the visible area and the wrap did not track side-panel
    // width. The message group collapsed to its content width; it now fills the
    // pane (`set_min_width(available_width())`), so long tokens wrap at the
    // true available width and no row extends past its clip rect.
    let mut runs = Vec::new();
    for (panels_closed, width) in [(false, 900.0), (true, 900.0), (false, 1200.0)] {
        let (dir, mut app) = test_app();
        for content in [
            "a".repeat(200),
            format!("inline `{}` end", "b".repeat(120)),
            format!("```rust\n{}\n```", "c".repeat(120)),
        ] {
            app.messages.push(super::Message {
                role: "assistant".to_string(),
                content,
                reasoning: None,
                tool_calls: Vec::new(),
            });
        }
        app.visible = app.messages.len();
        if panels_closed {
            app.panel_visibility.workspace = false;
            app.panel_visibility.sessions = false;
            app.panel_visibility.skills = false;
            app.panel_visibility.automations = false;
            app.panel_visibility.scratchpad = false;
        }
        let mut harness = egui_kittest::Harness::builder()
            .with_size(eframe::egui::vec2(width, 700.0))
            .with_context_setup(|ctx| {
                super::install_fonts(ctx, &[], None);
                ctx.set_missing_glyph_policy(eframe::egui::MissingGlyphPolicy::Tofu);
            })
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .build_ui_state(|ui, app: &mut super::LitheApp| app.ui_body(ui), app);
        harness.run_steps(8);
        let shapes = harness.output().shapes.clone();
        runs.push((dir, shapes));
    }

    let default_shapes = &runs[0].1;
    let closed_shapes = &runs[1].1;
    let wide_shapes = &runs[2].1;

    let mut default_galley_w = f32::MIN;
    let mut closed_galley_w = f32::MIN;
    let mut wide_galley_w = f32::MIN;
    for (shapes, probe) in [
        (default_shapes.as_slice(), 0),
        (closed_shapes.as_slice(), 1),
        (wide_shapes.as_slice(), 2),
    ] {
        for s in shapes {
            if let eframe::egui::epaint::Shape::Text(t) = &s.shape {
                let n = t.galley.text().chars().count();
                if n < 100 {
                    continue;
                }
                let max_row_right = t
                    .galley
                    .rows
                    .iter()
                    .map(|r| r.rect().max.x)
                    .fold(f32::MIN, f32::max);
                let rightmost = t.pos.x + max_row_right;
                assert!(
                    rightmost <= s.clip_rect.max.x + 0.5,
                    "text row extends past clip right edge: rightmost={rightmost} clip={:?}",
                    s.clip_rect
                );
                if t.galley.text().starts_with('a') {
                    // Galley-local width is the wrap width; it must be near the
                    // pane width (not collapsed to content) and must grow when
                    // side panels are closed (the wrap tracks pane width).
                    match probe {
                        0 => default_galley_w = max_row_right,
                        1 => closed_galley_w = max_row_right,
                        _ => wide_galley_w = max_row_right,
                    }
                }
            }
        }
    }

    assert!(
        default_galley_w > 500.0,
        "paragraph should wrap near the pane width, got {default_galley_w}"
    );
    assert!(
        closed_galley_w > default_galley_w + 200.0,
        "wrap should track available width: default={default_galley_w} closed={closed_galley_w}"
    );
    // A wider window must widen the wrap even with the same side panels open
    // (proxy for the user's panel-resize report).
    assert!(
        wide_galley_w > default_galley_w + 200.0,
        "wrap should track window width: default={default_galley_w} wide={wide_galley_w}"
    );
}

#[test]
fn smoke_list_item_wraps_at_pane_width_and_does_not_widen_scroll() {
    // Regression (2026-11-21 user report): long markdown bullet-list items were
    // rendered with `ui.label` inside `ui.horizontal`, which never wraps, so a
    // long item kept its full natural width (up to ~3300px). That widened the
    // message group and therefore the whole scroll content (the ScrollArea
    // keeps horizontal auto-shrink disabled), clipping everything to its right
    // and pushing the chat input off-window. Items must wrap at the pane width.
    let item = |n: usize| format!("- {}", "word ".repeat(n));
    let (_dir, app) = test_app_with_messages(vec![
        super::Message {
            role:       "assistant".to_string(),
            content:    item(120),
            reasoning:  None,
            tool_calls: Vec::new(),
        },
        super::Message {
            role:       "assistant".to_string(),
            content:    format!(
                "- `{}` and `{}` and {} ",
                "a".repeat(80),
                "b".repeat(80),
                "c".repeat(200)
            ),
            reasoning:  None,
            tool_calls: Vec::new(),
        },
    ]);
    let (content, inner) = msg_scroll_geometry(app);
    // Tolerate small layout residuals (~10px bullet offset / galley rounding);
    // the regression this guards is the unbroken ~1000s-px widening.
    assert!(
        content <= inner + 32.0,
        "list-item text should wrap at the pane width, scroll content {content}px exceeds \
         viewport {inner}px"
    );
}

#[test]
fn smoke_tool_call_snippet_does_not_widen_scroll() {
    // The tool-call section renders long `arguments`/`result` JSON; a long
    // unbroken JSON value must not widen the message-list scroll content.
    let long_args = format!("{{\"path\":\"{}\"}}", "x".repeat(300));
    let (_dir, app) = test_app_with_messages(vec![super::Message {
        role:       "assistant".to_string(),
        content:    String::new(),
        reasoning:  None,
        tool_calls: vec![serde_json::json!({
            "id": "t1",
            "function": { "name": "read_file", "arguments": long_args },
            "result": format!("file contents {}", "y".repeat(300)),
        })],
    }]);
    let (content, inner) = msg_scroll_geometry(app);
    assert!(
        content <= inner + 32.0,
        "tool-call snippet should wrap, scroll content {content}px exceeds viewport {inner}px"
    );
}

#[test]
fn smoke_tool_result_expand_collapse_toggles_full_text() {
    // 48.4.2: a tool result longer than the snippet budget shows a "Show
    // more" toggle; expanding reveals the full text and offers "Show less".
    let long_result = format!("file contents {}", "z".repeat(400));
    let tail = "z".repeat(200);
    let (_dir, mut app) = test_app_with_messages(vec![super::Message {
        role:       "assistant".to_string(),
        content:    String::new(),
        reasoning:  None,
        tool_calls: vec![serde_json::json!({
            "id": "t1",
            "function": { "name": "read_file", "arguments": "{}" },
            "result": long_result,
        })],
    }]);
    app.show_tool_calls = true;
    let mut harness = create_harness(app);
    harness.run_steps(6);

    // The tool section starts collapsed; open it to expose the snippet.
    harness
        .query_by_label("Tools (1)")
        .expect("tools header")
        .click();
    harness.run_steps(2);

    // Snippet only: the tail is absent and Show more is available.
    let has_tail = |h: &egui_kittest::Harness<'static, super::LitheApp>| {
        h.query_all_by(|n| n.value().is_some_and(|v| v.contains(&tail)))
            .next()
            .is_some()
    };
    assert!(
        !has_tail(&harness),
        "long result must be truncated to a snippet"
    );
    harness
        .query_by_label("Show more")
        .expect("show more button")
        .click_accesskit();
    harness.run_steps(4);

    assert!(
        has_tail(&harness),
        "expand must reveal the full tool result"
    );
    let show_less = harness
        .query_by_label("Show less")
        .expect("show less button");
    show_less.click_accesskit();
    harness.run_steps(4);

    assert!(!has_tail(&harness), "collapse must restore the snippet");
    harness
        .query_by_label("Show more")
        .expect("show more button returns");
}
