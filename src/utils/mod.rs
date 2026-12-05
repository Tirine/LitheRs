//! Facade over the standalone `lithe-rs-utils` crate (Phase 85).
//!
//! The embedded-friendly containers live in the reusable `lithe-rs-utils`
//! crate (`crates/lithe-rs-utils`); this module re-exports them so existing
//! `crate::utils::…` paths keep working, and adds the proxy/UI-specific
//! budget manifest that is not part of the reusable crate.
//!
//! - [`budgets`] — proxy/UI budget extensions plus the crate's generic spill
//!   constants.
//! - All container modules (`:arena`, `buf`, `deque`, `heap`, `intrusive_list`,
//!   `map`, `object_pool`, `ring_buffer`, `string`, `vec`) come from
//!   `lithe_rs_utils`.

pub use lithe_rs_utils::{
    arena,
    buf,
    deque,
    heap,
    intrusive_list,
    map,
    object_pool,
    ring_buffer,
    string,
    vec,
};

pub mod budgets;
