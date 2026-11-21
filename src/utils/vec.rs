//! Dual-backed vector (`HybridVec`) and fixed-capacity vector (`FixedVec`).
//!
//! - `FixedVec<T, const N: usize>` uses inline stack storage `[MaybeUninit<T>;
//!   N]` with fixed capacity `N` and never allocates on the heap. Unsafe is
//!   strictly isolated to its storage management.
//! - `HybridVec<T, const N: usize>` uses stack storage while `len <= N`,
//!   spilling to `std::vec::Vec<T>` on the heap when `len > N`. When `N == 0`,
//!   it acts as a heap-only vector. Spill growth follows
//!   [`crate::utils::budgets::spill_capacity`].
//!
//! Tradeoff: hybrid containers always carry their inline `[MaybeUninit<T>; N]`
//! storage, even after spilling. Struct size is fixed by `N` and independent of
//! state; only `N == 0` shrinks the struct. Reclaiming the inline array after a
//! spill would need a union/boxed representation and is intentionally out of
//! scope.

use std::{
    mem::MaybeUninit,
    ops::{Deref, DerefMut},
};

/// A fixed-capacity vector backed by inline stack storage `[MaybeUninit<T>;
/// N]`.
pub struct FixedVec<T, const N: usize> {
    buf: [MaybeUninit<T>; N],
    len: usize,
}

impl<T, const N: usize> FixedVec<T, N> {
    /// Creates a new, empty `FixedVec`.
    pub const fn new() -> Self {
        Self {
            buf: [const { MaybeUninit::uninit() }; N],
            len: 0,
        }
    }

    /// Returns the maximum inline capacity `N`.
    pub const fn capacity(&self) -> usize { N }

    /// Returns the number of elements currently stored.
    pub const fn len(&self) -> usize { self.len }

    /// Returns `true` if the vector contains no elements.
    pub const fn is_empty(&self) -> bool { self.len == 0 }

    /// Returns `true` if the vector has reached its capacity `N`.
    pub const fn is_full(&self) -> bool { self.len == N }

    /// Appends an element to the back of the vector.
    ///
    /// Returns `Err(value)` if the vector is full (`len == N`).
    pub fn push(&mut self, value: T) -> Result<(), T> {
        if N == 0 || self.len == N {
            return Err(value);
        }
        self.buf[self.len].write(value);
        self.len += 1;
        Ok(())
    }

    /// Removes and returns the last element, or `None` if empty.
    pub fn pop(&mut self) -> Option<T> {
        if self.len == 0 {
            None
        } else {
            self.len -= 1;
            Some(unsafe { self.buf[self.len].assume_init_read() })
        }
    }

    /// Clears the vector, dropping all elements.
    pub fn clear(&mut self) { while self.pop().is_some() {} }

    /// Returns the vector contents as a slice.
    pub fn as_slice(&self) -> &[T] {
        // Safety: elements `0..len` are initialized and contiguous.
        unsafe { std::slice::from_raw_parts(self.buf.as_ptr().cast::<T>(), self.len) }
    }

    /// Returns the vector contents as a mutable slice.
    pub fn as_mut_slice(&mut self) -> &mut [T] {
        // Safety: elements `0..len` are initialized and contiguous.
        unsafe { std::slice::from_raw_parts_mut(self.buf.as_mut_ptr().cast::<T>(), self.len) }
    }

    /// Returns a reference to the element at the index, or `None` if out of
    /// bounds.
    pub fn get(&self, index: usize) -> Option<&T> { self.as_slice().get(index) }

    /// Returns a mutable reference to the element at the index, or `None` if
    /// out of bounds.
    pub fn get_mut(&mut self, index: usize) -> Option<&mut T> { self.as_mut_slice().get_mut(index) }

    /// Returns an iterator over the vector.
    pub fn iter(&self) -> std::slice::Iter<'_, T> { self.as_slice().iter() }

    /// Returns a mutable iterator over the vector.
    pub fn iter_mut(&mut self) -> std::slice::IterMut<'_, T> { self.as_mut_slice().iter_mut() }
}

impl<T, const N: usize> Default for FixedVec<T, N> {
    fn default() -> Self { Self::new() }
}

impl<T, const N: usize> Drop for FixedVec<T, N> {
    fn drop(&mut self) { self.clear(); }
}

impl<T: std::fmt::Debug, const N: usize> std::fmt::Debug for FixedVec<T, N> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

impl<T, const N: usize> Deref for FixedVec<T, N> {
    type Target = [T];

    fn deref(&self) -> &Self::Target { self.as_slice() }
}

impl<T, const N: usize> DerefMut for FixedVec<T, N> {
    fn deref_mut(&mut self) -> &mut Self::Target { self.as_mut_slice() }
}

impl<T, const N: usize> IntoIterator for FixedVec<T, N> {
    type IntoIter = FixedIntoIter<T, N>;
    type Item = T;

    fn into_iter(self) -> Self::IntoIter {
        FixedIntoIter {
            vec:   std::mem::ManuallyDrop::new(self),
            index: 0,
        }
    }
}

/// Consuming iterator over a `FixedVec`, yielding elements front-to-back.
pub struct FixedIntoIter<T, const N: usize> {
    vec:   std::mem::ManuallyDrop<FixedVec<T, N>>,
    index: usize,
}

impl<T, const N: usize> Iterator for FixedIntoIter<T, N> {
    type Item = T;

    fn next(&mut self) -> Option<Self::Item> {
        if self.index >= self.vec.len {
            None
        } else {
            let i = self.index;
            self.index += 1;
            // Safety: element `i` is initialized because `i < len`.
            Some(unsafe { self.vec.buf[i].assume_init_read() })
        }
    }
}

impl<T, const N: usize> Drop for FixedIntoIter<T, N> {
    fn drop(&mut self) {
        // Drop any remaining initialized elements (index..len).
        while self.next().is_some() {}
    }
}

// ============================================================================
// HybridVec
// ============================================================================

enum HybridState<T, const N: usize> {
    Inline(FixedVec<T, N>),
    Spill(std::vec::Vec<T>),
}

/// A dual-backed vector (`HybridVec`).
///
/// Uses inline stack storage (`FixedVec<T, N>`) up to capacity `N`, and spills
/// to `std::vec::Vec<T>` on the heap if capacity is exceeded.
pub struct HybridVec<T, const N: usize> {
    state: HybridState<T, N>,
}

impl<T, const N: usize> HybridVec<T, N> {
    /// Creates a new, empty `HybridVec`.
    pub const fn new() -> Self {
        Self {
            state: HybridState::Inline(FixedVec::new()),
        }
    }

    /// Creates a new `HybridVec` with the specified capacity hint.
    pub fn with_capacity(capacity: usize) -> Self {
        if capacity > N {
            Self {
                state: HybridState::Spill(std::vec::Vec::with_capacity(capacity)),
            }
        } else {
            Self::new()
        }
    }

    /// Returns the current capacity (inline capacity `N` if inline, or heap
    /// capacity if spilled).
    pub fn capacity(&self) -> usize {
        match &self.state {
            HybridState::Inline(_) => N,
            HybridState::Spill(v) => v.capacity(),
        }
    }

    /// Returns the number of elements currently stored.
    pub fn len(&self) -> usize {
        match &self.state {
            HybridState::Inline(fv) => fv.len(),
            HybridState::Spill(v) => v.len(),
        }
    }

    /// Returns `true` if the vector is empty.
    pub fn is_empty(&self) -> bool {
        match &self.state {
            HybridState::Inline(fv) => fv.is_empty(),
            HybridState::Spill(v) => v.is_empty(),
        }
    }

    /// Appends an element to the back of the vector, spilling to the heap if
    /// necessary.
    pub fn push(&mut self, value: T) {
        let spilled = match &mut self.state {
            HybridState::Inline(fv) if fv.is_full() => {
                let inline = std::mem::take(fv);
                Some((inline, value))
            },
            HybridState::Inline(fv) => {
                let _ = fv.push(value);
                None
            },
            HybridState::Spill(v) => {
                v.push(value);
                None
            },
        };
        if let Some((inline, value)) = spilled {
            let mut v = std::vec::Vec::with_capacity(crate::utils::budgets::spill_capacity(N));
            v.extend(inline);
            v.push(value);
            self.state = HybridState::Spill(v);
        }
    }

    /// Removes and returns the last element, or `None` if empty.
    pub fn pop(&mut self) -> Option<T> {
        match &mut self.state {
            HybridState::Inline(fv) => fv.pop(),
            HybridState::Spill(v) => v.pop(),
        }
    }

    /// Clears the vector, resetting back to inline storage if spilled.
    pub fn clear(&mut self) { self.state = HybridState::Inline(FixedVec::new()); }

    /// Returns the vector contents as a slice.
    pub fn as_slice(&self) -> &[T] {
        match &self.state {
            HybridState::Inline(fv) => fv.as_slice(),
            HybridState::Spill(v) => v.as_slice(),
        }
    }

    /// Returns the vector contents as a mutable slice.
    pub fn as_mut_slice(&mut self) -> &mut [T] {
        match &mut self.state {
            HybridState::Inline(fv) => fv.as_mut_slice(),
            HybridState::Spill(v) => v.as_mut_slice(),
        }
    }

    /// Returns a reference to the element at the index, or `None` if out of
    /// bounds.
    pub fn get(&self, index: usize) -> Option<&T> { self.as_slice().get(index) }

    /// Returns a mutable reference to the element at the index, or `None` if
    /// out of bounds.
    pub fn get_mut(&mut self, index: usize) -> Option<&mut T> { self.as_mut_slice().get_mut(index) }

    /// Returns an iterator over the vector.
    pub fn iter(&self) -> std::slice::Iter<'_, T> { self.as_slice().iter() }

    /// Returns a mutable iterator over the vector.
    pub fn iter_mut(&mut self) -> std::slice::IterMut<'_, T> { self.as_mut_slice().iter_mut() }
}

impl<T, const N: usize> Default for HybridVec<T, N> {
    fn default() -> Self { Self::new() }
}

impl<T, const N: usize> Deref for HybridVec<T, N> {
    type Target = [T];

    fn deref(&self) -> &Self::Target { self.as_slice() }
}

impl<T, const N: usize> DerefMut for HybridVec<T, N> {
    fn deref_mut(&mut self) -> &mut Self::Target { self.as_mut_slice() }
}

impl<T, const N: usize> IntoIterator for HybridVec<T, N> {
    type IntoIter = HybridIntoIter<T, N>;
    type Item = T;

    fn into_iter(self) -> Self::IntoIter {
        HybridIntoIter {
            inner: match self.state {
                HybridState::Inline(fv) => HybridIntoIterInner::Inline(fv.into_iter()),
                HybridState::Spill(v) => HybridIntoIterInner::Spill(v.into_iter()),
            },
        }
    }
}

enum HybridIntoIterInner<T, const N: usize> {
    Inline(FixedIntoIter<T, N>),
    Spill(std::vec::IntoIter<T>),
}

/// Consuming iterator over a `HybridVec`, yielding elements front-to-back.
pub struct HybridIntoIter<T, const N: usize> {
    inner: HybridIntoIterInner<T, N>,
}

impl<T, const N: usize> Iterator for HybridIntoIter<T, N> {
    type Item = T;

    fn next(&mut self) -> Option<Self::Item> {
        match &mut self.inner {
            HybridIntoIterInner::Inline(it) => it.next(),
            HybridIntoIterInner::Spill(it) => it.next(),
        }
    }
}

impl<T: std::fmt::Debug, const N: usize> std::fmt::Debug for HybridVec<T, N> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

impl<T, const N: usize> Extend<T> for HybridVec<T, N> {
    fn extend<I: IntoIterator<Item = T>>(&mut self, iter: I) {
        for item in iter {
            self.push(item);
        }
    }
}

impl<T, const N: usize> FromIterator<T> for HybridVec<T, N> {
    fn from_iter<I: IntoIterator<Item = T>>(iter: I) -> Self {
        let mut vec = Self::new();
        vec.extend(iter);
        vec
    }
}

impl<'a, T, const N: usize> IntoIterator for &'a HybridVec<T, N> {
    type IntoIter = std::slice::Iter<'a, T>;
    type Item = &'a T;

    fn into_iter(self) -> Self::IntoIter { self.iter() }
}

impl<'a, T, const N: usize> IntoIterator for &'a mut HybridVec<T, N> {
    type IntoIter = std::slice::IterMut<'a, T>;
    type Item = &'a mut T;

    fn into_iter(self) -> Self::IntoIter { self.iter_mut() }
}

#[cfg(test)]
mod tests {
    include!("../../tests/unit/vec.rs");
}
