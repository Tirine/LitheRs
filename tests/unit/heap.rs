use crate::utils::heap::FixedHeap;

#[test]
fn fixed_heap_basic_max_heap_operations() {
    let mut heap: FixedHeap<i32, 5> = FixedHeap::new();
    assert!(heap.is_empty());
    assert_eq!(heap.len(), 0);
    assert_eq!(heap.capacity(), 5);

    assert!(heap.push(10).is_ok());
    assert!(heap.push(30).is_ok());
    assert!(heap.push(20).is_ok());
    assert!(heap.push(5).is_ok());
    assert!(heap.push(40).is_ok());
    assert!(heap.is_full());

    // Full push returns Err(value)
    assert_eq!(heap.push(50), Err(50));

    // Peek highest priority item
    assert_eq!(heap.peek(), Some(&40));

    // Pop in descending order
    assert_eq!(heap.pop(), Some(40));
    assert_eq!(heap.pop(), Some(30));
    assert_eq!(heap.pop(), Some(20));
    assert_eq!(heap.pop(), Some(10));
    assert_eq!(heap.pop(), Some(5));
    assert_eq!(heap.pop(), None);
    assert!(heap.is_empty());
}

#[test]
fn fixed_heap_clear_and_into_iter() {
    let mut heap: FixedHeap<i32, 4> = FixedHeap::new();
    heap.push(1).unwrap();
    heap.push(3).unwrap();
    heap.push(2).unwrap();

    heap.clear();
    assert!(heap.is_empty());

    heap.push(100).unwrap();
    heap.push(300).unwrap();
    heap.push(200).unwrap();

    let popped: Vec<i32> = heap.into_iter().collect();
    assert_eq!(popped, vec![300, 200, 100]);
}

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
fn fixed_heap_randomized_differential_vs_std_binary_heap() {
    const N: usize = 8;
    let mut rng = Lcg::new(0x5EED_5EED);
    let mut heap: FixedHeap<i64, N> = FixedHeap::new();
    let mut std_heap = std::collections::BinaryHeap::new();

    for step in 0..2000 {
        let val = rng.next_u64() as i64 % 1000;
        match rng.range(3) {
            0 => {
                // Push
                let res_fixed = heap.push(val);
                let res_std = if std_heap.len() < N {
                    std_heap.push(val);
                    Ok(())
                } else {
                    Err(val)
                };
                assert_eq!(
                    res_fixed.is_ok(),
                    res_std.is_ok(),
                    "push ok mismatch at step {step}"
                );
                if let Err(v) = res_fixed {
                    assert_eq!(v, val);
                }
            },
            1 => {
                // Pop
                let pop_fixed = heap.pop();
                let pop_std = std_heap.pop();
                assert_eq!(pop_fixed, pop_std, "pop mismatch at step {step}");
            },
            _ => {
                // Peek
                let peek_fixed = heap.peek();
                let peek_std = std_heap.peek();
                assert_eq!(peek_fixed, peek_std, "peek mismatch at step {step}");
            },
        }
        assert_eq!(heap.len(), std_heap.len(), "len mismatch at step {step}");
        assert_eq!(
            heap.is_empty(),
            std_heap.is_empty(),
            "is_empty mismatch at step {step}"
        );
        assert_eq!(
            heap.is_full(),
            std_heap.len() == N,
            "is_full mismatch at step {step}"
        );
    }
}

#[test]
fn fixed_heap_debug_lists_stored_elements() {
    let mut heap: FixedHeap<i32, 8> = FixedHeap::new();
    for v in [3, 1, 4, 1, 5] {
        heap.push(v).unwrap();
    }
    let s = format!("{:?}", heap);
    assert!(s.starts_with('[') && s.ends_with(']'));
    for v in [3, 1, 4, 1, 5] {
        assert!(s.contains(&format!("{v}")));
    }
}
