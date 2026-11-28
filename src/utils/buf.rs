//! Fixed stack formatting buffer (`StackBuf`).
//!
//! `StackBuf<const N: usize>` is a fixed-capacity byte buffer backed by inline
//! stack storage `[u8; N]` that implements [`std::fmt::Write`], so `write!`
//! can target it without any heap allocation. When full, a chunk that does not
//! fit entirely is dropped whole, so the buffer always holds valid UTF-8 and
//! never splits a multi-byte character. This is a truncating writer: callers
//! that need lossless output must size `N` accordingly.

use std::fmt;

/// A fixed-capacity stack buffer implementing [`std::fmt::Write`].
pub struct StackBuf<const N: usize> {
    buf: [u8; N],
    len: usize,
}

impl<const N: usize> StackBuf<N> {
    /// Creates a new, empty `StackBuf`.
    pub const fn new() -> Self {
        Self {
            buf: [0; N],
            len: 0,
        }
    }

    /// Returns the fixed byte capacity `N`.
    pub const fn capacity(&self) -> usize { N }

    /// Returns the number of bytes currently stored.
    pub const fn len(&self) -> usize { self.len }

    /// Returns `true` if the buffer contains no bytes.
    pub const fn is_empty(&self) -> bool { self.len == 0 }

    /// Returns `true` if the buffer has reached capacity `N`.
    pub const fn is_full(&self) -> bool { self.len == N }

    /// Returns the buffered contents.
    pub fn as_str(&self) -> &str {
        // Safety: chunks are only ever copied whole (or dropped), so
        // `buf[..len]` is always valid UTF-8.
        unsafe { std::str::from_utf8_unchecked(&self.buf[..self.len]) }
    }

    /// Clears the buffer, retaining the storage.
    pub fn clear(&mut self) { self.len = 0; }
}

impl<const N: usize> Default for StackBuf<N> {
    fn default() -> Self { Self::new() }
}

impl<const N: usize> fmt::Write for StackBuf<N> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        if self.len + s.len() <= N {
            self.buf[self.len..self.len + s.len()].copy_from_slice(s.as_bytes());
            self.len += s.len();
        }
        // Overflow: drop the whole chunk, keep the valid prefix.
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    include!("../../tests/unit/buf.rs");
}
