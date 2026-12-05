//! Build-time budget manifest and embedded-friendly containers.
//!
//! This module hosts the dual-backed containers from the U-series plan:
//! inline (stack) storage up to a per-object capacity declared in
//! [`budgets`], spilling to the heap beyond it. Each submodule documents its
//! overflow policy. The manifest is the only source of capacities; use the
//! generated-style aliases rather than raw numbers.
//!
//! - [`arena`] — `Arena` (fixed-capacity bump allocator).
//! - [`buf`] — `StackBuf` (fixed stack `fmt::Write` buffer).
//! - [`deque`] — `FixedDeque` and `HybridDeque`.
//! - [`heap`] — `FixedHeap` (fixed-capacity max-heap).
//! - [`intrusive_list`] — `IntrusiveList` (fixed-capacity intrusive
//!   doubly-linked list).
//! - [`map`] — `FixedMap` and `HybridMap`.
//! - [`object_pool`] — `ObjectPool` (fixed-capacity object pool).
//! - [`ring_buffer`] — `RingBuffer` (fixed; reject or overwrite on full).
//! - [`string`] — `HybridString` (inline small string, heap spill).
//! - [`vec`] — `FixedVec` and `HybridVec`.

pub mod arena;
pub mod budgets;
pub mod buf;
pub mod deque;
pub mod heap;
pub mod intrusive_list;
pub mod map;
pub mod object_pool;
pub mod ring_buffer;
pub mod string;
pub mod vec;
