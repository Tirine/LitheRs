//! Build-time budget manifest and embedded-friendly containers.
//!
//! This module hosts the dual-backed containers from the U-series plan:
//! inline (stack) storage up to a per-object capacity declared in
//! [`budgets`], spilling to the heap beyond it. Each submodule documents its
//! overflow policy. The manifest is the only source of capacities; use the
//! generated-style aliases rather than raw numbers.
//!
//! - [`deque`] — `FixedDeque` and `HybridDeque`.
//! - [`map`] — `FixedMap` and `HybridMap`.
//! - [`ring_buffer`] — `RingBuffer` (fixed; reject or overwrite on full).
//! - [`vec`] — `FixedVec` and `HybridVec`.

pub mod budgets;
pub mod deque;
pub mod map;
pub mod ring_buffer;
pub mod vec;
