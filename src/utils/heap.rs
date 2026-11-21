//! Fixed-capacity max-heap (`FixedHeap`).
//!
//! `FixedHeap<T, const N: usize>` is a binary max-heap backed by inline stack
//! storage `[MaybeUninit<T>; N]` and never allocates on the heap. `push`
//! returns `Err(value)` when full; `pop` returns the largest element.

use std::mem::MaybeUninit;

/// A fixed-capacity max-heap backed by inline stack storage
/// `[MaybeUninit<T>; N]`.
pub struct FixedHeap<T, const N: usize> {
    buf: [MaybeUninit<T>; N],
    len: usize,
}

impl<T, const N: usize> FixedHeap<T, N> {
    /// Creates a new, empty `FixedHeap`.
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

    /// Returns `true` if the heap contains no elements.
    pub const fn is_empty(&self) -> bool { self.len == 0 }

    /// Returns `true` if the heap has reached its capacity `N`.
    pub const fn is_full(&self) -> bool { self.len == N }

    /// Clears the heap, dropping all elements.
    pub fn clear(&mut self) {
        while self.len > 0 {
            self.len -= 1;
            // Safety: `self.len` now indexes the last initialized element.
            unsafe {
                self.buf[self.len].assume_init_drop();
            }
        }
    }
}

impl<T: Ord, const N: usize> FixedHeap<T, N> {
    /// Returns a reference to the largest element, or `None` if empty.
    pub fn peek(&self) -> Option<&T> {
        if self.len == 0 {
            None
        } else {
            // Safety: element 0 is initialized when len > 0.
            Some(unsafe { self.buf[0].assume_init_ref() })
        }
    }

    /// Inserts an element into the heap.
    ///
    /// Returns `Err(value)` if the heap is full (`len == N`).
    pub fn push(&mut self, value: T) -> Result<(), T> {
        if N == 0 || self.len == N {
            return Err(value);
        }
        let mut i = self.len;
        self.buf[i].write(value);
        self.len += 1;
        // Bubble up while the parent is smaller.
        while i > 0 {
            let parent = (i - 1) / 2;
            // Safety: `i` and `parent` are < len, so both are initialized.
            if unsafe { self.buf[parent].assume_init_ref() }
                < unsafe { self.buf[i].assume_init_ref() }
            {
                self.swap(parent, i);
                i = parent;
            } else {
                break;
            }
        }
        Ok(())
    }

    /// Removes and returns the largest element, or `None` if empty.
    pub fn pop(&mut self) -> Option<T> {
        if self.len == 0 {
            return None;
        }
        // Safety: element 0 is initialized when len > 0.
        let max = unsafe { self.buf[0].assume_init_read() };
        self.len -= 1;
        if self.len > 0 {
            // Move the last element to the root.
            // Safety: the last element (index len) is initialized before the
            // decrement; we read it and write it to the root.
            let last = unsafe { self.buf[self.len].assume_init_read() };
            self.buf[0].write(last);
            self.sift_down(0);
        }
        Some(max)
    }

    /// Restores the heap property by sifting down from index `i`.
    fn sift_down(&mut self, i: usize) {
        let mut i = i;
        loop {
            let left = 2 * i + 1;
            let right = 2 * i + 2;
            if left >= self.len {
                break;
            }
            // Safety: `left` and `right` are < len, so they are initialized.
            let mut largest = left;
            if right < self.len
                && unsafe { self.buf[right].assume_init_ref() }
                    > unsafe { self.buf[left].assume_init_ref() }
            {
                largest = right;
            }
            // Safety: `i` and `largest` are < len, so both are initialized.
            if unsafe { self.buf[largest].assume_init_ref() }
                > unsafe { self.buf[i].assume_init_ref() }
            {
                self.swap(i, largest);
                i = largest;
            } else {
                break;
            }
        }
    }

    /// Swaps elements at indices `a` and `b`.
    fn swap(&mut self, a: usize, b: usize) {
        // Safety: both indices are < len, so both are initialized.
        let x = unsafe { self.buf[a].assume_init_read() };
        let y = unsafe { self.buf[b].assume_init_read() };
        self.buf[a].write(y);
        self.buf[b].write(x);
    }
}

impl<T, const N: usize> Default for FixedHeap<T, N> {
    fn default() -> Self { Self::new() }
}

impl<T, const N: usize> Drop for FixedHeap<T, N> {
    fn drop(&mut self) { self.clear(); }
}

impl<T: std::fmt::Debug, const N: usize> std::fmt::Debug for FixedHeap<T, N> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut list = f.debug_list();
        for slot in self.buf.iter().take(self.len) {
            // Safety: elements `0..len` are initialized.
            list.entry(unsafe { slot.assume_init_ref() });
        }
        list.finish()
    }
}

/// Consuming iterator over a `FixedHeap`, yielding elements in descending
/// order.
pub struct FixedHeapIntoIter<T, const N: usize> {
    heap: FixedHeap<T, N>,
}

impl<T: Ord, const N: usize> Iterator for FixedHeapIntoIter<T, N> {
    type Item = T;

    fn next(&mut self) -> Option<Self::Item> { self.heap.pop() }
}

impl<T: Ord, const N: usize> IntoIterator for FixedHeap<T, N> {
    type IntoIter = FixedHeapIntoIter<T, N>;
    type Item = T;

    fn into_iter(self) -> Self::IntoIter { FixedHeapIntoIter { heap: self } }
}

#[cfg(test)]
mod tests {
    include!("../../tests/unit/heap.rs");
}
