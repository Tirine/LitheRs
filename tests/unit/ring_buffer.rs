use crate::utils::ring_buffer::RingBuffer;

#[test]
fn ring_buffer_push_reject_policy() {
    let mut rb: RingBuffer<i32, 3> = RingBuffer::new();
    assert!(rb.is_empty());
    assert_eq!(rb.capacity(), 3);

    assert!(rb.push_reject(1).is_ok());
    assert!(rb.push_reject(2).is_ok());
    assert!(rb.push_reject(3).is_ok());
    assert!(rb.is_full());

    assert_eq!(rb.push_reject(4), Err(4)); // rejected when full
    assert_eq!(rb.len(), 3);

    assert_eq!(rb.pop(), Some(1));
    assert_eq!(rb.push_reject(4), Ok(())); // space available now
    assert_eq!(rb.len(), 3);

    assert_eq!(rb.pop(), Some(2));
    assert_eq!(rb.pop(), Some(3));
    assert_eq!(rb.pop(), Some(4));
    assert!(rb.is_empty());
}

#[test]
fn ring_buffer_push_overwrite_policy() {
    let mut rb: RingBuffer<i32, 3> = RingBuffer::new();
    assert_eq!(rb.push_overwrite(1), None);
    assert_eq!(rb.push_overwrite(2), None);
    assert_eq!(rb.push_overwrite(3), None);
    assert!(rb.is_full());

    // Pushing when full overwrites the oldest element (1) and returns it.
    assert_eq!(rb.push_overwrite(4), Some(1));
    assert_eq!(rb.len(), 3);

    let collected: Vec<i32> = rb.iter().copied().collect();
    assert_eq!(collected, vec![2, 3, 4]);

    assert_eq!(rb.pop(), Some(2));
    assert_eq!(rb.pop(), Some(3));
    assert_eq!(rb.pop(), Some(4));
    assert!(rb.is_empty());
}

#[test]
fn ring_buffer_zero_capacity() {
    let mut rb: RingBuffer<i32, 0> = RingBuffer::new();
    assert_eq!(rb.capacity(), 0);
    assert!(rb.is_empty());
    assert_eq!(rb.push_reject(1), Err(1));
    assert_eq!(rb.push_overwrite(1), Some(1));
    assert_eq!(rb.pop(), None);
}

#[test]
fn ring_buffer_clear_and_iter() {
    let mut rb: RingBuffer<i32, 4> = RingBuffer::new();
    rb.push_reject(10).unwrap();
    rb.push_reject(20).unwrap();
    rb.clear();
    assert!(rb.is_empty());
    rb.push_reject(99).unwrap();
    assert_eq!(rb.front(), Some(&99));
    assert_eq!(rb.back(), Some(&99));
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
fn ring_buffer_randomized_overwrite_differential_vs_model() {
    const N: usize = 5;
    let mut rng = Lcg::new(0x81A9_2026);
    let mut rb: RingBuffer<i64, N> = RingBuffer::new();
    let mut model = std::collections::VecDeque::new();

    for step in 0..2000 {
        if rng.range(2) == 0 {
            let v = rng.next_u64() as i64;
            let evicted = rb.push_overwrite(v);
            // Model: append, then evict oldest if over capacity.
            model.push_back(v);
            let model_evicted = if model.len() > N {
                model.pop_front()
            } else {
                None
            };
            assert_eq!(evicted, model_evicted, "evicted mismatch at step {step}");
        } else {
            assert_eq!(rb.pop(), model.pop_front(), "pop mismatch at step {step}");
        }

        assert_eq!(rb.len(), model.len(), "len mismatch at step {step}");
        let rb_seq: Vec<i64> = rb.iter().copied().collect();
        let model_seq: Vec<i64> = model.iter().copied().collect();
        assert_eq!(rb_seq, model_seq, "sequence mismatch at step {step}");
    }
}

#[test]
fn ring_buffer_iter_mut_mutates_logical_order() {
    let mut rb: RingBuffer<i32, 3> = RingBuffer::new();
    rb.push_reject(1).unwrap();
    rb.push_reject(2).unwrap();
    rb.push_reject(3).unwrap();
    assert_eq!(rb.pop(), Some(1)); // head moves
    rb.push_reject(4).unwrap(); // wraps into freed slot
    for v in rb.iter_mut() {
        *v *= 10;
    }
    assert_eq!(rb.iter().copied().collect::<Vec<_>>(), vec![20, 30, 40]);
}

#[test]
fn ring_buffer_debug_lists_logical_order() {
    let mut rb: RingBuffer<i32, 3> = RingBuffer::new();
    rb.push_reject(1).unwrap();
    rb.push_reject(2).unwrap();
    rb.push_reject(3).unwrap();
    assert_eq!(rb.pop(), Some(1));
    rb.push_reject(4).unwrap();
    assert_eq!(format!("{:?}", rb), "[2, 3, 4]");
}
