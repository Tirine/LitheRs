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

/// Token estimate for one message value (mirrors `estimate_tokens` in mod.rs).
fn tokens_of_message(msg: &Value) -> u64 { message_chars(msg) as u64 / 4 }

/// A plan for compacting one history: head (system/developer) preserved
/// verbatim, older messages awaiting summarization, and recent complete
/// exchanges (including tool-call/result pairs) preserved at the tail.
#[derive(Debug)]
pub(super) struct CompactionPlan {
    pub(super) head:    Vec<Value>,
    pub(super) history: Vec<Value>,
    pub(super) tail:    Vec<Value>,
}

/// Bound on how much of the recent history is preserved verbatim in the tail.
#[derive(Clone, Copy)]
enum TailLimit {
    /// Pure token budget (mix-mode compaction).
    Tokens(u64),
    /// Message-window buffering: at most `max_turns` recent conversation turns
    /// AND at most `budget` tokens. Both bounds apply; the strictest wins, so
    /// a single oversized message cannot blow the response-model window.
    Turns { max_turns: usize, budget: u64 },
}

/// Walk the tail backwards from the end, keeping complete exchanges intact:
/// when a `tool` message is kept, its preceding assistant `tool_calls`
/// message must be kept too (tracked via `needed_ids`).
fn collect_tail(history: &[Value], limit: TailLimit) -> Vec<Value> {
    // `pending` holds tool-result ids already kept in the tail whose matching
    // assistant `tool_calls` message has not been reached yet. While pending
    // is non-empty the walk must continue (ignoring budget) until the
    // exchange is complete; otherwise the tail would start with an orphaned
    // tool result that providers reject.
    let mut pending: std::collections::HashSet<String> = Default::default();
    let mut tail_cost: u64 = 0;
    let mut kept_turns: usize = 0;
    let mut tail: Vec<Value> = Vec::new();
    for msg in history.iter().rev() {
        let role = msg.get("role").and_then(|r| r.as_str());
        let cost = tokens_of_message(msg);
        let fits = match limit {
            TailLimit::Tokens(budget) => tail_cost.saturating_add(cost) <= budget,
            // Tool results do not count toward the turn budget; they ride
            // along only when their assistant `tool_calls` message is kept.
            // Both the turn count and the token budget must be respected.
            TailLimit::Turns { max_turns, budget } => {
                (role == Some("tool") || kept_turns < max_turns)
                    && tail_cost.saturating_add(cost) <= budget
            },
        };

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
                // `forced` means this message is required to complete a kept
                // tool exchange; it rides along without consuming a turn slot.
                let forced = !pending.is_empty();
                if !fits && !forced {
                    break;
                }
                tail.push(msg.clone());
                tail_cost = tail_cost.saturating_add(cost);
                if role == Some("user") && !forced {
                    kept_turns += 1;
                }
            },
        }
    }
    tail.reverse();
    tail
}

/// Plan the compaction of a message array. `response_budget` bounds the
/// preserved tail (the rebuilt body must fit the response model's window).
/// Chunking happens later per compactor, so the plan only separates head,
/// history, and tail. When `window_size_turns` > 0, the tail preserves at
/// most that many recent turns verbatim; the older messages become the
/// history to summarize.
pub(super) fn plan_compaction(
    messages: &[Value],
    response_budget: u64,
    window_size_turns: usize,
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

    let tail_budget = (response_budget / TAIL_BUDGET_FRACTION).min(TAIL_BUDGET_CAP);
    let limit = if window_size_turns > 0 {
        TailLimit::Turns {
            max_turns: window_size_turns,
            budget:    tail_budget,
        }
    } else {
        TailLimit::Tokens(tail_budget)
    };
    let tail = collect_tail(history, limit);
    let history_len = history.len();
    let history = history[..history_len - tail.len()].to_vec();

    CompactionPlan {
        head,
        history,
        tail,
    }
}

/// Plan compaction for agent-loop-initiated (goal-based) partial compaction.
///
/// `response_budget` bounds the preserved tail. `tail_turns` requests at most
/// that many recent conversation turns preserved verbatim in the tail. When
/// `goal_tokens` is `Some`, the total expected size of head + tail should aim
/// for that budget; if the head + tail already fit, no history remains to
/// summarize.
///
/// Returns a [`CompactionPlan`] where `history` contains the older messages
/// (non-head, non-tail) awaiting summarization. Oversized messages inside
/// `history` are later split into budget-sized pieces by `cut_first_chunk`
/// during summarization so they are chunked rather than truncated.
pub(super) fn plan_compaction_goal(
    messages: &[Value],
    response_budget: u64,
    tail_turns: usize,
    goal_tokens: Option<u64>,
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

    let tail_budget = match goal_tokens {
        Some(g) => {
            let reserved = g / TAIL_BUDGET_FRACTION;
            reserved
                .min(response_budget / TAIL_BUDGET_FRACTION)
                .min(TAIL_BUDGET_CAP)
        },
        None => (response_budget / TAIL_BUDGET_FRACTION).min(TAIL_BUDGET_CAP),
    };
    let limit = TailLimit::Turns {
        max_turns: tail_turns,
        budget:    tail_budget,
    };
    let tail = collect_tail(history, limit);
    let history_len = history.len();
    let history = history[..history_len - tail.len()].to_vec();

    CompactionPlan {
        head,
        history,
        tail,
    }
}

/// Counts-only preview of how a summarize/manual compaction would slice a
/// conversation: head preserved verbatim, history summarized, tail retained.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BufferPreview {
    pub head:    usize,
    pub history: usize,
    pub tail:    usize,
}

/// Compute a [`BufferPreview`] for a message array using the same plan logic
/// as `compact_history`. Pure and synchronous; the UI uses it to preview a
/// manual "Summarize" action before applying it.
pub fn buffer_preview(
    messages: &[Value],
    window_size_turns: usize,
    response_budget: u64,
) -> BufferPreview {
    let plan = plan_compaction(messages, response_budget, window_size_turns);
    BufferPreview {
        head:    plan.head.len(),
        history: plan.history.len(),
        tail:    plan.tail.len(),
    }
}

/// Flatten a message `content` value (string or array of `{type, text}`
/// parts) to plain text, mirroring the counter in
/// `estimate_conversation_tokens`: any part with a `text` key contributes,
/// regardless of its `type`.
fn flatten_content_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(parts)) => {
            parts
                .iter()
                .filter_map(|p| p.get("text").and_then(|t| t.as_str()))
                .collect()
        },
        _ => String::new(),
    }
}

/// Strip tool machinery from chunk messages before sending them to a
/// compactor: assistant `tool_calls` (and nonstandard extra fields) are
/// removed, and `tool` role results become short user stubs. Compactors
/// summarize prose; they must never be asked to execute tools. When
/// `keep_tool_payloads` is set, tool result content is kept as user text so
/// the compactor summarizes it (instead of the elision placeholder).
fn sanitize_chunk_messages(
    chunk: &[Value],
    placeholder: &str,
    keep_tool_payloads: bool,
) -> Vec<Value> {
    chunk
        .iter()
        .map(|m| {
            match m.get("role").and_then(|r| r.as_str()) {
                Some("tool") if keep_tool_payloads => {
                    let content = flatten_content_text(m.get("content"));
                    if content.is_empty() {
                        json!({"role": "user", "content": placeholder})
                    } else {
                        json!({"role": "user", "content": content})
                    }
                },
                Some("tool") => {
                    json!({
                        "role": "user",
                        "content": placeholder,
                    })
                },
                Some("assistant") => {
                    // Allowlist: only role and content survive. Tool calls,
                    // thought signatures, `cot_id`, and any other provider- or
                    // client-specific fields must never reach a compactor.
                    let content = flatten_content_text(m.get("content"));
                    json!({"role": "assistant", "content": content})
                },
                _ => m.clone(),
            }
        })
        .collect()
}

/// Maximum content bytes per chunk piece for a token budget (the token
/// estimate is one token per four bytes).
fn max_bytes_for_budget(budget: u64) -> usize { (budget * 4) as usize }

/// Split `s` into pieces, each at most `cap` bytes, cutting at word
/// boundaries when possible. Pieces tile `s` exactly, so joining them
/// reproduces the original text.
fn split_text(s: &str, cap: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut start = 0usize;
    while start < s.len() {
        let end = split_at_word_boundary(s, start.saturating_add(cap).min(s.len()));
        out.push(s[start..end].to_string());
        start = end;
    }
    out
}

/// Cut index near `cut`, preferring the last whitespace strictly before it;
/// falls back to `cut` (rounded down to a char boundary) so progress always
/// happens.
fn split_at_word_boundary(s: &str, cut: usize) -> usize {
    if cut >= s.len() {
        return s.len();
    }
    let cut = s.floor_char_boundary(cut);
    match s[..cut].rfind(char::is_whitespace) {
        Some(idx) if idx > 0 => idx,
        _ => cut,
    }
}

/// Append `part` to the last piece, starting a new piece when it would push
/// the running text over `cap`.
fn push_part(pieces: &mut Vec<Vec<Value>>, used: &mut usize, part: Value, cap: usize) {
    let text_len = part
        .get("text")
        .and_then(|t| t.as_str())
        .map_or(0, str::len);
    let fits = *used + text_len <= cap || pieces.last().unwrap().is_empty();
    if !fits {
        pieces.push(Vec::new());
        *used = 0;
    }
    *used += text_len;
    pieces.last_mut().unwrap().push(part);
}

/// Pack content parts into pieces, each with at most `cap` bytes of text. A
/// text part larger than `cap` is split into its own sequence of parts.
/// Non-text parts ride along with the current piece; every part survives
/// exactly once.
fn pack_parts(parts: &[Value], cap: usize) -> Vec<Value> {
    let mut pieces: Vec<Vec<Value>> = vec![Vec::new()];
    let mut used = 0usize;
    for part in parts {
        let text_len = part
            .get("text")
            .and_then(|t| t.as_str())
            .map_or(0, str::len);
        if text_len > cap {
            let text = part["text"].as_str().unwrap();
            for seg in split_text(text, cap) {
                let mut text_part = part.clone();
                text_part["text"] = Value::String(seg);
                push_part(&mut pieces, &mut used, text_part, cap);
            }
            continue;
        }
        push_part(&mut pieces, &mut used, part.clone(), cap);
    }
    pieces.into_iter().map(Value::Array).collect()
}

/// Split one message into pieces whose content fits `chunk_budget` tokens.
/// Every piece keeps the original message's role and other fields, and the
/// text is conserved verbatim across pieces. Messages without splittable
/// text content are returned whole.
fn split_message(msg: Value, chunk_budget: u64) -> Vec<Value> {
    let cap = max_bytes_for_budget(chunk_budget);
    let contents: Option<Vec<Value>> = match msg.get("content").cloned() {
        Some(Value::String(s)) if s.len() > cap => {
            Some(split_text(&s, cap).into_iter().map(Value::String).collect())
        },
        Some(Value::Array(parts)) => Some(pack_parts(&parts, cap)),
        _ => None,
    };
    let Some(contents) = contents else {
        return vec![msg];
    };
    contents
        .into_iter()
        .map(|content| {
            let mut m = msg.clone();
            m["content"] = content;
            m
        })
        .collect()
}

/// Remove the first chunk from `history`, sized to fit `chunk_budget`
/// (message boundaries preserved; an over-budget single message is split into
/// budget-sized pieces that become successive chunks).
fn cut_first_chunk(history: &mut Vec<Value>, chunk_budget: u64) -> Option<Vec<Value>> {
    let mut chunk: Vec<Value> = Vec::new();
    let mut cost: u64 = 0;
    while let Some(first) = history.first() {
        let m = tokens_of_message(first);
        if !chunk.is_empty() && cost.saturating_add(m) > chunk_budget {
            break;
        }
        if chunk.is_empty() && m > chunk_budget {
            let msg = history.remove(0);
            let mut pieces = split_message(msg, chunk_budget);
            let first_piece = pieces.remove(0);
            for tail_piece in pieces.into_iter().rev() {
                history.insert(0, tail_piece);
            }
            chunk.push(first_piece);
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
    // Snapshot config values into owned locals inside an inner block so the
    // read lock is released before the awaits below (holding it across an
    // await would make this future !Send).
    let (instruction, placeholder, keep_tool_payloads) = {
        let cfg = state.cfg();
        (
            cfg.compaction_summarize_instruction.clone(),
            cfg.tool_elision_placeholder.clone(),
            cfg.compact_tool_payloads,
        )
    };
    let mut messages = vec![json!({"role": "system", "content": instruction})];
    messages.extend(sanitize_chunk_messages(
        chunk,
        &placeholder,
        keep_tool_payloads,
    ));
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
    let window_size_turns = state.cfg().context_buffer_size_turns;
    let mut plan = plan_compaction(&messages, response_budget, window_size_turns);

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

    let summary =
        summarize_plan_history(state, router.as_ref(), &candidates, &mut plan, request_id).await?;

    tracing::info!(
        request_id,
        compactors = candidates.len(),
        chunks = plan.head.len(),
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

/// Helper: summarize a compaction plan's history using available candidates.
async fn summarize_plan_history(
    state: &Arc<AppState>,
    router: &Router,
    candidates: &[Arc<Deployment>],
    plan: &mut CompactionPlan,
    request_id: &str,
) -> Result<String, Box<Response>> {
    let attempts = candidates.len();
    let mut cursor = 0usize;
    let mut summaries: Vec<String> = Vec::new();
    while !plan.history.is_empty() {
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

    if summaries.len() == 1 {
        Ok(summaries.pop().unwrap())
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
            Ok(combined)
        } else {
            merge_summaries(state, merge_compactor, &summaries, request_id).await
        }
    }
}

/// Compact a message slice using goal-based partial compaction options (tail
/// turns and optional goal token budget), independent of mix-mode routing.
pub async fn compact_messages_goal(
    state: &Arc<AppState>,
    messages: &[Value],
    tail_turns: usize,
    goal_tokens: Option<u64>,
    request_id: &str,
) -> Result<Vec<Value>, Box<Response>> {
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

    let mut plan = plan_compaction_goal(messages, response_budget, tail_turns, goal_tokens);
    if plan.history.is_empty() {
        return Ok(messages.to_vec());
    }

    let summary =
        summarize_plan_history(state, router.as_ref(), &candidates, &mut plan, request_id).await?;

    tracing::info!(
        request_id,
        compactors = candidates.len(),
        chunks = plan.head.len(),
        head = plan.head.len(),
        tail = plan.tail.len(),
        "compacted chat history for agent loop"
    );

    let mut new_messages = plan.head;
    new_messages.push(json!({"role": "user", "content": summary}));
    new_messages.extend(plan.tail);
    Ok(new_messages)
}

#[cfg(test)]
mod tests {
    include!("../../tests/unit/compaction.rs");
}
