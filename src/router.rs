use {
    crate::{
        config::{Config, DEFAULT_REASONING_EFFORTS, ModelConfig, UpstreamModel},
        limiter::{Availability, Limiter, LimiterSnapshot, Limits, QuotaGroup},
    },
    std::{
        collections::HashMap,
        sync::{
            Arc,
            Mutex,
            atomic::{AtomicU64, Ordering},
        },
        time::{Duration, Instant},
    },
};

/// Default compactor budget when a compactor deployment has no configured
/// context window.
pub const DEFAULT_COMPACTOR_BUDGET: u64 = 8192;
/// Output reserve kept for a compactor's summary response.
pub const COMPACTOR_OUTPUT_RESERVE: u64 = 512;

/// Combine a cooldown base with an upstream-stated rate-limit reset: the
/// effective length is the base floored, the parsed value capped at
/// `max_wait`, whichever is larger. Never retries faster than the base safety
/// margin, but honors longer stated resets.
pub(crate) fn cooldown_until(
    base: Duration,
    rate_limit_until: Option<Instant>,
    max_wait: Duration,
    now: Instant,
) -> Instant {
    let mut until = now + base.min(max_wait);
    if let Some(parsed) = rate_limit_until {
        let capped = parsed.min(now + max_wait);
        until = until.max(capped);
    }
    until
}

/// A single backend deployment bound to a client-facing model id.
#[derive(Debug)]
pub struct Deployment {
    pub id:                         String,
    pub base_url:                   String,
    pub api_key:                    Option<String>,
    pub upstream_model:             String,
    /// Stable identity (`base_url::upstream_model`) precomputed for use as a
    /// key in cooldown / relay-failed sets, avoiding per-lookup allocations.
    pub key:                        String,
    pub limits:                     Limits,
    /// Whether this deployment can serve tool-calling requests directly.
    pub tool_calling:               bool,
    /// Minimum gap inserted between consecutive selections of this deployment.
    pub spacing:                    Duration,
    /// Whether Gemini `thought_signature` extensions are added to echoed
    /// function calls for this deployment.
    pub inject_thought_signatures:  bool,
    /// Fallback signature used when no captured signature exists. `None`
    /// disables the fallback for this deployment.
    pub fallback_thought_signature: Option<String>,
    /// Per-model reasoning effort (`none`/`minimal`/`low`/`medium`/`high`/
    /// `xhigh`) injected upstream as `reasoning_effort` when the client
    /// request does not set one. See `config::UpstreamModel`.
    pub reasoning_effort:           Option<String>,
    /// Reasoning effort levels offered to the UI for this deployment: the
    /// model's `reasoning_efforts` list, else the provider's, else the
    /// built-in default.
    pub reasoning_efforts:          Vec<String>,
    /// Whether to request thinking/CoT tokens from the upstream. When true and
    /// no `reasoning_effort` is configured, a default `medium` effort is
    /// injected; the client's own thinking parameter always wins.
    pub request_thinking:           bool,
    /// Optional shared quota group name.
    pub quota_group:                Option<String>,
    /// Optional: context window capacity (tokens) for this model.
    pub context_window_tokens:      Option<u64>,
    /// Whether this model is used only for history compaction.
    pub compaction_only:            bool,
    /// Cumulative requests served by this deployment since process start.
    pub requests_served:            AtomicU64,
    /// Cumulative upstream tokens recorded for this deployment since process
    /// start.
    pub tokens_served:              AtomicU64,
    limiter:                        Mutex<Limiter>,
}

/// Minimum gap between consecutive selections of a deployment, derived from
/// the tightest request-limit period (`time / value`) scaled by
/// `spacing_ratio`. Zero when no request limit or ratio is configured.
fn spacing_duration(limits: &Limits, ratio: Option<f64>) -> Duration {
    let Some(ratio) = ratio.filter(|r| *r > 0.0 && r.is_finite()) else {
        return Duration::ZERO;
    };
    let min_period = limits
        .requests
        .iter()
        .filter(|l| l.value > 0)
        .map(|l| l.time / l.value as f64)
        .fold(f64::INFINITY, f64::min);
    let gap = min_period * ratio;
    if gap.is_finite() && gap > 0.0 {
        Duration::from_secs_f64(gap)
    } else {
        Duration::ZERO
    }
}

/// Effective minimum gap between consecutive selections of a deployment:
/// the larger of the `spacing_ratio`-derived spacing and the fixed
/// `sleep_between_calls_secs`. Zero when neither is configured.
fn effective_spacing(limits: &Limits, ratio: Option<f64>, fixed_secs: Option<f64>) -> Duration {
    let ratio_spacing = spacing_duration(limits, ratio);
    let fixed = fixed_secs
        .filter(|s| *s > 0.0 && s.is_finite())
        .map(Duration::from_secs_f64)
        .unwrap_or(Duration::ZERO);
    ratio_spacing.max(fixed)
}

/// Resolve the reasoning-effort levels offered for a deployment: the model's
/// own list, else the provider's list, else the built-in default.
fn resolve_reasoning_efforts(endpoint: &ModelConfig, model: &UpstreamModel) -> Vec<String> {
    if let Some(list) = &model.reasoning_efforts {
        return list.clone();
    }
    if let Some(list) = &endpoint.reasoning_efforts {
        return list.clone();
    }
    DEFAULT_REASONING_EFFORTS
        .iter()
        .map(|s| s.to_string())
        .collect()
}

impl Deployment {
    pub fn new(endpoint: &ModelConfig, model: &UpstreamModel) -> Self {
        let limits = model.limits();
        let base_url = endpoint.base_url.trim_end_matches('/').to_string();
        let upstream_model = model.upstream_model_name().to_string();
        Self {
            id:                         model.id.clone(),
            base_url:                   base_url.clone(),
            api_key:                    endpoint.api_key.clone(),
            upstream_model:             upstream_model.clone(),
            key:                        format!("{base_url}::{upstream_model}"),
            limits:                     limits.clone(),
            tool_calling:               model.supports_tools(),
            spacing:                    effective_spacing(
                &limits,
                model.spacing_ratio,
                model.sleep_between_calls_secs,
            ),
            request_thinking:           model.request_thinking.unwrap_or(false),
            quota_group:                model.quota_group.clone(),
            context_window_tokens:      model.context_window_tokens,
            compaction_only:            model.compaction_only,
            inject_thought_signatures:  model.inject_thought_signatures,
            fallback_thought_signature: model
                .effective_fallback_thought_signature()
                .map(str::to_string),
            reasoning_effort:           model.reasoning_effort.clone(),
            reasoning_efforts:          resolve_reasoning_efforts(endpoint, model),
            requests_served:            AtomicU64::new(0),
            tokens_served:              AtomicU64::new(0),
            limiter:                    Mutex::new(Limiter::new(limits)),
        }
    }

    pub fn is_unlimited(&self) -> bool { !self.limits.has_limits() && self.quota_group.is_none() }

    pub fn min_token_limit(&self) -> u64 {
        self.limits
            .tokens
            .iter()
            .map(|r| r.value)
            .min()
            .unwrap_or(u64::MAX)
    }

    /// Drop events from limit windows whose period exceeds
    /// `long_limit_min_secs` (e.g. RPD/day). Called after a successful probe
    /// of a long-blocked deployment so a stale local window cannot keep the
    /// model blocked once the provider has accepted a request.
    pub fn clear_long_limits(&self, long_limit_min_secs: f64) -> usize {
        self.limiter
            .lock()
            .unwrap()
            .clear_long_windows(long_limit_min_secs)
    }

    /// Check if a request with estimated_tokens would fit the model's context
    /// window. Returns false if context_window_tokens is set and
    /// estimated_tokens exceeds it.
    pub fn fits_context(&self, estimated_tokens: u64) -> bool {
        match self.context_window_tokens {
            Some(cap) => estimated_tokens <= cap,
            None => true,
        }
    }

    /// Token budget usable per summarization chunk for this compactor: its
    /// context window minus the summary output reserve, floored at 256.
    pub fn compaction_budget(&self) -> u64 {
        self.context_window_tokens
            .unwrap_or(DEFAULT_COMPACTOR_BUDGET)
            .saturating_sub(COMPACTOR_OUTPUT_RESERVE)
            .max(256)
    }

    /// Per-window usage snapshot for the admin status endpoint.
    pub fn window_summary(&self, now: Instant) -> Vec<crate::limiter::WindowStatus> {
        self.limiter.lock().unwrap().window_summary(now, 0)
    }
}

#[derive(Debug)]
pub struct Router {
    pools:                       HashMap<String, Vec<Arc<Deployment>>>,
    /// Round-robin cursor per pool.
    cursors:                     Mutex<HashMap<String, usize>>,
    /// deployment key -> time until which it is avoided after an upstream
    /// error.
    cooldowns:                   Mutex<HashMap<String, Instant>>,
    /// Consecutive upstream failures per deployment, for exponential cooldown
    /// backoff. Reset on success.
    failures:                    Mutex<HashMap<String, u32>>,
    /// Deployments that failed a tool request with 400 (unrepairable echo,
    /// e.g. Gemini missing a thought_signature), mapped to when they were
    /// marked. Excluded from tool-capable steering until the TTL elapses.
    relay_failed:                Mutex<std::collections::HashMap<String, Instant>>,
    /// How long a relay-failed exclusion lasts before the deployment is tried
    /// again.
    relay_failed_ttl:            Duration,
    /// Window period (seconds) above which a block is considered "long" and
    /// the client wait is probe-capped instead of sleeping the full retry.
    long_limit_min_secs:         f64,
    /// Mix-mode requests with an estimated token count above this are
    /// compacted even when every response model's context window would fit.
    compaction_threshold_tokens: Option<u64>,
    /// Optional jitter (seconds) added to computed cooldown durations to
    /// de-synchronize retries across deployments.
    retry_jitter_secs:           f64,
    /// Shared provider quotas, keyed by group name.
    quota_groups:                HashMap<String, Arc<QuotaGroup>>,
    /// Last served deployment key per client model (or $any).
    last_served:                 Mutex<HashMap<String, String>>,
}

#[derive(Debug)]
pub enum RouteError {
    UnknownModel(String),
    Blocked { retry_at: Instant, probe: bool },
}

/// Cursor key used by mix mode (`model: "any"`) selection across all models.
const ANY_CURSOR: &str = "$any";

impl Router {
    pub fn new(endpoints: &[ModelConfig]) -> Self {
        Self::with_relay_failed_ttl(endpoints, Duration::from_secs(300))
    }

    /// Build a router from a loaded config, honoring the relay-failure TTL
    /// and long-limit threshold. Used at startup and on config hot-reload.
    pub fn from_config(config: &Config) -> Self {
        Self::with_relay_failed_ttl(
            &config.models,
            Duration::from_secs(config.relay_failed_ttl_secs),
        )
        .with_long_limit_min_secs(config.long_limit_min_secs as f64)
        .with_compaction_threshold(config.compaction_threshold_tokens)
        .with_retry_jitter(config.retry_jitter_secs)
        .with_quota_groups(config.quota_groups.clone())
    }

    /// Build a router with a custom relay-failure exclusion TTL.
    pub fn with_relay_failed_ttl(endpoints: &[ModelConfig], relay_failed_ttl: Duration) -> Self {
        let mut pools: HashMap<String, Vec<Arc<Deployment>>> = HashMap::new();
        for endpoint in endpoints {
            for model in &endpoint.upstream_models {
                pools
                    .entry(model.id.clone())
                    .or_default()
                    .push(Arc::new(Deployment::new(endpoint, model)));
            }
        }
        let cursors = Mutex::new(HashMap::new());
        let cooldowns = Mutex::new(HashMap::new());
        let failures = Mutex::new(HashMap::new());
        let relay_failed = Mutex::new(std::collections::HashMap::new());
        Self {
            pools,
            cursors,
            cooldowns,
            failures,
            relay_failed,
            relay_failed_ttl,
            long_limit_min_secs: 600.0,
            compaction_threshold_tokens: None,
            retry_jitter_secs: 0.0,
            quota_groups: HashMap::new(),
            last_served: Mutex::new(HashMap::new()),
        }
    }

    /// Override the long-limit threshold (window period in seconds above which
    /// blocks are probe-capped).
    pub fn with_long_limit_min_secs(mut self, secs: f64) -> Self {
        self.long_limit_min_secs = secs;
        self
    }

    /// Set the mix-mode compaction threshold: requests whose estimated token
    /// count exceeds it are compacted even when every response model's
    /// context window would fit. `None` disables the threshold.
    pub fn with_compaction_threshold(mut self, threshold: Option<u64>) -> Self {
        self.compaction_threshold_tokens = threshold;
        self
    }

    /// Set the optional retry jitter (seconds) added to computed cooldown
    /// durations to de-synchronize retries across deployments.
    pub fn with_retry_jitter(mut self, jitter_secs: f64) -> Self {
        self.retry_jitter_secs = jitter_secs;
        self
    }

    /// Populate shared quota groups.
    pub fn with_quota_groups(mut self, groups: HashMap<String, Limits>) -> Self {
        self.quota_groups = groups
            .into_iter()
            .map(|(k, limits)| (k.clone(), Arc::new(QuotaGroup::new(k, limits))))
            .collect();
        self
    }

    /// Record that `d` rejected a tool request with 400 (an unrepairable
    /// echo); it is excluded from tool-capable steering until the TTL
    /// elapses.
    pub fn mark_relay_failed(&self, d: &Arc<Deployment>) {
        self.relay_failed
            .lock()
            .unwrap()
            .insert(d.key.clone(), Instant::now());
    }

    /// Keys of deployments currently excluded as relay-failed. Lazily drops
    /// entries whose TTL has elapsed.
    fn relay_failed_keys(&self, now: Instant) -> std::collections::HashSet<String> {
        let mut map = self.relay_failed.lock().unwrap();
        map.retain(|_, marked_at| {
            now.saturating_duration_since(*marked_at) < self.relay_failed_ttl
        });
        map.keys().cloned().collect()
    }

    /// Avoid `d` until `until` (extending any existing cooldown).
    pub fn cooldown(&self, d: &Arc<Deployment>, until: Instant) {
        let mut map = self.cooldowns.lock().unwrap();
        let entry = map.entry(d.key.clone()).or_insert(until);
        *entry = (*entry).max(until);
    }

    /// Record an upstream failure for `d` and cooldown it with exponential
    /// backoff: the base is scaled by `factor` per consecutive failure
    /// (30 → 60 → 120 → …), capped at `cap`. An upstream-stated reset
    /// (`parsed`) takes over when it is later (floored at the scaled base,
    /// capped at `cap`). Returns the instant the deployment becomes eligible
    /// again.
    pub fn cooldown_exp(
        &self,
        d: &Arc<Deployment>,
        base: Duration,
        factor: f64,
        cap: Duration,
        parsed: Option<Instant>,
        now: Instant,
    ) -> Instant {
        let n = {
            let mut failures = self.failures.lock().unwrap();
            let n = failures.entry(d.key.clone()).or_insert(0);
            *n += 1;
            *n
        };
        let multiplier = if factor > 1.0 {
            factor.powf((n - 1) as f64)
        } else {
            1.0
        };
        let scaled_base = Duration::from_secs_f64(base.as_secs_f64() * multiplier);
        let mut until = cooldown_until(scaled_base, parsed, cap, now);

        if self.retry_jitter_secs > 0.0 {
            let jitter_secs = rand::random_range(0.0..self.retry_jitter_secs);
            until = (until + Duration::from_secs_f64(jitter_secs)).min(now + cap);
        }

        let mut map = self.cooldowns.lock().unwrap();
        let entry = map.entry(d.key.clone()).or_insert(until);
        *entry = (*entry).max(until);
        until
    }

    /// Reset the consecutive-failure count for `d` after a successful request.
    pub fn record_success(&self, d: &Arc<Deployment>) {
        self.failures.lock().unwrap().remove(&d.key);
    }

    /// Earliest cooldown expiry among `pool` (or `now + 1s` when none are
    /// cooled). Used when every candidate is cooled down so the wait matches
    /// the actual cooldown rather than a fixed short backoff.
    fn earliest_cooldown_end(&self, pool: &[Arc<Deployment>], now: Instant) -> Instant {
        let map = self.cooldowns.lock().unwrap();
        let mut earliest: Option<Instant> = None;
        for d in pool {
            if let Some(until) = map.get(&d.key) {
                earliest = Some(earliest.map_or(*until, |a| a.min(*until)));
            }
        }
        earliest.unwrap_or(now + Duration::from_secs(1))
    }

    /// Whether any deployment serving `model` (or any deployment, when `model`
    /// is `None` for mix mode) can supply a fallback `thought_signature`. When
    /// true, tool echoes missing a stored signature can still be repaired and
    /// routed to Gemini instead of being diverted away.
    pub fn has_fallback_signature(&self, model: Option<&str>) -> bool {
        let mut deployments: Box<dyn Iterator<Item = &Arc<Deployment>>> = match model {
            Some(m) => {
                let Some(pool) = self.pools.get(m) else {
                    return false;
                };
                Box::new(pool.iter())
            },
            None => Box::new(self.pools.values().flatten()),
        };
        deployments.any(|d| d.fallback_thought_signature.is_some())
    }

    /// Deployment keys currently cooled down at `now`.
    fn cooled_down_keys(&self, now: Instant) -> std::collections::HashSet<String> {
        let map = self.cooldowns.lock().unwrap();
        map.iter()
            .filter(|(_, until)| **until > now)
            .map(|(k, _)| k.clone())
            .collect()
    }

    /// Snapshot every deployment's limiter windows, keyed by deployment key.
    /// Used to persist rate-limit state across restarts.
    pub fn limiter_snapshot(&self) -> Vec<(String, LimiterSnapshot)> {
        let mut out = Vec::new();
        for pool in self.pools.values() {
            for d in pool {
                let snap = d.limiter.lock().unwrap().snapshot();
                out.push((d.key.clone(), snap));
            }
        }
        for (key, group) in &self.quota_groups {
            let snap = group.limiter.lock().unwrap().snapshot();
            out.push((format!("group:{}", key), snap));
        }
        out
    }

    /// Restore persisted limiter state by deployment key. Unknown or stale
    /// entries are ignored by the limiter's own restore logic.
    pub fn restore_limiter_snapshots(&self, snapshots: &[(String, LimiterSnapshot)]) {
        let now = Instant::now();
        for (key, snap) in snapshots {
            if let Some(d) = self.find_deployment(key) {
                d.limiter.lock().unwrap().restore(snap, now);
            } else if let Some(group) = key
                .strip_prefix("group:")
                .and_then(|k| self.quota_groups.get(k))
            {
                group.limiter.lock().unwrap().restore(snap, now);
            }
        }
    }

    fn find_deployment(&self, key: &str) -> Option<Arc<Deployment>> {
        self.pools
            .values()
            .flatten()
            .find(|d| d.key == key)
            .cloned()
    }

    /// The quota group a deployment belongs to, if any.
    fn group_of(&self, d: &Deployment) -> Option<Arc<QuotaGroup>> {
        d.quota_group
            .as_ref()
            .and_then(|name| self.quota_groups.get(name))
            .cloned()
    }

    /// Combined availability of a deployment: both its private limiter and its
    /// quota group (if any) must have headroom. When either is blocked, the
    /// reported `retry_at` is the later of the two clear times (both must
    /// clear) and `long` is the OR of the two flags.
    fn combined_availability(
        &self,
        d: &Deployment,
        now: Instant,
        estimated_tokens: u64,
    ) -> Availability {
        let private = {
            let mut limiter = d.limiter.lock().unwrap();
            limiter.availability(now, estimated_tokens, self.long_limit_min_secs)
        };
        let group = self.group_of(d).map(|g| {
            let mut limiter = g.limiter.lock().unwrap();
            limiter.availability(now, estimated_tokens, self.long_limit_min_secs)
        });
        match (private, group) {
            (Availability::Available, None | Some(Availability::Available)) => {
                Availability::Available
            },
            (Availability::Available, Some(g)) => g,
            (g, None | Some(Availability::Available)) => g,
            (
                Availability::BlockedUntil {
                    retry_at: a,
                    long: la,
                },
                Some(Availability::BlockedUntil {
                    retry_at: b,
                    long: lb,
                }),
            ) => {
                Availability::BlockedUntil {
                    retry_at: a.max(b),
                    long:     la || lb,
                }
            },
        }
    }

    /// Reserve a seat on both the deployment and its quota group (group lock
    /// first, then deployment lock, so concurrent selections across models in
    /// one group serialize on the group and cannot collectively overshoot).
    /// Returns false if the seat is gone by the time the locks are taken (a
    /// concurrent request drained it).
    fn reserve(&self, d: &Arc<Deployment>, now: Instant, estimated_tokens: u64) -> bool {
        // Lock order: group first, then deployment. Every path takes the
        // group lock before the deployment lock, so holding both here cannot
        // deadlock with a concurrent reservation.
        let group = self.group_of(d);
        let group_guard = group.as_ref().map(|g| g.limiter.lock().unwrap());
        let mut deployment_guard = d.limiter.lock().unwrap();
        if !matches!(
            deployment_guard.availability(now, estimated_tokens, self.long_limit_min_secs),
            Availability::Available
        ) {
            return false;
        }
        if let Some(mut group_guard) = group_guard {
            if !matches!(
                group_guard.availability(now, estimated_tokens, self.long_limit_min_secs),
                Availability::Available
            ) {
                return false;
            }
            group_guard.record_request(now);
        }
        deployment_guard.record_request(now);
        true
    }

    pub fn model_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.pools.keys().cloned().collect();
        ids.sort();
        ids
    }

    /// Whether any deployment in `model`'s pool (or any model across all pools
    /// when `model` is `None`, i.e. mix/"any" mode) requests or supports
    /// reasoning effort. The UI uses this to enable its per-run effort
    /// selector. `None` is returned as `false` for an unknown model id.
    pub fn model_supports_reasoning(&self, model: Option<&str>) -> bool {
        let mut deployments: Box<dyn Iterator<Item = &Arc<Deployment>>> = match model {
            Some(m) => {
                match self.pools.get(m) {
                    Some(pool) => Box::new(pool.iter()),
                    None => return false,
                }
            },
            None => Box::new(self.pools.values().flatten()),
        };
        deployments.any(|d| d.reasoning_effort.is_some() || d.request_thinking)
    }

    /// Reasoning-effort levels available for `model`'s pool: the union across
    /// its deployments, deduped in canonical order. When `model` is `None`
    /// (mix mode), the union across all pools. Empty for an unknown model id.
    pub fn model_reasoning_efforts(&self, model: Option<&str>) -> Vec<&str> {
        let mut deployments: Box<dyn Iterator<Item = &Arc<Deployment>>> = match model {
            Some(m) => {
                match self.pools.get(m) {
                    Some(pool) => Box::new(pool.iter()),
                    None => return Vec::new(),
                }
            },
            None => Box::new(self.pools.values().flatten()),
        };
        let mut entries: Vec<(usize, &str)> = Vec::new();
        for d in &mut deployments {
            for effort in &d.reasoning_efforts {
                if let Some(rank) = DEFAULT_REASONING_EFFORTS.iter().position(|e| e == effort)
                    && !entries.iter().any(|(existing, _)| *existing == rank)
                {
                    entries.push((rank, effort));
                }
            }
        }
        entries.sort_by_key(|(rank, _)| *rank);
        entries.into_iter().map(|(_, effort)| effort).collect()
    }

    /// Model ids that can serve normal chat completions: those with at least
    /// one deployment that is not `compaction_only` in their pool. Compaction-
    /// only models are hidden from the public model list.
    pub fn chat_model_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self
            .pools
            .iter()
            .filter(|(_, pool)| pool.iter().any(|d| !d.compaction_only))
            .map(|(id, _)| id.clone())
            .collect();
        ids.sort();
        ids
    }

    /// Whether mix-mode routing should attempt compaction.
    ///
    /// Returns true when a compactor exists and the conversation
    /// (non-system/developer) token count exceeds the configured compaction
    /// threshold, or when no non-compaction deployment can fit the request
    /// (safety net; the only trigger without a configured threshold). Explicit
    /// model requests never compact.
    pub fn needs_compaction_mix(&self, estimated_tokens: u64, conversation_tokens: u64) -> bool {
        if !self.has_compactor_any() {
            return false;
        }
        let exceeds_threshold = self
            .compaction_threshold_tokens
            .is_some_and(|threshold| conversation_tokens > threshold);
        let nothing_fits = !self.fits_any_mix_response(estimated_tokens);
        exceeds_threshold || nothing_fits
    }

    /// Whether any pool contains at least one compaction-only deployment.
    pub fn has_compactor_any(&self) -> bool {
        self.pools
            .values()
            .any(|pool| pool.iter().any(|d| d.compaction_only))
    }

    /// Configured mix-mode compaction threshold; `None` disables the threshold
    /// (compaction then only triggers on context-cap overflow).
    pub fn compaction_threshold_tokens(&self) -> Option<u64> { self.compaction_threshold_tokens }

    /// Whether any deployment serving `model` fits the given estimated token
    /// count. Returns true if the model pool does not exist (unknown model
    /// or wildcard).
    pub fn fits_model(&self, model: &str, estimated_tokens: u64) -> bool {
        let Some(pool) = self.pools.get(model) else {
            return true;
        };
        pool.iter().any(|d| d.fits_context(estimated_tokens))
    }

    /// Whether any non-compaction deployment across all pools fits the given
    /// estimated token count.
    pub fn fits_any_mix_response(&self, estimated_tokens: u64) -> bool {
        self.pools.values().any(|pool| {
            pool.iter()
                .filter(|d| !d.compaction_only)
                .any(|d| d.fits_context(estimated_tokens))
        })
    }

    /// The smallest context-window cap among all non-compaction deployments
    /// across all pools. None when no response deployment has a cap.
    pub fn min_response_context_any(&self) -> Option<u64> {
        self.pools
            .values()
            .flat_map(|pool| pool.iter())
            .filter(|d| !d.compaction_only)
            .filter_map(|d| d.context_window_tokens)
            .min()
    }

    /// The smallest context-window cap among the non-compaction deployments
    /// serving `model_id`. None when the model is unknown or has no cap.
    /// Used by the UI to render conversation-window usage.
    pub fn context_window_for_model(&self, model_id: &str) -> Option<u64> {
        self.pools
            .get(model_id)?
            .iter()
            .filter(|d| !d.compaction_only)
            .filter_map(|d| d.context_window_tokens)
            .min()
    }

    /// All compaction-only deployments across pools, ordered smallest chunk
    /// budget first (ties by id). Cooled-down deployments are excluded; an
    /// empty result means every compactor is cooling down.
    pub fn compactor_candidates(&self, now: Instant) -> Result<Vec<Arc<Deployment>>, RouteError> {
        let compactors: Vec<Arc<Deployment>> = self
            .pools
            .values()
            .flat_map(|pool| pool.iter().cloned())
            .filter(|d| d.compaction_only)
            .collect();

        if compactors.is_empty() {
            return Err(RouteError::UnknownModel("mix".to_string()));
        }

        let cooled = self.cooled_down_keys(now);
        let mut available: Vec<Arc<Deployment>> = compactors
            .iter()
            .filter(|d| !cooled.contains(&d.key))
            .cloned()
            .collect();
        if available.is_empty() {
            return Err(RouteError::Blocked {
                retry_at: self.earliest_cooldown_end(&compactors, now),
                probe:    false,
            });
        }

        available.sort_by(|a, b| {
            a.compaction_budget()
                .cmp(&b.compaction_budget())
                .then_with(|| a.id.cmp(&b.id))
        });
        Ok(available)
    }

    /// Whether a compactor can accept one chunk of `chunk_tokens` right now.
    pub fn compactor_available_chunk(
        &self,
        d: &Deployment,
        now: Instant,
        chunk_tokens: u64,
    ) -> bool {
        !self.cooled_down_keys(now).contains(&d.key)
            && matches!(
                self.combined_availability(d, now, chunk_tokens),
                Availability::Available
            )
    }

    /// Fractional load 0..=1 relative to limits (used for least-loaded pick).
    /// Higher = busier. Unlimited deployments with no group return 0.0.
    async fn load_score(&self, d: &Arc<Deployment>, now: Instant, estimated_tokens: u64) -> f32 {
        let mut score = {
            let mut limiter = d.limiter.lock().unwrap();
            limiter.load_score(now, estimated_tokens)
        };
        if let Some(group) = self.group_of(d) {
            let mut limiter = group.limiter.lock().unwrap();
            score = score.max(limiter.load_score(now, estimated_tokens));
        }
        score
    }

    /// Reserve the least-loaded available deployment for `model`. Returns
    /// `Blocked` when every limited deployment is at a limit and no unlimited
    /// fallback exists; `retry_at` is the earliest moment a slot may free.
    pub async fn select(
        &self,
        model: &str,
        now: Instant,
        estimated_tokens: u64,
    ) -> Result<Arc<Deployment>, RouteError> {
        let Some(original_pool) = self.pools.get(model) else {
            return Err(RouteError::UnknownModel(model.to_string()));
        };

        // Skip deployments still cooling down after an upstream error.
        let cooled = self.cooled_down_keys(now);
        let pool: Vec<Arc<Deployment>> = original_pool
            .iter()
            .filter(|d| {
                !cooled.contains(&d.key) && !d.compaction_only && d.fits_context(estimated_tokens)
            })
            .cloned()
            .collect();
        if pool.is_empty() {
            // Every deployment is cooled down; wait until the earliest
            // cooldown ends rather than a fixed short backoff.
            return Err(RouteError::Blocked {
                retry_at: self.earliest_cooldown_end(original_pool, now),
                probe:    false,
            });
        }

        let (limited, unlimited): (Vec<_>, Vec<_>) = pool.iter().partition(|d| !d.is_unlimited());

        // Preference 1: limited deployments that currently have headroom.
        let mut candidates: Vec<(Arc<Deployment>, f32)> = Vec::new();
        let mut retry_at: Option<Instant> = None;
        let mut probe = false;
        for d in &limited {
            let score = self.load_score(d, now, estimated_tokens).await;
            match self.combined_availability(d, now, estimated_tokens) {
                Availability::Available => {
                    candidates.push(((*d).clone(), score));
                },
                Availability::BlockedUntil { retry_at: t, long } => {
                    // Earliest clear wins: sleeping until the latest clear
                    // oversleeps a slot that frees sooner.
                    retry_at = Some(retry_at.map_or(t, |a| a.min(t)));
                    if long {
                        probe = true;
                    }
                },
            }
        }

        if !candidates.is_empty() {
            for pick in self.ordered_candidates(candidates, model) {
                if self.reserve(&pick, now, estimated_tokens) {
                    self.advance_cursor(model);
                    pick.requests_served.fetch_add(1, Ordering::Relaxed);
                    self.record_served(model, &pick);
                    tracing::info!(
                        model = %model,
                        selected = %pick.id,
                        mode = "pool",
                        reason = "headroom",
                        "selected deployment"
                    );
                    return Ok(pick);
                }
            }
        }

        // Preference 2: unlimited fallback deployments (used only when every
        // limited deployment is exhausted). Distinct cursor key so this path
        // does not share the limited-pick rotation (83.3).
        if !unlimited.is_empty() {
            let fallback_key = format!("{model}:unlimited");
            let idx = {
                let mut cursors = self.cursors.lock().unwrap();
                let cursor = cursors.entry(fallback_key).or_insert(0);
                let i = *cursor;
                *cursor += 1;
                i
            };
            let pick = (*unlimited[idx % unlimited.len()]).clone();
            pick.limiter.lock().unwrap().record_request(now);
            pick.requests_served.fetch_add(1, Ordering::Relaxed);
            self.record_served(model, &pick);
            tracing::info!(
                model = %model,
                selected = %pick.id,
                mode = "pool",
                reason = "unlimited_fallback",
                "selected deployment"
            );
            return Ok(pick);
        }

        // Preference 3: nothing available; sleep until the earliest clear.
        match retry_at {
            Some(t) => Err(RouteError::Blocked { retry_at: t, probe }),
            // No limit is configured to predict from; back off briefly.
            None => {
                Err(RouteError::Blocked {
                    retry_at: now + Duration::from_secs(1),
                    probe:    false,
                })
            },
        }
    }

    /// Order candidates by preference: smallest token limit first, then
    /// least-loaded. Equally-preferred deployments (within epsilon) are
    /// rotated so the round-robin cursor chooses which one is tried first;
    /// the cursor is read here and advanced only on a successful reserve
    /// (`advance_cursor`), so failed reserves do not skew reselection.
    fn ordered_candidates(
        &self,
        mut candidates: Vec<(Arc<Deployment>, f32)>,
        cursor_key: &str,
    ) -> Vec<Arc<Deployment>> {
        if candidates.is_empty() {
            return Vec::new();
        }
        candidates.sort_by(|a, b| {
            let token_cmp = a.0.min_token_limit().cmp(&b.0.min_token_limit());
            if token_cmp != std::cmp::Ordering::Equal {
                token_cmp
            } else {
                a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal)
            }
        });
        let best_token_limit = candidates[0].0.min_token_limit();
        let best_load = candidates[0].1;
        let eps = 1e-6f32;
        let tied_count = candidates
            .iter()
            .take_while(|(d, load)| {
                d.min_token_limit() == best_token_limit && (*load - best_load).abs() <= eps
            })
            .count();
        if tied_count > 1 {
            let idx = {
                let mut cursors = self.cursors.lock().unwrap();
                let cursor = cursors.entry(cursor_key.to_string()).or_insert(0);
                *cursor
            };
            candidates[..tied_count].rotate_left(idx % tied_count);
        }
        candidates.into_iter().map(|(d, _)| d).collect()
    }

    /// Advance the round-robin cursor for `cursor_key` after a successful
    /// reserve, so the next call starts at the next equally-preferred pick.
    fn advance_cursor(&self, cursor_key: &str) {
        let mut cursors = self.cursors.lock().unwrap();
        let cursor = cursors.entry(cursor_key.to_string()).or_insert(0);
        *cursor += 1;
    }

    /// Select a deployment across ALL models (mix mode, `model: "any"`),
    /// cycling through every backend by usage. Unlimited deployments are
    /// fallbacks only; when every limited backend is at capacity, `Blocked`
    /// reports the earliest time a slot may free. When `only_capable` is set,
    /// only tool-capable deployments are eligible (all are eligible again if
    /// none exist).
    pub async fn select_any(
        &self,
        now: Instant,
        estimated_tokens: u64,
        only_capable: bool,
    ) -> Result<Arc<Deployment>, RouteError> {
        let all_deployments: Vec<Arc<Deployment>> =
            self.pools.values().flatten().cloned().collect();
        let cooled = self.cooled_down_keys(now);
        let all: Vec<Arc<Deployment>> = all_deployments
            .iter()
            .filter(|d| {
                !cooled.contains(&d.key) && !d.compaction_only && d.fits_context(estimated_tokens)
            })
            .cloned()
            .collect();
        let mut eligible = all;
        if only_capable {
            let relay_bad = self.relay_failed_keys(now);
            let capable: Vec<Arc<Deployment>> = eligible
                .iter()
                .filter(|d| d.tool_calling && !relay_bad.contains(&d.key))
                .cloned()
                .collect();
            if !capable.is_empty() {
                tracing::debug!(
                    capable = capable.len(),
                    total = eligible.len(),
                    "steering mix to tool-capable backends"
                );
                eligible = capable;
            } else {
                tracing::debug!(
                    total = eligible.len(),
                    "no tool-capable backends; widening mix selection"
                );
            }
        }
        let (limited, unlimited): (Vec<_>, Vec<_>) =
            eligible.into_iter().partition(|d| !d.is_unlimited());

        let mut candidates: Vec<(Arc<Deployment>, f32)> = Vec::new();
        let mut retry_at: Option<Instant> = None;
        let mut probe = false;
        for d in &limited {
            let score = self.load_score(d, now, estimated_tokens).await;
            match self.combined_availability(d, now, estimated_tokens) {
                Availability::Available => candidates.push(((*d).clone(), score)),
                Availability::BlockedUntil { retry_at: t, long } => {
                    // Earliest clear wins: sleeping until the latest clear
                    // oversleeps a slot that frees sooner.
                    retry_at = Some(retry_at.map_or(t, |a| a.min(t)));
                    if long {
                        probe = true;
                    }
                },
            }
        }

        if !candidates.is_empty() {
            for pick in self.ordered_candidates(candidates, ANY_CURSOR) {
                if self.reserve(&pick, now, estimated_tokens) {
                    self.advance_cursor(ANY_CURSOR);
                    pick.requests_served.fetch_add(1, Ordering::Relaxed);
                    self.record_served("any", &pick);
                    tracing::info!(
                        selected = %pick.id,
                        mode = "mix",
                        reason = "headroom",
                        "selected deployment"
                    );
                    return Ok(pick);
                }
            }
        }

        if !unlimited.is_empty() {
            let fallback_key = format!("{ANY_CURSOR}:unlimited");
            let idx = {
                let mut cursors = self.cursors.lock().unwrap();
                let cursor = cursors.entry(fallback_key).or_insert(0);
                let i = *cursor;
                *cursor += 1;
                i
            };
            let pick = unlimited[idx % unlimited.len()].clone();
            pick.limiter.lock().unwrap().record_request(now);
            pick.requests_served.fetch_add(1, Ordering::Relaxed);
            self.record_served("any", &pick);
            tracing::info!(
                selected = %pick.id,
                mode = "mix",
                reason = "unlimited_fallback",
                "selected deployment"
            );
            return Ok(pick);
        }

        match retry_at {
            Some(t) => {
                tracing::debug!(
                    retry_in_ms = t.saturating_duration_since(now).as_millis() as u64,
                    "all mix deployments at capacity"
                );
                Err(RouteError::Blocked { retry_at: t, probe })
            },
            None => {
                // No limit predicts a clear; fall back to the earliest
                // cooldown end (or a brief backoff when nothing is cooled).
                Err(RouteError::Blocked {
                    retry_at: self.earliest_cooldown_end(&all_deployments, now),
                    probe:    false,
                })
            },
        }
    }

    /// Pick the long-blocked deployment whose window clears soonest, if any
    /// long-blocked deployment exists (a window period above
    /// `long_limit_min_secs`). Used to send a probe request to a long-blocked
    /// backend after the probe interval elapses: the provider may have reset
    /// its quota before our local window ages out.
    pub async fn probe_candidate(
        &self,
        model: Option<&str>,
        now: Instant,
        estimated_tokens: u64,
        only_capable: bool,
    ) -> Option<Arc<Deployment>> {
        let cooled = self.cooled_down_keys(now);
        let mut eligible: Vec<Arc<Deployment>> = match model {
            Some(m) => {
                self.pools
                    .get(m)?
                    .iter()
                    .filter(|d| !cooled.contains(&d.key))
                    .cloned()
                    .collect()
            },
            None => {
                self.pools
                    .values()
                    .flatten()
                    .filter(|d| !cooled.contains(&d.key))
                    .cloned()
                    .collect()
            },
        };
        if only_capable {
            let relay_bad = self.relay_failed_keys(now);
            let capable: Vec<Arc<Deployment>> = eligible
                .iter()
                .filter(|d| d.tool_calling && !relay_bad.contains(&d.key))
                .cloned()
                .collect();
            if !capable.is_empty() {
                eligible = capable;
            }
        }
        let mut best: Option<(Instant, Arc<Deployment>)> = None;
        for d in eligible {
            let mut limiter = d.limiter.lock().unwrap();
            if let Availability::BlockedUntil { retry_at, long } =
                limiter.availability(now, estimated_tokens, self.long_limit_min_secs)
                && long
                && best.as_ref().is_none_or(|(best_at, _)| retry_at < *best_at)
            {
                best = Some((retry_at, d.clone()));
            }
        }
        best.map(|(_, d)| d)
    }

    /// Record token usage for a completed request on a deployment.
    pub async fn record_tokens(&self, d: &Arc<Deployment>, now: Instant, tokens: u64) {
        d.limiter.lock().unwrap().record_tokens(now, tokens);
        if let Some(group) = self.group_of(d) {
            group.limiter.lock().unwrap().record_tokens(now, tokens);
        }
        d.tokens_served.fetch_add(tokens, Ordering::Relaxed);
        crate::proxy::metrics::tokens_served(tokens);
    }

    pub fn quota_groups(&self) -> Vec<Arc<QuotaGroup>> {
        self.quota_groups.values().cloned().collect()
    }

    /// All deployments across every pool, deduplicated by key.
    pub fn deployments(&self) -> Vec<Arc<Deployment>> {
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        for pool in self.pools.values() {
            for d in pool {
                if seen.insert(d.key.clone()) {
                    out.push(d.clone());
                }
            }
        }
        out
    }

    /// When a deployment's cooldown ends, if it is currently cooling down.
    pub fn cooldown_until(&self, key: &str) -> Option<Instant> {
        self.cooldowns.lock().unwrap().get(key).copied()
    }

    /// Record that `model` was last served by `d` (used for routing
    /// visibility in the UI).
    pub fn record_served(&self, model: &str, d: &Arc<Deployment>) {
        self.last_served
            .lock()
            .unwrap()
            .insert(model.to_string(), d.key.clone());
    }

    /// The deployment key that last served `model`, if any.
    pub fn last_served(&self, model: &str) -> Option<String> {
        self.last_served.lock().unwrap().get(model).cloned()
    }

    /// When a deployment's relay-failed exclusion ends, if it is currently
    /// excluded and the exclusion has not yet expired (entries are pruned
    /// lazily on read).
    pub fn relay_failed_until(&self, now: Instant, key: &str) -> Option<Instant> {
        let map = self.relay_failed.lock().unwrap();
        match map.get(key) {
            Some(&at) if now < at + self.relay_failed_ttl => Some(at + self.relay_failed_ttl),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    include!("../tests/unit/router.rs");
}
