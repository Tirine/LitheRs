//! Build-time budget manifest: the fixed set of stack-resident objects.
//!
//! Single source of truth for inline capacities. Each named object lives
//! here; setting its cap to `0` makes it heap-only (the alias resolves to
//! the plain heap type). The actual sizes of the resident container structs
//! are asserted in `tests/unit/budgets.rs` to stay within a documented
//! per-call stack budget.

/// Spill growth factor, as a percentage of the inline capacity, used when a
/// hybrid container first moves its contents to the heap (200 = 2× inline).
pub const SPILL_GROWTH_PERCENT: usize = 200;

/// Heap capacity reserved when a hybrid container spills, derived from the
/// configured [`SPILL_GROWTH_PERCENT`].
pub const fn spill_capacity(inline_capacity: usize) -> usize {
    inline_capacity * SPILL_GROWTH_PERCENT / 100
}

pub mod proxy {
    /// Event ring per sliding rate-limit window (requests + tokens).
    pub const LIMITER_WINDOW_EVENTS: usize = 64;
    /// Window slots per deployment (`request_limits` + `token_limits`).
    pub const LIMITER_WINDOWS: usize = 8;
    // The SSE reassembly tail deliberately has no budget: the production tail
    // is a runtime-capped heap capture (`BUF_CAP` in `src/proxy/sse.rs`), not
    // an inline ring.
}

pub mod ui {
    /// Depth of the queued-send list in the UI toolbar.
    pub const PENDING_QUEUE: usize = 16;
    /// Inline bytes per queued message before a `HybridString` spills to the
    /// heap (192 B holds a typical short prompt; longer prompts spill).
    pub const QUEUE_MESSAGE_INLINE_BYTES: usize = 192;
    /// Message-index search results.
    pub const SEARCH_RESULTS: usize = 64;
    /// In-flight agent tool calls (started, not yet finished) keyed by call id.
    pub const PENDING_TOOL_CALLS: usize = 16;
}

#[cfg(test)]
mod tests {
    include!("../../tests/unit/budgets.rs");
}
