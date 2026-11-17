use {
    crate::{
        config::{Config, ModelConfig, UpstreamModel},
        limiter::{Availability, Limiter, LimiterSnapshot, Limits},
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
    /// Fallback `thought_signature` injected into echoed function calls that
    /// lack a stored signature. `None` disables the fallback for this
    /// deployment.
    pub fallback_thought_signature: Option<String>,
    /// Per-model reasoning effort (`minimal`/`low`/`medium`/`high`/`xhigh`)
    /// injected upstream as `reasoning_effort` when the client request does
    /// not set one. See `config::UpstreamModel`.
    pub reasoning_effort:           Option<String>,
    /// Whether to request thinking/CoT tokens from the upstream. When true and
    /// no `reasoning_effort` is configured, a default `medium` effort is
    /// injected; the client's own thinking parameter always wins.
    pub request_thinking:           bool,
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
            fallback_thought_signature: model
                .effective_fallback_thought_signature()
                .map(str::to_string),
            reasoning_effort:           model.reasoning_effort.clone(),
            requests_served:            AtomicU64::new(0),
            tokens_served:              AtomicU64::new(0),
            limiter:                    Mutex::new(Limiter::new(limits)),
        }
    }

    pub fn is_unlimited(&self) -> bool { !self.limits.has_limits() }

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

    /// Per-window usage snapshot for the admin status endpoint.
    pub fn window_summary(&self, now: Instant) -> Vec<crate::limiter::WindowStatus> {
        self.limiter.lock().unwrap().window_summary(now, 0)
    }
}

#[derive(Debug)]
pub struct Router {
    /// model id -> deployments serving it, in config order.
    pools:               HashMap<String, Vec<Arc<Deployment>>>,
    /// Round-robin cursor per pool.
    cursors:             Mutex<HashMap<String, usize>>,
    /// deployment key -> time until which it is avoided after an upstream
    /// error.
    cooldowns:           Mutex<HashMap<String, Instant>>,
    /// Consecutive upstream failures per deployment, for exponential cooldown
    /// backoff. Reset on success.
    failures:            Mutex<HashMap<String, u32>>,
    /// Deployments that failed a tool request with 400 (unrepairable echo,
    /// e.g. Gemini missing a thought_signature), mapped to when they were
    /// marked. Excluded from tool-capable steering until the TTL elapses.
    relay_failed:        Mutex<std::collections::HashMap<String, Instant>>,
    /// How long a relay-failed exclusion lasts before the deployment is tried
    /// again.
    relay_failed_ttl:    Duration,
    /// Window period (seconds) above which a block is considered "long" and
    /// the client wait is probe-capped instead of sleeping the full retry.
    long_limit_min_secs: f64,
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
        }
    }

    /// Override the long-limit threshold (window period in seconds above which
    /// blocks are probe-capped).
    pub fn with_long_limit_min_secs(mut self, secs: f64) -> Self {
        self.long_limit_min_secs = secs;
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
        let until = cooldown_until(scaled_base, parsed, cap, now);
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
        out
    }

    /// Restore persisted limiter state by deployment key. Unknown or stale
    /// entries are ignored by the limiter's own restore logic.
    pub fn restore_limiter_snapshots(&self, snapshots: &[(String, LimiterSnapshot)]) {
        let now = Instant::now();
        for (key, snap) in snapshots {
            if let Some(d) = self.find_deployment(key) {
                d.limiter.lock().unwrap().restore(snap, now);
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

    pub fn model_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.pools.keys().cloned().collect();
        ids.sort();
        ids
    }

    /// Fractional load 0..=1 relative to limits (used for least-loaded pick).
    /// Higher = busier. Unlimited deployments always return 0.0.
    async fn load_score(&self, d: &Arc<Deployment>, now: Instant, estimated_tokens: u64) -> f32 {
        let mut limiter = d.limiter.lock().unwrap();
        limiter.load_score(now, estimated_tokens)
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
            .filter(|d| !cooled.contains(&d.key))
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
            {
                let mut limiter = d.limiter.lock().unwrap();
                match limiter.availability(now, estimated_tokens, self.long_limit_min_secs) {
                    Availability::Available => {
                        candidates.push(((*d).clone(), score));
                    },
                    Availability::BlockedUntil { retry_at: t, long } => {
                        let detail =
                            limiter.blocked_detail(now, estimated_tokens, self.long_limit_min_secs);
                        let retry_in_ms = t.saturating_duration_since(now).as_millis() as u64;
                        tracing::debug!(
                            deployment = %d.id,
                            detail = %detail,
                            retry_in_ms,
                            "deployment at capacity"
                        );
                        // Earliest clear wins: sleeping until the latest clear
                        // oversleeps a slot that frees sooner.
                        retry_at = Some(retry_at.map_or(t, |a| a.min(t)));
                        if long {
                            probe = true;
                        }
                    },
                }
            }
        }

        if !candidates.is_empty() {
            let pick = self
                .pick_least_loaded(candidates, model)
                .expect("candidates non-empty");
            pick.limiter.lock().unwrap().record_request(now);
            pick.requests_served.fetch_add(1, Ordering::Relaxed);
            tracing::info!(
                model = %model,
                selected = %pick.id,
                mode = "pool",
                reason = "headroom",
                "selected deployment"
            );
            return Ok(pick);
        }

        // Preference 2: unlimited fallback deployments (used only when every
        // limited deployment is exhausted).
        if !unlimited.is_empty() {
            let idx = {
                let mut cursors = self.cursors.lock().unwrap();
                let cursor = cursors.entry(model.to_string()).or_insert(0);
                let i = *cursor;
                *cursor += 1;
                i
            };
            let pick = (*unlimited[idx % unlimited.len()]).clone();
            pick.limiter.lock().unwrap().record_request(now);
            pick.requests_served.fetch_add(1, Ordering::Relaxed);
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

    /// Pick from least-loaded candidates, breaking ties (within epsilon) by
    /// round-robin under `cursor_key`.
    fn pick_least_loaded(
        &self,
        mut candidates: Vec<(Arc<Deployment>, f32)>,
        cursor_key: &str,
    ) -> Option<Arc<Deployment>> {
        if candidates.is_empty() {
            return None;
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
        let tied: Vec<Arc<Deployment>> = candidates
            .into_iter()
            .take_while(|(d, load)| {
                d.min_token_limit() == best_token_limit && (*load - best_load).abs() <= eps
            })
            .map(|(d, _)| d)
            .collect();
        let idx = {
            let mut cursors = self.cursors.lock().unwrap();
            let cursor = cursors.entry(cursor_key.to_string()).or_insert(0);
            let i = *cursor;
            *cursor += 1;
            i
        };
        Some(tied[idx % tied.len()].clone())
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
            .filter(|d| !cooled.contains(&d.key))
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
            let mut limiter = d.limiter.lock().unwrap();
            match limiter.availability(now, estimated_tokens, self.long_limit_min_secs) {
                Availability::Available => candidates.push(((*d).clone(), score)),
                Availability::BlockedUntil { retry_at: t, long } => {
                    let detail =
                        limiter.blocked_detail(now, estimated_tokens, self.long_limit_min_secs);
                    let retry_in_ms = t.saturating_duration_since(now).as_millis() as u64;
                    tracing::debug!(
                        deployment = %d.id,
                        detail = %detail,
                        retry_in_ms,
                        "deployment at capacity"
                    );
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
            let pick = self
                .pick_least_loaded(candidates, ANY_CURSOR)
                .expect("candidates non-empty");
            pick.limiter.lock().unwrap().record_request(now);
            pick.requests_served.fetch_add(1, Ordering::Relaxed);
            tracing::info!(
                selected = %pick.id,
                mode = "mix",
                reason = "headroom",
                "selected deployment"
            );
            return Ok(pick);
        }

        if !unlimited.is_empty() {
            let idx = {
                let mut cursors = self.cursors.lock().unwrap();
                let cursor = cursors.entry(ANY_CURSOR.to_string()).or_insert(0);
                let i = *cursor;
                *cursor += 1;
                i
            };
            let pick = unlimited[idx % unlimited.len()].clone();
            pick.limiter.lock().unwrap().record_request(now);
            pick.requests_served.fetch_add(1, Ordering::Relaxed);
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
        d.tokens_served.fetch_add(tokens, Ordering::Relaxed);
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
    use {super::*, crate::limiter::RateLimit, std::collections::HashMap};

    /// Build a single-endpoint config exposing one upstream model.
    fn test_model(id: &str, name: &str, rpm: Option<u32>, tpm: Option<u64>) -> ModelConfig {
        ModelConfig {
            id:              format!("endpoint-{id}"),
            base_url:        "http://127.0.0.1:9/v1".to_string(),
            api_key:         None,
            upstream_models: vec![UpstreamModel {
                id:                         id.to_string(),
                upstream_model:             Some(name.to_string()),
                tool_calling:               None,
                rpm_limit:                  rpm,
                tpm_limit:                  tpm,
                rpd_limit:                  None,
                tpd_limit:                  None,
                request_limits:             vec![],
                token_limits:               vec![],
                request_thinking:           None,
                spacing_ratio:              None,
                sleep_between_calls_secs:   None,
                reasoning_effort:           None,
                fallback_thought_signature: None,
                extra:                      HashMap::new(),
            }],
            extra:           HashMap::new(),
        }
    }

    /// Build a config exposing one upstream model with raw request limits.
    fn test_model_limits(id: &str, name: &str, limits: Vec<RateLimit>) -> ModelConfig {
        ModelConfig {
            id:              format!("endpoint-{id}"),
            base_url:        "http://127.0.0.1:9/v1".to_string(),
            api_key:         None,
            upstream_models: vec![UpstreamModel {
                id:                         id.to_string(),
                upstream_model:             Some(name.to_string()),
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
                fallback_thought_signature: None,
                extra:                      HashMap::new(),
            }],
            extra:           HashMap::new(),
        }
    }

    #[tokio::test]
    async fn blocked_reports_earliest_slot_clear() {
        // Two deployments in the same pool, both exhausted, clearing at
        // different times (60s vs 10s). `Blocked` must report the earliest
        // clear so the caller does not oversleep past a freed slot.
        let router = Router::new(&[
            test_model_limits(
                "m",
                "slow",
                vec![RateLimit {
                    value: 1,
                    time:  60.0,
                }],
            ),
            test_model_limits(
                "m",
                "fast",
                vec![RateLimit {
                    value: 1,
                    time:  10.0,
                }],
            ),
        ]);
        let now = Instant::now();
        router.select("m", now, 0).await.unwrap();
        router
            .select("m", now + Duration::from_secs(5), 0)
            .await
            .unwrap();

        // Both are now at capacity; the earliest clear is ≤ 15s from `now`
        // (10s after the last of the two slots was consumed), never 60s.
        match router.select("m", now + Duration::from_secs(6), 0).await {
            Err(RouteError::Blocked { retry_at, .. }) => {
                let wait = retry_at.saturating_duration_since(now);
                assert!(
                    wait < Duration::from_secs(20),
                    "expected earliest clear, slept {wait:?}"
                );
            },
            other => panic!("expected Blocked, got {other:?}"),
        }

        // Same property for `any` mode across all models.
        match router
            .select_any(now + Duration::from_secs(6), 0, false)
            .await
        {
            Err(RouteError::Blocked { retry_at, .. }) => {
                let wait = retry_at.saturating_duration_since(now);
                assert!(
                    wait < Duration::from_secs(20),
                    "expected earliest clear in any mode, slept {wait:?}"
                );
            },
            other => panic!("expected Blocked in any mode, got {other:?}"),
        }
    }

    #[test]
    fn spacing_duration_scales_tightest_request_period() {
        let rpm10 = Limits {
            requests: vec![RateLimit {
                value: 10,
                time:  60.0,
            }],
            tokens:   vec![],
        };
        // rpm 10 → 6s period; ratio 0.5 → 3s.
        assert_eq!(
            spacing_duration(&rpm10, Some(0.5)),
            Duration::from_secs_f64(3.0)
        );

        // Multiple request limits: the tightest period wins
        // (rpm 10 → 6s vs rpd 500 → 172.8s).
        let combined = Limits {
            requests: vec![
                RateLimit {
                    value: 500,
                    time:  86400.0,
                },
                RateLimit {
                    value: 10,
                    time:  60.0,
                },
            ],
            tokens:   vec![],
        };
        assert_eq!(
            spacing_duration(&combined, Some(0.5)),
            Duration::from_secs_f64(3.0)
        );

        // Token-only limit → no request period to scale; no spacing.
        let tokens_only = Limits {
            requests: vec![],
            tokens:   vec![RateLimit {
                value: 100_000,
                time:  60.0,
            }],
        };
        assert_eq!(spacing_duration(&tokens_only, Some(0.5)), Duration::ZERO);

        // Ratio unset, zero, or negative-ish → no spacing.
        assert_eq!(spacing_duration(&rpm10, None), Duration::ZERO);
        assert_eq!(spacing_duration(&rpm10, Some(0.0)), Duration::ZERO);
    }

    #[test]
    fn effective_spacing_precedence() {
        let rpm10 = Limits {
            requests: vec![RateLimit {
                value: 10,
                time:  60.0,
            }],
            tokens:   vec![],
        };
        // Fixed only (applies even with no ratio).
        assert_eq!(
            effective_spacing(&rpm10, None, Some(2.0)),
            Duration::from_secs_f64(2.0)
        );
        // Ratio only (unchanged behavior).
        assert_eq!(
            effective_spacing(&rpm10, Some(0.5), None),
            Duration::from_secs_f64(3.0)
        );
        // Both: the larger wins.
        assert_eq!(
            effective_spacing(&rpm10, Some(0.5), Some(2.0)),
            Duration::from_secs_f64(3.0)
        );
        assert_eq!(
            effective_spacing(&rpm10, Some(0.5), Some(4.0)),
            Duration::from_secs_f64(4.0)
        );
        // Fixed unset/zero/negative/non-finite → no spacing.
        assert_eq!(effective_spacing(&rpm10, None, Some(0.0)), Duration::ZERO);
        assert_eq!(effective_spacing(&rpm10, None, Some(-1.0)), Duration::ZERO);
        assert_eq!(
            effective_spacing(&rpm10, None, Some(f64::NAN)),
            Duration::ZERO
        );
    }

    #[tokio::test]
    async fn unknown_model_is_error() {
        let router = Router::new(&[test_model("a", "a-up", Some(10), None)]);
        match router.select("nope", Instant::now(), 0).await {
            Err(RouteError::UnknownModel(m)) => assert_eq!(m, "nope"),
            other => panic!("expected UnknownModel, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn cycles_across_limited_pool_by_load() {
        let router = Router::new(&[
            test_model("m", "m-1", Some(10), None),
            test_model("m", "m-2", Some(10), None),
        ]);
        let first = router.select("m", Instant::now(), 0).await.unwrap();
        let second = router.select("m", Instant::now(), 0).await.unwrap();
        // The first pick recorded load on one deployment; the second must pick
        // the other (least-loaded).
        assert_ne!(first.upstream_model, second.upstream_model);
    }

    #[tokio::test]
    async fn falls_back_to_unlimited_when_limited_exhausted() {
        let router = Router::new(&[
            test_model("m", "limited", Some(1), None),
            test_model("m", "unlimited", None, None), // unlimited fallback
        ]);
        let now = Instant::now();
        let limited = router.select("m", now, 0).await.unwrap();
        assert_eq!(limited.upstream_model, "limited");

        // Limited slot now used; the next pick must hit the unlimited fallback.
        let fallback = router.select("m", now, 0).await.unwrap();
        assert_eq!(fallback.upstream_model, "unlimited");
        assert!(fallback.is_unlimited());

        // Unlimited endpoint never blocks.
        let _ = router.select("m", now, 0).await.unwrap();
    }

    #[tokio::test]
    async fn returns_blocked_when_all_limited_at_capacity_without_fallback() {
        let router = Router::new(&[test_model("m", "m-1", Some(1), None)]);
        let now = Instant::now();
        let _first = router.select("m", now, 0).await.unwrap();
        match router.select("m", now, 0).await {
            Err(RouteError::Blocked { retry_at, .. }) => {
                assert!(retry_at > now);
            },
            other => panic!("expected Blocked, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn blocked_reports_probe_when_long_window_blocks() {
        // A single deployment blocked by a long-period window (86400s) must
        // surface `probe: true` so the caller caps the wait and retries.
        let router = Router::new(&[test_model_limits(
            "m",
            "daily",
            vec![RateLimit {
                value: 1,
                time:  86400.0,
            }],
        )]);
        let now = Instant::now();
        router.select("m", now, 0).await.unwrap();
        match router.select("m", now + Duration::from_secs(1), 0).await {
            Err(RouteError::Blocked { probe: true, .. }) => {},
            other => panic!("expected probe Blocked, got {other:?}"),
        }
    }

    #[test]
    fn backoff_escalates_caps_and_resets_on_success() {
        let cfg = test_model("m", "http://127.0.0.1:9/v1", Some(10), None);
        let d = Arc::new(Deployment::new(&cfg, &cfg.upstream_models[0]));
        let router = Router::new(&[]);
        let base = Duration::from_secs(30);
        let cap = Duration::from_secs(300);
        let t0 = Instant::now();

        let a = router.cooldown_exp(&d, base, 2.0, cap, None, t0);
        assert_eq!(a - t0, Duration::from_secs(30));
        let b = router.cooldown_exp(&d, base, 2.0, cap, None, t0);
        assert_eq!(b - t0, Duration::from_secs(60));
        let c = router.cooldown_exp(&d, base, 2.0, cap, None, t0);
        assert_eq!(c - t0, Duration::from_secs(120));
        let d4 = router.cooldown_exp(&d, base, 2.0, cap, None, t0);
        assert_eq!(d4 - t0, Duration::from_secs(240));
        // Capped at `cap`.
        let e = router.cooldown_exp(&d, base, 2.0, cap, None, t0);
        assert_eq!(e - t0, Duration::from_secs(300));

        // Success resets the consecutive-failure count.
        router.record_success(&d);
        let f = router.cooldown_exp(&d, base, 2.0, cap, None, t0);
        assert_eq!(f - t0, Duration::from_secs(30));

        // Factor ≤ 1 disables escalation.
        let g = router.cooldown_exp(&d, base, 1.0, cap, None, t0);
        assert_eq!(g - t0, Duration::from_secs(30));

        // Upstream-stated reset composes but respects the cap.
        let parsed = t0 + Duration::from_secs(400);
        let h = router.cooldown_exp(&d, base, 2.0, cap, Some(parsed), t0);
        assert_eq!(h - t0, Duration::from_secs(300));
    }

    #[test]
    fn earliest_cooldown_end_uses_min_across_pool() {
        let cfg_a = test_model("a", "a-up", Some(10), None);
        let cfg_b = test_model("b", "b-up", Some(10), None);
        let d_a = Arc::new(Deployment::new(&cfg_a, &cfg_a.upstream_models[0]));
        let d_b = Arc::new(Deployment::new(&cfg_b, &cfg_b.upstream_models[0]));
        let router = Router::new(&[]);
        let t0 = Instant::now();
        router.cooldown(&d_a, t0 + Duration::from_secs(10));
        let end = router.earliest_cooldown_end(std::slice::from_ref(&d_a), t0);
        assert_eq!(end - t0, Duration::from_secs(10));
        // Nothing cooled -> brief backoff.
        let end2 = router.earliest_cooldown_end(std::slice::from_ref(&d_b), t0);
        assert_eq!(end2 - t0, Duration::from_secs(1));
    }

    #[tokio::test]
    async fn tpm_limits_contribute_to_selection() {
        // Two deployments: one with a tight TPM, one looser. The tight one is
        // preferred while it can still hold the request; once the request
        // exceeds the tight deployment's remaining headroom it spills to the
        // looser one.
        let router = Router::new(&[
            test_model("m", "tight", None, Some(1000)),
            test_model("m", "loose", None, Some(10_000)),
        ]);
        let now = Instant::now();
        let first = router.select("m", now, 0).await.unwrap();
        assert_eq!(first.upstream_model, "tight");
        // Charge most of the tight window; a small request still fits.
        router.record_tokens(&first, now, 900).await;

        let second = router
            .select("m", now + Duration::from_secs(1), 100)
            .await
            .unwrap();
        assert_eq!(second.upstream_model, "tight");

        // A request exceeding the remaining tight headroom spills to loose.
        let third = router
            .select("m", now + Duration::from_secs(2), 200)
            .await
            .unwrap();
        assert_eq!(third.upstream_model, "loose");
    }

    #[tokio::test]
    async fn any_mode_cycles_across_models() {
        let router = Router::new(&[
            test_model("a", "a-up", Some(10), None),
            test_model("b", "b-up", Some(10), None),
        ]);
        let now = Instant::now();
        let first = router.select_any(now, 0, false).await.unwrap();
        // The first pick recorded load on one model; the second must pick the
        // other (least-loaded across all models).
        let second = router.select_any(now, 0, false).await.unwrap();
        assert_ne!(first.id, second.id);
    }

    #[tokio::test]
    async fn any_mode_bans_unknown_models() {
        let router = Router::new(&[test_model("a", "a-up", Some(10), None)]);
        match router.select("nope", Instant::now(), 0).await {
            Err(RouteError::UnknownModel(m)) => assert_eq!(m, "nope"),
            other => panic!("expected UnknownModel, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn any_mode_falls_back_to_unlimited() {
        let router = Router::new(&[
            test_model("a", "a-up", Some(1), None),
            test_model("u", "u-up", None, None),
        ]);
        let now = Instant::now();
        let first = router.select_any(now, 0, false).await.unwrap();
        assert_eq!(first.id, "a");
        // `a`'s single slot is used; the next mix call must fall back to `u`.
        let second = router.select_any(now, 0, false).await.unwrap();
        assert_eq!(second.id, "u");
    }

    #[tokio::test]
    async fn cooled_down_deployment_is_skipped() {
        let router = Router::new(&[
            test_model("m", "a-up", Some(10), None),
            test_model("m", "b-up", Some(10), None),
        ]);
        let now = Instant::now();
        let first = router.select("m", now, 0).await.unwrap();
        router.cooldown(&first, now + Duration::from_secs(60));
        let second = router.select("m", now, 0).await.unwrap();
        assert_ne!(first.upstream_model, second.upstream_model);
    }

    #[tokio::test]
    async fn limited_preferred_repeatedly_then_unlimited_then_recovers() {
        // One model with 5 slots per 0.4s, one unlimited. The limited one must
        // be preferred for its 5 slots, then the unlimited one until the window
        // clears, then the limited one again.
        let mut limited = test_model("a", "a-up", None, None);
        limited.upstream_models[0].request_limits = vec![RateLimit {
            value: 5,
            time:  0.4,
        }];
        let router = Router::new(&[limited, test_model("u", "u-up", None, None)]);

        let t0 = Instant::now();
        for _ in 0..5 {
            let d = router.select_any(t0, 0, false).await.unwrap();
            assert_eq!(d.id, "a", "limited model should serve its full allowance");
        }
        let d = router.select_any(t0, 0, false).await.unwrap();
        assert_eq!(d.id, "u", "limited window full; unlimited fallback");
        let d = router
            .select_any(t0 + Duration::from_millis(500), 0, false)
            .await
            .unwrap();
        assert_eq!(d.id, "a", "limited slot cleared; preferred again");
    }

    #[tokio::test]
    async fn relay_failed_deployment_is_excluded_from_tool_steering() {
        let router = Router::new(&[
            test_model("g", "g-up", Some(10), None),
            test_model("m", "m-up", Some(10), None),
        ]);
        let now = Instant::now();
        let first = router.select_any(now, 0, true).await.unwrap();
        router.mark_relay_failed(&first);
        let second = router.select_any(now, 0, true).await.unwrap();
        assert_ne!(first.id, second.id);
    }

    #[tokio::test]
    async fn relay_failed_exclusion_decays_after_ttl() {
        let router = Router::with_relay_failed_ttl(
            &[
                test_model("g", "g-up", Some(10), None),
                test_model("m", "m-up", Some(10), None),
            ],
            Duration::from_millis(50),
        );
        let t0 = Instant::now();
        let first = router.select_any(t0, 0, true).await.unwrap();
        router.mark_relay_failed(&first);
        // While excluded, the other deployment always wins.
        for _ in 0..4 {
            let d = router.select_any(t0, 0, true).await.unwrap();
            assert_ne!(d.id, first.id);
        }
        // After the TTL elapses, the excluded deployment is eligible again.
        let t_after = t0 + Duration::from_millis(200);
        let mut saw_first = false;
        for _ in 0..4 {
            let d = router.select_any(t_after, 0, true).await.unwrap();
            if d.id == first.id {
                saw_first = true;
            }
        }
        assert!(
            saw_first,
            "relay-failed deployment must become eligible after TTL"
        );
    }

    #[tokio::test]
    async fn any_mode_steers_tool_requests_to_capable_backends() {
        // `g` is flagged tool_calling=false (Gemini-like); `m` is capable. A
        // tool request must be steered to `m` even though `g` has equal load.
        let mut no_tools = test_model("g", "g-up", Some(10), None);
        no_tools.upstream_models[0].tool_calling = Some(false);
        let router = Router::new(&[no_tools, test_model("m", "m-up", Some(10), None)]);

        let d = router.select_any(Instant::now(), 0, true).await.unwrap();
        assert_eq!(d.id, "m");
        // Without tools both are eligible; either may serve.
        let d = router.select_any(Instant::now(), 0, false).await.unwrap();
        assert!(d.id == "g" || d.id == "m");
    }

    #[tokio::test]
    async fn any_mode_tool_request_widens_when_no_capable_backend() {
        // Only a tool-incapable deployment exists: a tool request must still be
        // served by it (relay handles the signature) rather than fail.
        let mut no_tools = test_model("g", "g-up", Some(10), None);
        no_tools.upstream_models[0].tool_calling = Some(false);
        let router = Router::new(&[no_tools]);

        let d = router.select_any(Instant::now(), 0, true).await.unwrap();
        assert_eq!(d.id, "g");
    }

    #[tokio::test]
    async fn pool_prefers_smaller_token_limit_when_request_fits() {
        // Pool with small-TPM (8k), large-TPM (100k), and unlimited fallback.
        let router = Router::new(&[
            test_model("m", "large", Some(10), Some(100_000)),
            test_model("m", "small", Some(10), Some(8_000)),
            test_model("m", "unlim", None, None),
        ]);
        let now = Instant::now();

        // Small request (1k tokens) fits both: small-TPM must win.
        let d1 = router.select("m", now, 1_000).await.unwrap();
        assert_eq!(d1.upstream_model, "small");

        // Second small request: even though `small` now has higher load_score,
        // it still has headroom so it continues to serve small requests first.
        let d2 = router.select("m", now, 1_000).await.unwrap();
        assert_eq!(d2.upstream_model, "small");

        // Large request (20k tokens) exceeds small-TPM (8k): skips straight to
        // large-TPM.
        let d3 = router.select("m", now, 20_000).await.unwrap();
        assert_eq!(d3.upstream_model, "large");

        // Saturate `small` tokens (record 7_500 tokens used); a 1k request now
        // spills to `large`.
        router.record_tokens(&d1, now, 7_500).await;
        let d4 = router.select("m", now, 1_000).await.unwrap();
        assert_eq!(d4.upstream_model, "large");

        // Exhaust `large` as well; falls back to unlimited.
        router.record_tokens(&d3, now, 100_000).await;
        let d5 = router.select("m", now, 1_000).await.unwrap();
        assert_eq!(d5.upstream_model, "unlim");
    }

    #[tokio::test]
    async fn mix_prefers_smaller_token_limit_when_request_fits() {
        let router = Router::new(&[
            test_model("big", "big-up", Some(10), Some(100_000)),
            test_model("tiny", "tiny-up", Some(10), Some(8_000)),
            test_model("rpm_only", "rpm-up", Some(10), None),
        ]);
        let now = Instant::now();

        // Small request picks tiny-TPM first, preserving big-TPM and rpm-only
        // (no TPM cap).
        let d1 = router.select_any(now, 1_000, false).await.unwrap();
        assert_eq!(d1.id, "tiny");

        // Large request (20k) cannot fit tiny (8k); picks big (100k) before
        // rpm-only (u64::MAX).
        let d2 = router.select_any(now, 20_000, false).await.unwrap();
        assert_eq!(d2.id, "big");

        // Huge request (200k) exceeds both tiny and big; falls through to
        // rpm-only (no token limit).
        let d3 = router.select_any(now, 200_000, false).await.unwrap();
        assert_eq!(d3.id, "rpm_only");
    }

    #[tokio::test]
    async fn equal_token_limits_still_cycle_by_load_and_round_robin() {
        let router = Router::new(&[
            test_model("m", "a", Some(10), Some(10_000)),
            test_model("m", "b", Some(10), Some(10_000)),
        ]);
        let now = Instant::now();

        let d1 = router.select("m", now, 100).await.unwrap();
        let d2 = router.select("m", now, 100).await.unwrap();
        assert_ne!(
            d1.upstream_model, d2.upstream_model,
            "equal-TPM deployments must still cycle"
        );
    }
}
