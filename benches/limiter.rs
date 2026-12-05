//! Limiter hot-path benchmark (F5, consumer-side).
//!
//! ```text
//! cargo bench --bench limiter
//! ```

use {
    criterion::{BatchSize, Criterion},
    lithe_rs::limiter::{Limiter, Limits, RateLimit},
    std::{
        hint::black_box,
        time::{Duration, Instant},
    },
};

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
    let mut c = Criterion::default()
        .sample_size(50)
        .warm_up_time(Duration::from_millis(300))
        .measurement_time(Duration::from_millis(1000));
    bench_limiter_hot_path(&mut c);
    c.final_summary();
}
