//! Fixed-capacity arena allocator (`Arena`).
//!
//! `Arena<T, const N: usize>` bumps allocations through a contiguous inline
//! storage `[MaybeUninit<T>; N]`, never allocating on the heap.

use std::mem::MaybeUninit;

/// A fixed-capacity bump arena backed by inline stack storage
/// `[MaybeUninit<T>; N]`.
pub struct Arena<T, const N: usize> {
    buf: [MaybeUninit<T>; N],
    len: usize,
}

impl<T, const N: usize> Arena<T, N> {
    /// Creates a new, empty `Arena`.
    pub const fn new() -> Self {
        Self {
            buf: [const { MaybeUninit::uninit() }; N],
            len: 0,
        }
    }

    /// Returns the maximum capacity `N`.
    pub const fn capacity(&self) -> usize { N }

    /// Returns the number of allocated elements.
    pub const fn len(&self) -> usize { self.len }

    /// Returns `true` if the arena contains no allocated elements.
    pub const fn is_empty(&self) -> bool { self.len == 0 }

    /// Allocates a slot and writes `value` into it.
    ///
    /// Returns `Ok(&mut T)` on success, or `Err(value)` if the arena is full
    /// (`len == N`).
    pub fn alloc(&mut self, value: T) -> Result<&mut T, T> {
        if N == 0 || self.len == N {
            return Err(value);
        }
        let idx = self.len;
        self.len += 1;
        self.buf[idx].write(value);
        // Safety: `idx` was just written, so it is initialized.
        Ok(unsafe { self.buf[idx].assume_init_mut() })
    }

    /// Resets the arena, dropping all allocated elements and reusing the
    /// same inline storage.
    pub fn reset(&mut self) {
        while self.len > 0 {
            self.len -= 1;
            // Safety: `self.len` now indexes the last initialized element.
            unsafe {
                self.buf[self.len].assume_init_drop();
            }
        }
    }
}

impl<T, const N: usize> Default for Arena<T, N> {
    fn default() -> Self { Self::new() }
}

impl<T, const N: usize> Drop for Arena<T, N> {
    fn drop(&mut self) { self.reset(); }
}

impl<T: std::fmt::Debug, const N: usize> std::fmt::Debug for Arena<T, N> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut list = f.debug_list();
        for slot in self.buf.iter().take(self.len) {
            // Safety: elements `0..len` are initialized.
            list.entry(unsafe { slot.assume_init_ref() });
        }
        list.finish()
    }
}

#[cfg(test)]
mod tests {
    include!("../../tests/unit/arena.rs");
}
