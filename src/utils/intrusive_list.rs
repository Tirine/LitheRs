//! Fixed-capacity intrusive doubly-linked list (`IntrusiveList`).
//!
//! `IntrusiveList<T, const N: usize>` stores nodes in inline stack storage
//! `[MaybeUninit<T>; N]`; each node's links are indices into the same
//! storage, so no heap allocation is ever performed.

use std::mem::MaybeUninit;

/// A fixed-capacity intrusive doubly-linked list backed by inline stack storage
/// `[MaybeUninit<T>; N]`.
pub struct IntrusiveList<T, const N: usize> {
    buf:       [MaybeUninit<T>; N],
    prev:      [usize; N],
    next:      [usize; N],
    occupied:  [bool; N],
    free_head: usize,
    head:      Option<usize>,
    tail:      Option<usize>,
    len:       usize,
}

/// Alias for the index of the sentinel "no node" value.
const NONE: usize = usize::MAX;

impl<T, const N: usize> IntrusiveList<T, N> {
    /// Creates a new, empty `IntrusiveList`.
    pub const fn new() -> Self {
        let mut next = [NONE; N];
        let mut i = 0;
        while i < N {
            next[i] = i + 1;
            i += 1;
        }
        Self {
            buf: [const { MaybeUninit::uninit() }; N],
            prev: [NONE; N],
            next,
            occupied: [false; N],
            free_head: 0,
            head: None,
            tail: None,
            len: 0,
        }
    }

    /// Returns the maximum capacity `N`.
    pub const fn capacity(&self) -> usize { N }

    /// Returns the number of nodes currently in the list.
    pub const fn len(&self) -> usize { self.len }

    /// Returns `true` if the list contains no nodes.
    pub const fn is_empty(&self) -> bool { self.len == 0 }

    /// Returns `true` if the list has reached capacity `N`.
    pub const fn is_full(&self) -> bool { self.len == N }

    fn alloc_node(&mut self, value: T) -> Result<usize, T> {
        if N == 0 || self.len == N {
            return Err(value);
        }
        let idx = self.free_head;
        self.free_head = self.next[idx];
        self.buf[idx].write(value);
        self.occupied[idx] = true;
        self.prev[idx] = NONE;
        self.next[idx] = NONE;
        self.len += 1;
        Ok(idx)
    }

    fn free_node(&mut self, idx: usize) -> T {
        // Safety: `idx` is occupied, so `buf[idx]` is initialized.
        let value = unsafe { self.buf[idx].assume_init_read() };
        self.occupied[idx] = false;
        self.next[idx] = self.free_head;
        self.free_head = idx;
        self.len -= 1;
        value
    }

    /// Inserts `value` at the back of the list.
    ///
    /// Returns `Ok(node)` on success, or `Err(value)` if the list is full (`len
    /// == N`).
    pub fn push_back(&mut self, value: T) -> Result<usize, T> {
        let idx = self.alloc_node(value)?;
        match self.tail {
            None => {
                self.head = Some(idx);
                self.tail = Some(idx);
            },
            Some(t) => {
                self.next[t] = idx;
                self.prev[idx] = t;
                self.tail = Some(idx);
            },
        }
        Ok(idx)
    }

    /// Inserts `value` at the front of the list.
    ///
    /// Returns `Ok(node)` on success, or `Err(value)` if the list is full (`len
    /// == N`).
    pub fn push_front(&mut self, value: T) -> Result<usize, T> {
        let idx = self.alloc_node(value)?;
        match self.head {
            None => {
                self.head = Some(idx);
                self.tail = Some(idx);
            },
            Some(h) => {
                self.prev[h] = idx;
                self.next[idx] = h;
                self.head = Some(idx);
            },
        }
        Ok(idx)
    }

    /// Removes and returns the node at the front of the list, or `None` if
    /// empty.
    pub fn pop_front(&mut self) -> Option<T> {
        let h = self.head?;
        let value = self.free_node(h);
        match self.next[h] {
            NONE => {
                self.head = None;
                self.tail = None;
            },
            n => {
                self.prev[n] = NONE;
                self.head = Some(n);
            },
        }
        Some(value)
    }

    /// Removes and returns the node at the back of the list, or `None` if
    /// empty.
    pub fn pop_back(&mut self) -> Option<T> {
        let t = self.tail?;
        let value = self.free_node(t);
        match self.prev[t] {
            NONE => {
                self.head = None;
                self.tail = None;
            },
            p => {
                self.next[p] = NONE;
                self.tail = Some(p);
            },
        }
        Some(value)
    }

    /// Removes and returns the node stored at index `idx`, or `None` if `idx`
    /// is not an occupied node.
    pub fn remove(&mut self, idx: usize) -> Option<T> {
        if idx >= N || !self.occupied[idx] {
            return None;
        }
        let value = self.free_node(idx);
        match self.prev[idx] {
            NONE => {
                self.head = if self.next[idx] == NONE {
                    None
                } else {
                    Some(self.next[idx])
                }
            },
            p => self.next[p] = self.next[idx],
        }
        match self.next[idx] {
            NONE => {
                self.tail = if self.prev[idx] == NONE {
                    None
                } else {
                    Some(self.prev[idx])
                }
            },
            n => self.prev[n] = self.prev[idx],
        }
        Some(value)
    }

    /// Returns a reference to the node at the front of the list, or `None` if
    /// empty.
    pub fn front(&self) -> Option<&T> {
        let h = self.head?;
        // Safety: `h` is occupied, so `buf[h]` is initialized.
        Some(unsafe { self.buf[h].assume_init_ref() })
    }

    /// Returns a reference to the node at the back of the list, or `None` if
    /// empty.
    pub fn back(&self) -> Option<&T> {
        let t = self.tail?;
        // Safety: `t` is occupied, so `buf[t]` is initialized.
        Some(unsafe { self.buf[t].assume_init_ref() })
    }

    /// Clears the list, dropping all nodes.
    pub fn clear(&mut self) { while self.pop_front().is_some() {} }
}

impl<T, const N: usize> Default for IntrusiveList<T, N> {
    fn default() -> Self { Self::new() }
}

impl<T, const N: usize> Drop for IntrusiveList<T, N> {
    fn drop(&mut self) { self.clear(); }
}

#[cfg(test)]
mod tests {
    include!("../../tests/unit/intrusive_list.rs");
}
