use {
    super::*,
    crate::proxy::{
        limits::{extract_error_message, is_content_filter_error, limit_reset_time, usage_tokens},
        sample::log_sampled_transcript,
        sse::stream_response,
        tools::{capture_thought_signatures, has_tool_calls, inject_thought_signatures},
    },
    tracing::Instrument,
};

pub(super) struct ReselectCtx<'a> {
    pub(super) routed_model: Option<&'a str>,
    pub(super) only_capable: bool,
}

/// Result of one upstream attempt.
#[derive(Debug)]
enum UpstreamOutcome {
    /// Final response for the client (success or non-retryable error).
    Done(Response),
    /// Non-success status worth retrying on another deployment. Carries the
    /// response to return if retries are exhausted, plus the upstream's
    /// stated rate-limit reset time (when parseable) so the cooldown can
    /// honor it instead of the fixed base.
    Retry {
        status:            StatusCode,
        response:          Response,
        upstream_message:  Option<String>,
        rate_limit_until:  Option<Instant>,
        rate_limit_source: Option<&'static str>,
    },
}

/// Send the request to one deployment once. Returns `Done` on success (or a
/// non-retryable error) and `Retry` on statuses the caller may want to route
/// around (transient failures; see `retryable_status`).
/// Whether the client request itself already sets a thinking/reasoning
/// parameter. If so, the per-model reasoning_effort config is not injected
/// (client wins).
pub(super) fn client_has_thinking_param(body: &Value) -> bool {
    ["thinkingConfig", "reasoning_effort", "internal_reasoning"]
        .iter()
        .any(|key| body.get(key).is_some())
}

/// Whether a non-success upstream status is worth re-routing to another
/// deployment. Only transient provider-side failures qualify: 408 (upstream
/// timeout), 429 (rate limit), and 5xx (server error). Client-side 4xx mean
/// the request itself was rejected; retrying them elsewhere would churn
/// through every deployment for the same result.
///
/// Callers additionally retry 400 responses that carry tool-call echoes so
/// tool steering can fall back to another capable deployment (see
/// `forward_completion`).
pub(super) fn retryable_status(code: u16) -> bool { code == 408 || code == 429 || code >= 500 }

/// Inject the deployment's configured reasoning effort as the OpenAI-standard
/// `reasoning_effort` field (Gemini's OpenAI-compat endpoint maps it to its
/// `thinking_level`). Returns true when something was injected.
pub(super) fn apply_effort_level(upstream_body: &mut Value, deployment: &Deployment) -> bool {
    if client_has_thinking_param(upstream_body) {
        return false;
    }
    let mut injected = false;
    if let Some(effort) = &deployment.reasoning_effort {
        upstream_body["reasoning_effort"] = Value::String(effort.clone());
        injected = true;
    } else if deployment.request_thinking {
        upstream_body["reasoning_effort"] = Value::String("medium".to_string());
        injected = true;
    }
    injected
}

/// When configured, strip a client-supplied `reasoning: "none"` field from the
/// upstream request body (some clients, e.g. Zed, send an explicit "none"
/// effort that upstreams reject). Returns true when a field was removed.
pub(super) fn maybe_remove_none_reasoning(upstream_body: &mut Value, enabled: bool) -> bool {
    if !enabled {
        return false;
    }
    let remove = upstream_body
        .get("reasoning")
        .is_some_and(|value| value.as_str() == Some("none"));
    if remove && let Some(object) = upstream_body.as_object_mut() {
        object.remove("reasoning");
    }
    remove
}

#[allow(clippy::too_many_arguments)]
async fn send_once(
    state: &Arc<AppState>,
    deployment: &Arc<crate::router::Deployment>,
    body: &Value,
    estimated_tokens: u64,
    start: Instant,
    request_id: &str,
    inject_thinking: bool,
    drop_n: bool,
    sampled: bool,
) -> UpstreamOutcome {
    let span = tracing::info_span!(
        "upstream_call",
        request_id = %request_id,
        upstream = %deployment.id,
        model = %deployment.upstream_model,
        status = tracing::field::Empty,
        ttfb_ms = tracing::field::Empty,
        error = tracing::field::Empty,
    );
    send_once_inner(
        state,
        deployment,
        body,
        estimated_tokens,
        start,
        request_id,
        inject_thinking,
        drop_n,
        sampled,
    )
    .instrument(span)
    .await
}

#[allow(clippy::too_many_arguments)]
async fn send_once_inner(
    state: &Arc<AppState>,
    deployment: &Arc<crate::router::Deployment>,
    body: &Value,
    estimated_tokens: u64,
    start: Instant,
    request_id: &str,
    inject_thinking: bool,
    drop_n: bool,
    sampled: bool,
) -> UpstreamOutcome {
    let mut upstream_body = body.clone();
    upstream_body["model"] = Value::String(deployment.upstream_model.clone());
    if drop_n && let Some(object) = upstream_body.as_object_mut() {
        object.remove("n");
    }

    let (tool_steering, treat_content_filter_as_terminal) = {
        let cfg = state.cfg();
        (
            cfg.enable_tool_steering,
            cfg.treat_content_filter_as_terminal,
        )
    };

    if maybe_remove_none_reasoning(&mut upstream_body, state.cfg().remove_none_reasoning) {
        tracing::debug!(
            request_id,
            upstream = %deployment.id,
            "removed client reasoning=\"none\""
        );
    }

    if inject_thinking && apply_effort_level(&mut upstream_body, deployment) {
        tracing::debug!(
            request_id,
            upstream = %deployment.id,
            effort = %deployment.reasoning_effort.as_deref().unwrap_or_default(),
            "injected configured reasoning effort"
        );
    }

    // Relay: re-inject stored Gemini thought signatures into echoed function
    // calls before forwarding. Stored signatures (by id or function name) are
    // preferred; missing ones get the deployment's fallback signature so
    // Gemini does not reject the call with a 400. Gated on the tool-steering
    // master switch so it can be disabled entirely.
    let (injected, fallback_injected) = if tool_steering {
        let signatures = state.signatures.lock().unwrap();
        inject_thought_signatures(
            &mut upstream_body,
            &signatures,
            deployment.fallback_thought_signature.as_deref(),
            deployment.inject_thought_signatures,
        )
    } else {
        (0, 0)
    };
    if injected > 0 || fallback_injected > 0 {
        tracing::debug!(
            request_id,
            upstream = %deployment.id,
            injected,
            fallback_injected,
            "re-injected thought signatures"
        );
    }

    if has_tool_calls(body) && tracing::enabled!(tracing::Level::DEBUG) {
        tracing::debug!(
            request_id,
            upstream = %deployment.id,
            body = %serde_json::to_string(&upstream_body).unwrap_or_else(|_| String::new()),
            "upstream tool request body"
        );
    }

    let mut req = state
        .http
        .post(upstream_url(&deployment.base_url))
        .json(&upstream_body);
    if let Some(key) = &deployment.api_key {
        req = req.bearer_auth(key);
    }

    let response = match req.send().await {
        Ok(r) => r,
        Err(e) => {
            let ttfb_ms = start.elapsed().as_millis() as u64;
            tracing::Span::current().record("ttfb_ms", ttfb_ms);
            tracing::Span::current().record("error", e.to_string());
            tracing::warn!(
                request_id,
                upstream = %deployment.id,
                ttfb_ms,
                error = %e,
                "upstream request failed"
            );
            return UpstreamOutcome::Retry {
                status:            StatusCode::BAD_GATEWAY,
                response:          error_response(
                    StatusCode::BAD_GATEWAY,
                    &format!("upstream error: {e}"),
                ),
                upstream_message:  None,
                rate_limit_until:  None,
                rate_limit_source: None,
            };
        },
    };

    let ttfb_ms = start.elapsed().as_millis() as u64;
    let status = response.status();
    tracing::Span::current().record("status", status.as_u16());
    tracing::Span::current().record("ttfb_ms", ttfb_ms);
    crate::proxy::metrics::upstream_response(status.as_u16());
    crate::proxy::metrics::upstream_ttfb(ttfb_ms);
    let is_stream = body
        .get("stream")
        .and_then(|s| s.as_bool())
        .unwrap_or(false);

    if is_stream {
        if !status.is_success() {
            let headers = response.headers().clone();
            let bytes = match response.bytes().await {
                Ok(b) => b.to_vec(),
                Err(_) => Vec::new(),
            };
            let msg = serde_json::from_slice::<Value>(&bytes)
                .ok()
                .and_then(|v| extract_error_message(&v))
                .unwrap_or_else(|| "<non-JSON error body>".to_string());
            let raw_snippet = String::from_utf8_lossy(&bytes[..bytes.len().min(160)]).into_owned();
            tracing::warn!(
                request_id,
                upstream = %deployment.id,
                %status,
                message = %msg,
                body_bytes = bytes.len(),
                raw_snippet = %raw_snippet,
                "upstream returned an error for a streaming request"
            );
            let body_value = serde_json::from_slice::<Value>(&bytes).ok();
            if treat_content_filter_as_terminal
                && body_value.as_ref().is_some_and(is_content_filter_error)
            {
                tracing::warn!(
                    request_id,
                    upstream = %deployment.id,
                    %status,
                    message = %msg,
                    "upstream refused request content; returning 400 immediately"
                );
                return UpstreamOutcome::Done(
                    (
                        StatusCode::BAD_REQUEST,
                        [(
                            header::CONTENT_TYPE,
                            HeaderValue::from_static("application/json"),
                        )],
                        bytes,
                    )
                        .into_response(),
                );
            }
            let (rate_limit_until, rate_limit_source) =
                limit_reset_time(&headers, body_value.as_ref())
                    .map(|(d, source, scheme)| {
                        tracing::debug!(
                            request_id,
                            upstream = %deployment.id,
                            %status,
                            source,
                            scheme,
                            secs = d.as_secs(),
                            "parsed upstream rate-limit reset"
                        );
                        (Some(Instant::now() + d), Some(source))
                    })
                    .unwrap_or((None, None));
            return UpstreamOutcome::Retry {
                status,
                response: (
                    status,
                    [(
                        header::CONTENT_TYPE,
                        HeaderValue::from_static("application/json"),
                    )],
                    bytes,
                )
                    .into_response(),
                upstream_message: Some(msg),
                rate_limit_until,
                rate_limit_source,
            };
        }
        return UpstreamOutcome::Done(stream_response(
            state.clone(),
            deployment.clone(),
            response,
            estimated_tokens,
            start,
            request_id,
            sampled,
        ));
    }

    let headers = response.headers().clone();
    let bytes = match response.bytes().await {
        Ok(b) => b,
        Err(e) => {
            tracing::warn!(
                request_id,
                upstream = %deployment.id,
                error = %e,
                "failed reading upstream body"
            );
            return UpstreamOutcome::Retry {
                status:            StatusCode::BAD_GATEWAY,
                response:          error_response(
                    StatusCode::BAD_GATEWAY,
                    &format!("failed reading upstream body: {e}"),
                ),
                upstream_message:  None,
                rate_limit_until:  None,
                rate_limit_source: None,
            };
        },
    };
    let payload: Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| {
        json!({
            "error": {
                "message": "upstream returned non-JSON response",
                "type": "proxy_error",
            }
        })
    });

    if !status.is_success() {
        let msg = extract_error_message(&payload).unwrap_or_else(|| "no error body".to_string());
        let raw_snippet = String::from_utf8_lossy(&bytes[..bytes.len().min(160)]).into_owned();
        tracing::warn!(
            request_id,
            upstream = %deployment.id,
            %status,
            message = %msg,
            raw_snippet = %raw_snippet,
            "upstream returned an error"
        );
        let (rate_limit_until, rate_limit_source) = limit_reset_time(&headers, Some(&payload))
            .map(|(d, source, scheme)| {
                tracing::debug!(
                    request_id,
                    upstream = %deployment.id,
                    %status,
                    source,
                    scheme,
                    secs = d.as_secs(),
                    "parsed upstream rate-limit reset"
                );
                (Some(Instant::now() + d), Some(source))
            })
            .unwrap_or((None, None));
        if treat_content_filter_as_terminal && is_content_filter_error(&payload) {
            tracing::warn!(
                request_id,
                upstream = %deployment.id,
                %status,
                message = %msg,
                "upstream refused request content; returning 400 immediately"
            );
            return UpstreamOutcome::Done((StatusCode::BAD_REQUEST, Json(payload)).into_response());
        }
        return UpstreamOutcome::Retry {
            status,
            response: (status, Json(payload)).into_response(),
            upstream_message: Some(msg),
            rate_limit_until,
            rate_limit_source,
        };
    }

    capture_thought_signatures(&payload, state);

    let tokens_opt = usage_tokens(&payload);
    let tokens = tokens_opt.unwrap_or(estimated_tokens);
    state
        .router()
        .record_tokens(deployment, start, tokens)
        .await;

    let total_ms = start.elapsed().as_millis() as u64;
    tracing::debug!(
        request_id,
        upstream = %deployment.id,
        %status,
        ttfb_ms,
        total_ms,
        body_bytes = bytes.len(),
        tokens,
        token_source = if tokens_opt.is_some() { "usage" } else { "estimate" },
        "upstream round-trip"
    );

    // Response summary at INFO (always shown); full response body at DEBUG
    // (shown only when RUST_LOG includes lithe_rs=debug).
    let first_choice = payload
        .get("choices")
        .and_then(|c| c.as_array())
        .and_then(|a| a.first());
    let finish_reason = first_choice
        .and_then(|c| c.get("finish_reason"))
        .and_then(|f| f.as_str())
        .unwrap_or("unknown");
    let tool_calls = first_choice
        .and_then(|c| c.get("message"))
        .and_then(|m| m.get("tool_calls"))
        .and_then(|t| t.as_array())
        .map_or(0, |a| a.len());
    tracing::info!(
        request_id,
        upstream = %deployment.id,
        %status,
        total_ms,
        tokens,
        finish_reason,
        tool_calls,
        "upstream response summary"
    );
    tracing::debug!(
        request_id,
        upstream = %deployment.id,
        response = %serde_json::to_string(&payload).unwrap_or_else(|_| String::new()),
        "upstream full response"
    );

    if sampled {
        log_sampled_transcript(
            request_id,
            Some(&deployment.id),
            &serde_json::to_vec(&payload).unwrap_or_default(),
        );
    }

    UpstreamOutcome::Done((status, Json(payload)).into_response())
}

/// Context for one completion forward: the original body plus routing/retry
/// state used across upstream attempts.
pub(super) struct CompletionCtx<'a> {
    pub(super) body:             &'a Value,
    pub(super) estimated_tokens: u64,
    pub(super) start:            Instant,
    pub(super) request_id:       &'a str,
    pub(super) reselect:         ReselectCtx<'a>,
    pub(super) spacing_slept:    Duration,
    pub(super) probe_waited:     bool,
    pub(super) sampled:          bool,
    pub(super) deadline:         Instant,
}

pub(super) async fn forward_completion(
    state: &Arc<AppState>,
    deployment: &Arc<crate::router::Deployment>,
    ctx: CompletionCtx<'_>,
) -> Response {
    let deadline = Instant::now() + Duration::from_secs(state.cfg().max_wait_secs);
    let cooldown = Duration::from_secs(state.cfg().upstream_cooldown_secs.max(1));
    let tool_steering = {
        let cfg = state.cfg();
        cfg.enable_tool_steering
    };
    let mut deployment = deployment.clone();
    let mut dropped_thinking = false;
    let mut dropped_n = false;
    let mut spacing_slept = ctx.spacing_slept;
    let mut probe_waited = ctx.probe_waited;

    loop {
        let inject_thinking = !dropped_thinking
            && (deployment.reasoning_effort.is_some() || deployment.request_thinking)
            && !client_has_thinking_param(ctx.body);
        match send_once(
            state,
            &deployment,
            ctx.body,
            ctx.estimated_tokens,
            ctx.start,
            ctx.request_id,
            inject_thinking,
            dropped_n,
            ctx.sampled,
        )
        .await
        {
            UpstreamOutcome::Done(response) => {
                // A successful response resets the exponential-backoff state
                // for this deployment.
                if response.status().is_success() {
                    state.router().record_success(&deployment);
                }
                // A successful request after a probe-capped wait means the
                // provider has accepted traffic again; drop stale long-window
                // events so a restarted/cleared limit cannot keep the model
                // blocked.
                if probe_waited {
                    let cleared =
                        deployment.clear_long_limits(state.cfg().long_limit_min_secs as f64);
                    tracing::info!(
                        request_id = ctx.request_id,
                        upstream = %deployment.id,
                        cleared,
                        "probe succeeded; cleared long limit windows"
                    );
                }
                return response;
            },
            UpstreamOutcome::Retry {
                status,
                response,
                upstream_message,
                rate_limit_until,
                rate_limit_source,
            } => {
                let code = status.as_u16();
                if !dropped_n
                    && code == 422
                    && ctx.body.get("n").is_some()
                    && upstream_message.as_deref().is_some_and(|message| {
                        message.to_ascii_lowercase().contains("n is not supported")
                    })
                {
                    dropped_n = true;
                    tracing::warn!(
                        request_id = ctx.request_id,
                        upstream = %deployment.id,
                        %status,
                        "upstream rejected n; retrying without it"
                    );
                    continue;
                }
                // Thinking-level safety net: if the backend rejected the
                // injected parameter, retry the same deployment once without
                // it before falling into cooldown/reselect.
                if inject_thinking && (code == 400 || code == 422) {
                    dropped_thinking = true;
                    tracing::warn!(
                        request_id = ctx.request_id,
                        upstream = %deployment.id,
                        %status,
                        "upstream rejected injected reasoning effort; retrying without it"
                    );
                    continue;
                }
                let retryable = retryable_status(code) || (code == 400 && has_tool_calls(ctx.body));
                if !retryable || Instant::now() >= deadline {
                    return response;
                }
                // Gemini rejects unrepairable tool echoes with 400; remember
                // that so we stop steering this class of request to it.
                if tool_steering && code == 400 && has_tool_calls(ctx.body) {
                    state.router().mark_relay_failed(&deployment);
                }
                // Cooldown duration: exponential backoff (base × factor per
                // consecutive failure, capped at `max_wait_secs`), with the
                // upstream's stated reset honored when present.
                let cooldown_until = state.router().cooldown_exp(
                    &deployment,
                    cooldown,
                    state.cfg().upstream_backoff_factor,
                    Duration::from_secs(state.cfg().max_wait_secs),
                    rate_limit_until,
                    Instant::now(),
                );
                let cooldown_secs = cooldown_until
                    .saturating_duration_since(Instant::now())
                    .as_secs()
                    .max(1);
                tracing::warn!(
                    request_id = ctx.request_id,
                    upstream = %deployment.id,
                    %status,
                    cooldown_secs,
                    source = rate_limit_source.unwrap_or("fallback"),
                    "cooldown and re-selecting another deployment"
                );
                match acquire_model(
                    state,
                    ctx.reselect.routed_model,
                    ctx.estimated_tokens,
                    ctx.reselect.only_capable,
                    spacing_slept,
                    ctx.deadline,
                )
                .await
                {
                    Ok((next, probe, updated_spacing_slept)) => {
                        deployment = next;
                        spacing_slept = updated_spacing_slept;
                        probe_waited |= probe;
                    },
                    Err(err) => return *err,
                }
            },
        }
    }
}
