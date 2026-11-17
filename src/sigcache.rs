use std::{
    collections::{HashMap, VecDeque},
    ops::{Deref, DerefMut},
};

/// Default bound on the thought-signature cache.
pub const DEFAULT_CAPACITY: usize = 4096;

/// A bounded cache of Gemini `thought_signature` values, keyed by call id and
/// by function-name key. Oldest entries are evicted once `capacity` is
/// reached; re-inserting a key refreshes its recency. Reads go through
/// `Deref` to the underlying map, so non-mutating call sites are unchanged.
#[derive(Debug)]
pub struct SignatureCache {
    inner:    HashMap<String, String>,
    /// Key recency order, oldest first.
    order:    VecDeque<String>,
    capacity: usize,
}

impl Default for SignatureCache {
    fn default() -> Self { Self::new() }
}

impl SignatureCache {
    pub fn new() -> Self { Self::with_capacity(DEFAULT_CAPACITY) }

    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            inner:    HashMap::new(),
            order:    VecDeque::new(),
            capacity: capacity.max(1),
        }
    }

    pub fn len(&self) -> usize { self.inner.len() }

    pub fn is_empty(&self) -> bool { self.inner.is_empty() }

    pub fn capacity(&self) -> usize { self.capacity }

    /// Upsert `key -> value`, refreshing recency and evicting the oldest
    /// entry when at capacity.
    pub fn insert(&mut self, key: String, value: String) {
        if let Some(pos) = self.order.iter().position(|k| *k == key) {
            self.order.remove(pos);
            self.order.push_back(key.clone());
            self.inner.insert(key, value);
            return;
        }
        while self.inner.len() >= self.capacity {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.inner.remove(&oldest);
        }
        self.order.push_back(key.clone());
        self.inner.insert(key, value);
    }

    /// Up to `n` most recently inserted keys, masked for display (last 4
    /// characters visible). Used by the admin signatures endpoint to show
    /// cache freshness without exposing signature contents.
    pub fn recent_keys_masked(&self, n: usize) -> Vec<String> {
        self.order
            .iter()
            .rev()
            .take(n)
            .map(|k| mask_key(k))
            .collect()
    }

    /// Copy all entries for persistence.
    pub fn snapshot(&self) -> HashMap<String, String> { self.inner.clone() }

    /// Replace the cache contents from a persisted snapshot. Entries are
    /// re-inserted so the eviction bound is enforced.
    pub fn restore(&mut self, entries: &HashMap<String, String>) {
        self.inner.clear();
        self.order.clear();
        for (key, value) in entries {
            self.insert(key.clone(), value.clone());
        }
    }
}

impl Deref for SignatureCache {
    type Target = HashMap<String, String>;

    fn deref(&self) -> &Self::Target { &self.inner }
}

/// Mask a key for admin display: replace all but the last 4 characters with
/// `*` (short keys are fully masked).
fn mask_key(key: &str) -> String {
    let chars: Vec<char> = key.chars().collect();
    let n = chars.len();
    if n <= 8 {
        "*".repeat(n)
    } else {
        let mut out = String::with_capacity(n);
        for _ in 0..n.saturating_sub(4) {
            out.push('*');
        }
        out.extend(chars[n - 4..].iter());
        out
    }
}

impl DerefMut for SignatureCache {
    fn deref_mut(&mut self) -> &mut Self::Target { &mut self.inner }
}

#[cfg(test)]
mod tests {
    include!("../tests/unit/sigcache.rs");
}
