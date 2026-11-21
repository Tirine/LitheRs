use {super::*, crate::proxy::sample::log_sampled_transcript, tracing::Instrument};

pub(super) fn push_capped_tail(buf: &mut Vec<u8>, bytes: &[u8], cap: usize) {
    if bytes.len() >= cap {
        // A single chunk at/over cap: keep only its newest `cap` bytes.
        buf.clear();
        buf.extend_from_slice(&bytes[bytes.len() - cap..]);
        return;
    }
    if buf.len() + bytes.len() > cap {
        let drop = buf.len() + bytes.len() - cap;
        buf.drain(0..drop);
    }
    buf.extend_from_slice(bytes);
}

/// Append bytes to a bounded full-capture buffer. Once `cap` is reached,
/// further bytes are dropped and the returned flag stays true (truncated).
pub(super) fn push_full_capture(buf: &mut Vec<u8>, bytes: &[u8], cap: usize) -> bool {
    if buf.len() >= cap {
        return true;
    }
    let room = cap - buf.len();
    let take = room.min(bytes.len());
    buf.extend_from_slice(&bytes[..take]);
    bytes.len() > take
}

/// Find the byte index of the end of the first complete SSE event (the blank
/// line separating events: `\n\n` or `\r\n\r\n`). Returns `None` if no
/// complete event boundary is buffered yet.
fn find_sse_event_end(data: &[u8]) -> Option<usize> {
    let mut i = 0;
    while i + 1 < data.len() {
        if data[i] == b'\n' && data[i + 1] == b'\n' {
            return Some(i + 1);
        }
        if data[i] == b'\r'
            && data[i + 1] == b'\n'
            && data.get(i + 2) == Some(&b'\r')
            && data.get(i + 3) == Some(&b'\n')
        {
            return Some(i + 3);
        }
        i += 1;
    }
    None
}

/// Rebuild a `data:` SSE event, replacing its JSON payload with `new_payload`
/// while preserving the event's leading fields and trailing separator.
fn rewrite_data_payload(event: &[u8], new_payload: &str) -> Vec<u8> {
    let needle = b"data:";
    let start = event
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|p| p + needle.len())
        .unwrap_or(0);
    let mut payload_start = start;
    while payload_start < event.len() && matches!(event[payload_start], b' ' | b'\t') {
        payload_start += 1;
    }
    let mut payload_end = event.len();
    while payload_end > payload_start
        && matches!(event[payload_end - 1], b'\n' | b'\r' | b' ' | b'\t')
    {
        payload_end -= 1;
    }
    let mut out =
        Vec::with_capacity(payload_start + new_payload.len() + (event.len() - payload_end));
    out.extend_from_slice(&event[..payload_start]);
    out.extend_from_slice(new_payload.as_bytes());
    out.extend_from_slice(&event[payload_end..]);
    out
}

/// Rewrite a terminal `finish_reason:"stop"` to `"tool_calls"` when the
/// stream has carried tool-call deltas. Gemini streams tool-call deltas but
/// finalizes with `stop`; OpenAI-compatible clients (e.g. Zed) read
/// `"tool_calls"` to continue the agent loop, so the mismatch made `mix`
/// runs stop mid-tool. Returns the bytes to forward and whether this event
/// carried tool-call deltas.
fn rewrite_finish_reason(event: &[u8], saw_tool_calls: bool) -> (Vec<u8>, bool) {
    // Only single `data:` line events are rewritten; anything else (comments,
    // multi-line data, retry directives) passes through untouched.
    let text = String::from_utf8_lossy(event);
    let data_lines: Vec<&str> = text
        .lines()
        .filter_map(|l| l.strip_prefix("data:"))
        .collect();
    if data_lines.len() != 1 {
        return (event.to_vec(), false);
    }
    let payload = data_lines[0].trim();
    if payload == "[DONE]" {
        return (event.to_vec(), false);
    }
    let Ok(mut value) = serde_json::from_str::<Value>(payload) else {
        return (event.to_vec(), false);
    };

    // This event carries tool calls if its first choice delta has a
    // non-empty `tool_calls` array.
    let has_tool_calls = value
        .get("choices")
        .and_then(|c| c.as_array())
        .and_then(|a| a.first())
        .and_then(|c| c.get("delta"))
        .and_then(|d| d.get("tool_calls"))
        .and_then(|t| t.as_array())
        .is_some_and(|a| !a.is_empty());

    let normalized = (saw_tool_calls || has_tool_calls)
        && value
            .get_mut("choices")
            .and_then(|c| c.as_array_mut())
            .and_then(|a| a.first_mut())
            .is_some_and(|choice| {
                if choice.get("finish_reason").is_some_and(|fr| fr == "stop") {
                    choice["finish_reason"] = Value::String("tool_calls".into());
                    true
                } else {
                    false
                }
            });

    if normalized {
        (
            rewrite_data_payload(event, &value.to_string()),
            has_tool_calls,
        )
    } else {
        (event.to_vec(), has_tool_calls)
    }
}

/// Buffers upstream SSE bytes into complete events and applies
/// `rewrite_finish_reason` to each. A trailing partial event is held until the
/// next `push` or `flush`.
struct ToolFinishNormalizer {
    pending:        Vec<u8>,
    saw_tool_calls: bool,
    enabled:        bool,
}

impl ToolFinishNormalizer {
    fn new(enabled: bool) -> Self {
        Self {
            pending: Vec::new(),
            saw_tool_calls: false,
            enabled,
        }
    }

    /// Feed raw upstream bytes; returns bytes safe to forward to the client.
    fn push(&mut self, bytes: &[u8]) -> Vec<u8> {
        if !self.enabled {
            return bytes.to_vec();
        }
        self.pending.extend_from_slice(bytes);
        let mut out = Vec::new();
        while let Some(end) = find_sse_event_end(&self.pending) {
            let event: Vec<u8> = self.pending.drain(..=end).collect();
            let (fwd, has_tool_calls) = rewrite_finish_reason(&event, self.saw_tool_calls);
            self.saw_tool_calls |= has_tool_calls;
            out.extend_from_slice(&fwd);
        }
        out
    }

    /// Emit any trailing partial event (forwarded verbatim) and clear state.
    fn flush(&mut self) -> Vec<u8> { std::mem::take(&mut self.pending) }
}

/// Forward an upstream byte stream to the client as SSE. Tee bytes into a
/// bounded buffer so token usage can be recovered from the final chunk.
pub(super) fn stream_response(
    state: Arc<AppState>,
    deployment: Arc<crate::router::Deployment>,
    response: reqwest::Response,
    estimated_tokens: u64,
    start: Instant,
    request_id: &str,
    sampled: bool,
) -> Response {
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<axum::body::Bytes, axum::Error>>(64);
    let (client_gone_tx, client_gone_rx) = tokio::sync::watch::channel(false);
    let buffer = Arc::new(Mutex::new(Vec::new()));
    let request_id = request_id.to_string();

    tracing::info!(request_id, upstream = %deployment.id, "forwarding SSE upstream");
    let reg_state = state.clone();
    let span = tracing::info_span!(
        "sse_stream",
        request_id = %request_id,
        upstream = %deployment.id,
        capture_truncated = tracing::field::Empty,
    );
    let task = tokio::spawn(
        async move {
        const BUF_CAP: usize = 1 << 23; // 8 MiB tail cap
        let capture_cap = state.cfg().capture_stream_cap_bytes.max(1);
        let mut gone = client_gone_rx;
        let mut stream = response.bytes_stream();
        let mut complete = false;
        let mut client_gone = false;
        let mut full_capture: Vec<u8> = Vec::new();
        let mut capture_truncated = false;
        let mut first_chunk: Option<axum::body::Bytes> = None;
        let mut normalizer = ToolFinishNormalizer::new(state.cfg().normalize_finish_reason);
        loop {
            tokio::select! {
                biased;
                // Client disconnect (body stream dropped) cancels upstream even
                // while it is idle between chunks.
                _ = gone.changed() => {
                    let first_chunk_len = first_chunk.as_ref().map(|b| b.len());
                    let first_chunk_text = first_chunk
                        .as_ref()
                        .map(|b| String::from_utf8_lossy(&b[..b.len().min(1024)]).into_owned())
                        .unwrap_or_else(|| "none".to_string());
                    tracing::debug!(
                        request_id,
                        upstream = %deployment.id,
                        first_chunk_len,
                        first_chunk = %first_chunk_text,
                        "client dropped stream; cancelling upstream"
                    );
                    // Drop the upstream stream now, not at scope end, so the
                    // provider sees the connection close promptly even while
                    // local token/log work below still runs.
                    drop(stream);
                    client_gone = true;
                    break;
                }
                chunk = stream.next() => {
                    let Some(chunk) = chunk else { break };
                    match chunk {
                        Ok(bytes) => {
                            let fwd = normalizer.push(&bytes);
                            if !fwd.is_empty()
                                && tx.send(Ok(axum::body::Bytes::from(fwd))).await.is_err()
                            {
                                tracing::debug!("client dropped stream; cancelling upstream");
                                drop(stream);
                                client_gone = true;
                                break;
                            }
                            if first_chunk.is_none() {
                                first_chunk = Some(bytes.clone());
                            }
                            {
                                let mut buf = buffer.lock().await;
                                push_capped_tail(&mut buf, &bytes, BUF_CAP);
                            }
                            if state.cfg().capture_full_stream {
                                capture_truncated |=
                                    push_full_capture(&mut full_capture, &bytes, capture_cap);
                            }
                        },
                        Err(e) => {
                            let _ = tx
                                .send(Err(axum::Error::new(format!("upstream stream error: {e}"))))
                                .await;
                            complete = true;
                            break;
                        },
                    }
                }
            }
        }
        if !complete && !client_gone {
            let tail = normalizer.flush();
            if !tail.is_empty() {
                let _ = tx.send(Ok(axum::body::Bytes::from(tail))).await;
            }
            let _ = tx
                .send(Ok(axum::body::Bytes::from_static(b"data: [DONE]\n\n")))
                .await;
        }
        drop(tx);

        let buf = buffer.lock().await;
        let text = String::from_utf8_lossy(&buf).into_owned();
        if sampled {
            // Prefer the full capture when available; otherwise the capped
            // tail.
            let sample_bytes = if state.cfg().capture_full_stream && !full_capture.is_empty() {
                full_capture.as_slice()
            } else {
                text.as_bytes()
            };
            log_sampled_transcript(&request_id, Some(&deployment.id), sample_bytes);
        }
        let tokens_opt = parse_usage_from_sse(&text);
        let tokens = tokens_opt.unwrap_or(estimated_tokens);
        state
            .router()
            .record_tokens(&deployment, start, tokens)
            .await;

        let found = parse_thought_signatures_from_sse(&text);
        let captured = found.len();
        if captured > 0 {
            let mut cache = state.signatures.lock().unwrap();
            for (id, name, sig) in found {
                store_signature(&mut cache, Some(&id), name.as_deref(), &sig);
            }
            tracing::debug!(
                request_id,
                captured,
                "captured thought signatures from stream"
            );
        }
        let total_ms = start.elapsed().as_millis() as u64;
        tracing::debug!(
            request_id,
            upstream = %deployment.id,
            total_ms,
            tokens,
            token_source = if tokens_opt.is_some() { "usage" } else { "estimate" },
            "stream completed"
        );
        // Stream summary at INFO (always shown); the captured SSE tail at
        // DEBUG.
        tracing::info!(
            request_id,
            upstream = %deployment.id,
            total_ms,
            tokens,
            token_source = if tokens_opt.is_some() { "usage" } else { "estimate" },
            captured,
            "stream response summary"
        );
        if state.cfg().capture_full_stream {
            let capture_text = String::from_utf8_lossy(&full_capture).into_owned();
            tracing::debug!(
                request_id,
                upstream = %deployment.id,
                capture_len = capture_text.len(),
                capture_truncated,
                capture = %capture_text,
                "stream full capture"
            );
        }
        // Debug tail logging: the full SSE body (up to the 8 MiB tail cap) is
        // only dumped for sampled requests; otherwise just the length is
        // logged, so DEBUG runs do not flood on every stream.
        tracing::debug!(
            request_id,
            upstream = %deployment.id,
            sse_tail_len = text.len(),
            "stream response SSE tail"
        );
        if sampled {
            tracing::debug!(
                request_id,
                upstream = %deployment.id,
                sse_tail_len = text.len(),
                sse_tail = %text,
                "stream response SSE tail body"
            );
        }
        tracing::Span::current().record("capture_truncated", capture_truncated);
    }
    .instrument(span)
    );

    // Track the forwarder so graceful shutdown can abort it after a grace
    // period; forget it once it finishes on its own.
    let handle = task.abort_handle();
    reg_state.inflight_sse.register(handle.clone());
    tokio::spawn(async move {
        let _ = task.await;
        reg_state.inflight_sse.unregister(&handle);
    });

    let stream = Box::pin(ClientGoneStream {
        inner:       ReceiverStream::new(rx),
        client_gone: client_gone_tx,
    });
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream")
        .header(header::CACHE_CONTROL, "no-cache")
        .body(Body::from_stream(stream))
        .unwrap()
}

pub(super) fn parse_usage_from_sse(text: &str) -> Option<u64> {
    let needle = "\"usage\":";
    let idx = text.rfind(needle)?;
    let rest = text[idx + needle.len()..].trim_start();
    if !rest.starts_with('{') {
        return None;
    }
    let mut depth = 0i32;
    let mut end = None;
    for (i, ch) in rest.char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    end = Some(i);
                    break;
                }
            },
            _ => {},
        }
    }
    let end = end?;
    let usage: Value = serde_json::from_str(&rest[..=end]).ok()?;
    let prompt = usage
        .get("prompt_tokens")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let completion = usage
        .get("completion_tokens")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    Some(prompt.saturating_add(completion))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(json: &str) -> Vec<u8> { format!("data: {json}\n\n").into_bytes() }

    #[test]
    fn normalizes_stop_to_tool_calls_after_tool_call_event() {
        // Gemini sends a tool_calls delta, then a terminal chunk with
        // finish_reason="stop". OpenAI semantics require "tool_calls" when
        // the stream carried tool calls; the proxy must rewrite it.
        let mut s = ToolFinishNormalizer::new(true);

        let tool_v = serde_json::json!({
            "choices": [{
                "delta": {
                    "tool_calls": [{
                        "id": "call_1",
                        "type": "function",
                        "function": {
                            "name": "read_file",
                            "arguments": "{}"
                        }
                    }]
                },
                "index": 0
            }],
            "created": 1,
            "id": "a",
            "model": "gemini-3.1-flash-lite",
            "object": "chat.completion.chunk"
        });
        let stop_v = serde_json::json!({
            "choices": [{
                "delta": {},
                "finish_reason": "stop",
                "index": 0
            }],
            "created": 1,
            "id": "a",
            "model": "gemini-3.1-flash-lite",
            "object": "chat.completion.chunk"
        });

        let out1 = s.push(&event(&tool_v.to_string()));
        let out2 = s.push(&event(&stop_v.to_string()));
        let text = format!(
            "{}{}",
            String::from_utf8(out1).unwrap(),
            String::from_utf8(out2).unwrap()
        );
        assert!(text.contains("\"finish_reason\":\"tool_calls\""), "{text}");
        assert!(!text.contains("\"finish_reason\":\"stop\""), "{text}");
    }

    #[test]
    fn keeps_stop_when_no_tool_calls_seen() {
        // Without tool calls, a "stop" finish must pass through untouched.
        let mut s = ToolFinishNormalizer::new(true);
        let v = serde_json::json!({
            "choices": [{
                "delta": {"content": "hello"},
                "finish_reason": "stop",
                "index": 0
            }],
            "created": 1,
            "id": "a",
        });
        let out = s.push(&event(&v.to_string()));
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("\"finish_reason\":\"stop\""), "{text}");
    }

    #[test]
    fn disabled_normalizer_passes_stop_verbatim() {
        // When normalization is disabled (config `normalize_finish_reason`
        // false), the stream must pass through byte-for-byte unmodified,
        // even when it carries tool calls followed by a "stop" finish.
        let mut s = ToolFinishNormalizer::new(false);
        let tool_v = serde_json::json!({
            "choices": [{
                "delta": {
                    "tool_calls": [{
                        "id": "call_1",
                        "type": "function",
                        "function": {
                            "name": "read_file",
                            "arguments": "{}"
                        }
                    }]
                },
                "index": 0
            }],
            "created": 1,
            "id": "a",
            "model": "gemini-3.1-flash-lite",
            "object": "chat.completion.chunk"
        });
        let stop_v = serde_json::json!({
            "choices": [{
                "delta": {},
                "finish_reason": "stop",
                "index": 0
            }],
            "created": 1,
            "id": "a",
            "model": "gemini-3.1-flash-lite",
            "object": "chat.completion.chunk"
        });
        let tool_event = event(&tool_v.to_string());
        let stop_event = event(&stop_v.to_string());
        assert_eq!(
            s.push(&tool_event),
            tool_event,
            "disabled: tool chunk verbatim"
        );
        assert_eq!(
            s.push(&stop_event),
            stop_event,
            "disabled: stop chunk verbatim"
        );
        assert!(s.flush().is_empty(), "disabled: no buffering");
    }

    #[test]
    fn tool_calls_with_stop_in_same_event_is_normalized() {
        // Some providers send tool_calls and finish_reason="stop" on the
        // same chunk; it must still be normalized.
        let mut s = ToolFinishNormalizer::new(true);
        let v = serde_json::json!({
            "choices": [{
                "delta": {
                    "tool_calls": [{
                        "id": "c1",
                        "type": "function",
                        "function": {
                            "name": "f",
                            "arguments": "{}"
                        }
                    }]
                },
                "finish_reason": "stop",
                "index": 0
            }],
            "created": 1,
            "id": "a",
        });
        let out = s.push(&event(&v.to_string()));
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("\"finish_reason\":\"tool_calls\""), "{text}");
    }

    #[test]
    fn partial_event_buffers_across_pushes_and_flushes() {
        // A partial event is held until the boundary arrives; a leftover
        // partial (e.g. stream end) is emitted verbatim by flush.
        let mut s = ToolFinishNormalizer::new(true);
        let v = serde_json::json!({
            "choices": [{
                "delta": {"content": "hel"},
                "index": 0
            }]
        });
        let full = event(&v.to_string());
        let split = full.len() / 2;
        let out1 = s.push(&full[..split]);
        assert!(out1.is_empty(), "partial event must be buffered");
        let out2 = s.push(&full[split..]);
        assert_eq!(out2, full, "whole event forwarded after boundary arrives");
        assert!(s.flush().is_empty(), "no leftover partial after full event");
    }
}
