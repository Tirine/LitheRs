use {
    super::{MAX_STORED_TOOL_RESULT_LEN, TOOL_RESULT_SNIPPET_LEN, build_tool_step, truncate_chars},
    serde_json::json,
};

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
    let step = build_tool_step("read_file", &json!({ "path": "a.rs" }), &long);
    assert_eq!(step["function"]["name"], "read_file");
    assert_eq!(step["function"]["arguments"], r#"{"path":"a.rs"}"#);
    let result = step["result"].as_str().unwrap();
    assert_eq!(result.chars().count(), MAX_STORED_TOOL_RESULT_LEN);
}

#[test]
fn build_tool_step_preserves_short_results() {
    let step = build_tool_step("search", &json!([1]), "done");
    assert_eq!(step["result"], "done");
}
