//! Dual-backed map (`HybridMap`) and fixed-capacity map (`FixedMap`).
//!
//! - `FixedMap<K, V, const N: usize>` uses inline stack storage
//!   `[MaybeUninit<(K, V)>; N]` with fixed capacity `N` and never allocates on
//!   the heap. Unsafe is strictly isolated to storage management.
//! - `HybridMap<K, V, const N: usize>` uses stack storage while `len <= N`,
//!   spilling to `std::collections::HashMap<K, V>` on the heap when `len > N`.
//!   When `N == 0`, it acts as a heap-only map. Spill growth follows
//!   [`crate::utils::budgets::spill_capacity`].
//!
//! Tradeoff: hybrid containers always carry their inline `[MaybeUninit<(K, V)>;
//! N]` storage, even after spilling. Struct size is fixed by `N` and
//! independent of state; only `N == 0` shrinks the struct. Reclaiming the
//! inline array after a spill would need a union/boxed representation and is
//! intentionally out of scope.

use std::{collections::HashMap, hash::Hash, mem::MaybeUninit};

/// A fixed-capacity map backed by inline stack storage
/// `[MaybeUninit<(K, V)>; N]`.
pub struct FixedMap<K, V, const N: usize> {
    buf: [MaybeUninit<(K, V)>; N],
    len: usize,
}

impl<K, V, const N: usize> FixedMap<K, V, N> {
    /// Creates a new, empty `FixedMap`.
    pub const fn new() -> Self {
        Self {
            buf: [const { MaybeUninit::uninit() }; N],
            len: 0,
        }
    }

    /// Returns the maximum inline capacity `N`.
    pub const fn capacity(&self) -> usize { N }

    /// Returns the number of entries currently stored.
    pub const fn len(&self) -> usize { self.len }

    /// Returns `true` if the map contains no entries.
    pub const fn is_empty(&self) -> bool { self.len == 0 }

    /// Returns `true` if the map has reached its capacity `N`.
    pub const fn is_full(&self) -> bool { self.len == N }

    /// Clears the map, dropping all entries.
    pub fn clear(&mut self) {
        while self.len > 0 {
            self.len -= 1;
            // Safety: `self.len` now indexes the last initialized entry.
            unsafe {
                self.buf[self.len].assume_init_drop();
            }
        }
    }

    /// Returns an iterator over the map's entries.
    pub fn iter(&self) -> FixedMapIter<'_, K, V, N> {
        FixedMapIter {
            map:   self,
            index: 0,
        }
    }

    /// Returns a mutable iterator over the map's values.
    pub fn values_mut(&mut self) -> impl Iterator<Item = &mut V> + '_ {
        self.buf[..self.len].iter_mut().map(|slot| {
            // Safety: index < len, so the entry is initialized.
            unsafe { &mut (*slot.as_mut_ptr()).1 }
        })
    }
}

impl<K: Eq, V, const N: usize> FixedMap<K, V, N> {
    /// Returns a reference to the value corresponding to the key.
    pub fn get(&self, key: &K) -> Option<&V> {
        self.position(key).map(|i| {
            // Safety: position always lies in the initialized prefix `0..len`.
            unsafe { &self.buf[i].assume_init_ref().1 }
        })
    }

    /// Returns a mutable reference to the value corresponding to the key.
    pub fn get_mut(&mut self, key: &K) -> Option<&mut V> {
        self.position(key).map(|i| {
            // Safety: position always lies in the initialized prefix `0..len`.
            unsafe { &mut self.buf[i].assume_init_mut().1 }
        })
    }

    /// Inserts a key-value pair.
    ///
    /// Returns `Ok(None)` when the key is new and fits, `Ok(Some(old))` when an
    /// existing key is replaced, or `Err((key, value))` when the map is full
    /// and the key is new (the pair is returned unchanged).
    pub fn insert(&mut self, key: K, value: V) -> Result<Option<V>, (K, V)> {
        if let Some(i) = self.position(&key) {
            // Safety: position lies in the initialized prefix; we replace the
            // value in place, keeping the key.
            let (_, slot) = unsafe { self.buf[i].assume_init_mut() };
            return Ok(Some(std::mem::replace(slot, value)));
        }
        if N == 0 || self.len == N {
            return Err((key, value));
        }
        self.buf[self.len].write((key, value));
        self.len += 1;
        Ok(None)
    }

    /// Removes a key, returning its value if present.
    pub fn remove(&mut self, key: &K) -> Option<V> {
        let i = self.position(key)?;
        // Safety: the entry at `i` is initialized.
        let (_, value) = unsafe { self.buf[i].assume_init_read() };
        self.shift_left(i);
        Some(value)
    }

    /// Index of a key in the initialized prefix, if present.
    fn position(&self, key: &K) -> Option<usize> {
        (0..self.len).find(|&i| {
            // Safety: elements `0..len` are initialized.
            unsafe { self.buf[i].assume_init_ref().0 == *key }
        })
    }
}

impl<K, V, const N: usize> Default for FixedMap<K, V, N> {
    fn default() -> Self { Self::new() }
}

impl<K, V, const N: usize> Drop for FixedMap<K, V, N> {
    fn drop(&mut self) { self.clear(); }
}

impl<K: std::fmt::Debug, V: std::fmt::Debug, const N: usize> std::fmt::Debug for FixedMap<K, V, N> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_map().entries(self.iter()).finish()
    }
}

/// Iterator over a `FixedMap`, yielding `(&K, &V)`.
pub struct FixedMapIter<'a, K, V, const N: usize> {
    map:   &'a FixedMap<K, V, N>,
    index: usize,
}

impl<'a, K, V, const N: usize> Iterator for FixedMapIter<'a, K, V, N> {
    type Item = (&'a K, &'a V);

    fn next(&mut self) -> Option<Self::Item> {
        if self.index >= self.map.len {
            None
        } else {
            let i = self.index;
            self.index += 1;
            // Safety: `i < len`, so the entry is initialized.
            let (k, v) = unsafe { self.map.buf[i].assume_init_ref() };
            Some((k, v))
        }
    }
}

/// Consuming iterator over a `FixedMap`, yielding `(K, V)`.
pub struct FixedMapIntoIter<K, V, const N: usize> {
    map: FixedMap<K, V, N>,
}

impl<K, V, const N: usize> Iterator for FixedMapIntoIter<K, V, N> {
    type Item = (K, V);

    fn next(&mut self) -> Option<Self::Item> { self.map.remove_front() }
}

impl<K, V, const N: usize> IntoIterator for FixedMap<K, V, N> {
    type IntoIter = FixedMapIntoIter<K, V, N>;
    type Item = (K, V);

    fn into_iter(self) -> Self::IntoIter { FixedMapIntoIter { map: self } }
}

impl<K, V, const N: usize> FixedMap<K, V, N> {
    /// Moves entries `from+1..len` one slot left, dropping the entry at
    /// `from`, and decrements `len`. The caller must have read out the entry at
    /// `from` first.
    fn shift_left(&mut self, from: usize) {
        for j in from..self.len - 1 {
            // Safety: `j + 1 < len`, so that entry is initialized.
            let next = unsafe { self.buf[j + 1].assume_init_read() };
            self.buf[j].write(next);
        }
        self.len -= 1;
    }

    /// Removes and returns the front entry, used by the consuming iterator.
    fn remove_front(&mut self) -> Option<(K, V)> {
        if self.len == 0 {
            return None;
        }
        // Safety: entry 0 is initialized.
        let (k, v) = unsafe { self.buf[0].assume_init_read() };
        self.shift_left(0);
        Some((k, v))
    }
}

// ============================================================================
// HybridMap
// ============================================================================

enum HybridMapState<K, V, const N: usize> {
    Inline(FixedMap<K, V, N>),
    Spill(HashMap<K, V>),
}

/// A dual-backed map (`HybridMap`).
///
/// Uses inline stack storage (`FixedMap<K, V, N>`) up to capacity `N`, and
/// spills to `std::collections::HashMap<K, V>` on the heap if capacity is
/// exceeded.
pub struct HybridMap<K, V, const N: usize> {
    state: HybridMapState<K, V, N>,
}

/// Iterator over a `HybridMap`, yielding `(&K, &V)`.
pub enum HybridMapIter<'a, K, V, const N: usize> {
    Inline(FixedMapIter<'a, K, V, N>),
    Spill(std::collections::hash_map::Iter<'a, K, V>),
}

impl<'a, K, V, const N: usize> Iterator for HybridMapIter<'a, K, V, N> {
    type Item = (&'a K, &'a V);

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            HybridMapIter::Inline(it) => it.next(),
            HybridMapIter::Spill(it) => it.next(),
        }
    }
}

impl<K, V, const N: usize> HybridMap<K, V, N> {
    /// Creates a new, empty `HybridMap`.
    pub const fn new() -> Self {
        Self {
            state: HybridMapState::Inline(FixedMap::new()),
        }
    }

    /// Returns the current capacity (inline capacity `N` if inline, or heap
    /// capacity if spilled).
    pub fn capacity(&self) -> usize {
        match &self.state {
            HybridMapState::Inline(_) => N,
            HybridMapState::Spill(hm) => hm.capacity(),
        }
    }

    /// Returns the number of entries currently stored.
    pub fn len(&self) -> usize {
        match &self.state {
            HybridMapState::Inline(fm) => fm.len(),
            HybridMapState::Spill(hm) => hm.len(),
        }
    }

    /// Returns `true` if the map is empty.
    pub fn is_empty(&self) -> bool {
        match &self.state {
            HybridMapState::Inline(fm) => fm.is_empty(),
            HybridMapState::Spill(hm) => hm.is_empty(),
        }
    }

    /// Clears the map, resetting back to inline storage if spilled.
    pub fn clear(&mut self) { self.state = HybridMapState::Inline(FixedMap::new()); }
}

impl<K: Eq + Hash, V, const N: usize> HybridMap<K, V, N> {
    /// Returns a reference to the value corresponding to the key.
    pub fn get(&self, key: &K) -> Option<&V> {
        match &self.state {
            HybridMapState::Inline(fm) => fm.get(key),
            HybridMapState::Spill(hm) => hm.get(key),
        }
    }

    /// Returns a mutable reference to the value corresponding to the key.
    pub fn get_mut(&mut self, key: &K) -> Option<&mut V> {
        match &mut self.state {
            HybridMapState::Inline(fm) => fm.get_mut(key),
            HybridMapState::Spill(hm) => hm.get_mut(key),
        }
    }

    /// Inserts a key-value pair, spilling to the heap if the inline map is
    /// full. Returns the previous value if the key already existed.
    pub fn insert(&mut self, key: K, value: V) -> Option<V> {
        let spilled = match &mut self.state {
            HybridMapState::Inline(fm) => {
                match fm.insert(key, value) {
                    Ok(old) => return old,
                    Err((k, v)) => {
                        let inline = std::mem::take(fm);
                        Some((inline, k, v))
                    },
                }
            },
            HybridMapState::Spill(hm) => return hm.insert(key, value),
        };
        let (inline, k, v) = spilled.expect("spill carries the inline map and key");
        let mut hm = HashMap::with_capacity(crate::utils::budgets::spill_capacity(N));
        for (ik, iv) in inline {
            hm.insert(ik, iv);
        }
        let old = hm.insert(k, v);
        self.state = HybridMapState::Spill(hm);
        old
    }

    /// Returns a mutable iterator over the map's values.
    pub fn values_mut(&mut self) -> Box<dyn Iterator<Item = &mut V> + '_> {
        match &mut self.state {
            HybridMapState::Inline(map) => Box::new(map.values_mut()),
            HybridMapState::Spill(map) => Box::new(map.values_mut()),
        }
    }

    /// Returns an iterator over the map's entries.
    pub fn iter(&self) -> HybridMapIter<'_, K, V, N> {
        match &self.state {
            HybridMapState::Inline(fm) => HybridMapIter::Inline(fm.iter()),
            HybridMapState::Spill(hm) => HybridMapIter::Spill(hm.iter()),
        }
    }

    /// Removes a key, returning its value if present.
    pub fn remove(&mut self, key: &K) -> Option<V> {
        match &mut self.state {
            HybridMapState::Inline(fm) => fm.remove(key),
            HybridMapState::Spill(hm) => hm.remove(key),
        }
    }
}

impl<K, V, const N: usize> Default for HybridMap<K, V, N> {
    fn default() -> Self { Self::new() }
}

impl<K: std::fmt::Debug, V: std::fmt::Debug, const N: usize> std::fmt::Debug
    for HybridMap<K, V, N>
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.state {
            HybridMapState::Inline(fm) => f.debug_map().entries(fm.iter()).finish(),
            HybridMapState::Spill(hm) => f.debug_map().entries(hm.iter()).finish(),
        }
    }
}

#[cfg(test)]
mod tests {
    include!("../../tests/unit/map.rs");
}
