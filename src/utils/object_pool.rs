//! Fixed-capacity object pool (`ObjectPool`).
//!
//! `ObjectPool<T, const N: usize>` provides O(1) allocation and deallocation
//! of objects within a fixed inline stack storage `[MaybeUninit<T>; N]`,
//! never allocating on the heap.

use std::mem::MaybeUninit;

/// A fixed-capacity object pool backed by inline stack storage
/// `[MaybeUninit<T>; N]`.
pub struct ObjectPool<T, const N: usize> {
    buf:       [MaybeUninit<T>; N],
    next_free: [usize; N],
    allocated: [bool; N],
    free_head: usize,
    len:       usize,
}

impl<T, const N: usize> ObjectPool<T, N> {
    /// Creates a new, empty `ObjectPool`.
    pub const fn new() -> Self {
        let mut next_free = [0; N];
        let mut i = 0;
        while i < N {
            next_free[i] = i + 1;
            i += 1;
        }
        Self {
            buf: [const { MaybeUninit::uninit() }; N],
            next_free,
            allocated: [false; N],
            free_head: 0,
            len: 0,
        }
    }

    /// Returns the maximum capacity `N`.
    pub const fn capacity(&self) -> usize { N }

    /// Returns the number of currently allocated objects.
    pub const fn len(&self) -> usize { self.len }

    /// Returns `true` if the pool contains no allocated objects.
    pub const fn is_empty(&self) -> bool { self.len == 0 }

    /// Returns `true` if all pool slots are allocated.
    pub const fn is_full(&self) -> bool { self.len == N }

    /// Allocates an object in the pool.
    ///
    /// Returns `Ok(key)` on success, or `Err(value)` if the pool is full (`len
    /// == N`).
    pub fn alloc(&mut self, value: T) -> Result<usize, T> {
        if N == 0 || self.len == N {
            return Err(value);
        }
        let idx = self.free_head;
        self.free_head = self.next_free[idx];
        self.buf[idx].write(value);
        self.allocated[idx] = true;
        self.len += 1;
        Ok(idx)
    }

    /// Deallocates the object at the given key/index.
    ///
    /// Returns `Some(value)` if the key was valid and allocated, or `None`
    /// otherwise.
    pub fn dealloc(&mut self, idx: usize) -> Option<T> {
        if idx >= N || !self.allocated[idx] {
            return None;
        }
        // Safety: `idx` is allocated, so `buf[idx]` is initialized.
        let value = unsafe { self.buf[idx].assume_init_read() };
        self.allocated[idx] = false;
        self.next_free[idx] = self.free_head;
        self.free_head = idx;
        self.len -= 1;
        Some(value)
    }

    /// Returns a reference to the object at the given key/index, or `None` if
    /// invalid/unallocated.
    pub fn get(&self, idx: usize) -> Option<&T> {
        if idx < N && self.allocated[idx] {
            // Safety: `idx` is allocated, so `buf[idx]` is initialized.
            Some(unsafe { self.buf[idx].assume_init_ref() })
        } else {
            None
        }
    }

    /// Returns a mutable reference to the object at the given key/index, or
    /// `None` if invalid/unallocated.
    pub fn get_mut(&mut self, idx: usize) -> Option<&mut T> {
        if idx < N && self.allocated[idx] {
            // Safety: `idx` is allocated, so `buf[idx]` is initialized.
            Some(unsafe { self.buf[idx].assume_init_mut() })
        } else {
            None
        }
    }

    /// Clears the pool, dropping all allocated objects.
    pub fn clear(&mut self) {
        let mut i = 0;
        while i < N {
            if self.allocated[i] {
                // Safety: slot `i` is allocated, so it is initialized.
                unsafe {
                    self.buf[i].assume_init_drop();
                }
                self.allocated[i] = false;
                self.next_free[i] = self.free_head;
                self.free_head = i;
            }
            i += 1;
        }
        self.len = 0;
    }
}

impl<T, const N: usize> Default for ObjectPool<T, N> {
    fn default() -> Self { Self::new() }
}

impl<T, const N: usize> Drop for ObjectPool<T, N> {
    fn drop(&mut self) { self.clear(); }
}

impl<T: std::fmt::Debug, const N: usize> std::fmt::Debug for ObjectPool<T, N> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut list = f.debug_list();
        for (i, slot) in self.buf.iter().enumerate() {
            if self.allocated[i] {
                // Safety: slot `i` is allocated, so it is initialized.
                list.entry(unsafe { slot.assume_init_ref() });
            }
        }
        list.finish()
    }
}

#[cfg(test)]
mod tests {
    include!("../../tests/unit/object_pool.rs");
}
