//! Prometheus scrape endpoint (`GET /metrics`).
//!
//! The process-wide counters live in [`super::metrics`] and are always on.
//! This handler reuses the admin bearer-token check (same protection as
//! `/v1/admin/status`) and appends per-deployment usage lines from the live
//! router snapshot under the `lithe_deployment_*` families.

use {
    super::admin::authorize_admin,
    crate::proxy::{SharedState, metrics},
    axum::{
        extract::State,
        http::{HeaderMap, header},
        response::{IntoResponse, Response},
    },
    std::sync::atomic::Ordering,
};

/// Escape a label value for Prometheus text format: backslash, double quote,
/// and newline.
fn escape_label_value(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            _ => out.push(ch),
        }
    }
    out
}

/// `GET /metrics` — Prometheus text format, gated by the admin token.
pub async fn metrics_scrape(State(state): State<SharedState>, headers: HeaderMap) -> Response {
    if let Err(resp) = authorize_admin(&state.0, &headers) {
        return *resp;
    }

    let mut text = metrics::scrape_process_prometheus();

    let router = state.0.router();
    let deployments = router.deployments();
    if !deployments.is_empty() {
        text.push_str("# TYPE lithe_deployment_requests_total counter\n");
        text.push_str("# TYPE lithe_deployment_tokens_total counter\n");
        for deployment in deployments {
            let model = escape_label_value(&deployment.id);
            let key = escape_label_value(&deployment.key);
            let requests = deployment.requests_served.load(Ordering::Relaxed);
            let tokens = deployment.tokens_served.load(Ordering::Relaxed);
            text.push_str(&format!(
                "lithe_deployment_requests_total{{model=\"{model}\",deployment=\"{key}\"}} \
                 {requests}\n"
            ));
            text.push_str(&format!(
                "lithe_deployment_tokens_total{{model=\"{model}\",deployment=\"{key}\"}} \
                 {tokens}\n"
            ));
        }
    }

    ([(header::CONTENT_TYPE, "text/plain; version=0.0.4")], text).into_response()
}

#[cfg(test)]
mod tests {
    use super::escape_label_value;

    #[test]
    fn label_value_escaping_handles_prometheus_specials() {
        assert_eq!(escape_label_value("plain"), "plain");
        assert_eq!(escape_label_value("a\"b"), "a\\\"b");
        assert_eq!(escape_label_value("a\\b"), "a\\\\b");
        assert_eq!(escape_label_value("a\nb"), "a\\nb");
    }
}
