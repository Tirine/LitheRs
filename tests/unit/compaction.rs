use {super::*, serde_json::json};

fn msg(role: &str, content: &str) -> Value {
    json!({"role": role, "content": content})
}

/// Drain the plan's history exactly like the runner does, with a fixed
/// budget, and return the chunks in order.
fn drain_chunks(plan: &mut CompactionPlan, budget: u64) -> Vec<Vec<Value>> {
    let mut out = Vec::new();
    while !plan.history.is_empty() {
        match cut_first_chunk(&mut plan.history, budget) {
            Some(chunk) => out.push(chunk),
            None => break,
        }
    }
    out
}

#[test]
fn plan_preserves_head_and_small_history_in_tail() {
    let messages = vec![
        msg("system", "You are a helpful assistant."),
        msg("developer", "Be concise."),
        msg("user", "Hello"),
        msg("assistant", "Hi there!"),
        msg("user", "What is two plus two?"),
    ];
    let plan = plan_compaction(&messages, 1000, 0);

    assert_eq!(plan.head.len(), 2);
    assert!(plan.history.is_empty());
    assert_eq!(plan.tail.len(), 3);
    assert_eq!(plan.tail[0]["role"], "user");
    assert_eq!(plan.tail[2]["role"], "user");
}

#[test]
fn plan_keeps_tool_exchange_intact_in_tail() {
    let messages = vec![
        msg("user", &"x".repeat(10_000)),
        json!({
            "role": "assistant",
            "content": null,
            "tool_calls": [{"id": "t1", "type": "function", "function": {"name": "f", "arguments": "{}"}}]
        }),
        json!({"role": "tool", "tool_call_id": "t1", "content": "42"}),
        msg("user", "Thanks!"),
    ];
    let mut plan = plan_compaction(&messages, 1000, 0);

    // The final exchange (assistant tool call + tool result + user close) must
    // survive verbatim; only the huge opening message is chunked.
    let roles: Vec<&str> = plan.tail.iter().map(|m| m["role"].as_str().unwrap()).collect();
    assert_eq!(roles, vec!["assistant", "tool", "user"]);
    let chunks = drain_chunks(&mut plan, 4000);
    assert_eq!(chunks.len(), 1);
    assert_eq!(chunks[0].len(), 1);
    assert_eq!(chunks[0][0]["role"], "user");
}

#[test]
fn plan_caps_tail_when_response_window_is_large() {
    // A huge response window (240k → 60k quarter) must not swallow the whole
    // history: the tail is capped at TAIL_BUDGET_CAP, so the older messages
    // become chunks.
    let messages: Vec<Value> = (0..60)
        .map(|i| msg("user", &("m".repeat(2000) + &i.to_string())))
        .collect();
    let mut plan = plan_compaction(&messages, 240_000, 0);

    let tail_cost: u64 = plan.tail.iter().map(tokens_of_message).sum();
    assert!(tail_cost <= 8192, "tail cost {tail_cost} exceeds cap");
    let chunks = drain_chunks(&mut plan, 7000);
    assert!(!chunks.is_empty(), "expected chunks to be formed");

    let mut rebuilt = plan.head.clone();
    for chunk in &chunks {
        rebuilt.extend(chunk.iter().cloned());
    }
    rebuilt.extend(plan.tail);
    assert_eq!(rebuilt, messages);
}

#[test]
fn plan_chunks_fit_budget_and_cover_all_messages() {
    let mut messages = vec![msg("system", "sys")];
    for i in 0..10 {
        messages.push(msg("user", &("m".repeat(800) + &i.to_string())));
    }
    let mut plan = plan_compaction(&messages, 1000, 0);

    // Every chunk fits the compactor budget.
    let chunks = drain_chunks(&mut plan, 1000);
    for chunk in &chunks {
        let cost: u64 = chunk.iter().map(tokens_of_message).sum();
        assert!(cost <= 1000, "chunk cost {cost} > 1000");
    }

    // head + chunks + tail re-assemble the original conversation.
    let mut rebuilt = plan.head.clone();
    for chunk in &chunks {
        rebuilt.extend(chunk.iter().cloned());
    }
    rebuilt.extend(plan.tail);
    assert_eq!(rebuilt, messages);
}

#[test]
fn cut_first_chunk_respects_budget_and_message_boundaries() {
    // Each message is ~100 tokens; a budget of 150 fits exactly one.
    let messages = vec![msg("user", &"a".repeat(400)), msg("user", &"b".repeat(400))];
    let mut history = messages.clone();

    let chunk = cut_first_chunk(&mut history, 150).unwrap();
    assert_eq!(chunk.len(), 1);
    assert_eq!(chunk[0]["content"], messages[0]["content"]);
    assert_eq!(history.len(), 1);
    assert_eq!(history[0]["content"], messages[1]["content"]);
}

#[test]
fn plan_compaction_goal_respects_tail_turns_and_goal_budget() {
    let messages = vec![
        msg("system", "You are an AI assistant."),
        msg("user", "Message 1"),
        msg("assistant", "Response 1"),
        msg("user", "Message 2"),
        msg("assistant", "Response 2"),
        msg("user", "Message 3"),
        msg("assistant", "Response 3"),
    ];
    // Request tail of 1 turn (last user + assistant pair)
    let plan = plan_compaction_goal(&messages, 1000, 1, Some(500));
    assert_eq!(plan.head.len(), 1);
    assert_eq!(plan.head[0]["role"], "system");
    // tail should have recent 1 turn (Message 3, Response 3)
    assert_eq!(plan.tail.len(), 2);
    assert_eq!(plan.tail[0]["content"], "Message 3");
    assert_eq!(plan.tail[1]["content"], "Response 3");
    // history should carry the older turns (Message 1, Response 1, Message 2, Response 2)
    assert_eq!(plan.history.len(), 4);
}
#[test]
fn cut_first_chunk_splits_oversized_message_into_budgeted_pieces() {
    // fit the budget; the remaining pieces stay queued in history.
    let mut history = vec![msg("user", &"x".repeat(10_000)), msg("user", "end")];

    let chunk = cut_first_chunk(&mut history, 1000).unwrap();
    assert_eq!(chunk.len(), 1);
    assert!(chunk[0]["content"].as_str().unwrap().len() <= 4000);
    assert!(!history.is_empty());

    // Draining the rest yields only budget-fitting chunks and conserves the
    // original text exactly.
    let mut all = chunk;
    while !history.is_empty() {
        all.extend(cut_first_chunk(&mut history, 1000).unwrap());
    }
    let joined: String = all.iter().map(|m| m["content"].as_str().unwrap()).collect();
    assert_eq!(joined, format!("{}end", "x".repeat(10_000)));
    for m in &all {
        let cost = tokens_of_message(m);
        assert!(cost <= 1000, "piece cost {cost} > 1000");
    }
}

#[test]
fn split_message_splits_array_content_across_budgeted_pieces() {
    let content = json!([
        {"type": "text", "text": "a".repeat(4000)},
        {"type": "text", "text": "b".repeat(3000)},
        {"type": "image_url", "image_url": {"url": "x"}},
        {"type": "text", "text": "c".repeat(100)},
    ]);
    let pieces = split_message(json!({"role": "user", "content": content}), 1000);

    assert!(pieces.len() >= 2);
    let mut text = String::new();
    let mut total_parts = 0usize;
    for piece in &pieces {
        let cost = tokens_of_message(piece);
        assert!(cost <= 1000, "piece cost {cost} > 1000");
        let parts = piece["content"].as_array().unwrap();
        total_parts += parts.len();
        for part in parts {
            if let Some(t) = part.get("text").and_then(|v| v.as_str()) {
                text.push_str(t);
            }
        }
    }
    assert_eq!(total_parts, 4);
    assert_eq!(text, format!("{}{}{}", "a".repeat(4000), "b".repeat(3000), "c".repeat(100)));
}

#[test]
fn split_message_keeps_role_and_tool_fields_on_every_piece() {
    let pieces = split_message(
        json!({"role": "tool", "tool_call_id": "t1", "content": "y".repeat(10_000)}),
        1000,
    );

    assert!(pieces.len() >= 3);
    let joined: String = pieces.iter().map(|p| p["content"].as_str().unwrap()).collect();
    assert_eq!(joined, "y".repeat(10_000));
    for piece in &pieces {
        assert_eq!(piece["role"], "tool");
        assert_eq!(piece["tool_call_id"], "t1");
        assert!(tokens_of_message(piece) <= 1000);
    }
}

#[test]
fn cut_first_chunk_returns_none_on_empty_history() {
    let mut history: Vec<Value> = Vec::new();
    assert!(cut_first_chunk(&mut history, 1000).is_none());
}

#[test]
fn sanitize_strips_tool_calls_and_elides_tool_messages() {
    let chunk = vec![
        msg("user", "keep me"),
        json!({
            "role": "assistant",
            "content": null,
            "tool_calls": [json!({"id": "t1", "type": "function",
                "function": {"name": "bash", "arguments": "ls"}})],
            "thought_signature": "sig",
            "cot_id": "cot-1"
        }),
        json!({"role": "tool", "tool_call_id": "t1", "content": "huge output"}),
        msg("assistant", "done"),
    ];
    let out = sanitize_chunk_messages(&chunk, crate::config::TOOL_ELISION_PLACEHOLDER, false);

    assert_eq!(out[0], chunk[0]);
    // Assistant keeps role/content but loses every other field.
    assert_eq!(out[1]["role"], "assistant");
    assert_eq!(out[1]["content"], "");
    assert!(out[1].get("tool_calls").is_none());
    assert!(out[1].get("thought_signature").is_none());
    assert!(out[1].get("cot_id").is_none());
    assert_eq!(out[1].as_object().unwrap().len(), 2);
    // Tool messages become user stubs, eliding the payload.
    assert_eq!(out[2]["role"], "user");
    assert!(out[2].get("tool_call_id").is_none());
    let content = out[2]["content"].as_str().unwrap();
    assert!(content.contains("elided") || content.contains("omitted"));
    assert_eq!(out[3], chunk[3]);
}

#[test]
fn sanitize_flattens_array_part_content_and_drops_empty() {
    let chunk = vec![
        json!({
            "role": "assistant",
            "content": [
                {"type": "text", "text": "part one "},
                {"type": "thinking", "text": "not kept"},
                {"type": "text", "text": "part two"},
            ]
        }),
        json!({"role": "assistant", "content": []}),
        json!({"role": "assistant", "content": [{"type": "image_url", "image_url": {"url": "x"}}]}),
    ];
    let out = sanitize_chunk_messages(&chunk, crate::config::TOOL_ELISION_PLACEHOLDER, false);
    // Mirrors the counter in `estimate_conversation_tokens`: any part with a
    // `text` key contributes, regardless of its `type`.
    assert_eq!(out[0]["content"], "part one not keptpart two");
    assert_eq!(out[1]["content"], "");
    assert_eq!(out[2]["content"], "");
    for m in &out {
        assert_eq!(m.as_object().unwrap().len(), 2);
    }
}

#[test]
fn sanitize_keeps_tool_payloads_when_flag_set() {
    let chunk = vec![
        json!({
            "role": "assistant",
            "content": null,
            "tool_calls": [json!({"id": "t1", "type": "function",
                "function": {"name": "bash", "arguments": "ls"}})],
        }),
        json!({"role": "tool", "tool_call_id": "t1", "content": "huge output"}),
        json!({
            "role": "tool",
            "tool_call_id": "t2",
            "content": [
                {"type": "text", "text": "part one "},
                {"type": "text", "text": "part two"},
            ]
        }),
        json!({"role": "tool", "tool_call_id": "t3", "content": ""}),
    ];
    let out = sanitize_chunk_messages(&chunk, crate::config::TOOL_ELISION_PLACEHOLDER, true);

    // Assistant tool machinery is still stripped.
    assert_eq!(out[0]["role"], "assistant");
    assert!(out[0].get("tool_calls").is_none());
    assert_eq!(out[0].as_object().unwrap().len(), 2);
    // Tool payloads survive as user text instead of the elision placeholder.
    assert_eq!(out[1]["role"], "user");
    assert!(out[1].get("tool_call_id").is_none());
    assert_eq!(out[1]["content"], "huge output");
    // Array parts flatten to text, mirroring assistant content handling.
    assert_eq!(out[2]["content"], "part one part two");
    // Empty payloads still fall back to the placeholder.
    assert_eq!(out[3]["role"], "user");
    assert_eq!(out[3]["content"], crate::config::TOOL_ELISION_PLACEHOLDER);
}

#[test]
fn plan_breaks_tail_at_tool_boundary_when_assistant_does_not_fit() {
    // The assistant's tool-call message is too large for the tail budget;
    // the tail must still include it (and never start with an orphaned tool
    // message whose assistant was trimmed away).
    let messages = vec![
        msg("user", &"x".repeat(10_000)),
        json!({
            "role": "assistant",
            "content": "a".repeat(3_000),
            "tool_calls": [{"id": "t1", "type": "function", "function": {"name": "f", "arguments": "{}"}}]
        }),
        json!({"role": "tool", "tool_call_id": "t1", "content": "42"}),
        msg("user", "Thanks!"),
    ];
    let plan = plan_compaction(&messages, 2000, 0);

    assert_eq!(plan.tail[0]["role"], "assistant");
    let roles: Vec<&str> = plan.tail.iter().map(|m| m["role"].as_str().unwrap()).collect();
    assert_eq!(roles, vec!["assistant", "tool", "user"]);
}

#[test]
fn plan_turn_window_keeps_recent_turns_and_summarizes_rest() {
    // 12 turns of user/assistant pairs after a system prompt; window of 4.
    let mut messages = vec![msg("system", "sys")];
    for i in 0..12 {
        messages.push(msg("user", &format!("q{i}")));
        messages.push(msg("assistant", &format!("a{i}")));
    }
    let plan = plan_compaction(&messages, 100_000, 4);

    assert_eq!(plan.head.len(), 1); // system preserved verbatim
    assert_eq!(plan.history.len(), 16); // older 8 turns summarized
    assert_eq!(plan.tail.len(), 8); // recent 4 turns kept verbatim
    assert_eq!(plan.tail[0]["content"], "q8");
    assert_eq!(plan.tail[7]["content"], "a11");
}

#[test]
fn plan_turn_window_keeps_tool_exchange_intact() {
    let messages = vec![
        msg("system", "sys"),
        msg("user", "u0"), msg("assistant", "a0"),
        msg("user", "tool now"),
        json!({
            "role": "assistant",
            "content": null,
            "tool_calls": [{"id": "t1", "type": "function",
                             "function": {"name": "f", "arguments": "{}"}}]
        }),
        json!({"role": "tool", "tool_call_id": "t1", "content": "42"}),
        msg("user", "thanks"),
        msg("assistant", "welcome"),
    ];
    let plan = plan_compaction(&messages, 100_000, 2);

    assert_eq!(plan.head.len(), 1);
    assert_eq!(plan.history.len(), 2); // u0/a0 summarized
    let roles: Vec<&str> = plan.tail.iter().map(|m| m["role"].as_str().unwrap()).collect();
    assert_eq!(roles, vec!["user", "assistant", "tool", "user", "assistant"]);
}

#[test]
fn plan_empty_history_yields_empty_plan() {
    let plan = plan_compaction(&[], 1000, 0);
    assert!(plan.head.is_empty());
    assert!(plan.history.is_empty());
    assert!(plan.tail.is_empty());
}

#[test]
fn plan_turn_window_larger_than_history_keeps_everything() {
    let mut messages = vec![msg("system", "sys")];
    for i in 0..3 {
        messages.push(msg("user", &format!("q{i}")));
        messages.push(msg("assistant", &format!("a{i}")));
    }
    let plan = plan_compaction(&messages, 100_000, 10);

    assert_eq!(plan.head.len(), 1);
    assert!(plan.history.is_empty());
    assert_eq!(plan.tail.len(), 6); // all 3 turns kept verbatim
}

#[test]
fn plan_turn_window_caps_oversized_message_in_history() {
    // A single oversized user message inside the turn window must still fall to
    // history when it alone exceeds the tail token budget, rather than being
    // preserved verbatim regardless of budget (R6).
    let messages = vec![
        msg("system", "sys"),
        msg("user", &"x".repeat(40_000)), // ~10k tokens > tail budget
        msg("assistant", "ok"),
        msg("user", "next"),
        msg("assistant", "done"),
    ];
    // response_budget 32768 -> tail_budget 8192.
    let plan = plan_compaction(&messages, 32_768, 4);

    assert_eq!(plan.head.len(), 1);
    // The oversized user message is chunked, not kept verbatim.
    assert_eq!(plan.history.len(), 1);
    assert_eq!(plan.history[0]["content"], "x".repeat(40_000));
    assert_eq!(plan.tail.len(), 3); // final assistant/user/assistant exchange
    assert_eq!(plan.tail[0]["role"], "assistant");
}

#[test]
fn plan_forced_user_pull_does_not_consume_turn_slot() {
    // A user message sitting between an assistant tool-call message and its
    // tool result (a forced pull needed to keep the exchange intact) must not
    // consume a turn slot; otherwise a multi-turn forced pull could inflate
    // the retained window past `window_size_turns` (R7).
    let messages = vec![
        msg("system", "sys"),
        msg("user", "u0"),
        msg("assistant", "a0"),
        msg("user", "tool now"),
        json!({
            "role": "assistant",
            "content": null,
            "tool_calls": [{"id": "t1", "type": "function",
                             "function": {"name": "f", "arguments": "{}"}}]
        }),
        msg("user", "interjection"),
        json!({"role": "tool", "tool_call_id": "t1", "content": "42"}),
        msg("assistant", "welcome"),
    ];
    let plan = plan_compaction(&messages, 100_000, 2);

    assert_eq!(plan.head.len(), 1);
    // All seven non-head messages are retained: the two real turns
    // (u0/a0, tool now/welcome) plus the forced tool-exchange pull.
    assert!(plan.history.is_empty());
    let roles: Vec<&str> = plan.tail.iter().map(|m| m["role"].as_str().unwrap()).collect();
    assert_eq!(
        roles,
        vec!["user", "assistant", "user", "assistant", "user", "tool", "assistant"]
    );
}

#[test]
fn plan_recompaction_stability_keeps_summary_verbatim() {
    // Simulate one compaction round the way `compact_history` rebuilds: head +
    // summary user message + tail. Planning the rebuilt conversation again must
    // reproduce it exactly: the summary survives verbatim and nothing is lost
    // or duplicated (R10).
    let mut messages = vec![msg("system", "sys")];
    for i in 0..8 {
        messages.push(msg("user", &format!("q{i}")));
        messages.push(msg("assistant", &format!("a{i}")));
    }
    let plan = plan_compaction(&messages, 100_000, 4);
    let mut rebuilt = plan.head.clone();
    rebuilt.push(msg("user", "SUMMARY OF EARLIER MESSAGES"));
    rebuilt.extend(plan.tail);

    // Window 10 >= non-head count (9): the summary and every retained message
    // fall inside it, so the second plan must be a stable no-op.
    let plan2 = plan_compaction(&rebuilt, 100_000, 10);
    assert!(plan2.history.is_empty());
    let mut rebuilt2 = plan2.head.clone();
    rebuilt2.extend(plan2.tail);
    assert_eq!(rebuilt2, rebuilt);
    assert_eq!(
        rebuilt2
            .iter()
            .filter(|m| m["content"] == "SUMMARY OF EARLIER MESSAGES")
            .count(),
        1
    );
}
