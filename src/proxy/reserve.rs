use {super::*, tracing::Instrument};

pub(super) fn blocked_sleep(
    retry_at: Instant,
    now: Instant,
    cap: Duration,
    probe: bool,
    probe_interval: Duration,
) -> (Duration, bool) {
    let sleep_for = retry_at.saturating_duration_since(now).min(cap);
    if probe && sleep_for > probe_interval {
        (probe_interval, true)
    } else {
        (sleep_for, false)
    }
}

/// Wait until `router.select` yields a deployment, sleeping dynamically when
/// all models are blocked. Returns the picked deployment (plus whether the
/// wait was probe-capped against a long rate-limit window) or an HTTP error
/// response. Long windows are probe-capped so a daily/monthly block does not
/// stall the client for the full window; the caller resets those windows if
/// the subsequent request succeeds.
pub(super) async fn acquire_model(
    state: &AppState,
    model: Option<&str>,
    estimated_tokens: u64,
    only_capable: bool,
    spacing_slept: Duration,
    deadline: Instant,
) -> Result<(Arc<crate::router::Deployment>, bool, Duration), Box<Response>> {
    let span = tracing::info_span!(
        "model_selection",
        model = ?model,
        selected = tracing::field::Empty,
    );
    acquire_model_inner(
        state,
        model,
        estimated_tokens,
        only_capable,
        spacing_slept,
        deadline,
    )
    .instrument(span)
    .await
}

async fn acquire_model_inner(
    state: &AppState,
    model: Option<&str>,
    estimated_tokens: u64,
    only_capable: bool,
    mut spacing_slept: Duration,
    deadline: Instant,
) -> Result<(Arc<crate::router::Deployment>, bool, Duration), Box<Response>> {
    let mut waited = Duration::ZERO;
    loop {
        let now = Instant::now();
        if now >= deadline {
            tracing::warn!(
                model = ?model,
                "all models blocked until the shared request deadline; returning 429"
            );
            return Err(Box::new(error_response_with_retry(
                StatusCode::TOO_MANY_REQUESTS,
                "all models are at their rate limits and the request deadline timed out",
                Some(Duration::from_secs(1)),
            )));
        }
        let result = match model {
            Some(m) => state.router().select(m, now, estimated_tokens).await,
            None => {
                state
                    .router()
                    .select_any(now, estimated_tokens, only_capable)
                    .await
            },
        };
        match result {
            Ok(d) => {
                tracing::Span::current().record("selected", d.id.as_str());
                if !waited.is_zero() {
                    tracing::info!(
                        selected = %d.id,
                        waited_ms = waited.as_millis() as u64,
                        "deployment selected after waiting"
                    );
                }
                spacing_slept = wait_for_spacing(&d, spacing_slept).await;
                return Ok((d, false, spacing_slept));
            },
            Err(RouteError::UnknownModel(m)) => {
                return Err(Box::new(error_response(
                    StatusCode::NOT_FOUND,
                    &format!("unknown model '{}'", m),
                )));
            },
            Err(RouteError::Blocked { retry_at, probe }) => {
                crate::proxy::metrics::rate_limit_block();
                if state.cfg().non_blocking_429 {
                    let (sleep_for, _) = blocked_sleep(
                        retry_at,
                        now,
                        Duration::from_secs(state.cfg().max_wait_secs),
                        probe,
                        Duration::from_secs(state.cfg().probe_interval_secs),
                    );
                    tracing::warn!(
                        model = ?model,
                        ?sleep_for,
                        "all models blocked; returning 429 immediately (non-blocking mode)"
                    );
                    return Err(Box::new(error_response_with_retry(
                        StatusCode::TOO_MANY_REQUESTS,
                        "all models are at their rate limits",
                        Some(sleep_for),
                    )));
                }
                if now >= deadline {
                    tracing::warn!(
                        model = ?model,
                        waited_secs = state.cfg().max_wait_secs,
                        "all models blocked until the wait deadline; returning 429"
                    );
                    return Err(Box::new(error_response_with_retry(
                        StatusCode::TOO_MANY_REQUESTS,
                        "all models are at their rate limits and the wait timed out",
                        Some(retry_at.saturating_duration_since(now)),
                    )));
                }
                let (sleep_for, probed) = blocked_sleep(
                    retry_at,
                    now,
                    deadline - now,
                    probe,
                    Duration::from_secs(state.cfg().probe_interval_secs),
                );
                tracing::debug!(
                    model = ?model,
                    ?sleep_for,
                    probe = probed,
                    "all models blocked; sleeping"
                );
                tokio::time::sleep(sleep_for).await;
                waited += sleep_for;
                // After a probe-capped wait, try a long-blocked backend
                // directly: the provider may have reset its quota before our
                // local window ages out. A successful probe clears the long
                // window; a 429 falls through the normal cooldown/reselect
                // path.
                if probed
                    && let Some(d) = state
                        .router()
                        .probe_candidate(model, Instant::now(), estimated_tokens, only_capable)
                        .await
                {
                    spacing_slept = wait_for_spacing(&d, spacing_slept).await;
                    return Ok((d, true, spacing_slept));
                }
            },
        }
    }
}

pub(super) fn remaining_spacing(required: Duration, already_slept: Duration) -> Duration {
    required.saturating_sub(already_slept)
}

pub(super) async fn wait_for_spacing(
    deployment: &crate::router::Deployment,
    already_slept: Duration,
) -> Duration {
    let spacing_to_wait = remaining_spacing(deployment.spacing, already_slept);
    if !spacing_to_wait.is_zero() {
        tracing::debug!(
            selected = %deployment.id,
            spacing_ms = spacing_to_wait.as_millis() as u64,
            "waiting inter-call spacing"
        );
        tokio::time::sleep(spacing_to_wait).await;
    }
    already_slept.max(deployment.spacing)
}
