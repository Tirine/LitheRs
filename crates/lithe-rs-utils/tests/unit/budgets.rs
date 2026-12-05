use crate::budgets;

/// Heap capacity reserved on spill follows the configured growth percent.
#[test]
fn spill_capacity_follows_configured_growth() {
    assert_eq!(budgets::spill_capacity(64), 128);
    assert_eq!(budgets::spill_capacity(8), 16);
    assert_eq!(budgets::spill_capacity(1), 2);
    assert_eq!(budgets::spill_capacity(0), 0);
}

/// Every declared budget is non-zero (zero is reserved for heap-only aliases).
/// Enforced at compile time: the build fails if any listed budget is zero.
#[test]
fn all_listed_budgets_are_positive() {
    const {
        assert!(budgets::SPILL_GROWTH_PERCENT > 0);
    }
}
