use {
    crate::utils::deque::{FixedDeque, HybridDeque},
    std::collections::VecDeque,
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
fn fixed_deque_basic_operations() {
    let mut fd: FixedDeque<i32, 4> = FixedDeque::new();
    assert!(fd.is_empty());
    assert_eq!(fd.len(), 0);
    assert_eq!(fd.capacity(), 4);

    assert!(fd.push_back(1).is_ok());
    assert!(fd.push_back(2).is_ok());
    assert!(fd.push_front(0).is_ok());
    assert!(fd.push_back(3).is_ok());

    assert_eq!(fd.len(), 4);
    assert!(fd.push_back(4).is_err()); // full

    assert_eq!(fd.front(), Some(&0));
    assert_eq!(fd.back(), Some(&3));

    assert_eq!(fd.pop_front(), Some(0));
    assert_eq!(fd.pop_back(), Some(3));
    assert_eq!(fd.len(), 2);

    assert_eq!(fd.pop_front(), Some(1));
    assert_eq!(fd.pop_back(), Some(2));
    assert!(fd.is_empty());
    assert_eq!(fd.pop_front(), None);
}

#[test]
fn fixed_deque_ring_wraparound_keeps_order() {
    let mut fd: FixedDeque<i32, 4> = FixedDeque::new();
    for i in 0..3 {
        fd.push_back(i).unwrap();
    }
    assert_eq!(fd.pop_front(), Some(0));
    fd.push_back(10).unwrap();
    fd.push_back(11).unwrap();
    assert!(fd.push_back(12).is_err()); // full again

    let collected: Vec<i32> = fd.iter().copied().collect();
    assert_eq!(collected, vec![1, 2, 10, 11]);

    // Indexing and mutable access.
    assert_eq!(fd.get(0), Some(&1));
    assert_eq!(fd.get(3), Some(&11));
    assert_eq!(fd.get(4), None);
    *fd.get_mut(1).unwrap() = 99;
    assert_eq!(fd.iter().collect::<Vec<_>>(), vec![&1, &99, &10, &11]);
}

#[test]
fn fixed_deque_front_back_and_into_iter() {
    let mut fd: FixedDeque<i32, 4> = FixedDeque::new();
    fd.push_back(1).unwrap();
    fd.push_back(2).unwrap();
    fd.push_front(0).unwrap();

    *fd.front_mut().unwrap() = -1;
    *fd.back_mut().unwrap() = 22;
    assert_eq!(fd.front(), Some(&-1));
    assert_eq!(fd.back(), Some(&22));

    let collected: Vec<i32> = fd.into_iter().collect();
    assert_eq!(collected, vec![-1, 1, 22]);
}

#[test]
fn fixed_deque_clear_resets_state() {
    let mut fd: FixedDeque<i32, 4> = FixedDeque::new();
    for i in 0..4 {
        fd.push_back(i).unwrap();
    }
    fd.clear();
    assert!(fd.is_empty());
    assert_eq!(fd.capacity(), 4);
    fd.push_back(7).unwrap();
    assert_eq!(fd.front(), Some(&7));
}

#[test]
fn hybrid_deque_spill_and_parity_with_vec_deque() {
    let mut hd: HybridDeque<i32, 4> = HybridDeque::new();
    let mut std_vd = VecDeque::new();

    // Push up to inline capacity and past it (spill).
    for i in 0..20 {
        if i % 2 == 0 {
            hd.push_back(i);
            std_vd.push_back(i);
        } else {
            hd.push_front(i);
            std_vd.push_front(i);
        }
    }

    assert_eq!(hd.len(), std_vd.len());
    assert_eq!(hd.front(), std_vd.front());
    assert_eq!(hd.back(), std_vd.back());
    for (h, s) in hd.iter().zip(std_vd.iter()) {
        assert_eq!(h, s);
    }

    // Pop alternating.
    for _ in 0..20 {
        assert_eq!(hd.pop_front(), std_vd.pop_front());
    }
    assert!(hd.is_empty());
    assert!(std_vd.is_empty());
}

#[test]
fn hybrid_deque_traits_and_extend() {
    let mut hd: HybridDeque<i32, 2> = HybridDeque::new();
    hd.extend(vec![1, 2, 3, 4]);
    assert_eq!(hd.len(), 4);
    let collected: Vec<i32> = hd.iter().copied().collect();
    assert_eq!(collected, vec![1, 2, 3, 4]);

    let from_iter: HybridDeque<i32, 2> = vec![10, 20, 30].into_iter().collect();
    assert_eq!(from_iter.len(), 3);
    assert_eq!(from_iter.front(), Some(&10));

    assert!(!format!("{:?}", from_iter).is_empty());
}

#[test]
fn hybrid_deque_with_capacity_preallocates_when_above_inline() {
    // Hint above the inline cap starts directly on the heap.
    let mut hd: HybridDeque<i32, 4> = HybridDeque::with_capacity(10);
    assert!(hd.capacity() >= 10);
    for i in 0..10 {
        hd.push_back(i);
    }
    assert_eq!(hd.len(), 10);

    // Hint within inline cap stays inline (capacity is the fixed N).
    let inline: HybridDeque<i32, 4> = HybridDeque::with_capacity(2);
    assert_eq!(inline.capacity(), 4);
}

#[test]
fn hybrid_deque_clear_returns_to_inline() {
    let mut hd: HybridDeque<i32, 4> = HybridDeque::new();
    for i in 0..9 {
        hd.push_back(i);
    }
    assert!(hd.capacity() >= 9); // spilled
    hd.clear();
    assert!(hd.is_empty());
    assert_eq!(hd.capacity(), 4); // back to inline storage
    hd.push_back(1);
    assert_eq!(hd.front(), Some(&1));
}

#[test]
fn hybrid_deque_into_iter_matches_std() {
    let mut hd: HybridDeque<i32, 4> = HybridDeque::new();
    let mut std_vd = VecDeque::new();
    for i in 0..12 {
        hd.push_back(i);
        std_vd.push_back(i);
    }
    let h_collected: Vec<i32> = hd.into_iter().collect();
    let s_collected: Vec<i32> = std_vd.into_iter().collect();
    assert_eq!(h_collected, s_collected);
}

#[test]
fn hybrid_deque_randomized_differential_vs_vec_deque() {
    const N: usize = 4;
    let mut rng = Lcg::new(0x5EED_2026);
    let mut hd: HybridDeque<i64, N> = HybridDeque::new();
    let mut std_vd = VecDeque::new();

    for step in 0..2000 {
        match rng.range(8) {
            0 => {
                let v = rng.next_u64() as i64;
                hd.push_back(v);
                std_vd.push_back(v);
            },
            1 => {
                let v = rng.next_u64() as i64;
                hd.push_front(v);
                std_vd.push_front(v);
            },
            2 => assert_eq!(hd.pop_front(), std_vd.pop_front()),
            3 => assert_eq!(hd.pop_back(), std_vd.pop_back()),
            4 => {
                assert_eq!(hd.front(), std_vd.front());
                assert_eq!(hd.back(), std_vd.back());
                if !hd.is_empty() {
                    let i = rng.range(hd.len());
                    assert_eq!(hd.get(i), std_vd.get(i));
                }
            },
            5 => {
                if !hd.is_empty() {
                    let i = rng.range(hd.len());
                    let v = rng.next_u64() as i64;
                    *hd.get_mut(i).unwrap() = v;
                    *std_vd.get_mut(i).unwrap() = v;
                }
            },
            6 => {
                if !hd.is_empty() {
                    let i = rng.range(hd.len());
                    assert_eq!(
                        hd.remove(i),
                        std_vd.remove(i),
                        "remove mismatch at step {step}"
                    );
                }
            },
            _ => {
                hd.clear();
                std_vd.clear();
            },
        }

        assert_eq!(hd.len(), std_vd.len(), "len mismatch at step {step}");
        assert_eq!(hd.front(), std_vd.front(), "front mismatch at step {step}");
        assert_eq!(hd.back(), std_vd.back(), "back mismatch at step {step}");

        let h_seq: Vec<i64> = hd.iter().copied().collect();
        let s_seq: Vec<i64> = std_vd.iter().copied().collect();
        assert_eq!(h_seq, s_seq, "sequence mismatch at step {step}");
    }
}

#[test]
fn fixed_deque_remove_by_index() {
    let mut fd: FixedDeque<i32, 5> = FixedDeque::new();
    for i in 0..4 {
        fd.push_back(i).unwrap();
    }
    // [0, 1, 2, 3]. Remove index 1 (value 1).
    assert_eq!(fd.remove(1), Some(1));
    assert_eq!(fd.len(), 3);
    assert_eq!(fd.iter().copied().collect::<Vec<_>>(), vec![0, 2, 3]);

    // Remove front (index 0).
    assert_eq!(fd.remove(0), Some(0));
    assert_eq!(fd.iter().copied().collect::<Vec<_>>(), vec![2, 3]);

    // Remove out of bounds.
    assert_eq!(fd.remove(5), None);
}

#[test]
fn hybrid_deque_remove_by_index_inline_and_spilled() {
    let mut hd: HybridDeque<i32, 3> = HybridDeque::new();
    for i in 0..3 {
        hd.push_back(i);
    }
    // Inline removal (index 1 -> value 1)
    assert_eq!(hd.remove(1), Some(1));
    assert_eq!(hd.iter().copied().collect::<Vec<_>>(), vec![0, 2]);

    // Spill by pushing more
    hd.push_back(10);
    hd.push_back(20);
    hd.push_back(30); // spilled
    // Spilled removal (index 1 -> value 2)
    assert_eq!(hd.remove(1), Some(2));
    assert_eq!(hd.iter().copied().collect::<Vec<_>>(), vec![0, 10, 20, 30]);
}

#[test]
fn hybrid_deque_queue_drain_and_delete_pattern_matches_std() {
    // Mirrors the UI's queued-send list: push_back prompts, pop_front to send,
    // delete arbitrary entries by index (with `remove`), and iterate to render.
    const N: usize = 4;
    let mut hd: HybridDeque<String, N> = HybridDeque::new();
    let mut std_vd = VecDeque::new();

    for step in 0..50 {
        match step % 4 {
            0 => {
                let p = format!("prompt_{step}");
                hd.push_back(p.clone());
                std_vd.push_back(p);
            },
            1 => assert_eq!(hd.pop_front(), std_vd.pop_front()),
            2 => {
                if !hd.is_empty() {
                    let i = step % hd.len();
                    assert_eq!(
                        hd.remove(i),
                        std_vd.remove(i),
                        "remove mismatch at step {step}"
                    );
                }
            },
            _ => {
                let h: Vec<_> = hd.iter().cloned().collect();
                let s: Vec<_> = std_vd.iter().cloned().collect();
                assert_eq!(h, s, "sequence mismatch at step {step}");
            },
        }
        assert_eq!(hd.len(), std_vd.len(), "len mismatch at step {step}");
    }
}

#[test]
fn hybrid_deque_iter_mut_mutates_both_inline_and_spilled_elements() {
    let mut hd: HybridDeque<i32, 2> = HybridDeque::new();
    hd.push_back(1);
    hd.push_back(2); // inline (cap 2)
    for v in hd.iter_mut() {
        *v += 10;
    }
    assert_eq!(hd.iter().copied().collect::<Vec<_>>(), vec![11, 12]);

    hd.push_back(3); // spill
    for v in hd.iter_mut() {
        *v *= 2;
    }
    assert_eq!(hd.iter().copied().collect::<Vec<_>>(), vec![22, 24, 6]);
}

#[test]
fn fixed_deque_iter_mut_wraparound_mutates_logical_order() {
    let mut fd: FixedDeque<i32, 4> = FixedDeque::new();
    for i in 0..3 {
        fd.push_back(i).unwrap();
    }
    assert_eq!(fd.pop_front(), Some(0)); // head advances past slot 0
    fd.push_back(30).unwrap(); // wraps around into slot 0
    for v in fd.iter_mut() {
        *v += 100;
    }
    assert_eq!(fd.iter().copied().collect::<Vec<_>>(), vec![101, 102, 130]);
}

#[test]
fn hybrid_deque_reference_into_iter_matches_std() {
    let mut hd: HybridDeque<i32, 2> = HybridDeque::new();
    hd.push_back(1);
    hd.push_back(2);
    hd.push_back(3); // spilled

    let mut sum = 0;
    for v in &hd {
        sum += v;
    }
    assert_eq!(sum, 6);

    for v in &mut hd {
        *v += 1;
    }
    assert_eq!(hd.iter().copied().collect::<Vec<_>>(), vec![2, 3, 4]);
}
