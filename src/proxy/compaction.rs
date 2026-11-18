use {
    super::*,
    crate::{
        proxy::limits::{extract_error_message, limit_reset_time, usage_tokens},
        router::{COMPACTOR_OUTPUT_RESERVE, DEFAULT_COMPACTOR_BUDGET, RouteError},
    },
};

/// Share of the compactor budget reserved for the preserved tail.
const TAIL_BUDGET_FRACTION: u64 = 4;
/// Upper bound (tokens) on the preserved tail regardless of the response
/// model's window. Without this, a large-context response model's quarter
/// window swallows the whole history and nothing gets summarized.
const TAIL_BUDGET_CAP: u64 = 8192;

/// Instruction prepended to each summarization request.
const SUMMARIZE_INSTRUCTION: &str = "Summarize the conversation above concisely, retaining names, \
                                     facts, decisions, and unresolved questions. Output only the \
                                     summary.";

/// Token estimate for one message value (mirrors `estimate_tokens` in mod.rs).
fn tokens_of_message(msg: &Value) -> u64 {
    let mut chars = 0usize;
    if let Some(content) = msg.get("content") {
        match content {
            Value::String(s) => chars += s.len(),
            Value::Array(parts) => {
                for part in parts {
                    if let Some(t) = part.get("text").and_then(|t| t.as_str()) {
                        chars += t.len();
                    }
                }
            },
            _ => {},
        }
    }
    chars as u64 / 4
}

/// A plan for compacting one history: head (system/developer) preserved
/// verbatim, older messages awaiting summarization, and recent complete
/// exchanges (including tool-call/result pairs) preserved at the tail.
#[derive(Debug)]
pub(super) struct CompactionPlan {
    pub(super) head:    Vec<Value>,
    pub(super) history: Vec<Value>,
    pub(super) tail:    Vec<Value>,
}

/// Walk the tail backwards from the end, keeping complete exchanges intact:
/// when a `tool` message is kept, its preceding assistant `tool_calls`
/// message must be kept too (tracked via `needed_ids`).
fn collect_tail(history: &[Value], tail_budget: u64) -> Vec<Value> {
    // `pending` holds tool-result ids already kept in the tail whose matching
    // assistant `tool_calls` message has not been reached yet. While pending
    // is non-empty the walk must continue (ignoring budget) until the
    // exchange is complete; otherwise the tail would start with an orphaned
    // tool result that providers reject.
    let mut pending: std::collections::HashSet<String> = Default::default();
    let mut tail_cost: u64 = 0;
    let mut tail: Vec<Value> = Vec::new();
    for msg in history.iter().rev() {
        let role = msg.get("role").and_then(|r| r.as_str());
        let cost = tokens_of_message(msg);
        let fits = tail_cost.saturating_add(cost) <= tail_budget;

        match role {
            Some("tool") => {
                let id = msg.get("tool_call_id").and_then(|v| v.as_str());
                if !fits && pending.is_empty() {
                    break;
                }
                if let Some(id) = id {
                    pending.insert(id.to_string());
                }
                tail.push(msg.clone());
                tail_cost = tail_cost.saturating_add(cost);
            },
            Some("assistant") => {
                let mut resolved = false;
                if let Some(calls) = msg.get("tool_calls").and_then(|c| c.as_array()) {
                    for call in calls {
                        if let Some(id) = call.get("id").and_then(|v| v.as_str()) {
                            resolved |= pending.remove(id);
                        }
                    }
                }
                let must_keep = !pending.is_empty() || resolved;
                if !must_keep && !fits {
                    break;
                }
                tail.push(msg.clone());
                tail_cost = tail_cost.saturating_add(cost);
            },
            _ => {
                if !fits && pending.is_empty() {
                    break;
                }
                tail.push(msg.clone());
                tail_cost = tail_cost.saturating_add(cost);
            },
        }
    }
    tail.reverse();
    tail
}

/// Plan the compaction of a message array. `response_budget` bounds the
/// preserved tail (the rebuilt body must fit the response model's window).
/// Chunking happens later per compactor, so the plan only separates head,
/// history, and tail.
pub(super) fn plan_compaction(messages: &[Value], response_budget: u64) -> CompactionPlan {
    let head_end = messages
        .iter()
        .position(|m| {
            let role = m.get("role").and_then(|r| r.as_str());
            role != Some("system") && role != Some("developer")
        })
        .unwrap_or(messages.len());
    let head = messages[..head_end].to_vec();
    let history = &messages[head_end..];

    let tail_budget = (response_budget / TAIL_BUDGET_FRACTION).min(TAIL_BUDGET_CAP);
    let tail = collect_tail(history, tail_budget);
    let history_len = history.len();
    let history = history[..history_len - tail.len()].to_vec();

    CompactionPlan {
        head,
        history,
        tail,
    }
}

/// Placeholder content replacing an elided tool result in a summarization
/// chunk.
const TOOL_ELISION_PLACEHOLDER: &str = "[tool result omitted]";

/// Strip tool machinery from chunk messages before sending them to a
/// compactor: assistant `tool_calls` (and nonstandard extra fields) are
/// removed, and `tool` role results become short user stubs. Compactors
/// summarize prose; they must never be asked to execute tools or render raw
/// tool payloads.
fn sanitize_chunk_messages(chunk: &[Value]) -> Vec<Value> {
    chunk
        .iter()
        .map(|m| {
            match m.get("role").and_then(|r| r.as_str()) {
                Some("tool") => {
                    json!({
                        "role": "user",
                        "content": TOOL_ELISION_PLACEHOLDER,
                    })
                },
                Some("assistant") => {
                    // Allowlist: only role and content survive. Tool calls,
                    // thought signatures, `cot_id`, and any other provider- or
                    // client-specific fields must never reach a compactor.
                    let content = match m.get("content") {
                        Some(Value::String(s)) if !s.is_empty() => Value::String(s.clone()),
                        Some(Value::Array(parts)) => {
                            let text: String = parts
                                .iter()
                                .filter_map(|p| p.get("text").and_then(|t| t.as_str()))
                                .collect();
                            if text.is_empty() {
                                Value::String(String::new())
                            } else {
                                Value::String(text)
                            }
                        },
                        _ => Value::String(String::new()),
                    };
                    json!({"role": "assistant", "content": content})
                },
                _ => m.clone(),
            }
        })
        .collect()
}

/// Remove the first chunk from `history`, sized to fit `chunk_budget`
/// (message boundaries preserved; an over-budget single message is kept
/// alone).
fn cut_first_chunk(history: &mut Vec<Value>, chunk_budget: u64) -> Option<Vec<Value>> {
    let mut chunk: Vec<Value> = Vec::new();
    let mut cost: u64 = 0;
    while let Some(first) = history.first() {
        let m = tokens_of_message(first);
        if !chunk.is_empty() && cost.saturating_add(m) > chunk_budget {
            break;
        }
        chunk.push(history.remove(0));
        cost = cost.saturating_add(m);
    }
    (!chunk.is_empty()).then_some(chunk)
}

/// Cool down a compactor after an upstream failure so later requests skip it,
/// mirroring how `forward_completion` treats regular deployments.
fn mark_compactor_cooldown(
    state: &Arc<AppState>,
    compactor: &Arc<Deployment>,
    rate_limit_until: Option<Instant>,
    now: Instant,
) {
    let cfg = state.cfg();
    let base = Duration::from_secs(cfg.upstream_cooldown_secs.max(1));
    let cap = Duration::from_secs(cfg.max_wait_secs);
    state.router().cooldown_exp(
        compactor,
        base,
        cfg.upstream_backoff_factor,
        cap,
        rate_limit_until,
        now,
    );
}

/// Send one chunk to the compactor and return its summary text. Charges the
/// compactor's token windows from the response usage.
async fn summarize_chunk(
    state: &Arc<AppState>,
    compactor: &Arc<Deployment>,
    chunk: &[Value],
    request_id: &str,
) -> Result<String, Box<Response>> {
    let now = Instant::now();
    let mut messages = vec![json!({"role": "system", "content": SUMMARIZE_INSTRUCTION})];
    messages.extend(sanitize_chunk_messages(chunk));
    let body = json!({
        "model": compactor.upstream_model,
        "messages": messages,
        "stream": false,
        "max_tokens": COMPACTOR_OUTPUT_RESERVE,
    });

    let mut req = state
        .http
        .post(upstream_url(&compactor.base_url))
        .json(&body);
    if let Some(key) = &compactor.api_key {
        req = req.bearer_auth(key);
    }

    let response = match req.send().await {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!(
                request_id,
                compactor = %compactor.id,
                error = %e,
                "compactor request failed"
            );
            mark_compactor_cooldown(state, compactor, None, now);
            return Err(Box::new(error_response(
                StatusCode::BAD_GATEWAY,
                &format!("compactor upstream error: {e}"),
            )));
        },
    };
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = match response.bytes().await {
        Ok(b) => b,
        Err(e) => {
            tracing::warn!(
                request_id,
                compactor = %compactor.id,
                error = %e,
                "failed reading compactor body"
            );
            mark_compactor_cooldown(state, compactor, None, now);
            return Err(Box::new(error_response(
                StatusCode::BAD_GATEWAY,
                "failed reading compactor body",
            )));
        },
    };
    let payload: Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
    if !status.is_success() {
        let msg = extract_error_message(&payload).unwrap_or_else(|| "compactor error".to_string());
        let shape: Vec<String> = messages
            .iter()
            .map(|m| {
                let role = m.get("role").and_then(|r| r.as_str()).unwrap_or("?");
                let keys: Vec<&str> = m
                    .as_object()
                    .map(|o| o.keys().map(String::as_str).collect())
                    .unwrap_or_default();
                format!("{role}({})", keys.join("+"))
            })
            .collect();
        tracing::warn!(
            request_id,
            compactor = %compactor.id,
            %status,
            message = %msg,
            chunk_shape = %shape.join(", "),
            "compactor returned an error"
        );
        let rate_limit_until =
            limit_reset_time(&headers, Some(&payload)).map(|(d, ..)| Instant::now() + d);
        mark_compactor_cooldown(state, compactor, rate_limit_until, now);
        return Err(Box::new(
            (
                status,
                Json(json!({"error": {"message": msg, "type": "proxy_error"}})),
            )
                .into_response(),
        ));
    }

    if let Some(tokens) = usage_tokens(&payload) {
        state.router().record_tokens(compactor, now, tokens).await;
    }

    payload["choices"][0]["message"]["content"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| {
            Box::new(error_response(
                StatusCode::BAD_GATEWAY,
                "compactor returned no summary text",
            ))
        })
}

/// Merge several summaries into one when their combined size exceeds the
/// compactor budget.
async fn merge_summaries(
    state: &Arc<AppState>,
    compactor: &Arc<Deployment>,
    summaries: &[String],
    request_id: &str,
) -> Result<String, Box<Response>> {
    let joined = summaries.join("\n\n");
    let msg = json!({"role": "user", "content": format!(
        "Combine the following summaries of one conversation into a single \
         concise summary:\n\n{joined}"
    )});
    summarize_chunk(state, compactor, std::slice::from_ref(&msg), request_id).await
}

/// Compact an oversized chat request for mix mode using a compaction-only
/// deployment from any pool. Returns the rebuilt request body; on failure
/// returns a ready client response.
pub async fn compact_history(
    state: &Arc<AppState>,
    body: &Value,
    _estimated_tokens: u64,
    request_id: &str,
) -> Result<Value, Box<Response>> {
    let now = Instant::now();
    let router = state.router();
    let candidates = match router.compactor_candidates(now) {
        Ok(c) => c,
        Err(RouteError::Blocked { retry_at, .. }) => {
            let wait = retry_at.saturating_duration_since(now);
            return Err(Box::new(error_response_with_retry(
                StatusCode::TOO_MANY_REQUESTS,
                "compactor busy, retry shortly",
                Some(wait),
            )));
        },
        Err(RouteError::UnknownModel(_)) => {
            return Err(Box::new(error_response(
                StatusCode::BAD_REQUEST,
                "no compactor configured",
            )));
        },
    };

    let response_budget = router
        .min_response_context_any()
        .unwrap_or(DEFAULT_COMPACTOR_BUDGET);

    let messages: Vec<Value> = body
        .get("messages")
        .and_then(|m| m.as_array())
        .cloned()
        .unwrap_or_default();
    let mut plan = plan_compaction(&messages, response_budget);

    if plan.history.is_empty() {
        let head_tokens: u64 = plan.head.iter().map(tokens_of_message).sum();
        let tail_tokens: u64 = plan.tail.iter().map(tokens_of_message).sum();
        let history_tokens: u64 = messages
            .iter()
            .skip(plan.head.len())
            .map(tokens_of_message)
            .sum();
        tracing::info!(
            request_id,
            head_tokens,
            history_tokens,
            tail_tokens,
            tail_budget = response_budget / TAIL_BUDGET_FRACTION,
            "compaction skipped: conversation fits the preserved tail"
        );
        return Ok(body.clone());
    }

    // Rotate through compactor candidates smallest-first: each chunk goes to
    // the next candidate that can accept it; a failed chunk is put back and
    // retried on the following candidates. If none can take it, compaction
    // fails and the caller forwards the original request.
    let attempts = candidates.len();
    let mut cursor = 0usize;
    let mut summaries: Vec<String> = Vec::new();
    while !plan.history.is_empty() {
        // Refresh the clock: each summarize call awaits the network, so
        // availability/cooldown checks must judge against the current moment,
        // not the instant captured before the loop.
        let now = Instant::now();
        let mut handled = false;
        let mut last_err: Option<Box<Response>> = None;
        let mut attempted: std::collections::HashSet<String> = Default::default();
        for step in 0..attempts {
            let idx = (cursor + step) % attempts;
            let compactor = &candidates[idx];
            if !attempted.insert(compactor.key.clone()) {
                continue;
            }
            let budget = compactor.compaction_budget();
            if !router.compactor_available_chunk(compactor, now, budget) {
                continue;
            }
            let Some(chunk) = cut_first_chunk(&mut plan.history, budget) else {
                break;
            };
            match summarize_chunk(state, compactor, &chunk, request_id).await {
                Ok(summary) => {
                    summaries.push(summary);
                    handled = true;
                    break;
                },
                Err(e) => {
                    plan.history.splice(0..0, chunk);
                    last_err = Some(e);
                },
            }
        }
        if !handled {
            return Err(last_err.unwrap_or_else(|| {
                Box::new(error_response(
                    StatusCode::BAD_GATEWAY,
                    "no compactor available for chunk",
                ))
            }));
        }
        cursor = (cursor + 1) % attempts;
    }

    let summary = if summaries.len() == 1 {
        summaries.pop().unwrap()
    } else {
        let combined = summaries.join("\n\n");
        let combined_tokens = (combined.len() as u64) / 4;
        let now = Instant::now();
        let available =
            |d: &&Arc<Deployment>| router.compactor_available_chunk(d, now, d.compaction_budget());
        let merge_compactor = candidates
            .iter()
            .filter(available)
            .find(|d| d.compaction_budget() >= combined_tokens)
            .or_else(|| candidates.iter().find(available))
            .or_else(|| candidates.last())
            .expect("candidates non-empty");
        if combined_tokens <= merge_compactor.compaction_budget() {
            combined
        } else {
            merge_summaries(state, merge_compactor, &summaries, request_id).await?
        }
    };

    tracing::info!(
        request_id,
        compactors = candidates.len(),
        chunks = summaries.len(),
        head = plan.head.len(),
        tail = plan.tail.len(),
        "compacted oversized chat history for mix"
    );

    let mut rebuilt = body.clone();
    let mut new_messages = plan.head;
    new_messages.push(json!({"role": "user", "content": summary}));
    new_messages.extend(plan.tail);
    rebuilt["messages"] = Value::Array(new_messages);
    Ok(rebuilt)
}

#[cfg(test)]
mod tests {
    include!("../../tests/unit/compaction.rs");
}
