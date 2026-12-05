//! Build-time budget manifest: generic container capacities.
//!
//! Single source of truth for inline capacities shared by all consumers.
//! Each named object declares its cap here; setting a cap to `0` makes that
//! type heap-only (the alias resolves to the plain heap type). Consumers add
//! their own domain budgets on top of these (e.g. `lithe-rs` defines
//! `proxy`/`ui` submodules in its `utils::budgets` facade).

/// Spill growth factor, as a percentage of the inline capacity, used when a
/// hybrid container first moves its contents to the heap (200 = 2× inline).
pub const SPILL_GROWTH_PERCENT: usize = 200;

/// Heap capacity reserved when a hybrid container spills, derived from the
/// configured [`SPILL_GROWTH_PERCENT`].
pub const fn spill_capacity(inline_capacity: usize) -> usize {
    inline_capacity * SPILL_GROWTH_PERCENT / 100
}

#[cfg(test)]
mod tests {
    include!("../tests/unit/budgets.rs");
}
