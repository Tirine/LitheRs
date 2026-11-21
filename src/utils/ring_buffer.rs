//! Fixed-capacity ring buffer (`RingBuffer`).
//!
//! `RingBuffer<T, const N: usize>` stores up to `N` elements in inline stack
//! storage `[MaybeUninit<T>; N]` and never allocates. Pushing into a full ring
//! offers two policies:
//!
//! - `push_reject` returns the value unchanged when full (no data loss).
//! - `push_overwrite` drops the oldest element and returns it, keeping the ring
//!   at capacity (rolling window).

use std::mem::MaybeUninit;

/// A fixed-capacity ring buffer backed by inline stack storage
/// `[MaybeUninit<T>; N]`.
pub struct RingBuffer<T, const N: usize> {
    buf:  [MaybeUninit<T>; N],
    head: usize,
    len:  usize,
}

impl<T, const N: usize> RingBuffer<T, N> {
    /// Creates a new, empty `RingBuffer`.
    pub const fn new() -> Self {
        Self {
            buf:  [const { MaybeUninit::uninit() }; N],
            head: 0,
            len:  0,
        }
    }

    /// Returns the maximum inline capacity `N`.
    pub const fn capacity(&self) -> usize { N }

    /// Returns the number of elements currently stored.
    pub const fn len(&self) -> usize { self.len }

    /// Returns `true` if the ring is empty.
    pub const fn is_empty(&self) -> bool { self.len == 0 }

    /// Returns `true` if the ring is full.
    pub const fn is_full(&self) -> bool { self.len == N }

    /// Pushes a value, rejecting it unchanged if the ring is full.
    ///
    /// Returns `Err(value)` when full; otherwise `Ok(())`.
    pub fn push_reject(&mut self, value: T) -> Result<(), T> {
        if self.is_full() {
            return Err(value);
        }
        let tail = (self.head + self.len) % N;
        self.buf[tail].write(value);
        self.len += 1;
        Ok(())
    }

    /// Pushes a value, overwriting the oldest element when full.
    ///
    /// Returns the evicted oldest value when full; otherwise `None`.
    pub fn push_overwrite(&mut self, value: T) -> Option<T> {
        if N == 0 {
            return Some(value);
        }
        let evicted = if self.is_full() {
            let oldest = unsafe { self.buf[self.head].assume_init_read() };
            self.head = (self.head + 1) % N;
            self.len -= 1;
            Some(oldest)
        } else {
            None
        };
        let tail = (self.head + self.len) % N;
        self.buf[tail].write(value);
        self.len += 1;
        evicted
    }

    /// Removes and returns the oldest element, or `None` if empty.
    pub fn pop(&mut self) -> Option<T> {
        if self.len == 0 {
            return None;
        }
        let val = unsafe { self.buf[self.head].assume_init_read() };
        self.head = (self.head + 1) % N;
        self.len -= 1;
        Some(val)
    }

    /// Returns a reference to the oldest element, or `None` if empty.
    pub fn front(&self) -> Option<&T> {
        if self.len == 0 {
            None
        } else {
            Some(unsafe { self.buf[self.head].assume_init_ref() })
        }
    }

    /// Returns a mutable reference to the oldest element, or `None` if empty.
    pub fn front_mut(&mut self) -> Option<&mut T> {
        if self.len == 0 {
            None
        } else {
            Some(unsafe { self.buf[self.head].assume_init_mut() })
        }
    }

    /// Returns a reference to the newest element, or `None` if empty.
    pub fn back(&self) -> Option<&T> {
        if self.len == 0 {
            None
        } else {
            let tail = (self.head + self.len - 1) % N;
            Some(unsafe { self.buf[tail].assume_init_ref() })
        }
    }

    /// Clears the ring, dropping all elements.
    pub fn clear(&mut self) { while self.pop().is_some() {} }

    /// Returns an iterator over the ring.
    pub fn iter(&self) -> RingIter<'_, T, N> {
        RingIter {
            ring:  self,
            index: 0,
        }
    }

    /// Returns an iterator over the ring.
    pub fn iter_mut(&mut self) -> RingIterMut<'_, T, N> {
        RingIterMut {
            ptr:     self.buf.as_mut_ptr().cast::<T>(),
            head:    self.head,
            len:     self.len,
            index:   0,
            _marker: std::marker::PhantomData,
        }
    }

    /// Returns a reference to the element at the logical index, or `None` if
    /// out of bounds.
    pub fn get(&self, index: usize) -> Option<&T> {
        if index >= self.len {
            None
        } else {
            let actual = (self.head + index) % N;
            Some(unsafe { self.buf[actual].assume_init_ref() })
        }
    }

    /// Returns a mutable reference to the element at the logical index, or
    /// `None` if out of bounds.
    pub fn get_mut(&mut self, index: usize) -> Option<&mut T> {
        if index >= self.len {
            None
        } else {
            let actual = (self.head + index) % N;
            Some(unsafe { self.buf[actual].assume_init_mut() })
        }
    }
}

impl<T, const N: usize> Default for RingBuffer<T, N> {
    fn default() -> Self { Self::new() }
}

impl<T, const N: usize> Drop for RingBuffer<T, N> {
    fn drop(&mut self) { self.clear(); }
}

impl<T: std::fmt::Debug, const N: usize> std::fmt::Debug for RingBuffer<T, N> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

/// Iterator over a `RingBuffer`.
pub struct RingIter<'a, T, const N: usize> {
    ring:  &'a RingBuffer<T, N>,
    index: usize,
}

impl<'a, T, const N: usize> Iterator for RingIter<'a, T, N> {
    type Item = &'a T;

    fn next(&mut self) -> Option<Self::Item> {
        if self.index >= self.ring.len {
            None
        } else {
            let val = self.ring.get(self.index);
            self.index += 1;
            val
        }
    }
}

/// Mutable iterator over a `RingBuffer`.
pub struct RingIterMut<'a, T, const N: usize> {
    ptr:     *mut T,
    head:    usize,
    len:     usize,
    index:   usize,
    _marker: std::marker::PhantomData<&'a mut T>,
}

impl<'a, T: 'a, const N: usize> Iterator for RingIterMut<'a, T, N> {
    type Item = &'a mut T;

    fn next(&mut self) -> Option<Self::Item> {
        if self.index >= self.len {
            None
        } else {
            let actual = (self.head + self.index) % N;
            self.index += 1;
            // Safety: each logical index is visited at most once, and `ptr`
            // aliases the exclusively-owned backing storage for the lifetime.
            Some(unsafe { &mut *self.ptr.add(actual) })
        }
    }
}

/// Consuming iterator over a `RingBuffer`.
pub struct RingIntoIter<T, const N: usize> {
    ring: RingBuffer<T, N>,
}

impl<T, const N: usize> Iterator for RingIntoIter<T, N> {
    type Item = T;

    fn next(&mut self) -> Option<Self::Item> { self.ring.pop() }
}

impl<T, const N: usize> IntoIterator for RingBuffer<T, N> {
    type IntoIter = RingIntoIter<T, N>;
    type Item = T;

    fn into_iter(self) -> Self::IntoIter { RingIntoIter { ring: self } }
}

#[cfg(test)]
mod tests {
    include!("../../tests/unit/ring_buffer.rs");
}
