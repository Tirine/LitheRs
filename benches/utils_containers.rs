//! U-series F5: information-gathering benchmarks.
//!
//! Compares the embedded-friendly containers against their std equivalents on
//! deterministic, seeded input. No speedup is expected; the goal is data for
//! the F-item decisions (index width, spill growth factor, further
//! micro-optimizations). Run once and record the numbers in `NEXT_STEPS.md`
//! (F5):
//!
//! ```text
//! cargo bench --bench utils_containers
//! ```

use {
    criterion::{BatchSize, Criterion},
    lithe_rs::{
        limiter::{Limiter, Limits, RateLimit},
        utils::{
            arena::Arena,
            buf::StackBuf,
            deque::{FixedDeque, HybridDeque},
            heap::FixedHeap,
            intrusive_list::IntrusiveList,
            map::{FixedMap, HybridMap},
            object_pool::ObjectPool,
            ring_buffer::RingBuffer,
            string::HybridString,
            vec::{FixedVec, HybridVec},
        },
    },
    std::{
        collections::{BinaryHeap, HashMap, LinkedList, VecDeque},
        hint::black_box,
        time::{Duration, Instant},
    },
};

/// Inline capacity used for every benchmarked container.
const N: usize = 64;

/// Deterministic LCG so each run sees identical input sequences.
struct Lcg(u64);

impl Lcg {
    fn new(seed: u64) -> Self { Self(seed) }

    fn next_u64(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }
}

fn seeded_data(len: usize) -> Vec<u64> {
    let mut rng = Lcg::new(0x5EED_2027_5EED_2027);
    (0..len).map(|_| rng.next_u64()).collect()
}

fn report_struct_sizes() {
    use std::mem::size_of;
    println!("\n=== U-series container struct sizes (bytes) ===");
    println!(
        "FixedVec<u64, {N}>          {}",
        size_of::<FixedVec<u64, N>>()
    );
    println!(
        "HybridVec<u64, {N}>         {}",
        size_of::<HybridVec<u64, N>>()
    );
    println!(
        "FixedDeque<u64, {N}>        {}",
        size_of::<FixedDeque<u64, N>>()
    );
    println!(
        "HybridDeque<u64, {N}>       {}",
        size_of::<HybridDeque<u64, N>>()
    );
    println!(
        "RingBuffer<u64, {N}>        {}",
        size_of::<RingBuffer<u64, N>>()
    );
    println!(
        "FixedMap<u64,u64,{N}>      {}",
        size_of::<FixedMap<u64, u64, N>>()
    );
    println!(
        "HybridMap<u64,u64,{N}>     {}",
        size_of::<HybridMap<u64, u64, N>>()
    );
    println!(
        "ObjectPool<u64, {N}>        {}",
        size_of::<ObjectPool<u64, N>>()
    );
    println!(
        "FixedHeap<u64, {N}>         {}",
        size_of::<FixedHeap<u64, N>>()
    );
    println!(
        "IntrusiveList<u64, {N}>     {}",
        size_of::<IntrusiveList<u64, N>>()
    );
    println!("Arena<u64, {N}>             {}", size_of::<Arena<u64, N>>());
    println!("Limiter                    {}", size_of::<Limiter>());
    println!("=================================================\n");
}

fn bench_vec_fixed_push_pop(c: &mut Criterion) {
    let data = seeded_data(N);
    let mut group = c.benchmark_group("vec/fixed_push_pop");
    group.bench_function("FixedVec", |b| {
        b.iter_batched(
            FixedVec::<u64, N>::new,
            |mut v| {
                for x in &data {
                    let _ = v.push(black_box(*x));
                }
                while v.pop().is_some() {}
                black_box(v.len())
            },
            BatchSize::SmallInput,
        )
    });
    group.bench_function("std Vec", |b| {
        b.iter_batched(
            Vec::<u64>::new,
            |mut v| {
                for x in &data {
                    v.push(black_box(*x));
                }
                while v.pop().is_some() {}
                black_box(v.len())
            },
            BatchSize::SmallInput,
        )
    });
    group.finish();
}

fn bench_vec_hybrid_spill(c: &mut Criterion) {
    const OPS: usize = N * 3;
    let data = seeded_data(OPS);
    let mut group = c.benchmark_group("vec/hybrid_spill_push_pop");
    group.bench_function("HybridVec", |b| {
        b.iter_batched(
            HybridVec::<u64, N>::new,
            |mut v| {
                for x in &data {
                    v.push(black_box(*x));
                }
                while v.pop().is_some() {}
                black_box(v.len())
            },
            BatchSize::SmallInput,
        )
    });
    group.bench_function("std Vec", |b| {
        b.iter_batched(
            Vec::<u64>::new,
            |mut v| {
                for x in &data {
                    v.push(black_box(*x));
                }
                while v.pop().is_some() {}
                black_box(v.len())
            },
            BatchSize::SmallInput,
        )
    });
    group.finish();
}

fn bench_deque_fixed_mixed(c: &mut Criterion) {
    let data = seeded_data(N);
    let mut group = c.benchmark_group("deque/fixed_push_both_ends_pop_front");
    group.bench_function("FixedDeque", |b| {
        b.iter_batched(
            FixedDeque::<u64, N>::new,
            |mut d| {
                for (i, x) in data.iter().enumerate() {
                    if i % 2 == 0 {
                        let _ = d.push_back(black_box(*x));
                    } else {
                        let _ = d.push_front(black_box(*x));
                    }
                }
                while d.pop_front().is_some() {}
                black_box(d.len())
            },
            BatchSize::SmallInput,
        )
    });
    group.bench_function("std VecDeque", |b| {
        b.iter_batched(
            VecDeque::<u64>::new,
            |mut d| {
                for (i, x) in data.iter().enumerate() {
                    if i % 2 == 0 {
                        d.push_back(black_box(*x));
                    } else {
                        d.push_front(black_box(*x));
                    }
                }
                while d.pop_front().is_some() {}
                black_box(d.len())
            },
            BatchSize::SmallInput,
        )
    });
    group.finish();
}

fn bench_deque_hybrid_spill(c: &mut Criterion) {
    const OPS: usize = N * 3;
    let data = seeded_data(OPS);
    let mut group = c.benchmark_group("deque/hybrid_spill_push_back_pop_front");
    group.bench_function("HybridDeque", |b| {
        b.iter_batched(
            HybridDeque::<u64, N>::new,
            |mut d| {
                for x in &data {
                    d.push_back(black_box(*x));
                }
                while d.pop_front().is_some() {}
                black_box(d.len())
            },
            BatchSize::SmallInput,
        )
    });
    group.bench_function("std VecDeque", |b| {
        b.iter_batched(
            VecDeque::<u64>::new,
            |mut d| {
                for x in &data {
                    d.push_back(black_box(*x));
                }
                while d.pop_front().is_some() {}
                black_box(d.len())
            },
            BatchSize::SmallInput,
        )
    });
    group.finish();
}

fn bench_ring_overwrite_vs_truncate(c: &mut Criterion) {
    const OPS: usize = N * 3;
    let data = seeded_data(OPS);
    let mut group = c.benchmark_group("ring/overwrite_rolling");
    group.bench_function("RingBuffer push_overwrite", |b| {
        b.iter_batched(
            RingBuffer::<u64, N>::new,
            |mut r| {
                for x in &data {
                    let _ = r.push_overwrite(black_box(*x));
                }
                black_box(r.len())
            },
            BatchSize::SmallInput,
        )
    });
    group.bench_function("std VecDeque truncate", |b| {
        b.iter_batched(
            VecDeque::<u64>::new,
            |mut d| {
                for x in &data {
                    d.push_back(black_box(*x));
                    if d.len() > N {
                        d.pop_front();
                    }
                }
                black_box(d.len())
            },
            BatchSize::SmallInput,
        )
    });
    group.finish();
}

fn bench_ring_reject_vs_cap_guard(c: &mut Criterion) {
    const OPS: usize = N * 3;
    let data = seeded_data(OPS);
    let mut group = c.benchmark_group("ring/reject_capped");
    group.bench_function("RingBuffer push_reject", |b| {
        b.iter_batched(
            RingBuffer::<u64, N>::new,
            |mut r| {
                for x in &data {
                    let _ = r.push_reject(black_box(*x));
                }
                black_box(r.len())
            },
            BatchSize::SmallInput,
        )
    });
    group.bench_function("std VecDeque cap-guard", |b| {
        b.iter_batched(
            VecDeque::<u64>::new,
            |mut d| {
                for x in &data {
                    if d.len() < N {
                        d.push_back(black_box(*x));
                    }
                }
                black_box(d.len())
            },
            BatchSize::SmallInput,
        )
    });
    group.finish();
}

fn bench_map_fixed_insert_get(c: &mut Criterion) {
    let values = seeded_data(N);
    let mut group = c.benchmark_group("map/fixed_insert_get");
    group.bench_function("FixedMap", |b| {
        b.iter_batched(
            FixedMap::<u64, u64, N>::new,
            |mut m| {
                for (i, v) in values.iter().enumerate() {
                    let _ = m.insert(i as u64, black_box(*v));
                }
                for i in 0..N as u64 {
                    black_box(m.get(&i));
                }
                black_box(m.len())
            },
            BatchSize::SmallInput,
        )
    });
    group.bench_function("std HashMap", |b| {
        b.iter_batched(
            HashMap::<u64, u64>::new,
            |mut m| {
                for (i, v) in values.iter().enumerate() {
                    m.insert(i as u64, black_box(*v));
                }
                for i in 0..N as u64 {
                    black_box(m.get(&i));
                }
                black_box(m.len())
            },
            BatchSize::SmallInput,
        )
    });
    group.finish();
}

fn bench_map_hybrid_spill(c: &mut Criterion) {
    const OPS: usize = N * 3;
    let values = seeded_data(OPS);
    let mut group = c.benchmark_group("map/hybrid_spill_insert_get");
    group.bench_function("HybridMap", |b| {
        b.iter_batched(
            HybridMap::<u64, u64, N>::new,
            |mut m| {
                for (i, v) in values.iter().enumerate() {
                    m.insert(i as u64, black_box(*v));
                }
                for i in 0..OPS as u64 {
                    black_box(m.get(&i));
                }
                black_box(m.len())
            },
            BatchSize::SmallInput,
        )
    });
    group.bench_function("std HashMap", |b| {
        b.iter_batched(
            HashMap::<u64, u64>::new,
            |mut m| {
                for (i, v) in values.iter().enumerate() {
                    m.insert(i as u64, black_box(*v));
                }
                for i in 0..OPS as u64 {
                    black_box(m.get(&i));
                }
                black_box(m.len())
            },
            BatchSize::SmallInput,
        )
    });
    group.finish();
}

fn bench_object_pool_alloc_dealloc(c: &mut Criterion) {
    let values = seeded_data(N);
    c.benchmark_group("object_pool/alloc_dealloc_cycle")
        .bench_function("ObjectPool", |b| {
            b.iter_batched(
                ObjectPool::<u64, N>::new,
                |mut p| {
                    let mut keys = [0usize; N];
                    for (k, v) in keys.iter_mut().zip(&values) {
                        *k = p.alloc(black_box(*v)).unwrap();
                    }
                    for k in keys.iter().step_by(2) {
                        p.dealloc(*k);
                    }
                    for (i, v) in values.iter().enumerate() {
                        if i % 2 == 0 {
                            let k = p.alloc(black_box(*v)).unwrap();
                            black_box(p.get(k));
                        }
                    }
                    black_box(p.len())
                },
                BatchSize::SmallInput,
            )
        });
}

fn bench_heap_fixed_push_pop(c: &mut Criterion) {
    let data = seeded_data(N);
    let mut group = c.benchmark_group("heap/fixed_push_pop");
    group.bench_function("FixedHeap", |b| {
        b.iter_batched(
            FixedHeap::<u64, N>::new,
            |mut h| {
                for x in &data {
                    let _ = h.push(black_box(*x));
                }
                while h.pop().is_some() {}
                black_box(h.len())
            },
            BatchSize::SmallInput,
        )
    });
    group.bench_function("std BinaryHeap", |b| {
        b.iter_batched(
            BinaryHeap::<u64>::new,
            |mut h| {
                for x in &data {
                    h.push(black_box(*x));
                }
                while h.pop().is_some() {}
                black_box(h.len())
            },
            BatchSize::SmallInput,
        )
    });
    group.finish();
}

fn bench_intrusive_list_push_pop(c: &mut Criterion) {
    let data = seeded_data(N);
    let mut group = c.benchmark_group("intrusive_list/push_back_pop_front");
    group.bench_function("IntrusiveList", |b| {
        b.iter_batched(
            IntrusiveList::<u64, N>::new,
            |mut l| {
                for x in &data {
                    let _ = l.push_back(black_box(*x));
                }
                while l.pop_front().is_some() {}
                black_box(l.len())
            },
            BatchSize::SmallInput,
        )
    });
    group.bench_function("std LinkedList", |b| {
        b.iter_batched(
            LinkedList::<u64>::new,
            |mut l| {
                for x in &data {
                    l.push_back(black_box(*x));
                }
                while l.pop_front().is_some() {}
                black_box(l.len())
            },
            BatchSize::SmallInput,
        )
    });
    group.finish();
}

fn bench_string_hybrid_inline_push(c: &mut Criterion) {
    const PAYLOAD: &str = "abc";
    let mut group = c.benchmark_group("string/hybrid_inline_push_str");
    group.bench_function("HybridString<256>", |b| {
        b.iter_batched(
            HybridString::<256>::new,
            |mut s| {
                for _ in 0..N {
                    s.push_str(black_box(PAYLOAD));
                }
                black_box(s.len())
            },
            BatchSize::SmallInput,
        )
    });
    group.bench_function("std String", |b| {
        b.iter_batched(
            String::new,
            |mut s| {
                for _ in 0..N {
                    s.push_str(black_box(PAYLOAD));
                }
                black_box(s.len())
            },
            BatchSize::SmallInput,
        )
    });
    group.finish();
}

fn bench_buf_stack_write_label(c: &mut Criterion) {
    use std::fmt::Write as _;
    let mut group = c.benchmark_group("buf/stack_write_label");
    group.bench_function("StackBuf<32>", |b| {
        b.iter_batched(
            StackBuf::<32>::new,
            |mut buf| {
                write!(buf, "{}/{}", 1, 64).unwrap();
                black_box(buf.len())
            },
            BatchSize::SmallInput,
        )
    });
    group.bench_function("format! String", |b| {
        b.iter(|| black_box(format!("{}/{}", 1, 64)))
    });
    group.finish();
}

fn bench_limiter_hot_path(c: &mut Criterion) {
    const OPS: usize = 64;
    let limits = Limits {
        requests: vec![RateLimit {
            value: 100_000,
            time:  60.0,
        }],
        tokens:   vec![],
    };
    c.benchmark_group("limiter/record_request_and_availability")
        .bench_function("Limiter", |b| {
            b.iter_batched(
                || Limiter::new(limits.clone()),
                |mut l| {
                    for i in 0..OPS {
                        let now = Instant::now() + Duration::from_millis(i as u64);
                        black_box(l.availability(now, 100, 600.0));
                        l.record_request(now);
                    }
                    black_box(l)
                },
                BatchSize::SmallInput,
            )
        });
}

fn main() {
    report_struct_sizes();
    let mut c = Criterion::default()
        .sample_size(50)
        .warm_up_time(Duration::from_millis(300))
        .measurement_time(Duration::from_millis(1000));
    bench_vec_fixed_push_pop(&mut c);
    bench_vec_hybrid_spill(&mut c);
    bench_deque_fixed_mixed(&mut c);
    bench_deque_hybrid_spill(&mut c);
    bench_ring_overwrite_vs_truncate(&mut c);
    bench_ring_reject_vs_cap_guard(&mut c);
    bench_map_fixed_insert_get(&mut c);
    bench_map_hybrid_spill(&mut c);
    bench_object_pool_alloc_dealloc(&mut c);
    bench_heap_fixed_push_pop(&mut c);
    bench_intrusive_list_push_pop(&mut c);
    bench_string_hybrid_inline_push(&mut c);
    bench_buf_stack_write_label(&mut c);
    bench_limiter_hot_path(&mut c);
    c.final_summary();
}
