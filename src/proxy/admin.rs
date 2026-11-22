use super::*;

const ADMIN_DASHBOARD_HTML: &str = include_str!("../../admin.html");

pub async fn healthz() -> impl IntoResponse { (StatusCode::OK, Json(json!({"status": "ok"}))) }

pub async fn list_models(State(state): State<SharedState>) -> impl IntoResponse {
    let mut model_ids = state.0.router().chat_model_ids();
    if !model_ids.iter().any(|id| id == "mix") {
        model_ids.push("mix".to_owned());
    }
    model_ids.sort_unstable();
    let data: Vec<Value> = model_ids
        .into_iter()
        .map(|id| json!({"id": id, "object": "model", "owned_by": "lithe-proxy"}))
        .collect();
    (
        StatusCode::OK,
        Json(json!({"object": "list", "data": data})),
    )
}

/// Serve the static dashboard shell. Data remains protected by the admin API
/// endpoints, which require the configured bearer token.
pub async fn admin_dashboard(State(state): State<SharedState>) -> Response {
    if state.0.cfg().admin_token.is_none() {
        return error_response(
            StatusCode::NOT_FOUND,
            "admin endpoints not enabled (no admin_token configured)",
        );
    }
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        ADMIN_DASHBOARD_HTML,
    )
        .into_response()
}

/// Check the `Authorization: Bearer <token>` header against the config's
/// `admin_token`. When no token is configured the admin endpoints are
/// disabled (404).
pub(crate) fn authorize_admin(state: &AppState, headers: &HeaderMap) -> Result<(), Box<Response>> {
    let Some(token) = &state.cfg().admin_token else {
        return Err(Box::new(error_response(
            StatusCode::NOT_FOUND,
            "admin endpoints not enabled (no admin_token configured)",
        )));
    };
    let provided = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .map(|v| v.trim_start_matches("Bearer ").trim());
    if provided == Some(token.as_str()) {
        Ok(())
    } else {
        Err(Box::new(error_response(
            StatusCode::UNAUTHORIZED,
            "missing or invalid admin token",
        )))
    }
}

/// Seconds remaining until `until` from `now`, or null when `until` is None.
fn secs_remaining(until: Option<Instant>, now: Instant) -> Option<f64> {
    until.map(|t| t.saturating_duration_since(now).as_secs_f64())
}

pub async fn admin_status(State(state): State<SharedState>, headers: HeaderMap) -> Response {
    if let Err(resp) = authorize_admin(&state.0, &headers) {
        return *resp;
    }
    let router = state.0.router();
    let now = Instant::now();
    let deployments: Vec<Value> = router
        .deployments()
        .into_iter()
        .map(|d| {
            let windows: Vec<Value> = d
                .window_summary(now)
                .into_iter()
                .map(|w| {
                    json!({
                        "kind": w.kind,
                        "used": w.used,
                        "max": w.max,
                        "period_secs": w.period_secs,
                        "clears_in_secs": secs_remaining(w.next_slot, now),
                    })
                })
                .collect();
            let cooldown_secs = secs_remaining(router.cooldown_until(&d.key), now);
            let relay_failed_secs = secs_remaining(router.relay_failed_until(now, &d.key), now);
            let limit_requests: Vec<Value> = d
                .limits
                .requests
                .iter()
                .map(|l| json!({"value": l.value, "time_secs": l.time}))
                .collect();
            let limit_tokens: Vec<Value> = d
                .limits
                .tokens
                .iter()
                .map(|l| json!({"value": l.value, "time_secs": l.time}))
                .collect();
            json!({
                "deployment": d.key,
                "model": d.id,
                "upstream_model": d.upstream_model,
                "base_url": d.base_url,
                "unlimited": d.is_unlimited(),
                "quota_group": d.quota_group,
                "tool_calling": d.tool_calling,
                "context_window_tokens": d.context_window_tokens,
                "compaction_only": d.compaction_only,
                "spacing_secs": d.spacing.as_secs_f64(),
                "reasoning_effort": d.reasoning_effort,
                "requests_served": d.requests_served.load(Ordering::Relaxed),
                "tokens_served": d.tokens_served.load(Ordering::Relaxed),
                "limits_requests": limit_requests,
                "limits_tokens": limit_tokens,
                "cooldown_until_secs": cooldown_secs,
                "relay_failed_until_secs": relay_failed_secs,
                "windows": windows,
            })
        })
        .collect();

    let quota_groups: Vec<Value> = router
        .quota_groups()
        .into_iter()
        .map(|g| {
            let windows: Vec<Value> = g
                .window_summary(now)
                .into_iter()
                .map(|w| {
                    json!({
                        "kind": w.kind,
                        "used": w.used,
                        "max": w.max,
                        "period_secs": w.period_secs,
                        "clears_in_secs": secs_remaining(w.next_slot, now),
                    })
                })
                .collect();
            json!({
                "group": g.key,
                "windows": windows,
            })
        })
        .collect();

    (
        StatusCode::OK,
        Json(json!({
            "deployments": deployments,
            "quota_groups": quota_groups,
        })),
    )
        .into_response()
}

pub async fn admin_signatures(State(state): State<SharedState>, headers: HeaderMap) -> Response {
    if let Err(resp) = authorize_admin(&state.0, &headers) {
        return *resp;
    }
    let sigs = state.0.signatures.lock().unwrap();
    (
        StatusCode::OK,
        Json(json!({
            "size": sigs.len(),
            "capacity": sigs.capacity(),
            "recent_keys_masked": sigs.recent_keys_masked(5),
        })),
    )
        .into_response()
}
