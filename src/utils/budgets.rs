//! Proxy/UI budget extensions on top of the generic `lithe-rs-utils`
//! manifest. The generic spill constants are re-exported from the crate so
//! `crate::utils::budgets::spill_capacity` continues to resolve.

pub use lithe_rs_utils::budgets::{SPILL_GROWTH_PERCENT, spill_capacity};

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
    /// Depth of the agent-event timeline ring buffer.
    pub const TIMELINE_EVENTS: usize = 500;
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
