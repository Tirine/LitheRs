use {super::*, serde_json::json};

fn msg(role: &str, content: &str) -> Value {
    json!({"role": role, "content": content})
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
    let plan = plan_compaction(&messages, 1000, 1000);

    assert_eq!(plan.head.len(), 2);
    assert!(plan.chunks.is_empty());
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
    let plan = plan_compaction(&messages, 1000, 4000);

    // The final exchange (assistant tool call + tool result + user close) must
    // survive verbatim; only the huge opening message is chunked.
    let roles: Vec<&str> = plan.tail.iter().map(|m| m["role"].as_str().unwrap()).collect();
    assert_eq!(roles, vec!["assistant", "tool", "user"]);
    assert_eq!(plan.chunks.len(), 1);
    assert_eq!(plan.chunks[0].len(), 1);
    assert_eq!(plan.chunks[0][0]["role"], "user");
}

#[test]
fn plan_chunks_fit_budget_and_cover_all_messages() {
    let mut messages = vec![msg("system", "sys")];
    for i in 0..10 {
        messages.push(msg("user", &("m".repeat(800) + &i.to_string())));
    }
    let plan = plan_compaction(&messages, 1000, 1000);

    // Every chunk fits the compactor budget.
    for chunk in &plan.chunks {
        let cost: u64 = chunk.iter().map(tokens_of_message).sum();
        assert!(cost <= 1000, "chunk cost {cost} > 1000");
    }

    // head + chunks + tail re-assemble the original conversation.
    let mut rebuilt = plan.head.clone();
    for chunk in &plan.chunks {
        rebuilt.extend(chunk.iter().cloned());
    }
    rebuilt.extend(plan.tail);
    assert_eq!(rebuilt, messages);
}
