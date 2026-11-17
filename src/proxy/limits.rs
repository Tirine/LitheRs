use super::*;

pub(super) const MAX_PLAUSIBLE_RESET_SECS: u64 = 7 * 24 * 3600;

pub(super) fn unix_now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Decode a numeric rate-limit reset header value into a duration, reporting
/// which encoding it matched. Providers disagree on units: some send seconds
/// until reset, some milliseconds, some an absolute epoch timestamp (again in
/// seconds or milliseconds). Each interpretation is checked against a
/// plausibility window so at most one survives in practice; the small
/// ambiguous mid-range (delta-seconds vs delta-ms for the same magnitude) is
/// resolved toward delta-seconds, which the `max_wait_secs` cap keeps safe.
pub(super) fn normalize_reset(value: u64) -> Option<(Duration, &'static str)> {
    let now_s = unix_now_secs();
    // Absolute epoch seconds: value - now.
    if let Some(d) = value.checked_sub(now_s)
        && d <= MAX_PLAUSIBLE_RESET_SECS
    {
        return Some((Duration::from_secs(d), "epoch-seconds"));
    }
    // Absolute epoch milliseconds: value / 1000 - now.
    if let Some(d) = (value / 1000).checked_sub(now_s)
        && d <= MAX_PLAUSIBLE_RESET_SECS
    {
        return Some((Duration::from_secs(d), "epoch-millis"));
    }
    // Relative seconds.
    if value <= MAX_PLAUSIBLE_RESET_SECS {
        return Some((Duration::from_secs(value), "delta-seconds"));
    }
    // Relative milliseconds.
    if value <= MAX_PLAUSIBLE_RESET_SECS * 1000 {
        return Some((Duration::from_secs(value / 1000), "delta-millis"));
    }
    None
}

/// Extract the upstream's stated rate-limit reset time from a 429/503
/// response. Returns (duration until reset, source label, encoding scheme).
/// Sources, in preference order: `Retry-After` header (integer seconds or
/// HTTP-date), provider reset headers (`x-ratelimit-reset` and friends,
/// normalized for seconds/millis/epoch ambiguity), and numeric
/// `retry_after`/`reset` fields in the JSON error body. `None` when nothing
/// parseable is present.
pub(super) fn limit_reset_time(
    headers: &header::HeaderMap,
    body: Option<&Value>,
) -> Option<(Duration, &'static str, &'static str)> {
    if let Some(value) = headers.get("retry-after").and_then(|v| v.to_str().ok()) {
        let value = value.trim();
        if let Ok(secs) = value.parse::<u64>() {
            return Some((Duration::from_secs(secs), "retry-after", "delta-seconds"));
        }
        if let Ok(secs) = value.parse::<f64>()
            && secs.is_finite()
            && secs >= 0.0
        {
            return Some((
                Duration::from_secs_f64(secs),
                "retry-after",
                "fractional-seconds",
            ));
        }
        if let Ok(date) = httpdate::parse_http_date(value) {
            let now = std::time::SystemTime::now();
            if let Ok(d) = date.duration_since(now) {
                return Some((d, "retry-after", "http-date"));
            }
        }
    }
    for name in [
        "x-ratelimit-reset",
        "ratelimit-reset",
        "x-ratelimit-reset-seconds",
    ] {
        let Some(value) = headers.get(name).and_then(|v| v.to_str().ok()) else {
            continue;
        };
        let Ok(parsed) = value.trim().parse::<u64>() else {
            continue;
        };
        if let Some((d, scheme)) = normalize_reset(parsed) {
            return Some((d, "header-reset", scheme));
        }
    }
    if let Some(body) = body {
        for key in ["retry_after", "retry-after", "reset", "retryAfter"] {
            let field = body
                .pointer(&format!("/error/{key}"))
                .or_else(|| body.get(key));
            if let Some(value) = field.and_then(|v| v.as_u64()) {
                return Some((Duration::from_secs(value), "body-reset", "delta-seconds"));
            }
        }
    }
    None
}

/// Best-effort extraction of an upstream `error.message` string, tolerating
/// both `{"error": {...}}` and `[{"error": {...}}]` shapes (Gemini uses the
/// latter).
pub(super) fn extract_error_message(value: &Value) -> Option<String> {
    match value {
        Value::Object(_) => {
            value
                .get("error")
                .and_then(|e| e.get("message"))
                .and_then(|m| m.as_str())
                .map(str::to_string)
        },
        Value::Array(items) => items.iter().find_map(extract_error_message),
        _ => None,
    }
}

/// True when the upstream rejected the request content (safety filter) rather
/// than failing transiently. Such rejections are deterministic per request:
/// retrying or re-selecting another deployment cannot succeed, so callers
/// should return the refusal immediately instead of entering the cooldown /
/// retry loop.
pub(super) fn is_content_filter_error(value: &Value) -> bool {
    let error = value.get("error").unwrap_or(&Value::Null);
    let kind = error
        .get("type")
        .and_then(|t| t.as_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let code = error
        .get("code")
        .and_then(|c| c.as_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if kind == "content_filter_error" || code == "content_filter" {
        return true;
    }
    extract_error_message(value).is_some_and(|msg| {
        let msg = msg.to_ascii_lowercase();
        msg.contains("content filter") || msg.contains("potentially dangerous or harmful content")
    })
}

pub(super) fn usage_tokens(payload: &Value) -> Option<u64> {
    let usage = payload.get("usage")?;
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
