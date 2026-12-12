#[test]
fn line_start_byte_index_finds_line_boundaries() {
    assert_eq!(super::line_start_byte_index("a\nb\nc", 1), 0);
    assert_eq!(super::line_start_byte_index("a\nb\nc", 2), 2);
    assert_eq!(super::line_start_byte_index("a\nb\nc", 3), 4);
    // Past the last line clamps to the end.
    assert_eq!(super::line_start_byte_index("a\nb\nc", 9), 5);
    // Multibyte content: index is a byte offset, never splitting a scalar.
    assert_eq!(super::line_start_byte_index("é\nha", 2), 3);
}

#[test]
fn truncate_short_string_is_unchanged() {
    assert_eq!(truncate_chars("hello", 10), "hello");
}

#[test]
fn truncate_long_string_is_capped_at_max_chars() {
    let long = "x".repeat(1000);
    let cut = truncate_chars(&long, TOOL_RESULT_SNIPPET_LEN);
    assert_eq!(cut.chars().count(), TOOL_RESULT_SNIPPET_LEN);
}

#[test]
fn truncate_never_splits_a_multibyte_scalar() {
    // "é" is two bytes; cutting at a char boundary must not split it.
    let cut = truncate_chars("ééé", 2);
    assert_eq!(cut, "éé");
    assert_eq!(cut.len(), 4);
}

#[test]
fn build_tool_step_caps_stored_result_length() {
    let long = "z".repeat(10_000);
    let step = build_tool_step("call_1", "read_file", &json!({ "path": "a.rs" }), &long);
    assert_eq!(step["id"], "call_1");
    assert_eq!(step["function"]["name"], "read_file");
    assert_eq!(step["function"]["arguments"], r#"{"path":"a.rs"}"#);
    let result = step["result"].as_str().unwrap();
    assert_eq!(result.chars().count(), MAX_STORED_TOOL_RESULT_LEN);
}

#[test]
fn build_tool_step_preserves_short_results() {
    let step = build_tool_step("call_2", "search", &json!([1]), "done");
    assert_eq!(step["id"], "call_2");
    assert_eq!(step["result"], "done");
}

#[test]
fn find_file_references_finds_existing_relative_file_with_line() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(root.join("main.rs"), "// hi").unwrap();
    let refs = super::find_file_references("check main.rs:12 please", root);
    assert_eq!(refs.len(), 1);
    assert_eq!(refs[0].path, "main.rs");
    assert_eq!(refs[0].line, Some(12));
}

#[test]
fn find_file_references_finds_nested_and_absolute_paths() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("src/lib.rs"), "").unwrap();
    let abs = root.join("src/lib.rs");
    std::fs::write(&abs, "").unwrap();
    let text = format!("see src/lib.rs:3 and {}", abs.display());
    let refs = super::find_file_references(&text, root);
    assert_eq!(refs.len(), 2);
    assert_eq!(refs[0].path, "src/lib.rs");
    assert_eq!(refs[0].line, Some(3));
    assert_eq!(refs[1].path, abs.to_string_lossy());
    assert_eq!(refs[1].line, None);
}

#[test]
fn find_file_references_skips_missing_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let refs = super::find_file_references("nope.rs:3 and also.txt", root);
    assert!(refs.is_empty());
}

#[test]
fn find_file_references_returns_empty_for_plain_text() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(root.join("a.rs"), "").unwrap();
    let refs = super::find_file_references("no references here", root);
    assert!(refs.is_empty());
}

#[test]
fn reasoning_summary_keeps_short_text_unchanged() {
    assert_eq!(super::reasoning_summary("step-by-step"), "step-by-step");
}

#[test]
fn reasoning_summary_truncates_long_text_with_ellipsis() {
    let long = "x".repeat(crate::util::REASONING_SUMMARY_LEN + 10);
    let summary = super::reasoning_summary(&long);
    assert!(summary.ends_with('…'), "expected ellipsis suffix");
    assert_eq!(
        summary.chars().count(),
        crate::util::REASONING_SUMMARY_LEN + 1
    );
}

#[test]
fn autofill_datetime_inserts_separator_after_complete_segments() {
    // Typing "2026" completes the year segment: the '-' must appear next.
    assert_eq!(super::autofill_datetime_separators("2026"), "2026-");
    // "2026-01" completes month: '-' again.
    assert_eq!(super::autofill_datetime_separators("2026-01"), "2026-01-");
    // "2026-12-31" completes day: 'T'.
    assert_eq!(
        super::autofill_datetime_separators("2026-12-31"),
        "2026-12-31T"
    );
    // Hour and minute segments: ':' after each.
    assert_eq!(
        super::autofill_datetime_separators("2026-12-31T10"),
        "2026-12-31T10:"
    );
    assert_eq!(
        super::autofill_datetime_separators("2026-12-31T10:30"),
        "2026-12-31T10:30:"
    );
}

#[test]
fn autofill_datetime_leaves_complete_or_partial_input_unchanged() {
    // A full valid string is left alone.
    assert_eq!(
        super::autofill_datetime_separators("2026-12-31T10:30:45Z"),
        "2026-12-31T10:30:45Z"
    );
    // Mid-segment lengths are not boundaries.
    assert_eq!(
        super::autofill_datetime_separators("2026-12-31T10:30:"),
        "2026-12-31T10:30:"
    );
    assert_eq!(super::autofill_datetime_separators("2026-1"), "2026-1");
    // Deleting a separator never forces it back.
    assert_eq!(
        super::autofill_datetime_separators("2026-12-31T10:"),
        "2026-12-31T10:"
    );
}

#[test]
fn panel_max_width_reserves_a_floor_per_other_window() {
    // 900px window, 5 reserved slots (central + 4 sibling panels): 5 floors.
    assert_eq!(
        super::panel_max_width(900.0, 5),
        900.0 - 5.0 * super::MIN_PANEL_SIZE
    );
    // One panel + central: one floor.
    assert_eq!(
        super::panel_max_width(900.0, 1),
        900.0 - super::MIN_PANEL_SIZE
    );
}

#[test]
fn panel_max_width_never_drops_below_the_floor() {
    // Even a tiny window leaves at least the floor for a panel.
    assert_eq!(super::panel_max_width(20.0, 8), super::MIN_PANEL_SIZE);
    assert_eq!(super::panel_max_width(0.0, 1), super::MIN_PANEL_SIZE);
}

#[test]
fn chat_input_hint_omits_queue_when_none_queued() {
    assert_eq!(
        chat_input_hint(0),
        "Type a message… (Enter send, Alt+Enter steer, Shift+Enter newline)"
    );
}

#[test]
fn chat_input_hint_includes_queue_count_when_waiting() {
    let hint = chat_input_hint(3);
    assert!(
        hint.contains("3 queued"),
        "hint should mention the queue, got {hint:?}"
    );
}

#[test]
fn test_timeline_ring_buffer_retention() {
    let mut ring: lithe_rs::utils::ring_buffer::RingBuffer<usize, 4> = lithe_rs::utils::ring_buffer::RingBuffer::new();
    for i in 0..10 {
        ring.push_overwrite(i);
    }
    assert_eq!(ring.len(), 4);
    let collected: Vec<usize> = ring.iter().copied().collect();
    assert_eq!(collected, vec![6, 7, 8, 9]);
}
