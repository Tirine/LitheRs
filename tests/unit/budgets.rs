use crate::utils::budgets;

/// Every declared budget is non-zero (zero is reserved for heap-only aliases,
/// which are not listed here). Enforced at compile time: the build fails if
/// any listed budget is zero.
#[test]
fn all_listed_budgets_are_positive() {
    const {
        assert!(budgets::proxy::LIMITER_WINDOW_EVENTS > 0);
    }
    const {
        assert!(budgets::proxy::LIMITER_WINDOWS > 0);
    }
    const {
        assert!(budgets::proxy::SSE_REASSEMBLY_TAIL > 0);
    }
    const {
        assert!(budgets::ui::PENDING_QUEUE > 0);
    }
    const {
        assert!(budgets::ui::SEARCH_RESULTS > 0);
    }
}

/// Worst-case stack footprint per deployment from the fixed budgets stays
/// within a documented per-call stack budget (engineering guardrail: the
/// containers add no heap until they spill, and these are the declared
/// resident ceilings).
#[test]
fn worst_case_stack_footprint_fits_guardrail() {
    // (u64 epoch_ms, u64 amount) event ring, per window.
    let event_ring_bytes =
        std::mem::size_of::<(u64, u64)>() * budgets::proxy::LIMITER_WINDOW_EVENTS;
    let windows_bytes = event_ring_bytes * budgets::proxy::LIMITER_WINDOWS;
    let sse_tail_bytes = budgets::proxy::SSE_REASSEMBLY_TAIL;
    let ui_queue_bytes = std::mem::size_of::<String>() * budgets::ui::PENDING_QUEUE;
    let ui_search_bytes = std::mem::size_of::<usize>() * budgets::ui::SEARCH_RESULTS;
    let ui_tool_calls_bytes = std::mem::size_of::<(String, (String, serde_json::Value))>()
        * budgets::ui::PENDING_TOOL_CALLS;

    let total =
        windows_bytes + sse_tail_bytes + ui_queue_bytes + ui_search_bytes + ui_tool_calls_bytes;
    // 16 KiB documented per-call stack budget.
    assert!(
        total <= 16 * 1024,
        "stack budgets exceed 16 KiB: {total} bytes"
    );
}
