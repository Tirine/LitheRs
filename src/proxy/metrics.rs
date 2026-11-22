//! Optional OpenTelemetry metrics.
//!
//! Instruments are built lazily from the global meter. When no meter provider
//! is installed (OTel disabled), the global meter is a no-op, so every record
//! call here costs nothing and the proxy behaves exactly as before.

use {
    opentelemetry::{
        KeyValue,
        global,
        metrics::{Counter, Meter, UpDownCounter},
    },
    std::sync::{
        OnceLock,
        atomic::{AtomicI64, AtomicU64, Ordering},
    },
};

struct Instruments {
    in_flight_requests:  UpDownCounter<i64>,
    upstream_responses:  Counter<u64>,
    rate_limit_blocks:   Counter<u64>,
    compaction_triggers: Counter<u64>,
}

impl Instruments {
    fn instance() -> &'static Self {
        static INSTRUMENTS: OnceLock<Instruments> = OnceLock::new();
        INSTRUMENTS.get_or_init(|| {
            let meter: Meter = global::meter("lithe-proxy");
            Instruments {
                in_flight_requests:  meter
                    .i64_up_down_counter("lithe_in_flight_requests")
                    .with_description("chat requests currently holding an active slot")
                    .build(),
                upstream_responses:  meter
                    .u64_counter("lithe_upstream_responses")
                    .with_description("upstream HTTP responses, by status code")
                    .build(),
                rate_limit_blocks:   meter
                    .u64_counter("lithe_rate_limit_blocks")
                    .with_description("rate-limit block waits / immediate 429s")
                    .build(),
                compaction_triggers: meter
                    .u64_counter("lithe_compaction_triggers")
                    .with_description("mix-mode compaction triggers")
                    .build(),
            }
        })
    }
}

/// Always-on process-wide counters for `GET /metrics`.
///
/// These atomics are recorded at the same call sites as the OTel instruments
/// above but are independent of any meter provider: they work even when no
/// OTLP collector is configured, so the Prometheus scrape endpoint always
/// serves real numbers. Both paths stay in sync because they share the call
/// site.
struct ScrapeInstruments {
    chat_requests_total:       AtomicU64,
    chat_requests_in_flight:   AtomicI64,
    /// Status-class buckets: index = status/100 - 2 (2xx..5xx).
    upstream_responses:        [AtomicU64; 4],
    upstream_429_total:        AtomicU64,
    rate_limit_blocks_total:   AtomicU64,
    compaction_triggers_total: AtomicU64,
    tokens_served_total:       AtomicU64,
    ttfb_sum_ms:               AtomicU64,
    ttfb_count:                AtomicU64,
    /// Cumulative le buckets for TTFB in milliseconds.
    ttfb_buckets:              [AtomicU64; TTFB_BUCKET_COUNT],
}

/// Upper bounds (ms) of the TTFB histogram buckets; counts are cumulative
/// (`le=` labels), matching Prometheus histogram semantics.
const TTFB_BUCKETS_MS: [u64; TTFB_BUCKET_COUNT] = [10, 50, 100, 250, 500, 1000, 2000, 5000, 10_000];
const TTFB_BUCKET_COUNT: usize = 9;

impl ScrapeInstruments {
    fn instance() -> &'static Self {
        static INSTRUMENTS: OnceLock<ScrapeInstruments> = OnceLock::new();
        INSTRUMENTS.get_or_init(|| {
            ScrapeInstruments {
                chat_requests_total:       AtomicU64::new(0),
                chat_requests_in_flight:   AtomicI64::new(0),
                upstream_responses:        [const { AtomicU64::new(0) }; 4],
                upstream_429_total:        AtomicU64::new(0),
                rate_limit_blocks_total:   AtomicU64::new(0),
                compaction_triggers_total: AtomicU64::new(0),
                tokens_served_total:       AtomicU64::new(0),
                ttfb_sum_ms:               AtomicU64::new(0),
                ttfb_count:                AtomicU64::new(0),
                ttfb_buckets:              [const { AtomicU64::new(0) }; TTFB_BUCKET_COUNT],
            }
        })
    }
}

/// Index of the first bucket whose upper bound is `>= ms`; the last bucket
/// when `ms` exceeds every bound.
fn ttfb_bucket_index(ms: u64) -> usize {
    TTFB_BUCKETS_MS
        .iter()
        .position(|bound| ms <= *bound)
        .unwrap_or(TTFB_BUCKET_COUNT - 1)
}

/// Index of the status-class bucket for `status`, or `None` for 1xx/other.
fn status_class_index(status: u16) -> Option<usize> {
    (2..=5)
        .contains(&(status / 100))
        .then_some((status / 100 - 2) as usize)
}

/// Render the process-wide metrics in Prometheus text format (0.0.4).
/// Line order is fixed for deterministic output.
pub(crate) fn scrape_process_prometheus() -> String {
    let inst = ScrapeInstruments::instance();
    let mut out = String::with_capacity(1024);

    out.push_str("# TYPE lithe_chat_requests_total counter\n");
    out.push_str(&format!(
        "lithe_chat_requests_total {}\n",
        inst.chat_requests_total.load(Ordering::Relaxed)
    ));

    out.push_str("# TYPE lithe_chat_requests_in_flight gauge\n");
    out.push_str(&format!(
        "lithe_chat_requests_in_flight {}\n",
        inst.chat_requests_in_flight.load(Ordering::Relaxed)
    ));

    out.push_str("# TYPE lithe_upstream_responses_total counter\n");
    for (label, class_idx) in [("2xx", 0), ("3xx", 1), ("4xx", 2), ("5xx", 3)] {
        out.push_str(&format!(
            "lithe_upstream_responses_total{{status=\"{label}\"}} {}\n",
            inst.upstream_responses[class_idx].load(Ordering::Relaxed)
        ));
    }

    out.push_str("# TYPE lithe_upstream_429_total counter\n");
    out.push_str(&format!(
        "lithe_upstream_429_total {}\n",
        inst.upstream_429_total.load(Ordering::Relaxed)
    ));

    out.push_str("# TYPE lithe_rate_limit_blocks_total counter\n");
    out.push_str(&format!(
        "lithe_rate_limit_blocks_total {}\n",
        inst.rate_limit_blocks_total.load(Ordering::Relaxed)
    ));

    out.push_str("# TYPE lithe_compaction_triggers_total counter\n");
    out.push_str(&format!(
        "lithe_compaction_triggers_total {}\n",
        inst.compaction_triggers_total.load(Ordering::Relaxed)
    ));

    out.push_str("# TYPE lithe_tokens_served_total counter\n");
    out.push_str(&format!(
        "lithe_tokens_served_total {}\n",
        inst.tokens_served_total.load(Ordering::Relaxed)
    ));

    out.push_str("# TYPE lithe_upstream_ttfb_milliseconds histogram\n");
    let total = inst.ttfb_count.load(Ordering::Relaxed);
    for (i, bound) in TTFB_BUCKETS_MS.iter().enumerate() {
        out.push_str(&format!(
            "lithe_upstream_ttfb_milliseconds_bucket{{le=\"{bound}\"}} {}\n",
            inst.ttfb_buckets[i].load(Ordering::Relaxed)
        ));
    }
    out.push_str(&format!(
        "lithe_upstream_ttfb_milliseconds_bucket{{le=\"+Inf\"}} {total}\n"
    ));
    out.push_str(&format!(
        "lithe_upstream_ttfb_milliseconds_sum {}\n",
        inst.ttfb_sum_ms.load(Ordering::Relaxed)
    ));
    out.push_str(&format!("lithe_upstream_ttfb_milliseconds_count {total}\n"));
    out
}

/// A chat request acquired its active slot.
pub fn request_started() {
    Instruments::instance().in_flight_requests.add(1, &[]);
    let inst = ScrapeInstruments::instance();
    inst.chat_requests_total.fetch_add(1, Ordering::Relaxed);
    inst.chat_requests_in_flight.fetch_add(1, Ordering::Relaxed);
}

/// A chat request released its active slot.
pub fn request_finished() {
    Instruments::instance().in_flight_requests.add(-1, &[]);
    ScrapeInstruments::instance()
        .chat_requests_in_flight
        .fetch_add(-1, Ordering::Relaxed);
}

/// An upstream HTTP response was received with the given status code.
pub fn upstream_response(status: u16) {
    Instruments::instance()
        .upstream_responses
        .add(1, &[KeyValue::new("status", i64::from(status))]);
    let inst = ScrapeInstruments::instance();
    if let Some(idx) = status_class_index(status) {
        inst.upstream_responses[idx].fetch_add(1, Ordering::Relaxed);
    }
    if status == 429 {
        inst.upstream_429_total.fetch_add(1, Ordering::Relaxed);
    }
}

/// A request was blocked by rate limits (waited or returned 429).
pub fn rate_limit_block() {
    Instruments::instance().rate_limit_blocks.add(1, &[]);
    ScrapeInstruments::instance()
        .rate_limit_blocks_total
        .fetch_add(1, Ordering::Relaxed);
}

/// A compaction/buffering trigger fired for a request (mix-mode context
/// overflow or turn-window buffering).
pub fn compaction_trigger() {
    Instruments::instance().compaction_triggers.add(1, &[]);
    ScrapeInstruments::instance()
        .compaction_triggers_total
        .fetch_add(1, Ordering::Relaxed);
}

/// Tokens served by upstream deployments (from the router's accounting).
pub fn tokens_served(tokens: u64) {
    ScrapeInstruments::instance()
        .tokens_served_total
        .fetch_add(tokens, Ordering::Relaxed);
}

/// Time to first upstream response byte, in milliseconds.
pub fn upstream_ttfb(ms: u64) {
    let inst = ScrapeInstruments::instance();
    inst.ttfb_sum_ms.fetch_add(ms, Ordering::Relaxed);
    inst.ttfb_count.fetch_add(1, Ordering::Relaxed);
    // Cumulative buckets: every bucket at or above the observed value grows.
    for bucket in &inst.ttfb_buckets[ttfb_bucket_index(ms)..] {
        bucket.fetch_add(1, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ttfb_bucket_index_assigns_to_first_upper_bound() {
        // 10 ms is the upper bound of the first bucket, not the second.
        assert_eq!(ttfb_bucket_index(0), 0);
        assert_eq!(ttfb_bucket_index(10), 0);
        assert_eq!(ttfb_bucket_index(11), 1);
        assert_eq!(ttfb_bucket_index(10_000), 8);
        assert_eq!(ttfb_bucket_index(u64::MAX), 8);
    }

    #[test]
    fn scrape_prometheus_lists_all_families_and_reports_deltas() {
        let before = scrape_process_prometheus();

        request_started();
        request_started();
        request_finished();
        upstream_response(200);
        upstream_response(429);
        rate_limit_block();
        compaction_trigger();
        tokens_served(1234);
        upstream_ttfb(42);

        let after = scrape_process_prometheus();
        let delta = |family: &str| {
            let v = |text: &str| {
                text.lines()
                    .find(|l| l.starts_with(family))
                    .and_then(|l| l.rsplit(' ').next())
                    .and_then(|n| n.parse::<u64>().ok())
                    .unwrap_or(0)
            };
            v(&after) - v(&before)
        };
        assert_eq!(delta("lithe_chat_requests_total "), 2);
        assert_eq!(delta("lithe_chat_requests_in_flight "), 1);
        assert_eq!(delta("lithe_upstream_responses_total{status=\"2xx\"} "), 1);
        assert_eq!(delta("lithe_upstream_429_total "), 1);
        assert_eq!(delta("lithe_rate_limit_blocks_total "), 1);
        assert_eq!(delta("lithe_compaction_triggers_total "), 1);
        assert_eq!(delta("lithe_tokens_served_total "), 1234);
        assert_eq!(
            delta("lithe_upstream_ttfb_milliseconds_bucket{le=\"50\"} "),
            1
        );
        assert_eq!(
            delta("lithe_upstream_ttfb_milliseconds_bucket{le=\"+Inf\"} "),
            1
        );
        assert_eq!(delta("lithe_upstream_ttfb_milliseconds_sum "), 42);
        assert_eq!(delta("lithe_upstream_ttfb_milliseconds_count "), 1);

        for header in [
            "# TYPE lithe_chat_requests_total counter",
            "# TYPE lithe_chat_requests_in_flight gauge",
            "# TYPE lithe_upstream_responses_total counter",
            "# TYPE lithe_upstream_429_total counter",
            "# TYPE lithe_rate_limit_blocks_total counter",
            "# TYPE lithe_compaction_triggers_total counter",
            "# TYPE lithe_tokens_served_total counter",
            "# TYPE lithe_upstream_ttfb_milliseconds histogram",
        ] {
            assert!(
                after.contains(header),
                "missing {header} in /metrics text:\n{after}"
            );
        }
    }
}
