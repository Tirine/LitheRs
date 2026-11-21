use {
    crate::utils::{budgets, deque::HybridDeque, vec::HybridVec},
    serde::{Deserialize, Serialize},
    std::time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

/// Current wall-clock time as milliseconds since the UNIX epoch.
fn epoch_ms_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// The clock frame (monotonic instant ↔ epoch millis) captured once per
/// process. Anchoring all conversions on a single frame keeps the epoch math
/// deterministic: equal supplied `Instant`s always map to equal epochs, and
/// simulated past/future clocks stay consistent.
fn clock_frame() -> &'static (Instant, u64) {
    static FRAME: std::sync::OnceLock<(Instant, u64)> = std::sync::OnceLock::new();
    FRAME.get_or_init(|| (Instant::now(), epoch_ms_now()))
}

/// Map a monotonic `Instant` (the caller's logical `now`) to epoch
/// milliseconds against the process clock frame. An `Instant` in the past
/// maps to an earlier epoch, a future one to a later epoch.
fn now_to_epoch(now: Instant) -> u64 {
    let (frame_instant, frame_epoch_ms) = *clock_frame();
    if now <= frame_instant {
        let age_ms = frame_instant.duration_since(now).as_millis() as u64;
        frame_epoch_ms.saturating_sub(age_ms)
    } else {
        let lead_ms = now.duration_since(frame_instant).as_millis() as u64;
        frame_epoch_ms.saturating_add(lead_ms)
    }
}

/// One rate limit: a maximum `value` over a `time` period in seconds.
/// Examples: 10 requests per 60.0s (RPM), 1_000 requests per 86400.0s (RPD),
/// 100_000 tokens per 60.0s (TPM).
#[derive(Debug, Clone, Copy, PartialEq, serde::Deserialize)]
pub struct RateLimit {
    pub value: u64,
    pub time:  f64,
}

impl RateLimit {
    fn period(&self) -> Duration { Duration::from_secs_f64(self.time.max(0.05)) }
}

/// Per-deployment (or per-shared-quota-group) limits. Empty vectors mean
/// unlimited.
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct Limits {
    pub requests: Vec<RateLimit>,
    pub tokens:   Vec<RateLimit>,
}

impl Limits {
    pub fn has_limits(&self) -> bool { !self.requests.is_empty() || !self.tokens.is_empty() }
}

/// Snapshot of one limit window used by the admin status endpoint.
#[derive(Debug, Clone)]
pub struct WindowStatus {
    pub kind:        &'static str,
    pub used:        u64,
    pub max:         u64,
    pub period_secs: f64,
    pub next_slot:   Option<Instant>,
}

/// A shared quota group wrapping a `Limiter` across multiple deployments.
#[derive(Debug)]
pub struct QuotaGroup {
    pub key:     String,
    pub limiter: std::sync::Mutex<Limiter>,
}

impl QuotaGroup {
    pub fn new(key: String, limits: Limits) -> Self {
        Self {
            key,
            limiter: std::sync::Mutex::new(Limiter::new(limits)),
        }
    }

    pub fn window_summary(&self, now: Instant) -> Vec<WindowStatus> {
        self.limiter.lock().unwrap().window_summary(now, 0)
    }
}

/// One window's event list: inline up to the budgeted capacity, spilling to
/// the heap beyond it (a fixed ring silently overwriting would corrupt
/// rate-limit accounting under bursts).
type WindowEvents = HybridDeque<(u64, u64), { budgets::proxy::LIMITER_WINDOW_EVENTS }>;

/// A sliding window counting weighted events (requests weigh 1, tokens weigh n)
/// over a fixed period. Events carry epoch-millis timestamps so the window
/// survives restarts exactly (monotonic `Instant`s cannot represent time
/// before process boot). The public API still speaks `Instant`; conversions
/// happen at the boundary.
#[derive(Debug)]
struct SlidingWindow {
    value:  u64,
    period: Duration,
    /// (epoch_ms, amount), oldest first.
    events: WindowEvents,
}

impl SlidingWindow {
    fn new(limit: RateLimit) -> Self {
        Self {
            value:  limit.value,
            period: limit.period(),
            events: WindowEvents::new(),
        }
    }

    fn prune(&mut self, now_epoch_ms: u64) {
        let period_ms = self.period.as_millis() as u64;
        let cutoff = now_epoch_ms.saturating_sub(period_ms);
        while self.events.front().is_some_and(|(t, _)| *t < cutoff) {
            self.events.pop_front();
        }
    }

    fn sum(&self) -> u64 { self.events.iter().map(|(_, n)| n).sum() }

    fn count(&self) -> u64 { self.events.len() as u64 }
}

/// Serializable snapshot of one window for persistence across restarts.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WindowSnapshot {
    pub period_secs: f64,
    /// (epoch_ms, amount), oldest first.
    pub events:      Vec<(u64, u64)>,
}

/// Serializable snapshot of a limiter's windows.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LimiterSnapshot {
    pub request_windows: Vec<WindowSnapshot>,
    pub token_windows:   Vec<WindowSnapshot>,
}

#[derive(Debug)]
pub struct Limiter {
    request_windows: HybridVec<SlidingWindow, { budgets::proxy::LIMITER_WINDOWS }>,
    token_windows:   HybridVec<SlidingWindow, { budgets::proxy::LIMITER_WINDOWS }>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Availability {
    /// The model can take a request now.
    Available,
    /// The model is at a limit; `retry_at` is when it next has headroom.
    /// `long` is set when the blocking window has a period above the
    /// long-limit threshold (the caller may probe-cap the wait).
    BlockedUntil { retry_at: Instant, long: bool },
}

impl Limiter {
    pub fn new(limits: Limits) -> Self {
        Self {
            request_windows: limits
                .requests
                .iter()
                .copied()
                .map(SlidingWindow::new)
                .collect(),
            token_windows:   limits
                .tokens
                .iter()
                .copied()
                .map(SlidingWindow::new)
                .collect(),
        }
    }

    /// Check whether a request with `estimated_tokens` headroom would fit.
    /// Does not mutate state. `long_limit_min_secs` is the threshold above
    /// which a blocking window is reported as "long".
    pub fn availability(
        &mut self,
        now: Instant,
        estimated_tokens: u64,
        long_limit_min_secs: f64,
    ) -> Availability {
        let (retry_at, long, _) = self.scan(now, estimated_tokens, long_limit_min_secs);
        match retry_at {
            Some(t) => Availability::BlockedUntil { retry_at: t, long },
            None => Availability::Available,
        }
    }

    /// Drop all events from windows whose period exceeds `long_limit_min_secs`
    /// (e.g. RPD/day, monthly). Used after a successful probe of a
    /// long-blocked deployment, so a stale local window cannot keep the model
    /// blocked once the provider has accepted a request. Returns the number of
    /// windows cleared.
    pub fn clear_long_windows(&mut self, long_limit_min_secs: f64) -> usize {
        let mut cleared = 0;
        for window in self
            .request_windows
            .iter_mut()
            .chain(&mut self.token_windows)
        {
            if window.period.as_secs_f64() > long_limit_min_secs {
                window.events.clear();
                cleared += 1;
            }
        }
        cleared
    }

    /// Snapshot current windows for persistence. Events already carry epoch
    /// millis, so this is a direct copy.
    pub fn snapshot(&self) -> LimiterSnapshot {
        let windows = |ws: &HybridVec<SlidingWindow, { budgets::proxy::LIMITER_WINDOWS }>| {
            ws.iter()
                .map(|w| {
                    WindowSnapshot {
                        period_secs: w.period.as_secs_f64(),
                        events:      w.events.iter().copied().collect(),
                    }
                })
                .collect()
        };
        LimiterSnapshot {
            request_windows: windows(&self.request_windows),
            token_windows:   windows(&self.token_windows),
        }
    }

    /// Restore persisted window events. Stale events (older than the window
    /// period) are discarded. Events are stored as epoch millis, so they are
    /// restored exactly regardless of the process uptime.
    pub fn restore(&mut self, snap: &LimiterSnapshot, now: Instant) {
        let now_epoch_ms = now_to_epoch(now);
        for (window, saved) in self.request_windows.iter_mut().zip(&snap.request_windows) {
            restore_window(window, saved, now_epoch_ms);
        }
        for (window, saved) in self.token_windows.iter_mut().zip(&snap.token_windows) {
            restore_window(window, saved, now_epoch_ms);
        }
        // Re-prune the now-anchored windows to drop anything that aged out
        // while the process was down.
        for window in self
            .request_windows
            .iter_mut()
            .chain(&mut self.token_windows)
        {
            window.prune(now_epoch_ms);
        }
    }

    /// Human-readable summary of which limits are currently at capacity and
    /// when each clears. Used for diagnostics when a deployment is blocked.
    pub fn blocked_detail(
        &mut self,
        now: Instant,
        estimated_tokens: u64,
        long_limit_min_secs: f64,
    ) -> String {
        let (_, _, statuses) = self.scan(now, estimated_tokens, long_limit_min_secs);
        let parts: Vec<String> = statuses
            .into_iter()
            .filter_map(|s| {
                let clear_secs = s.next_slot?.saturating_duration_since(now).as_secs().max(1);
                Some(format!(
                    "{} {}/{} over {:.0}s (clears in {clear_secs}s)",
                    s.kind, s.used, s.max, s.period_secs
                ))
            })
            .collect();
        if parts.is_empty() {
            "(no limits at capacity)".to_string()
        } else {
            parts.join("; ")
        }
    }

    /// Per-window usage for the admin status endpoint. Mirrors
    /// [`Self::blocked_detail`] but reports every window, not just those at
    /// capacity.
    pub fn window_summary(&mut self, now: Instant, estimated_tokens: u64) -> Vec<WindowStatus> {
        let (_, _, statuses) = self.scan(now, estimated_tokens, f64::INFINITY);
        statuses
    }

    /// Evaluate all windows: the earliest retry time (if any) plus a
    /// diagnostic snapshot of each window. Nearest times are computed in epoch
    /// millis (exact) and then converted to `Instant` for the caller.
    fn scan(
        &mut self,
        now: Instant,
        estimated_tokens: u64,
        long_limit_min_secs: f64,
    ) -> (Option<Instant>, bool, Vec<WindowStatus>) {
        let now_epoch_ms = now_to_epoch(now);
        let mut retry_at: Option<Instant> = None;
        let mut long = false;
        let mut statuses = Vec::new();

        for window in &mut self.request_windows {
            window.prune(now_epoch_ms);
            let used = window.count();
            let next_slot = if used >= window.value {
                let period_ms = window.period.as_millis() as u64;
                let next_epoch = window
                    .events
                    .front()
                    .map(|(t, _)| t + period_ms)
                    .unwrap_or(now_epoch_ms);
                let next = now + Duration::from_millis(next_epoch.saturating_sub(now_epoch_ms));
                retry_at = Some(retry_at.map_or(next, |a| a.max(next)));
                if window.period.as_secs_f64() > long_limit_min_secs {
                    long = true;
                }
                Some(next)
            } else {
                None
            };
            statuses.push(WindowStatus {
                kind: "requests",
                used,
                max: window.value,
                period_secs: window.period.as_secs_f64(),
                next_slot,
            });
        }

        for window in &mut self.token_windows {
            window.prune(now_epoch_ms);
            let used = window.sum();
            let projected = used.saturating_add(estimated_tokens);
            let next_slot = if projected > window.value {
                let next_epoch = next_token_slot_epoch(window, now_epoch_ms, projected);
                let next = now + Duration::from_millis(next_epoch.saturating_sub(now_epoch_ms));
                retry_at = Some(retry_at.map_or(next, |a| a.max(next)));
                if window.period.as_secs_f64() > long_limit_min_secs {
                    long = true;
                }
                Some(next)
            } else {
                None
            };
            statuses.push(WindowStatus {
                kind: "tokens",
                used,
                max: window.value,
                period_secs: window.period.as_secs_f64(),
                next_slot,
            });
        }

        (retry_at, long, statuses)
    }

    /// Fractional load 0..=1 relative to limits; 0.0 when unlimited.
    pub fn load_score(&mut self, now: Instant, estimated_tokens: u64) -> f32 {
        let now_epoch_ms = now_to_epoch(now);
        let mut score = 0.0f32;
        for window in &mut self.request_windows {
            window.prune(now_epoch_ms);
            score = score.max(window.count() as f32 / window.value as f32);
        }
        for window in &mut self.token_windows {
            window.prune(now_epoch_ms);
            score = score.max((window.sum() + estimated_tokens) as f32 / window.value as f32);
        }
        score
    }

    /// Record one admitted request (call after availability == Available).
    pub fn record_request(&mut self, now: Instant) {
        let now_epoch_ms = now_to_epoch(now);
        for window in &mut self.request_windows {
            window.events.push_back((now_epoch_ms, 1));
        }
    }

    /// Record token usage after a response completes.
    pub fn record_tokens(&mut self, now: Instant, tokens: u64) {
        if tokens == 0 {
            return;
        }
        let now_epoch_ms = now_to_epoch(now);
        for window in &mut self.token_windows {
            window.events.push_back((now_epoch_ms, tokens));
        }
    }
}

fn restore_window(window: &mut SlidingWindow, saved: &WindowSnapshot, now_epoch_ms: u64) {
    let period_ms = (saved.period_secs * 1000.0) as u64;
    window.events.clear();
    window.events.extend(
        saved
            .events
            .iter()
            .copied()
            .filter(|(t, _)| t + period_ms > now_epoch_ms),
    );
}

fn next_token_slot_epoch(window: &SlidingWindow, now_epoch_ms: u64, projected: u64) -> u64 {
    // We need projected - value tokens to fall out of the window. Walk from the
    // oldest charge until enough has left the window.
    let period_ms = window.period.as_millis() as u64;
    let mut need_to_expire = projected - window.value;
    for (t, n) in &window.events {
        if *n >= need_to_expire {
            return (*t + period_ms).max(now_epoch_ms);
        }
        need_to_expire -= n;
    }
    // The estimate alone is near/over the limit; wait a full period.
    now_epoch_ms + period_ms
}

#[cfg(test)]
mod tests {
    include!("../tests/unit/limiter.rs");
}
