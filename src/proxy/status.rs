//! Status snapshots for the UI footer and routing visibility.
//!
//! These are plain data structures (egui-free, UI-agnostic). The proxy's
//! live state is queried through the router to produce a point-in-time
//! snapshot that a UI can render. The admin HTTP endpoint renders JSON from
//! the same underlying state; this module exists so the native UI can share
//! one typed snapshot path.

use {
    crate::{limiter::WindowStatus, router::Router},
    std::time::Instant,
};

/// One deployment's live usage snapshot.
#[derive(Debug, Clone)]
pub struct DeploymentStatus {
    /// Stable identity (`base_url::upstream_model`), also the cooldown key.
    pub key:                String,
    /// Client-facing model id.
    pub model:              String,
    pub upstream_model:     String,
    pub base_url:           String,
    /// True when this deployment has no rate limits or quota group.
    pub unlimited:          bool,
    pub quota_group:        Option<String>,
    /// Cumulative requests served since process start.
    pub requests_served:    u64,
    /// Cumulative upstream tokens recorded since process start.
    pub tokens_served:      u64,
    /// Cooldown end (after an upstream error), if any.
    pub cooldown_until:     Option<Instant>,
    /// Relay-failed exclusion end, if any.
    pub relay_failed_until: Option<Instant>,
    /// Optional context window capacity (tokens) for this model.
    pub context_window:     Option<u64>,
    /// Per-window usage (request + token limits).
    pub windows:            Vec<WindowStatus>,
}

/// Whole-proxy status: one entry per deployment.
#[derive(Debug, Clone, Default)]
pub struct ProxyStatus {
    pub deployments: Vec<DeploymentStatus>,
}

impl Router {
    /// Snapshot all deployments' live usage at `now`.
    pub fn status_snapshot(&self, now: Instant) -> ProxyStatus {
        let deployments = self
            .deployments()
            .into_iter()
            .map(|d| {
                DeploymentStatus {
                    key:                d.key.clone(),
                    model:              d.id.clone(),
                    upstream_model:     d.upstream_model.clone(),
                    base_url:           d.base_url.clone(),
                    unlimited:          d.is_unlimited(),
                    quota_group:        d.quota_group.clone(),
                    context_window:     d.context_window_tokens,
                    requests_served:    d
                        .requests_served
                        .load(std::sync::atomic::Ordering::Relaxed),
                    tokens_served:      d.tokens_served.load(std::sync::atomic::Ordering::Relaxed),
                    cooldown_until:     self.cooldown_until(&d.key),
                    relay_failed_until: self.relay_failed_until(now, &d.key),
                    windows:            d.window_summary(now),
                }
            })
            .collect();
        ProxyStatus { deployments }
    }
}

#[cfg(test)]
mod tests {
    use {
        super::*,
        crate::{
            config::{ModelConfig, UpstreamModel},
            limiter::RateLimit,
        },
        std::collections::HashMap,
    };

    fn model_with_limits(limits: Vec<RateLimit>) -> ModelConfig {
        ModelConfig {
            id:                "endpoint-m".to_string(),
            base_url:          "http://127.0.0.1:9/v1".to_string(),
            api_key:           None,
            reasoning_efforts: None,
            upstream_models:   vec![UpstreamModel {
                id:                         "m".to_string(),
                quota_group:                None,
                upstream_model:             Some("m".to_string()),
                tool_calling:               None,
                rpm_limit:                  None,
                tpm_limit:                  None,
                rpd_limit:                  None,
                tpd_limit:                  None,
                request_limits:             limits,
                token_limits:               vec![],
                request_thinking:           None,
                spacing_ratio:              None,
                sleep_between_calls_secs:   None,
                reasoning_effort:           None,
                reasoning_efforts:          None,
                inject_thought_signatures:  true,
                fallback_thought_signature: None,
                context_window_tokens:      None,
                compaction_only:            false,
                extra:                      HashMap::new(),
            }],
            extra:             HashMap::new(),
        }
    }

    #[test]
    fn snapshot_reports_limits_and_usage() {
        let router = Router::new(&[model_with_limits(vec![RateLimit {
            value: 10,
            time:  60.0,
        }])]);
        let now = Instant::now();
        let status = router.status_snapshot(now);
        assert_eq!(status.deployments.len(), 1);
        let d = &status.deployments[0];
        assert!(!d.unlimited);
        assert_eq!(d.model, "m");
        assert_eq!(d.windows.len(), 1);
        assert_eq!(d.windows[0].kind, "requests");
        assert_eq!(d.windows[0].max, 10);
        assert_eq!(d.requests_served, 0);
        assert_eq!(d.tokens_served, 0);
        assert!(d.cooldown_until.is_none());
        assert!(d.relay_failed_until.is_none());
    }

    #[test]
    fn snapshot_marks_unlimited_deployment() {
        let router = Router::new(&[model_with_limits(vec![])]);
        let status = router.status_snapshot(Instant::now());
        let d = &status.deployments[0];
        assert!(d.unlimited);
        assert!(d.windows.is_empty());
    }

    #[test]
    fn snapshot_reports_cooldown() {
        let router = Router::new(&[model_with_limits(vec![])]);
        let d = router.deployments().remove(0);
        let until = Instant::now() + std::time::Duration::from_secs(30);
        router.cooldown(&d, until);
        let status = router.status_snapshot(Instant::now());
        let d = &status.deployments[0];
        assert_eq!(d.cooldown_until, Some(until));
    }
}
