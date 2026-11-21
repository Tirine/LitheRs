//! Dual-backed double-ended queue (`HybridDeque`) and fixed-capacity deque
//! (`FixedDeque`).
//!
//! - `FixedDeque<T, const N: usize>` uses inline stack storage
//!   `[MaybeUninit<T>; N]` with fixed capacity `N` and never allocates on the
//!   heap. Unsafe is strictly isolated to its ring-buffer storage management.
//! - `HybridDeque<T, const N: usize>` uses stack storage while `len <= N`,
//!   spilling to `std::collections::VecDeque<T>` on the heap when `len > N`.
//!   When `N == 0`, it acts as a heap-only deque. Spill growth follows
//!   [`crate::utils::budgets::spill_capacity`].
//!
//! Tradeoff: hybrid containers always carry their inline `[MaybeUninit<T>; N]`
//! storage, even after spilling. Struct size is fixed by `N` and independent of
//! state; only `N == 0` shrinks the struct. Reclaiming the inline array after a
//! spill would need a union/boxed representation and is intentionally out of
//! scope.

use std::{collections::VecDeque, mem::MaybeUninit};

/// A fixed-capacity double-ended queue backed by inline stack storage
/// `[MaybeUninit<T>; N]`.
pub struct FixedDeque<T, const N: usize> {
    buf:  [MaybeUninit<T>; N],
    head: usize,
    len:  usize,
}

impl<T, const N: usize> FixedDeque<T, N> {
    /// Creates a new, empty `FixedDeque`.
    pub const fn new() -> Self {
        Self {
            buf:  [const { MaybeUninit::uninit() }; N],
            head: 0,
            len:  0,
        }
    }

    /// Returns the maximum inline capacity `N`.
    pub const fn capacity(&self) -> usize { N }

    /// Returns the number of elements currently stored in the deque.
    pub const fn len(&self) -> usize { self.len }

    /// Returns `true` if the deque contains no elements.
    pub const fn is_empty(&self) -> bool { self.len == 0 }

    /// Returns `true` if the deque has reached its capacity `N`.
    pub const fn is_full(&self) -> bool { self.len == N }

    /// Appends an element to the back of the deque.
    ///
    /// Returns `Err(value)` if the deque is full (`len == N`).
    pub fn push_back(&mut self, value: T) -> Result<(), T> {
        if N == 0 || self.len == N {
            return Err(value);
        }
        let tail = (self.head + self.len) % N;
        self.buf[tail].write(value);
        self.len += 1;
        Ok(())
    }

    /// Prepends an element to the front of the deque.
    ///
    /// Returns `Err(value)` if the deque is full (`len == N`).
    pub fn push_front(&mut self, value: T) -> Result<(), T> {
        if N == 0 || self.len == N {
            return Err(value);
        }
        self.head = (self.head + N - 1) % N;
        self.buf[self.head].write(value);
        self.len += 1;
        Ok(())
    }

    /// Removes the first element from the deque and returns it, or `None` if
    /// empty.
    pub fn pop_front(&mut self) -> Option<T> {
        if self.len == 0 {
            return None;
        }
        let val = unsafe { self.buf[self.head].assume_init_read() };
        self.head = (self.head + 1) % N;
        self.len -= 1;
        Some(val)
    }

    /// Removes the last element from the deque and returns it, or `None` if
    /// empty.
    pub fn pop_back(&mut self) -> Option<T> {
        if self.len == 0 {
            return None;
        }
        self.len -= 1;
        let tail = (self.head + self.len) % N;
        let val = unsafe { self.buf[tail].assume_init_read() };
        Some(val)
    }

    /// Returns a reference to the first element, or `None` if empty.
    pub fn front(&self) -> Option<&T> {
        if self.len == 0 {
            None
        } else {
            Some(unsafe { self.buf[self.head].assume_init_ref() })
        }
    }

    /// Returns a mutable reference to the first element, or `None` if empty.
    pub fn front_mut(&mut self) -> Option<&mut T> {
        if self.len == 0 {
            None
        } else {
            Some(unsafe { self.buf[self.head].assume_init_mut() })
        }
    }

    /// Returns a reference to the last element, or `None` if empty.
    pub fn back(&self) -> Option<&T> {
        if self.len == 0 {
            None
        } else {
            let tail = (self.head + self.len - 1) % N;
            Some(unsafe { self.buf[tail].assume_init_ref() })
        }
    }

    /// Returns a mutable reference to the last element, or `None` if empty.
    pub fn back_mut(&mut self) -> Option<&mut T> {
        if self.len == 0 {
            None
        } else {
            let tail = (self.head + self.len - 1) % N;
            Some(unsafe { self.buf[tail].assume_init_mut() })
        }
    }

    /// Returns a reference to the element at the given logical index, or `None`
    /// if out of bounds.
    pub fn get(&self, index: usize) -> Option<&T> {
        if index >= self.len {
            None
        } else {
            let actual = (self.head + index) % N;
            Some(unsafe { self.buf[actual].assume_init_ref() })
        }
    }

    /// Returns a mutable reference to the element at the given logical index,
    /// or `None` if out of bounds.
    pub fn get_mut(&mut self, index: usize) -> Option<&mut T> {
        if index >= self.len {
            None
        } else {
            let actual = (self.head + index) % N;
            Some(unsafe { self.buf[actual].assume_init_mut() })
        }
    }

    /// Removes and returns the element at the given logical index.
    pub fn remove(&mut self, index: usize) -> Option<T> {
        if index >= self.len {
            return None;
        }
        let actual = (self.head + index) % N;
        let val = unsafe { self.buf[actual].assume_init_read() };

        // Shift remaining elements down.
        for i in index..self.len - 1 {
            let src = (self.head + i + 1) % N;
            let dst = (self.head + i) % N;
            let next = unsafe { self.buf[src].assume_init_read() };
            self.buf[dst].write(next);
        }
        self.len -= 1;
        Some(val)
    }

    /// Clears the deque, removing all values.
    pub fn clear(&mut self) { while self.pop_front().is_some() {} }

    /// Returns an iterator over the deque.
    pub fn iter(&self) -> FixedIter<'_, T, N> {
        FixedIter {
            deque: self,
            index: 0,
        }
    }

    /// Returns a mutable iterator over the deque.
    pub fn iter_mut(&mut self) -> FixedIterMut<'_, T, N> {
        let ptr = self.buf.as_mut_ptr().cast::<T>();
        FixedIterMut {
            ptr,
            head: self.head,
            len: self.len,
            index: 0,
            _marker: std::marker::PhantomData,
        }
    }
}

impl<T, const N: usize> Default for FixedDeque<T, N> {
    fn default() -> Self { Self::new() }
}

impl<T, const N: usize> Drop for FixedDeque<T, N> {
    fn drop(&mut self) { self.clear(); }
}

/// Iterator over a `FixedDeque`.
pub struct FixedIter<'a, T, const N: usize> {
    deque: &'a FixedDeque<T, N>,
    index: usize,
}

impl<'a, T, const N: usize> Iterator for FixedIter<'a, T, N> {
    type Item = &'a T;

    fn next(&mut self) -> Option<Self::Item> {
        if self.index >= self.deque.len {
            None
        } else {
            let val = self.deque.get(self.index);
            self.index += 1;
            val
        }
    }
}

/// Mutable iterator over a `FixedDeque`.
pub struct FixedIterMut<'a, T, const N: usize> {
    ptr:     *mut T,
    head:    usize,
    len:     usize,
    index:   usize,
    _marker: std::marker::PhantomData<&'a mut T>,
}

impl<'a, T: 'a, const N: usize> Iterator for FixedIterMut<'a, T, N> {
    type Item = &'a mut T;

    fn next(&mut self) -> Option<Self::Item> {
        if self.index >= self.len {
            None
        } else {
            let actual = (self.head + self.index) % N;
            self.index += 1;
            // Safety: each logical index is visited at most once during the
            // iterator's lifetime, and `ptr` aliases the exclusively-owned
            // backing storage for that whole lifetime.
            Some(unsafe { &mut *self.ptr.add(actual) })
        }
    }
}

/// Consuming iterator over a `FixedDeque`.
pub struct FixedIntoIter<T, const N: usize> {
    deque: FixedDeque<T, N>,
}

impl<T, const N: usize> Iterator for FixedIntoIter<T, N> {
    type Item = T;

    fn next(&mut self) -> Option<Self::Item> { self.deque.pop_front() }
}

impl<T, const N: usize> IntoIterator for FixedDeque<T, N> {
    type IntoIter = FixedIntoIter<T, N>;
    type Item = T;

    fn into_iter(self) -> Self::IntoIter { FixedIntoIter { deque: self } }
}

impl<T: std::fmt::Debug, const N: usize> std::fmt::Debug for FixedDeque<T, N> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

// ============================================================================
// HybridDeque
// ============================================================================

enum HybridState<T, const N: usize> {
    Inline(FixedDeque<T, N>),
    Spill(VecDeque<T>),
}

/// A dual-backed double-ended queue (`HybridDeque`).
///
/// Uses inline stack storage (`FixedDeque<T, N>`) up to capacity `N`, and
/// spills to `VecDeque<T>` on the heap if capacity is exceeded.
pub struct HybridDeque<T, const N: usize> {
    state: HybridState<T, N>,
}

impl<T, const N: usize> HybridDeque<T, N> {
    /// Creates a new, empty `HybridDeque`.
    pub const fn new() -> Self {
        Self {
            state: HybridState::Inline(FixedDeque::new()),
        }
    }

    /// Creates a new `HybridDeque` with the specified capacity hint.
    pub fn with_capacity(capacity: usize) -> Self {
        if capacity > N {
            Self {
                state: HybridState::Spill(VecDeque::with_capacity(capacity)),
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
            HybridState::Spill(vd) => vd.capacity(),
        }
    }

    /// Returns the number of elements currently stored.
    pub fn len(&self) -> usize {
        match &self.state {
            HybridState::Inline(fd) => fd.len(),
            HybridState::Spill(vd) => vd.len(),
        }
    }

    /// Returns `true` if the deque is empty.
    pub fn is_empty(&self) -> bool {
        match &self.state {
            HybridState::Inline(fd) => fd.is_empty(),
            HybridState::Spill(vd) => vd.is_empty(),
        }
    }

    /// Appends an element to the back of the deque, spilling to the heap if
    /// necessary.
    pub fn push_back(&mut self, value: T) {
        match &mut self.state {
            HybridState::Inline(fd) => {
                match fd.push_back(value) {
                    Ok(()) => {},
                    Err(val) => {
                        let mut vd =
                            VecDeque::with_capacity(crate::utils::budgets::spill_capacity(N));
                        while let Some(v) = fd.pop_front() {
                            vd.push_back(v);
                        }
                        vd.push_back(val);
                        self.state = HybridState::Spill(vd);
                    },
                }
            },
            HybridState::Spill(vd) => {
                vd.push_back(value);
            },
        }
    }

    /// Prepends an element to the front of the deque, spilling to the heap if
    /// necessary.
    pub fn push_front(&mut self, value: T) {
        match &mut self.state {
            HybridState::Inline(fd) => {
                match fd.push_front(value) {
                    Ok(()) => {},
                    Err(val) => {
                        let mut vd =
                            VecDeque::with_capacity(crate::utils::budgets::spill_capacity(N));
                        while let Some(v) = fd.pop_front() {
                            vd.push_back(v);
                        }
                        vd.push_front(val);
                        self.state = HybridState::Spill(vd);
                    },
                }
            },
            HybridState::Spill(vd) => {
                vd.push_front(value);
            },
        }
    }

    /// Removes and returns the first element, or `None` if empty.
    pub fn pop_front(&mut self) -> Option<T> {
        match &mut self.state {
            HybridState::Inline(fd) => fd.pop_front(),
            HybridState::Spill(vd) => vd.pop_front(),
        }
    }

    /// Removes and returns the last element, or `None` if empty.
    pub fn pop_back(&mut self) -> Option<T> {
        match &mut self.state {
            HybridState::Inline(fd) => fd.pop_back(),
            HybridState::Spill(vd) => vd.pop_back(),
        }
    }

    /// Returns a reference to the first element, or `None` if empty.
    pub fn front(&self) -> Option<&T> {
        match &self.state {
            HybridState::Inline(fd) => fd.front(),
            HybridState::Spill(vd) => vd.front(),
        }
    }

    /// Returns a mutable reference to the first element, or `None` if empty.
    pub fn front_mut(&mut self) -> Option<&mut T> {
        match &mut self.state {
            HybridState::Inline(fd) => fd.front_mut(),
            HybridState::Spill(vd) => vd.front_mut(),
        }
    }

    /// Returns a reference to the last element, or `None` if empty.
    pub fn back(&self) -> Option<&T> {
        match &self.state {
            HybridState::Inline(fd) => fd.back(),
            HybridState::Spill(vd) => vd.back(),
        }
    }

    /// Returns a mutable reference to the last element, or `None` if empty.
    pub fn back_mut(&mut self) -> Option<&mut T> {
        match &mut self.state {
            HybridState::Inline(fd) => fd.back_mut(),
            HybridState::Spill(vd) => vd.back_mut(),
        }
    }

    /// Returns a reference to the element at the given logical index, or `None`
    /// if out of bounds.
    pub fn get(&self, index: usize) -> Option<&T> {
        match &self.state {
            HybridState::Inline(fd) => fd.get(index),
            HybridState::Spill(vd) => vd.get(index),
        }
    }

    /// Returns a mutable reference to the element at the given logical index,
    /// or `None` if out of bounds.
    pub fn get_mut(&mut self, index: usize) -> Option<&mut T> {
        match &mut self.state {
            HybridState::Inline(fd) => fd.get_mut(index),
            HybridState::Spill(vd) => vd.get_mut(index),
        }
    }

    /// Removes and returns the element at the given logical index.
    pub fn remove(&mut self, index: usize) -> Option<T> {
        match &mut self.state {
            HybridState::Inline(fd) => fd.remove(index),
            HybridState::Spill(vd) => vd.remove(index),
        }
    }

    /// Clears the deque, resetting back to inline storage if spilled.
    pub fn clear(&mut self) { self.state = HybridState::Inline(FixedDeque::new()); }

    /// Returns an iterator over the deque.
    pub fn iter(&self) -> HybridIter<'_, T, N> {
        match &self.state {
            HybridState::Inline(fd) => HybridIter::Inline(fd.iter()),
            HybridState::Spill(vd) => HybridIter::Spill(vd.iter()),
        }
    }

    /// Returns a mutable iterator over the deque.
    pub fn iter_mut(&mut self) -> HybridIterMut<'_, T, N> {
        match &mut self.state {
            HybridState::Inline(fd) => HybridIterMut::Inline(fd.iter_mut()),
            HybridState::Spill(vd) => HybridIterMut::Spill(vd.iter_mut()),
        }
    }
}

impl<T, const N: usize> Default for HybridDeque<T, N> {
    fn default() -> Self { Self::new() }
}

/// Iterator over a `HybridDeque`.
pub enum HybridIter<'a, T, const N: usize> {
    Inline(FixedIter<'a, T, N>),
    Spill(std::collections::vec_deque::Iter<'a, T>),
}

impl<'a, T, const N: usize> Iterator for HybridIter<'a, T, N> {
    type Item = &'a T;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            HybridIter::Inline(it) => it.next(),
            HybridIter::Spill(it) => it.next(),
        }
    }
}

/// Mutable iterator over a `HybridDeque`.
pub enum HybridIterMut<'a, T, const N: usize> {
    Inline(FixedIterMut<'a, T, N>),
    Spill(std::collections::vec_deque::IterMut<'a, T>),
}

impl<'a, T, const N: usize> Iterator for HybridIterMut<'a, T, N> {
    type Item = &'a mut T;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            HybridIterMut::Inline(it) => it.next(),
            HybridIterMut::Spill(it) => it.next(),
        }
    }
}

/// Consuming iterator over a `HybridDeque`.
pub struct HybridIntoIter<T, const N: usize> {
    deque: HybridDeque<T, N>,
}

impl<T, const N: usize> Iterator for HybridIntoIter<T, N> {
    type Item = T;

    fn next(&mut self) -> Option<Self::Item> { self.deque.pop_front() }
}

impl<T, const N: usize> IntoIterator for HybridDeque<T, N> {
    type IntoIter = HybridIntoIter<T, N>;
    type Item = T;

    fn into_iter(self) -> Self::IntoIter { HybridIntoIter { deque: self } }
}

impl<T: std::fmt::Debug, const N: usize> std::fmt::Debug for HybridDeque<T, N> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

impl<T, const N: usize> Extend<T> for HybridDeque<T, N> {
    fn extend<I: IntoIterator<Item = T>>(&mut self, iter: I) {
        for item in iter {
            self.push_back(item);
        }
    }
}

impl<T, const N: usize> FromIterator<T> for HybridDeque<T, N> {
    fn from_iter<I: IntoIterator<Item = T>>(iter: I) -> Self {
        let mut deque = Self::new();
        deque.extend(iter);
        deque
    }
}

impl<'a, T, const N: usize> IntoIterator for &'a HybridDeque<T, N> {
    type IntoIter = HybridIter<'a, T, N>;
    type Item = &'a T;

    fn into_iter(self) -> Self::IntoIter { self.iter() }
}

impl<'a, T, const N: usize> IntoIterator for &'a mut HybridDeque<T, N> {
    type IntoIter = HybridIterMut<'a, T, N>;
    type Item = &'a mut T;

    fn into_iter(self) -> Self::IntoIter { self.iter_mut() }
}

#[cfg(test)]
mod tests {
    include!("../../tests/unit/deque.rs");
}
