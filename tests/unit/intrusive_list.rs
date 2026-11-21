use {
    crate::utils::intrusive_list::IntrusiveList,
    std::collections::{HashMap, VecDeque},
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
fn intrusive_list_basic_operations() {
    let mut list: IntrusiveList<&str, 5> = IntrusiveList::new();
    assert!(list.is_empty());
    assert_eq!(list.len(), 0);
    assert_eq!(list.capacity(), 5);

    let _a = list.push_back("a").unwrap();
    let _b = list.push_back("b").unwrap();
    let _c = list.push_front("c").unwrap();
    assert_eq!(list.len(), 3);

    assert_eq!(list.front(), Some(&"c"));
    assert_eq!(list.back(), Some(&"b"));

    assert_eq!(list.pop_front(), Some("c"));
    assert_eq!(list.pop_front(), Some("a"));
    assert_eq!(list.pop_front(), Some("b"));
    assert_eq!(list.pop_front(), None);
    assert!(list.is_empty());
}

#[test]
fn intrusive_list_remove_specific_node() {
    let mut list: IntrusiveList<i32, 5> = IntrusiveList::new();
    let a = list.push_back(10).unwrap();
    let b = list.push_back(20).unwrap();
    let _c = list.push_back(30).unwrap();

    assert_eq!(list.remove(b), Some(20));
    assert_eq!(list.len(), 2);
    assert_eq!(list.front(), Some(&10));
    assert_eq!(list.back(), Some(&30));

    assert_eq!(list.remove(a), Some(10));
    assert_eq!(list.len(), 1);
    assert_eq!(list.front(), Some(&30));
    assert_eq!(list.back(), Some(&30));
    assert_eq!(list.remove(a), None); // double remove is a no-op
}

#[test]
fn intrusive_list_pop_front_from_multi_element_list() {
    let mut list: IntrusiveList<i32, 5> = IntrusiveList::new();
    list.push_back(10).unwrap();
    list.push_back(20).unwrap();
    list.push_back(30).unwrap();

    assert_eq!(list.pop_front(), Some(10));
    assert_eq!(list.front(), Some(&20));
    assert_eq!(list.back(), Some(&30));

    assert_eq!(list.pop_front(), Some(20));
    assert_eq!(list.front(), Some(&30));
    assert_eq!(list.back(), Some(&30));

    assert_eq!(list.pop_front(), Some(30));
    assert!(list.is_empty());
}

#[test]
fn intrusive_list_pop_back_from_multi_element_list() {
    let mut list: IntrusiveList<i32, 5> = IntrusiveList::new();
    list.push_back(10).unwrap();
    list.push_back(20).unwrap();
    list.push_back(30).unwrap();

    assert_eq!(list.pop_back(), Some(30));
    assert_eq!(list.front(), Some(&10));
    assert_eq!(list.back(), Some(&20));

    assert_eq!(list.pop_back(), Some(20));
    assert_eq!(list.front(), Some(&10));
    assert_eq!(list.back(), Some(&10));

    assert_eq!(list.pop_back(), Some(10));
    assert!(list.is_empty());
}

#[test]
fn intrusive_list_remove_head_middle_tail_and_reuse_freed_slots() {
    let mut list: IntrusiveList<i32, 4> = IntrusiveList::new();
    let h = list.push_back(1).unwrap();
    let m = list.push_back(2).unwrap();
    let t = list.push_back(3).unwrap();

    // Remove middle first.
    assert_eq!(list.remove(m), Some(2));
    assert_eq!(list.front(), Some(&1));
    assert_eq!(list.back(), Some(&3));

    // Remove tail.
    assert_eq!(list.remove(t), Some(3));
    assert_eq!(list.front(), Some(&1));
    assert_eq!(list.back(), Some(&1));

    // Remove head; list empties.
    assert_eq!(list.remove(h), Some(1));
    assert!(list.is_empty());

    // Freed slots are reused and stay consistent.
    let x = list.push_front(7).unwrap();
    let y = list.push_back(8).unwrap();
    let z = list.push_back(9).unwrap();
    assert_eq!(list.front(), Some(&7));
    assert_eq!(list.back(), Some(&9));
    assert_eq!(list.remove(y), Some(8));
    assert_eq!(list.front(), Some(&7));
    assert_eq!(list.back(), Some(&9));
    assert_eq!(list.pop_front(), Some(7));
    assert_eq!(list.pop_front(), Some(9));
    let _ = x;
    let _ = z;
}

#[test]
fn intrusive_list_out_of_capacity() {
    let mut list: IntrusiveList<i32, 2> = IntrusiveList::new();
    assert!(list.push_back(1).is_ok());
    assert!(list.push_back(2).is_ok());
    assert_eq!(list.push_back(3), Err(3));
}

#[test]
fn intrusive_list_iter_and_iter_mut() {
    let mut list: IntrusiveList<i32, 5> = IntrusiveList::new();
    list.push_back(1).unwrap();
    list.push_back(2).unwrap();
    list.push_front(0).unwrap();

    let vals: Vec<i32> = list.iter().copied().collect();
    assert_eq!(vals, vec![0, 1, 2]);
    assert_eq!(format!("{:?}", list), "[0, 1, 2]");

    for v in &mut list {
        *v += 10;
    }
    let vals: Vec<i32> = list.iter().copied().collect();
    assert_eq!(vals, vec![10, 11, 12]);
    assert_eq!(list.front_mut(), Some(&mut 10));
    assert_eq!(list.back_mut(), Some(&mut 12));
}

#[test]
fn intrusive_list_randomized_differential_vs_std_vecdeque() {
    const N: usize = 8;
    let mut rng = Lcg::new(0x0017_5EED_5EED);
    let mut list: IntrusiveList<i64, N> = IntrusiveList::new();

    // Shadow model: (handle, value) in list order. Handles are the real
    // indices returned by the list, which reuses freed indices, so stale
    // handles may alias a later allocation.
    let mut shadow: VecDeque<(usize, i64)> = VecDeque::new();
    let mut alive: HashMap<usize, i64> = HashMap::new();

    let check_parity = |list: &IntrusiveList<i64, N>,
                        shadow: &VecDeque<(usize, i64)>,
                        alive: &HashMap<usize, i64>,
                        step: usize| {
        assert_eq!(list.len(), shadow.len(), "len mismatch at step {step}");
        assert_eq!(
            list.is_empty(),
            shadow.is_empty(),
            "is_empty mismatch at step {step}"
        );
        assert_eq!(
            list.front().copied(),
            shadow.front().map(|&(_, v)| v),
            "front mismatch at step {step}"
        );
        assert_eq!(
            list.back().copied(),
            shadow.back().map(|&(_, v)| v),
            "back mismatch at step {step}"
        );
        assert_eq!(
            alive.len(),
            shadow.len(),
            "alive len mismatch at step {step}"
        );
        let real_vals: Vec<i64> = list.iter().copied().collect();
        let shadow_vals: Vec<i64> = shadow.iter().map(|&(_, v)| v).collect();
        assert_eq!(real_vals, shadow_vals, "iter mismatch at step {step}");
    };

    for step in 0..1500 {
        let op = rng.range(6);
        match op {
            0 if shadow.len() < N => {
                let v = rng.next_u64() as i64 % 1000;
                let h = list.push_back(v).unwrap();
                shadow.push_back((h, v));
                alive.insert(h, v);
            },
            1 if shadow.len() < N => {
                let v = rng.next_u64() as i64 % 1000;
                let h = list.push_front(v).unwrap();
                shadow.push_front((h, v));
                alive.insert(h, v);
            },
            2 => {
                let got = list.pop_front();
                let want = shadow.pop_front().map(|(h, v)| {
                    alive.remove(&h);
                    v
                });
                assert_eq!(got, want, "pop_front mismatch at step {step}");
            },
            3 => {
                let got = list.pop_back();
                let want = shadow.pop_back().map(|(h, v)| {
                    alive.remove(&h);
                    v
                });
                assert_eq!(got, want, "pop_back mismatch at step {step}");
            },
            4 if !alive.is_empty() => {
                // Remove a random alive node.
                let h = *alive.keys().nth(rng.range(alive.len())).unwrap();
                let got = list.remove(h);
                let want = alive.remove(&h);
                assert_eq!(got, want, "remove mismatch at step {step}");
                let pos = shadow.iter().position(|&(hh, _)| hh == h).unwrap();
                shadow.remove(pos);
            },
            _ => {
                // Remove a handle that may already be gone (stale index).
                let h = rng.range(N);
                let got = list.remove(h);
                let want = alive.remove(&h);
                assert_eq!(got, want, "stale remove mismatch at step {step}");
                if let Some(pos) = shadow.iter().position(|&(hh, _)| hh == h) {
                    shadow.remove(pos);
                }
            },
        }
        check_parity(&list, &shadow, &alive, step);
    }

    // Drain both sides and require identical order and values.
    loop {
        let got = list.pop_front();
        let want = shadow.pop_front().map(|(h, v)| {
            alive.remove(&h);
            v
        });
        assert_eq!(got, want, "final drain mismatch");
        if want.is_none() {
            break;
        }
    }
    assert!(list.is_empty());
    assert!(shadow.is_empty());
    assert!(alive.is_empty());
}
