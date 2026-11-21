use {
    crate::utils::vec::{FixedVec, HybridVec},
    std::vec::Vec as StdVec,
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
fn fixed_vec_basic_operations() {
    let mut fv: FixedVec<i32, 4> = FixedVec::new();
    assert!(fv.is_empty());
    assert_eq!(fv.len(), 0);
    assert_eq!(fv.capacity(), 4);

    assert!(fv.push(1).is_ok());
    assert!(fv.push(2).is_ok());
    assert!(fv.push(3).is_ok());
    assert!(fv.push(4).is_ok());
    assert!(fv.is_full());

    assert!(fv.push(5).is_err()); // full
    assert_eq!(fv.len(), 4);

    assert_eq!(fv.pop(), Some(4));
    assert_eq!(fv.pop(), Some(3));
    assert_eq!(fv.len(), 2);
    assert!(fv.push(9).is_ok());
    assert_eq!(fv.as_slice(), &[1, 2, 9]);
}

#[test]
fn fixed_vec_deref_slice_and_indexing() {
    let mut fv: FixedVec<i32, 4> = FixedVec::new();
    for i in 0..4 {
        fv.push(i).unwrap();
    }
    // Deref/DerefMut expose slice methods.
    assert_eq!(fv.len(), fv.as_slice().len());
    assert_eq!(fv.first(), Some(&0));
    assert_eq!(fv.last(), Some(&3));
    assert!(fv.contains(&2));
    assert_eq!(fv.get(1), Some(&1));
    assert_eq!(fv[2], 2);
    fv[1] = 42;
    assert_eq!(fv.get(1), Some(&42));
}

#[test]
fn fixed_vec_clear_and_reset() {
    let mut fv: FixedVec<i32, 4> = FixedVec::new();
    for i in 0..4 {
        fv.push(i).unwrap();
    }
    fv.clear();
    assert!(fv.is_empty());
    assert!(!fv.is_full());
    fv.push(7).unwrap();
    assert_eq!(fv.as_slice(), &[7]);
}

#[test]
fn hybrid_vec_spill_and_parity_with_std_vec() {
    let mut hv: HybridVec<i32, 4> = HybridVec::new();
    let mut sv = StdVec::new();

    for i in 0..20 {
        hv.push(i);
        sv.push(i);
    }
    assert_eq!(hv.len(), sv.len());
    assert!(hv.capacity() >= hv.len());
    assert_eq!(hv.as_slice(), sv.as_slice());

    for i in (0..20).rev() {
        assert_eq!(hv.pop(), sv.pop(), "pop mismatch at {i}");
    }
    assert!(hv.is_empty());
    assert!(sv.is_empty());
}

#[test]
fn hybrid_vec_zero_capacity() {
    let mut hv: HybridVec<i32, 0> = HybridVec::new();
    assert!(hv.is_empty());
    hv.push(1);
    hv.push(2);
    assert_eq!(hv.len(), 2);
    assert_eq!(hv.as_slice(), &[1, 2]);
    assert_eq!(hv.pop(), Some(2));
    assert_eq!(hv.pop(), Some(1));
    assert!(hv.is_empty());
}

#[test]
fn hybrid_vec_with_capacity_preallocates_when_above_inline() {
    let mut hv: HybridVec<i32, 4> = HybridVec::with_capacity(10);
    assert!(hv.capacity() >= 10);
    for i in 0..10 {
        hv.push(i);
    }
    assert_eq!(hv.len(), 10);

    let inline: HybridVec<i32, 4> = HybridVec::with_capacity(2);
    assert_eq!(inline.capacity(), 4);
}

#[test]
fn hybrid_vec_clear_returns_to_inline() {
    let mut hv: HybridVec<i32, 4> = HybridVec::new();
    for i in 0..9 {
        hv.push(i);
    }
    assert!(hv.capacity() >= 9); // spilled
    hv.clear();
    assert!(hv.is_empty());
    assert_eq!(hv.capacity(), 4);
    hv.push(1);
    assert_eq!(hv.as_slice(), &[1]);
}

#[test]
fn hybrid_vec_into_iter_matches_std() {
    let mut hv: HybridVec<i32, 4> = HybridVec::new();
    for i in 0..12 {
        hv.push(i);
    }
    let h_collected: Vec<i32> = hv.into_iter().collect();
    let s_collected: Vec<i32> = (0..12).collect();
    assert_eq!(h_collected, s_collected);
}

#[test]
fn hybrid_vec_randomized_differential_vs_std_vec() {
    const N: usize = 4;
    let mut rng = Lcg::new(0x1DE_2026);
    let mut hv: HybridVec<i64, N> = HybridVec::new();
    let mut sv = StdVec::new();

    for step in 0..2000 {
        match rng.range(6) {
            0 => {
                let v = rng.next_u64() as i64;
                hv.push(v);
                sv.push(v);
            },
            1 => assert_eq!(hv.pop(), sv.pop()),
            2 => {
                assert_eq!(hv.len(), sv.len());
                if !hv.is_empty() {
                    let i = rng.range(hv.len());
                    assert_eq!(hv.get(i), sv.get(i));
                }
            },
            3 => {
                if !hv.is_empty() {
                    let i = rng.range(hv.len());
                    let v = rng.next_u64() as i64;
                    *hv.get_mut(i).unwrap() = v;
                    *sv.get_mut(i).unwrap() = v;
                }
            },
            4 => assert_eq!(hv.first(), sv.first()),
            _ => {
                hv.clear();
                sv.clear();
            },
        }

        assert_eq!(hv.len(), sv.len(), "len mismatch at step {step}");
        assert_eq!(
            hv.as_slice(),
            sv.as_slice(),
            "slice mismatch at step {step}"
        );
    }
}

#[test]
fn hybrid_vec_iter_mut_mutates_both_inline_and_spilled_elements() {
    let mut hv: HybridVec<i32, 2> = HybridVec::new();
    hv.push(1);
    hv.push(2); // inline (cap 2)
    for v in hv.iter_mut() {
        *v += 10;
    }
    assert_eq!(hv.as_slice(), &[11, 12]);

    hv.push(3); // spill
    for v in hv.iter_mut() {
        *v *= 2;
    }
    assert_eq!(hv.as_slice(), &[22, 24, 6]);
}

#[test]
fn fixed_vec_iter_mut_mutates_all_elements() {
    let mut fv: FixedVec<i32, 4> = FixedVec::new();
    for i in 0..4 {
        fv.push(i).unwrap();
    }
    for v in fv.iter_mut() {
        *v += 100;
    }
    assert_eq!(fv.as_slice(), &[100, 101, 102, 103]);
}

#[test]
fn hybrid_vec_search_results_pattern_matches_std() {
    // Mirrors the UI's `search_results`: assign through FromIterator, then use
    // slice ops (len, is_empty, get, contains, indexing) and clear.
    const N: usize = 4;
    let matches: Vec<usize> = vec![0, 3, 7, 12, 20, 33];
    let mut hv: HybridVec<usize, N> = matches.clone().into_iter().collect();
    assert_eq!(hv.len(), matches.len());
    assert!(!hv.is_empty());
    assert_eq!(hv.first(), matches.first());
    assert_eq!(hv[1], matches[1]);
    assert!(hv.contains(&7));
    assert!(!hv.contains(&99));
    assert_eq!(hv.iter().copied().collect::<Vec<_>>(), matches);

    hv.clear();
    assert!(hv.is_empty());
    assert_eq!(hv.len(), 0);
}

#[test]
fn fixed_vec_debug_lists_elements_front_to_back() {
    let mut fv: FixedVec<i32, 4> = FixedVec::new();
    fv.push(1).unwrap();
    fv.push(2).unwrap();
    assert_eq!(format!("{:?}", fv), "[1, 2]");
}

#[test]
fn hybrid_vec_debug_lists_elements_inline_and_spill() {
    let inline: HybridVec<i32, 4> = [1, 2].into_iter().collect();
    assert_eq!(format!("{:?}", inline), "[1, 2]");
    let spilled: HybridVec<i32, 4> = (1..=8).collect();
    assert_eq!(format!("{:?}", spilled), "[1, 2, 3, 4, 5, 6, 7, 8]");
}
