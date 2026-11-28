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
        assert!(budgets::ui::PENDING_QUEUE > 0);
    }
    const {
        assert!(budgets::ui::SEARCH_RESULTS > 0);
    }
    const {
        assert!(budgets::ui::PENDING_TOOL_CALLS > 0);
    }
    const {
        assert!(budgets::ui::QUEUE_MESSAGE_INLINE_BYTES > 0);
    }
    const {
        assert!(budgets::SPILL_GROWTH_PERCENT > 0);
    }
}

/// Heap capacity reserved on spill follows the configured growth percent.
#[test]
fn spill_capacity_follows_configured_growth() {
    assert_eq!(budgets::spill_capacity(64), 128);
    assert_eq!(budgets::spill_capacity(8), 16);
    assert_eq!(budgets::spill_capacity(1), 2);
    assert_eq!(budgets::spill_capacity(0), 0);
}

/// Worst-case resident footprint of the actual container structs stays within a
/// documented budget. These are real struct sizes (inline arrays plus control
/// fields), not just payload bytes.
///
/// Measured (2026-11-28, x86_64):
///   `Limiter`                             = 17,184 B (two `HybridVec<SlidingWindow,
///                                             8>`, each window embedding a
///                                             `HybridDeque<(u64, u64), 64>`)
///   `HybridDeque<HybridString<192>, 16>`  =  3,352 B (inline string payload)
///   `HybridVec<usize, 64>`                =    528 B
///   `HybridMap<String, (String, Value), 16>` = 1,424 B
///   total                                 = 22,488 B
///
/// The limiter and the UI containers live on the heap (inside `Arc<Router>` and
/// the egui app), so this is a resident-memory ceiling, not per-call stack. The
/// documented budget is 32 KiB; if a stricter 16 KiB ceiling is ever desired,
/// the knobs are `LIMITER_WINDOW_EVENTS` and `LIMITER_WINDOWS`.
#[test]
fn resident_stack_footprint_fits_guardrail() {
    use crate::{
        limiter::Limiter,
        utils::{
            buf::StackBuf, deque::HybridDeque, map::HybridMap, string::HybridString, vec::HybridVec,
        },
    };

    let limiter_bytes = std::mem::size_of::<Limiter>();
    let ui_queue_bytes = std::mem::size_of::<
        HybridDeque<HybridString<{ budgets::ui::QUEUE_MESSAGE_INLINE_BYTES }>, { budgets::ui::PENDING_QUEUE }>,
    >();
    let ui_search_bytes = std::mem::size_of::<HybridVec<usize, { budgets::ui::SEARCH_RESULTS }>>();
    // Mirrors the UI's `PendingToolCall` (name, arguments, interrupted) so the
    // resident-footprint guardrail tracks the real value type.
    let ui_tool_calls_bytes = std::mem::size_of::<
        HybridMap<String, (String, serde_json::Value, bool), { budgets::ui::PENDING_TOOL_CALLS }>,
    >();
    // Compile-time guard: the stack buffer used for per-frame UI labels stays
    // under 512 B.
    const {
        assert!(std::mem::size_of::<StackBuf<256>>() <= 512);
    }

    const LIMIT: usize = 32 * 1024;
    let total = limiter_bytes + ui_queue_bytes + ui_search_bytes + ui_tool_calls_bytes;
    assert!(
        total <= LIMIT,
        "resident container footprint exceeds {LIMIT} bytes: {total} (limiter={limiter_bytes} queue={ui_queue_bytes} search={ui_search_bytes} tool_calls={ui_tool_calls_bytes})"
    );

    // Compile-time enforcement of the same bound for the flagship object.
    const {
        assert!(std::mem::size_of::<Limiter>() <= 32 * 1024);
    }
}
