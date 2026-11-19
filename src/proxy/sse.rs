use {super::*, crate::proxy::sample::log_sampled_transcript};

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
    let task = tokio::spawn(async move {
        const BUF_CAP: usize = 1 << 23; // 8 MiB tail cap
        let capture_cap = state.cfg().capture_stream_cap_bytes.max(1);
        let mut gone = client_gone_rx;
        let mut stream = response.bytes_stream();
        let mut complete = false;
        let mut client_gone = false;
        let mut full_capture: Vec<u8> = Vec::new();
        let mut capture_truncated = false;
        let mut first_chunk: Option<axum::body::Bytes> = None;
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
                            if tx.send(Ok(bytes.clone())).await.is_err() {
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
    });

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
