//! Dual-backed small string (`HybridString`).
//!
//! `HybridString<const N: usize>` stores up to `N` bytes inline on the stack
//! (`[u8; N]`) and spills to a heap `String` beyond that. When `N == 0` it
//! acts as a heap-only string. Only whole, valid UTF-8 chunks are ever copied,
//! so `as_str()` is always valid and never splits a multi-byte character.
//! Spill growth follows [`crate::utils::budgets::spill_capacity`].
//!
//! Tradeoff: like the other hybrid containers, the inline `[u8; N]` storage is
//! always carried, even after spilling; struct size is fixed by `N`.

use std::fmt;

/// A small string: inline `[u8; N]` storage, heap `String` beyond `N` bytes.
pub struct HybridString<const N: usize> {
    state: HybridStringState<N>,
}

enum HybridStringState<const N: usize> {
    Inline { buf: [u8; N], len: usize },
    Heap(String),
}

impl<const N: usize> HybridString<N> {
    /// Creates a new, empty `HybridString` (heap-backed when `N == 0`).
    pub const fn new() -> Self {
        Self {
            state: Self::empty_state(),
        }
    }

    /// The empty state: inline storage, or a heap string when `N == 0`.
    const fn empty_state() -> HybridStringState<N> {
        if N == 0 {
            HybridStringState::Heap(String::new())
        } else {
            HybridStringState::Inline {
                buf: [0; N],
                len: 0,
            }
        }
    }

    /// Returns the maximum inline byte capacity `N`.
    pub const fn capacity(&self) -> usize { N }

    /// Returns the number of bytes currently stored.
    pub fn len(&self) -> usize {
        match &self.state {
            HybridStringState::Inline { len, .. } => *len,
            HybridStringState::Heap(s) => s.len(),
        }
    }

    /// Returns `true` if the string contains no bytes.
    pub fn is_empty(&self) -> bool { self.len() == 0 }

    /// Returns `true` if the content is stored inline on the stack.
    pub fn is_inline(&self) -> bool { matches!(self.state, HybridStringState::Inline { .. }) }

    /// Returns `true` if the content has spilled to the heap.
    pub fn is_heap(&self) -> bool { matches!(self.state, HybridStringState::Heap(_)) }

    /// Returns the string contents.
    pub fn as_str(&self) -> &str {
        match &self.state {
            HybridStringState::Inline { buf, len } => {
                // Safety: only whole valid UTF-8 chunks are ever written into
                // `buf[..len]` (`push_str` copies a chunk only if it fits
                // entirely, and HEAP content never touches the inline buffer).
                unsafe { std::str::from_utf8_unchecked(&buf[..*len]) }
            },
            HybridStringState::Heap(s) => s,
        }
    }

    /// Appends `s`, spilling to the heap if it does not fit inline.
    pub fn push_str(&mut self, s: &str) {
        match &mut self.state {
            HybridStringState::Inline { buf, len } => {
                if *len + s.len() <= N {
                    buf[*len..*len + s.len()].copy_from_slice(s.as_bytes());
                    *len += s.len();
                } else {
                    let mut heap = String::with_capacity(crate::utils::budgets::spill_capacity(N));
                    // Safety: `buf[..len]` is valid UTF-8 (see `as_str`).
                    heap.push_str(unsafe { std::str::from_utf8_unchecked(&buf[..*len]) });
                    heap.push_str(s);
                    self.state = HybridStringState::Heap(heap);
                }
            },
            HybridStringState::Heap(heap) => heap.push_str(s),
        }
    }

    /// Clears the string, resetting to inline storage if spilled.
    pub fn clear(&mut self) { self.state = Self::empty_state(); }

    /// Converts into an owned `String` (moves heap content out without copy).
    pub fn into_string(self) -> String {
        match self.state {
            HybridStringState::Inline { buf, len } => {
                // Safety: `buf[..len]` is valid UTF-8 (see `as_str`).
                unsafe { String::from_utf8_unchecked(buf[..len].to_vec()) }
            },
            HybridStringState::Heap(s) => s,
        }
    }
}

impl<const N: usize> Default for HybridString<N> {
    fn default() -> Self { Self::new() }
}

impl<const N: usize> From<&str> for HybridString<N> {
    fn from(s: &str) -> Self {
        let mut out = Self::new();
        out.push_str(s);
        out
    }
}

impl<const N: usize> From<String> for HybridString<N> {
    fn from(s: String) -> Self {
        if s.len() <= N {
            Self::from(s.as_str())
        } else {
            Self {
                state: HybridStringState::Heap(s),
            }
        }
    }
}

impl<const N: usize> std::ops::Deref for HybridString<N> {
    type Target = str;

    fn deref(&self) -> &Self::Target { self.as_str() }
}

impl<const N: usize> fmt::Display for HybridString<N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str(self.as_str()) }
}

impl<const N: usize> fmt::Debug for HybridString<N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { write!(f, "{:?}", self.as_str()) }
}

impl<const N: usize> PartialEq<str> for HybridString<N> {
    fn eq(&self, other: &str) -> bool { self.as_str() == other }
}

impl<const N: usize> PartialEq<&str> for HybridString<N> {
    fn eq(&self, other: &&str) -> bool { self.as_str() == *other }
}

impl<const N: usize> PartialEq<String> for HybridString<N> {
    fn eq(&self, other: &String) -> bool { self.as_str() == other }
}

impl<const N: usize> PartialEq<HybridString<N>> for str {
    fn eq(&self, other: &HybridString<N>) -> bool { self == other.as_str() }
}

impl<const N: usize> PartialEq<HybridString<N>> for &str {
    fn eq(&self, other: &HybridString<N>) -> bool { *self == other.as_str() }
}

#[cfg(test)]
mod tests {
    include!("../../tests/unit/string.rs");
}
