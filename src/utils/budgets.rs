//! Build-time budget manifest: the fixed set of stack-resident objects.
//!
//! Single source of truth for inline capacities. Each named object lives
//! here; setting its cap to `0` makes it heap-only (the alias resolves to
//! the plain heap type). The sum of `size_of::<T>() * cap` over all stack
//! objects is asserted in `tests/unit/budgets.rs` to stay within a documented
//! per-call stack budget.

pub mod proxy {
    /// Event ring per sliding rate-limit window (requests + tokens).
    pub const LIMITER_WINDOW_EVENTS: usize = 64;
    /// Window slots per deployment (`request_limits` + `token_limits`).
    pub const LIMITER_WINDOWS: usize = 8;
    /// SSE reassembly tail (bytes) kept for usage/signature recovery.
    pub const SSE_REASSEMBLY_TAIL: usize = 512;
}

pub mod ui {
    /// Depth of the queued-send list in the UI toolbar.
    pub const PENDING_QUEUE: usize = 16;
    /// Message-index search results.
    pub const SEARCH_RESULTS: usize = 64;
    /// In-flight agent tool calls (started, not yet finished) keyed by call id.
    pub const PENDING_TOOL_CALLS: usize = 16;
}

#[cfg(test)]
mod tests {
    include!("../../tests/unit/budgets.rs");
}
