use {
    crate::utils::map::{FixedMap, HybridMap},
    std::collections::HashMap as StdMap,
};

/// Deterministic 64-bit LCG for reproducible randomized tests.
struct Lcg(u64);

impl Lcg {
    fn new(seed: u64) -> Self { Self(seed) }

    fn next_u64(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0
    }

    fn range(&mut self, bound: usize) -> usize { (self.next_u64() % bound as u64) as usize }
}

#[test]
fn fixed_map_basic_operations() {
    let mut fm: FixedMap<i32, i32, 3> = FixedMap::new();
    assert!(fm.is_empty());
    assert_eq!(fm.len(), 0);
    assert_eq!(fm.capacity(), 3);

    assert_eq!(fm.insert(1, 10), Ok(None));
    assert_eq!(fm.insert(2, 20), Ok(None));
    assert_eq!(fm.insert(3, 30), Ok(None));
    assert_eq!(fm.len(), 3);
    assert!(fm.is_full());

    // Full with a new key returns the pair unchanged.
    assert_eq!(fm.insert(4, 40), Err((4, 40)));
    // Existing key updates in place and returns the old value.
    assert_eq!(fm.insert(1, 15), Ok(Some(10)));

    assert_eq!(fm.get(&1), Some(&15));
    assert_eq!(fm.remove(&1), Some(15));
    assert_eq!(fm.len(), 2);
    assert!(!fm.is_full());

    assert_eq!(fm.insert(4, 40), Ok(None)); // fits now
    assert_eq!(fm.len(), 3);
}

#[test]
fn hybrid_map_spill_and_parity_with_std_map() {
    let mut hm: HybridMap<i32, i32, 2> = HybridMap::new();
    let mut sm = StdMap::new();

    for i in 0..10 {
        assert_eq!(hm.insert(i, i * 10), sm.insert(i, i * 10));
    }
    assert_eq!(hm.len(), sm.len());

    for i in 0..10 {
        assert_eq!(hm.get(&i), sm.get(&i));
    }

    for i in 0..5 {
        assert_eq!(hm.remove(&i), sm.remove(&i));
    }
    assert_eq!(hm.len(), sm.len());
}

#[test]
fn hybrid_map_clear_returns_to_inline() {
    let mut hm: HybridMap<i32, i32, 2> = HybridMap::new();
    hm.insert(1, 10);
    hm.insert(2, 20);
    hm.insert(3, 30); // spill
    assert!(hm.capacity() > 2);
    hm.clear();
    assert!(hm.is_empty());
    assert_eq!(hm.capacity(), 2);
    hm.insert(1, 100);
    assert_eq!(hm.get(&1), Some(&100));
}

#[test]
fn hybrid_map_randomized_differential_vs_std_map() {
    const N: usize = 4;
    let mut rng = Lcg::new(0x5EED_2027);
    let mut hm: HybridMap<i64, i64, N> = HybridMap::new();
    let mut sm = StdMap::new();

    for step in 0..2000 {
        let key = rng.range(12) as i64;
        let value = rng.next_u64() as i64;
        match rng.range(4) {
            0 | 1 => {
                assert_eq!(
                    hm.insert(key, value),
                    sm.insert(key, value),
                    "insert mismatch at step {step}"
                );
            },
            2 => {
                assert_eq!(
                    hm.remove(&key),
                    sm.remove(&key),
                    "remove mismatch at step {step}"
                );
            },
            _ => {
                assert_eq!(hm.get(&key), sm.get(&key), "get mismatch at step {step}");
            },
        }
        assert_eq!(hm.len(), sm.len(), "len mismatch at step {step}");
    }
}

#[test]
fn hybrid_map_pending_tool_call_pairing_matches_std_map() {
    // Mirrors the UI's `record_agent_tool_step` pairing: a Started event
    // inserts (name, arguments) by call id; a Finished event removes it and
    // falls back to (name, Null) when the call was never recorded; a fresh
    // agent run clears the map.
    const N: usize = 4;
    let mut hm: HybridMap<String, (String, serde_json::Value), N> = HybridMap::new();
    let mut sm: StdMap<String, (String, serde_json::Value)> = StdMap::new();

    let mut agent_run = 0;
    for step in 0..200 {
        // Every 50 steps, start a fresh agent run (clear both maps).
        if step % 50 == 0 {
            hm.clear();
            sm.clear();
            agent_run += 1;
            assert_eq!(hm.len(), sm.len(), "clear mismatch at step {step}");
        }
        let call_id = format!("call_{agent_run}_{}", step % 17);
        match step % 3 {
            0 => {
                // ToolCallStarted: insert (name, args).
                let name = format!("tool_{}", step % 5);
                let args = serde_json::json!({ "arg": step });
                assert_eq!(
                    hm.insert(call_id.clone(), (name.clone(), args.clone())),
                    sm.insert(call_id.clone(), (name.clone(), args.clone())),
                    "insert mismatch at step {step}"
                );
            },
            1 => {
                // ToolCallFinished: remove; fall back to (name, Null) if
                // absent.
                let name = format!("tool_{}", step % 5);
                let fallback = (name.clone(), serde_json::Value::Null);
                let h = hm.remove(&call_id).unwrap_or(fallback.clone());
                let s = sm.remove(&call_id).unwrap_or(fallback);
                assert_eq!(h.0, s.0, "name mismatch at step {step}");
                assert_eq!(h.1, s.1, "args mismatch at step {step}");
            },
            _ => {
                assert_eq!(
                    hm.get(&call_id),
                    sm.get(&call_id),
                    "get mismatch at step {step}"
                );
            },
        }
        assert_eq!(hm.len(), sm.len(), "len mismatch at step {step}");
    }
}

#[test]
fn fixed_map_debug_lists_entries_in_insertion_order() {
    let mut fm: FixedMap<&str, i32, 4> = FixedMap::new();
    fm.insert("a", 1).unwrap();
    fm.insert("b", 2).unwrap();
    assert_eq!(format!("{:?}", fm), "{\"a\": 1, \"b\": 2}");
}

#[test]
fn hybrid_map_debug_lists_entries_inline_and_spill() {
    let mut inline: HybridMap<&str, i32, 2> = HybridMap::new();
    inline.insert("a", 1);
    inline.insert("b", 2);
    assert_eq!(format!("{:?}", inline), "{\"a\": 1, \"b\": 2}");

    let mut spilled: HybridMap<String, i32, 2> = HybridMap::new();
    for i in 0..6 {
        spilled.insert(format!("k{i}"), i);
    }
    let s = format!("{:?}", spilled);
    assert!(s.starts_with('{') && s.ends_with('}'));
    for i in 0..6 {
        assert!(s.contains(&format!("\"k{i}\": {i}")));
    }
}
