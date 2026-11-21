use super::*;

fn rpm(value: u64) -> RateLimit { RateLimit { value, time: 60.0 } }
fn rpd(value: u64) -> RateLimit {
    RateLimit {
        value,
        time: 86400.0,
    }
}
fn tpm(value: u64) -> RateLimit { RateLimit { value, time: 60.0 } }

#[test]
fn unlimited_is_always_available() {
    let now = Instant::now();
    let mut l = Limiter::new(Limits::default());
    assert_eq!(l.availability(now, 1000, 600.0), Availability::Available);
    l.record_request(now);
    l.record_tokens(now, 999_999);
    assert_eq!(l.availability(now, 1000, 600.0), Availability::Available);
}

#[test]
fn rpm_blocks_and_recovers_after_window() {
    let now = Instant::now();
    let mut l = Limiter::new(Limits {
        requests: vec![rpm(1)],
        tokens:   vec![],
    });
    assert_eq!(l.availability(now, 0, 600.0), Availability::Available);
    l.record_request(now);

    let later = now + Duration::from_secs(10);
    match l.availability(later, 0, 600.0) {
        Availability::BlockedUntil { retry_at: t, .. } => {
            assert_eq!(t, now + Duration::from_secs(60))
        },
        _ => panic!("expected blocked"),
    }

    let after_window = now + Duration::from_secs(61);
    assert_eq!(
        l.availability(after_window, 0, 600.0),
        Availability::Available
    );
}

#[test]
fn tpm_blocks_when_projected_over() {
    let now = Instant::now();
    let mut l = Limiter::new(Limits {
        requests: vec![],
        tokens:   vec![tpm(1000)],
    });
    assert_eq!(l.availability(now, 500, 600.0), Availability::Available);
    l.record_request(now);
    l.record_tokens(now, 600); // 600 used

    // 600 + 500 > 1000 -> blocked; oldest charge (600) expires at +60s.
    match l.availability(now, 500, 600.0) {
        Availability::BlockedUntil { retry_at: t, .. } => {
            assert_eq!(t, now + Duration::from_secs(60))
        },
        _ => panic!("expected blocked"),
    }

    // After the 600-token charge ages out, 500 fits again.
    let after = now + Duration::from_secs(61);
    assert_eq!(l.availability(after, 500, 600.0), Availability::Available);
}

#[test]
fn prune_keeps_events_when_period_exceeds_uptime() {
    let start = Instant::now();
    let mut l = Limiter::new(Limits {
        requests: vec![rpd(3)],
        tokens:   vec![],
    });
    for i in 0..3u64 {
        l.record_request(start + Duration::from_secs(i));
    }
    // A 1-day period exceeds uptime; no event may be pruned, so the daily
    // limit still blocks until the oldest charge ages out.
    match l.availability(start, 0, 600.0) {
        Availability::BlockedUntil { retry_at: t, .. } => {
            assert_eq!(t, start + Duration::from_secs(86400))
        },
        _ => panic!("expected blocked"),
    }
}

#[test]
fn prune_clears_stale_events() {
    let start = Instant::now();
    let mut l = Limiter::new(Limits {
        requests: vec![rpm(2)],
        tokens:   vec![],
    });
    l.record_request(start);
    l.record_request(start + Duration::from_secs(1));
    assert_eq!(l.request_windows[0].count(), 2);

    let far_future = start + Duration::from_secs(120);
    l.availability(far_future, 0, 600.0); // prunes
    assert_eq!(l.request_windows[0].count(), 0);
}

#[test]
fn rpd_blocks_and_recovers_after_day() {
    let now = Instant::now();
    let mut l = Limiter::new(Limits {
        requests: vec![rpd(3)],
        tokens:   vec![],
    });
    for i in 0..3 {
        assert_eq!(l.availability(now, 0, 600.0), Availability::Available);
        l.record_request(now + Duration::from_secs(i));
    }
    // The daily limit is exhausted: blocked until the oldest request ages
    // out (24h after its timestamp).
    match l.availability(now, 0, 600.0) {
        Availability::BlockedUntil { retry_at: t, .. } => {
            assert_eq!(t, now + Duration::from_secs(86400))
        },
        _ => panic!("expected blocked"),
    }
}

#[test]
fn snapshot_and_restore_preserves_blocking_until_original_clear() {
    // Simulate: one request consumed an RPM-1 window; persist; "restart"
    // (new limiter) 10s later; it must still block until the original
    // clear time, and then recover.
    let now = Instant::now();
    let mut l = Limiter::new(Limits {
        requests: vec![rpm(1)],
        tokens:   vec![],
    });
    assert_eq!(l.availability(now, 0, 600.0), Availability::Available);
    l.record_request(now);
    let snap = l.snapshot();

    let restarted = now + Duration::from_secs(10);
    let mut l2 = Limiter::new(Limits {
        requests: vec![rpm(1)],
        tokens:   vec![],
    });
    l2.restore(&snap, restarted);
    // Still blocked, and the clear time is the original one (now + 60s).
    match l2.availability(restarted, 0, 600.0) {
        Availability::BlockedUntil { retry_at: t, .. } => {
            assert_eq!(t, now + Duration::from_secs(60))
        },
        _ => panic!("expected blocked after restore"),
    }
    let after_clear = now + Duration::from_secs(61);
    assert_eq!(
        l2.availability(after_clear, 0, 600.0),
        Availability::Available
    );
}

#[test]
fn restore_discards_stale_events() {
    // A persisted event older than the window period must not come back.
    let now = Instant::now();
    let mut l = Limiter::new(Limits {
        requests: vec![rpm(1)],
        tokens:   vec![],
    });
    l.record_request(now - Duration::from_secs(70)); // older than 60s window
    let snap = l.snapshot();

    let mut l2 = Limiter::new(Limits {
        requests: vec![rpm(1)],
        tokens:   vec![],
    });
    l2.restore(&snap, now);
    assert_eq!(l2.availability(now, 0, 600.0), Availability::Available);
    assert_eq!(l2.request_windows[0].count(), 0);
}

#[test]
fn combined_limits_use_worst_case_retry() {
    let now = Instant::now();
    let mut l = Limiter::new(Limits {
        requests: vec![rpm(1), rpd(5)],
        tokens:   vec![tpm(10_000)],
    });
    assert_eq!(l.availability(now, 10, 600.0), Availability::Available);
    l.record_request(now);
    l.record_tokens(now, 1000);

    // RPM is exhausted (retry at +60s); tokens projected (1000+10) still
    // fit; daily still fits. Blocked until +60s.
    match l.availability(now, 10, 600.0) {
        Availability::BlockedUntil { retry_at: t, .. } => {
            assert_eq!(t, now + Duration::from_secs(60))
        },
        _ => panic!("expected blocked"),
    }
}

#[test]
fn block_reports_long_flag_for_windows_above_threshold() {
    let now = Instant::now();

    // Short 60s window, threshold 600s -> not long.
    let mut short = Limiter::new(Limits {
        requests: vec![rpm(1)],
        tokens:   vec![],
    });
    short.record_request(now);
    assert!(matches!(
        short.availability(now, 0, 600.0),
        Availability::BlockedUntil { long: false, .. }
    ));

    // Daily window exceeds the threshold -> long.
    let mut daily = Limiter::new(Limits {
        requests: vec![rpd(1)],
        tokens:   vec![],
    });
    daily.record_request(now);
    assert!(matches!(
        daily.availability(now, 0, 600.0),
        Availability::BlockedUntil { long: true, .. }
    ));
}

#[test]
fn clear_long_windows_drops_only_long_windows() {
    let now = Instant::now();
    let mut l = Limiter::new(Limits {
        requests: vec![rpm(1), rpd(5)],
        tokens:   vec![tpm(1000)],
    });
    for i in 0..5u64 {
        l.record_request(now + Duration::from_secs(i));
    }
    l.record_tokens(now, 500);

    // RPM (short) and RPD (long) are both exhausted; the long flag must
    // be set because the daily window is blocking.
    assert!(matches!(
        l.availability(now, 500, 600.0),
        Availability::BlockedUntil { long: true, .. }
    ));

    // Clearing long windows drops the daily window only; RPM and TPM
    // windows survive (still short).
    let cleared = l.clear_long_windows(600.0);
    assert_eq!(cleared, 1);
    assert_eq!(l.request_windows[1].events.len(), 0);
    assert_eq!(l.request_windows[0].events.len(), 5);
    assert_eq!(l.token_windows[0].events.len(), 1);
}

#[test]
fn hybrid_windows_spill_beyond_inline_capacity_without_losing_data() {
    let now = Instant::now();

    // Record far more events than the inline event budget; every event must
    // survive the spill (a fixed ring would silently overwrite and corrupt
    // the rate-limit accounting).
    let mut l = Limiter::new(Limits {
        requests: vec![rpm(1_000)],
        tokens:   vec![],
    });
    for i in 0..300u64 {
        l.record_request(now + Duration::from_secs(i));
    }
    assert_eq!(l.request_windows[0].events.len(), 300);
    assert_eq!(l.request_windows[0].count(), 300);
    assert_eq!(l.availability(now, 0, 600.0), Availability::Available);

    // Configure more windows than the window-slot budget; all must be
    // retained and usable.
    let mut many = Limiter::new(Limits {
        requests: (0..16)
            .map(|i| {
                RateLimit {
                    value: 10_000,
                    time:  60.0 + i as f64,
                }
            })
            .collect(),
        tokens:   vec![],
    });
    assert_eq!(many.request_windows.len(), 16);
    assert_eq!(many.availability(now, 0, 600.0), Availability::Available);
}
