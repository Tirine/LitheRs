use {
    super::*,
    crate::{
        proxy::limits::{extract_error_message, limit_reset_time, usage_tokens},
        router::RouteError,
    },
};

/// Output reserve kept for the compactor's summary response.
const COMPACTOR_OUTPUT_RESERVE: u64 = 512;
/// Compactor budget when no `context_window_tokens` is configured.
const DEFAULT_COMPACTOR_BUDGET: u64 = 8192;
/// Share of the compactor budget reserved for the preserved tail.
const TAIL_BUDGET_FRACTION: u64 = 4;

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
/// verbatim, older messages chunked for summarization, and recent complete
/// exchanges (including tool-call/result pairs) preserved at the tail.
#[derive(Debug)]
pub(super) struct CompactionPlan {
    pub(super) head:   Vec<Value>,
    pub(super) chunks: Vec<Vec<Value>>,
    pub(super) tail:   Vec<Value>,
}

/// Walk the tail backwards from the end, keeping complete exchanges intact:
/// when a `tool` message is kept, its preceding assistant `tool_calls`
/// message must be kept too (tracked via `needed_ids`).
fn collect_tail(history: &[Value], tail_budget: u64) -> Vec<Value> {
    let mut needed_ids: std::collections::HashSet<String> = Default::default();
    let mut tail_cost: u64 = 0;
    let mut tail: Vec<Value> = Vec::new();
    for msg in history.iter().rev() {
        let is_tool = msg.get("role").and_then(|r| r.as_str()) == Some("tool");
        if is_tool && let Some(id) = msg.get("tool_call_id").and_then(|v| v.as_str()) {
            needed_ids.insert(id.to_string());
        }
        let is_assistant = msg.get("role").and_then(|r| r.as_str()) == Some("assistant");
        if is_assistant && let Some(calls) = msg.get("tool_calls").and_then(|c| c.as_array()) {
            for call in calls {
                if let Some(id) = call.get("id").and_then(|v| v.as_str()) {
                    needed_ids.remove(id);
                }
            }
        }
        let cost = tokens_of_message(msg);
        if needed_ids.is_empty() && tail_cost.saturating_add(cost) > tail_budget {
            break;
        }
        tail.push(msg.clone());
        tail_cost = tail_cost.saturating_add(cost);
    }
    tail.reverse();
    tail
}

/// Split the given history into chunks each estimated to fit `chunk_budget`.
fn split_chunks(history: &[Value], chunk_budget: u64) -> Vec<Vec<Value>> {
    let mut chunks: Vec<Vec<Value>> = Vec::new();
    let mut current: Vec<Value> = Vec::new();
    let mut cost: u64 = 0;
    for msg in history {
        let m = tokens_of_message(msg);
        if !current.is_empty() && cost.saturating_add(m) > chunk_budget {
            chunks.push(std::mem::take(&mut current));
            cost = 0;
        }
        current.push(msg.clone());
        cost = cost.saturating_add(m);
    }
    if !current.is_empty() {
        chunks.push(current);
    }
    chunks
}

/// Plan the compaction of a message array. `response_budget` bounds the
/// preserved tail (the rebuilt body must fit the response model's window);
/// `compactor_budget` bounds each summarization chunk.
pub(super) fn plan_compaction(
    messages: &[Value],
    response_budget: u64,
    compactor_budget: u64,
) -> CompactionPlan {
    let head_end = messages
        .iter()
        .position(|m| {
            let role = m.get("role").and_then(|r| r.as_str());
            role != Some("system") && role != Some("developer")
        })
        .unwrap_or(messages.len());
    let head = messages[..head_end].to_vec();
    let history = &messages[head_end..];

    let tail_budget = response_budget / TAIL_BUDGET_FRACTION;
    let tail = collect_tail(history, tail_budget);
    let history_len = history.len();
    let chunks = split_chunks(&history[..history_len - tail.len()], compactor_budget);

    CompactionPlan { head, chunks, tail }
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
    messages.extend_from_slice(chunk);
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
        tracing::warn!(
            request_id,
            compactor = %compactor.id,
            %status,
            message = %msg,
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
    estimated_tokens: u64,
    request_id: &str,
) -> Result<Value, Box<Response>> {
    let now = Instant::now();
    let router = state.router();
    let compactor = match router.select_compactor_any(now, estimated_tokens).await {
        Ok(d) => d,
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

    let cap = compactor
        .context_window_tokens
        .unwrap_or(DEFAULT_COMPACTOR_BUDGET);
    let compactor_budget = cap.saturating_sub(COMPACTOR_OUTPUT_RESERVE).max(256);
    let response_budget = router
        .min_response_context_any()
        .unwrap_or(DEFAULT_COMPACTOR_BUDGET);

    let messages: Vec<Value> = body
        .get("messages")
        .and_then(|m| m.as_array())
        .cloned()
        .unwrap_or_default();
    let plan = plan_compaction(&messages, response_budget, compactor_budget);

    if plan.chunks.is_empty() {
        return Ok(body.clone());
    }

    let mut summaries: Vec<String> = Vec::new();
    for chunk in &plan.chunks {
        let summary = summarize_chunk(state, &compactor, chunk, request_id).await?;
        summaries.push(summary);
    }

    let summary = if summaries.len() == 1 {
        summaries.pop().unwrap()
    } else {
        let combined = summaries.join("\n\n");
        let combined_tokens = (combined.len() as u64) / 4;
        if combined_tokens <= compactor_budget {
            combined
        } else {
            merge_summaries(state, &compactor, &summaries, request_id).await?
        }
    };

    tracing::info!(
        request_id,
        compactor = %compactor.id,
        chunks = plan.chunks.len(),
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
