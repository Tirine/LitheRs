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
    std::sync::OnceLock,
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

/// A chat request acquired its active slot.
pub fn request_started() { Instruments::instance().in_flight_requests.add(1, &[]); }

/// A chat request released its active slot.
pub fn request_finished() { Instruments::instance().in_flight_requests.add(-1, &[]); }

/// An upstream HTTP response was received with the given status code.
pub fn upstream_response(status: u16) {
    Instruments::instance()
        .upstream_responses
        .add(1, &[KeyValue::new("status", i64::from(status))]);
}

/// A request was blocked by rate limits (waited or returned 429).
pub fn rate_limit_block() { Instruments::instance().rate_limit_blocks.add(1, &[]); }

/// A compaction/buffering trigger fired for a request (mix-mode context
/// overflow or turn-window buffering).
pub fn compaction_trigger() { Instruments::instance().compaction_triggers.add(1, &[]); }
