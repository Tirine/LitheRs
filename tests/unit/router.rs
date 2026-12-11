use {super::*, crate::limiter::RateLimit, std::collections::HashMap};

    /// Build a single-endpoint config exposing one upstream model.
    fn test_model(id: &str, name: &str, rpm: Option<u32>, tpm: Option<u64>) -> ModelConfig {
        ModelConfig {
            id:              format!("endpoint-{id}"),
            base_url:        "http://127.0.0.1:9/v1".to_string(),
            api_key:         None,
            reasoning_efforts: None,
            upstream_models: vec![UpstreamModel {
                id:                         id.to_string(),
                quota_group:                None,
                upstream_model:             Some(name.to_string()),
                tool_calling:               None,
                rpm_limit:                  rpm,
                tpm_limit:                  tpm,
                rpd_limit:                  None,
                tpd_limit:                  None,
                request_limits:             vec![],
                token_limits:               vec![],
                request_thinking:           None,
                spacing_ratio:              None,
                sleep_between_calls_secs:   None,
                reasoning_effort:           None,
                reasoning_efforts:          None,
                inject_thought_signatures: true,
        fallback_thought_signature: None,
                context_window_tokens:      None,
                compaction_only:            false,
                extra:                      HashMap::new(),
            }],
            extra:           HashMap::new(),
        }
    }

    /// Build a config exposing one upstream model with raw request limits.
    fn test_model_limits(id: &str, name: &str, limits: Vec<RateLimit>) -> ModelConfig {
        ModelConfig {
            id:              format!("endpoint-{id}"),
            base_url:        "http://127.0.0.1:9/v1".to_string(),
            api_key:         None,
            reasoning_efforts: None,
            upstream_models: vec![UpstreamModel {
                id:                         id.to_string(),
                quota_group:                None,
                upstream_model:             Some(name.to_string()),
                tool_calling:               None,
                rpm_limit:                  None,
                tpm_limit:                  None,
                rpd_limit:                  None,
                tpd_limit:                  None,
                request_limits:             limits,
                token_limits:               vec![],
                request_thinking:           None,
                spacing_ratio:              None,
                sleep_between_calls_secs:   None,
                reasoning_effort:           None,
                reasoning_efforts:          None,
                inject_thought_signatures: true,
        fallback_thought_signature: None,
                context_window_tokens:      None,
                compaction_only:            false,
                extra:                      HashMap::new(),
            }],
            extra:           HashMap::new(),
        }
    }

    /// Build a config exposing one upstream model with context-window and
    /// compaction metadata.
    fn test_model_ctx(
        id: &str,
        name: &str,
        context_window_tokens: Option<u64>,
        compaction_only: bool,
        rpm: Option<u32>,
        tpm: Option<u64>,
    ) -> ModelConfig {
        ModelConfig {
            id:              format!("endpoint-{id}"),
            base_url:        "http://127.0.0.1:9/v1".to_string(),
            api_key:         None,
            reasoning_efforts: None,
            upstream_models: vec![UpstreamModel {
                id:                         id.to_string(),
                quota_group:                None,
                upstream_model:             Some(name.to_string()),
                tool_calling:               None,
                rpm_limit:                  rpm,
                tpm_limit:                  tpm,
                rpd_limit:                  None,
                tpd_limit:                  None,
                request_limits:             vec![],
                token_limits:               vec![],
                request_thinking:           None,
                spacing_ratio:              None,
                sleep_between_calls_secs:   None,
                reasoning_effort:           None,
                reasoning_efforts:          None,
                inject_thought_signatures: true,
        fallback_thought_signature: None,
                context_window_tokens,
                compaction_only,
                extra:                      HashMap::new(),
            }],
            extra:           HashMap::new(),
        }
    }

    #[tokio::test]
    async fn blocked_reports_earliest_slot_clear() {
        // Two deployments in the same pool, both exhausted, clearing at
        // different times (60s vs 10s). `Blocked` must report the earliest
        // clear so the caller does not oversleep past a freed slot.
        let router = Router::new(&[
            test_model_limits(
                "m",
                "slow",
                vec![RateLimit {
                    value: 1,
                    time:  60.0,
                }],
            ),
            test_model_limits(
                "m",
                "fast",
                vec![RateLimit {
                    value: 1,
                    time:  10.0,
                }],
            ),
        ]);
        let now = Instant::now();
        router.select("m", now, 0).await.unwrap();
        router
            .select("m", now + Duration::from_secs(5), 0)
            .await
            .unwrap();

        // Both are now at capacity; the earliest clear is ≤ 15s from `now`
        // (10s after the last of the two slots was consumed), never 60s.
        match router.select("m", now + Duration::from_secs(6), 0).await {
            Err(RouteError::Blocked { retry_at, .. }) => {
                let wait = retry_at.saturating_duration_since(now);
                assert!(
                    wait < Duration::from_secs(20),
                    "expected earliest clear, slept {wait:?}"
                );
            },
            other => panic!("expected Blocked, got {other:?}"),
        }

        // Same property for `any` mode across all models.
        match router
            .select_any(now + Duration::from_secs(6), 0, false)
            .await
        {
            Err(RouteError::Blocked { retry_at, .. }) => {
                let wait = retry_at.saturating_duration_since(now);
                assert!(
                    wait < Duration::from_secs(20),
                    "expected earliest clear in any mode, slept {wait:?}"
                );
            },
            other => panic!("expected Blocked in any mode, got {other:?}"),
        }
    }

    #[test]
    fn spacing_duration_scales_tightest_request_period() {
        let rpm10 = Limits {
            requests: vec![RateLimit {
                value: 10,
                time:  60.0,
            }],
            tokens:   vec![],
        };
        // rpm 10 → 6s period; ratio 0.5 → 3s.
        assert_eq!(
            spacing_duration(&rpm10, Some(0.5)),
            Duration::from_secs_f64(3.0)
        );

        // Multiple request limits: the tightest period wins
        // (rpm 10 → 6s vs rpd 500 → 172.8s).
        let combined = Limits {
            requests: vec![
                RateLimit {
                    value: 500,
                    time:  86400.0,
                },
                RateLimit {
                    value: 10,
                    time:  60.0,
                },
            ],
            tokens:   vec![],
        };
        assert_eq!(
            spacing_duration(&combined, Some(0.5)),
            Duration::from_secs_f64(3.0)
        );

        // Token-only limit → no request period to scale; no spacing.
        let tokens_only = Limits {
            requests: vec![],
            tokens:   vec![RateLimit {
                value: 100_000,
                time:  60.0,
            }],
        };
        assert_eq!(spacing_duration(&tokens_only, Some(0.5)), Duration::ZERO);

        // Ratio unset, zero, or negative-ish → no spacing.
        assert_eq!(spacing_duration(&rpm10, None), Duration::ZERO);
        assert_eq!(spacing_duration(&rpm10, Some(0.0)), Duration::ZERO);
    }

    #[test]
    fn effective_spacing_precedence() {
        let rpm10 = Limits {
            requests: vec![RateLimit {
                value: 10,
                time:  60.0,
            }],
            tokens:   vec![],
        };
        // Fixed only (applies even with no ratio).
        assert_eq!(
            effective_spacing(&rpm10, None, Some(2.0)),
            Duration::from_secs_f64(2.0)
        );
        // Ratio only (unchanged behavior).
        assert_eq!(
            effective_spacing(&rpm10, Some(0.5), None),
            Duration::from_secs_f64(3.0)
        );
        // Both: the larger wins.
        assert_eq!(
            effective_spacing(&rpm10, Some(0.5), Some(2.0)),
            Duration::from_secs_f64(3.0)
        );
        assert_eq!(
            effective_spacing(&rpm10, Some(0.5), Some(4.0)),
            Duration::from_secs_f64(4.0)
        );
        // Fixed unset/zero/negative/non-finite → no spacing.
        assert_eq!(effective_spacing(&rpm10, None, Some(0.0)), Duration::ZERO);
        assert_eq!(effective_spacing(&rpm10, None, Some(-1.0)), Duration::ZERO);
        assert_eq!(
            effective_spacing(&rpm10, None, Some(f64::NAN)),
            Duration::ZERO
        );
    }

    #[tokio::test]
    async fn unknown_model_is_error() {
        let router = Router::new(&[test_model("a", "a-up", Some(10), None)]);
        match router.select("nope", Instant::now(), 0).await {
            Err(RouteError::UnknownModel(m)) => assert_eq!(m, "nope"),
            other => panic!("expected UnknownModel, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn cycles_across_limited_pool_by_load() {
        let router = Router::new(&[
            test_model("m", "m-1", Some(10), None),
            test_model("m", "m-2", Some(10), None),
        ]);
        let first = router.select("m", Instant::now(), 0).await.unwrap();
        let second = router.select("m", Instant::now(), 0).await.unwrap();
        // The first pick recorded load on one deployment; the second must pick
        // the other (least-loaded).
        assert_ne!(first.upstream_model, second.upstream_model);
    }

    #[tokio::test]
    async fn falls_back_to_unlimited_when_limited_exhausted() {
        let router = Router::new(&[
            test_model("m", "limited", Some(1), None),
            test_model("m", "unlimited", None, None), // unlimited fallback
        ]);
        let now = Instant::now();
        let limited = router.select("m", now, 0).await.unwrap();
        assert_eq!(limited.upstream_model, "limited");

        // Limited slot now used; the next pick must hit the unlimited fallback.
        let fallback = router.select("m", now, 0).await.unwrap();
        assert_eq!(fallback.upstream_model, "unlimited");
        assert!(fallback.is_unlimited());

        // Unlimited endpoint never blocks.
        let _ = router.select("m", now, 0).await.unwrap();
    }

    #[tokio::test]
    async fn returns_blocked_when_all_limited_at_capacity_without_fallback() {
        let router = Router::new(&[test_model("m", "m-1", Some(1), None)]);
        let now = Instant::now();
        let _first = router.select("m", now, 0).await.unwrap();
        match router.select("m", now, 0).await {
            Err(RouteError::Blocked { retry_at, .. }) => {
                assert!(retry_at > now);
            },
            other => panic!("expected Blocked, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn blocked_reports_probe_when_long_window_blocks() {
        // A single deployment blocked by a long-period window (86400s) must
        // surface `probe: true` so the caller caps the wait and retries.
        let router = Router::new(&[test_model_limits(
            "m",
            "daily",
            vec![RateLimit {
                value: 1,
                time:  86400.0,
            }],
        )]);
        let now = Instant::now();
        router.select("m", now, 0).await.unwrap();
        match router.select("m", now + Duration::from_secs(1), 0).await {
            Err(RouteError::Blocked { probe: true, .. }) => {},
            other => panic!("expected probe Blocked, got {other:?}"),
        }
    }

    #[test]
    fn backoff_escalates_caps_and_resets_on_success() {
        let cfg = test_model("m", "http://127.0.0.1:9/v1", Some(10), None);
        let d = Arc::new(Deployment::new(&cfg, &cfg.upstream_models[0]));
        let router = Router::new(&[]);
        let base = Duration::from_secs(30);
        let cap = Duration::from_secs(300);
        let t0 = Instant::now();

        let a = router.cooldown_exp(&d, base, 2.0, cap, None, t0);
        assert_eq!(a - t0, Duration::from_secs(30));
        let b = router.cooldown_exp(&d, base, 2.0, cap, None, t0);
        assert_eq!(b - t0, Duration::from_secs(60));
        let c = router.cooldown_exp(&d, base, 2.0, cap, None, t0);
        assert_eq!(c - t0, Duration::from_secs(120));
        let d4 = router.cooldown_exp(&d, base, 2.0, cap, None, t0);
        assert_eq!(d4 - t0, Duration::from_secs(240));
        // Capped at `cap`.
        let e = router.cooldown_exp(&d, base, 2.0, cap, None, t0);
        assert_eq!(e - t0, Duration::from_secs(300));

        // Success resets the consecutive-failure count.
        router.record_success(&d);
        let f = router.cooldown_exp(&d, base, 2.0, cap, None, t0);
        assert_eq!(f - t0, Duration::from_secs(30));

        // Factor ≤ 1 disables escalation.
        let g = router.cooldown_exp(&d, base, 1.0, cap, None, t0);
        assert_eq!(g - t0, Duration::from_secs(30));

        // Upstream-stated reset composes but respects the cap.
        let parsed = t0 + Duration::from_secs(400);
        let h = router.cooldown_exp(&d, base, 2.0, cap, Some(parsed), t0);
        assert_eq!(h - t0, Duration::from_secs(300));
    }

    #[test]
    fn earliest_cooldown_end_uses_min_across_pool() {
        let cfg_a = test_model("a", "a-up", Some(10), None);
        let cfg_b = test_model("b", "b-up", Some(10), None);
        let d_a = Arc::new(Deployment::new(&cfg_a, &cfg_a.upstream_models[0]));
        let d_b = Arc::new(Deployment::new(&cfg_b, &cfg_b.upstream_models[0]));
        let router = Router::new(&[]);
        let t0 = Instant::now();
        router.cooldown(&d_a, t0 + Duration::from_secs(10));
        let end = router.earliest_cooldown_end(std::slice::from_ref(&d_a), t0);
        assert_eq!(end - t0, Duration::from_secs(10));
        // Nothing cooled -> brief backoff.
        let end2 = router.earliest_cooldown_end(std::slice::from_ref(&d_b), t0);
        assert_eq!(end2 - t0, Duration::from_secs(1));
    }

    #[tokio::test]
    async fn tpm_limits_contribute_to_selection() {
        // Two deployments: one with a tight TPM, one looser. The tight one is
        // preferred while it can still hold the request; once the request
        // exceeds the tight deployment's remaining headroom it spills to the
        // looser one.
        let router = Router::new(&[
            test_model("m", "tight", None, Some(1000)),
            test_model("m", "loose", None, Some(10_000)),
        ]);
        let now = Instant::now();
        let first = router.select("m", now, 0).await.unwrap();
        assert_eq!(first.upstream_model, "tight");
        // Charge most of the tight window; a small request still fits.
        router.record_tokens(&first, now, 900).await;

        let second = router
            .select("m", now + Duration::from_secs(1), 100)
            .await
            .unwrap();
        assert_eq!(second.upstream_model, "tight");

        // A request exceeding the remaining tight headroom spills to loose.
        let third = router
            .select("m", now + Duration::from_secs(2), 200)
            .await
            .unwrap();
        assert_eq!(third.upstream_model, "loose");
    }

    #[tokio::test]
    async fn any_mode_cycles_across_models() {
        let router = Router::new(&[
            test_model("a", "a-up", Some(10), None),
            test_model("b", "b-up", Some(10), None),
        ]);
        let now = Instant::now();
        let first = router.select_any(now, 0, false).await.unwrap();
        // The first pick recorded load on one model; the second must pick the
        // other (least-loaded across all models).
        let second = router.select_any(now, 0, false).await.unwrap();
        assert_ne!(first.id, second.id);
    }

    #[tokio::test]
    async fn any_mode_bans_unknown_models() {
        let router = Router::new(&[test_model("a", "a-up", Some(10), None)]);
        match router.select("nope", Instant::now(), 0).await {
            Err(RouteError::UnknownModel(m)) => assert_eq!(m, "nope"),
            other => panic!("expected UnknownModel, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn any_mode_falls_back_to_unlimited() {
        let router = Router::new(&[
            test_model("a", "a-up", Some(1), None),
            test_model("u", "u-up", None, None),
        ]);
        let now = Instant::now();
        let first = router.select_any(now, 0, false).await.unwrap();
        assert_eq!(first.id, "a");
        // `a`'s single slot is used; the next mix call must fall back to `u`.
        let second = router.select_any(now, 0, false).await.unwrap();
        assert_eq!(second.id, "u");
    }

    #[tokio::test]
    async fn cooled_down_deployment_is_skipped() {
        let router = Router::new(&[
            test_model("m", "a-up", Some(10), None),
            test_model("m", "b-up", Some(10), None),
        ]);
        let now = Instant::now();
        let first = router.select("m", now, 0).await.unwrap();
        router.cooldown(&first, now + Duration::from_secs(60));
        let second = router.select("m", now, 0).await.unwrap();
        assert_ne!(first.upstream_model, second.upstream_model);
    }

    #[tokio::test]
    async fn limited_preferred_repeatedly_then_unlimited_then_recovers() {
        // One model with 5 slots per 0.4s, one unlimited. The limited one must
        // be preferred for its 5 slots, then the unlimited one until the window
        // clears, then the limited one again.
        let mut limited = test_model("a", "a-up", None, None);
        limited.upstream_models[0].request_limits = vec![RateLimit {
            value: 5,
            time:  0.4,
        }];
        let router = Router::new(&[limited, test_model("u", "u-up", None, None)]);

        let t0 = Instant::now();
        for _ in 0..5 {
            let d = router.select_any(t0, 0, false).await.unwrap();
            assert_eq!(d.id, "a", "limited model should serve its full allowance");
        }
        let d = router.select_any(t0, 0, false).await.unwrap();
        assert_eq!(d.id, "u", "limited window full; unlimited fallback");
        let d = router
            .select_any(t0 + Duration::from_millis(500), 0, false)
            .await
            .unwrap();
        assert_eq!(d.id, "a", "limited slot cleared; preferred again");
    }

    #[tokio::test]
    async fn relay_failed_deployment_is_excluded_from_tool_steering() {
        let router = Router::new(&[
            test_model("g", "g-up", Some(10), None),
            test_model("m", "m-up", Some(10), None),
        ]);
        let now = Instant::now();
        let first = router.select_any(now, 0, true).await.unwrap();
        router.mark_relay_failed(&first);
        let second = router.select_any(now, 0, true).await.unwrap();
        assert_ne!(first.id, second.id);
    }

    #[tokio::test]
    async fn relay_failed_exclusion_decays_after_ttl() {
        let router = Router::with_relay_failed_ttl(
            &[
                test_model("g", "g-up", Some(10), None),
                test_model("m", "m-up", Some(10), None),
            ],
            Duration::from_millis(50),
        );
        let t0 = Instant::now();
        let first = router.select_any(t0, 0, true).await.unwrap();
        router.mark_relay_failed(&first);
        // While excluded, the other deployment always wins.
        for _ in 0..4 {
            let d = router.select_any(t0, 0, true).await.unwrap();
            assert_ne!(d.id, first.id);
        }
        // After the TTL elapses, the excluded deployment is eligible again.
        let t_after = t0 + Duration::from_millis(200);
        let mut saw_first = false;
        for _ in 0..4 {
            let d = router.select_any(t_after, 0, true).await.unwrap();
            if d.id == first.id {
                saw_first = true;
            }
        }
        assert!(
            saw_first,
            "relay-failed deployment must become eligible after TTL"
        );
    }

    #[tokio::test]
    async fn any_mode_steers_tool_requests_to_capable_backends() {
        // `g` is flagged tool_calling=false (Gemini-like); `m` is capable. A
        // tool request must be steered to `m` even though `g` has equal load.
        let mut no_tools = test_model("g", "g-up", Some(10), None);
        no_tools.upstream_models[0].tool_calling = Some(false);
        let router = Router::new(&[no_tools, test_model("m", "m-up", Some(10), None)]);

        let d = router.select_any(Instant::now(), 0, true).await.unwrap();
        assert_eq!(d.id, "m");
        // Without tools both are eligible; either may serve.
        let d = router.select_any(Instant::now(), 0, false).await.unwrap();
        assert!(d.id == "g" || d.id == "m");
    }

    #[tokio::test]
    async fn any_mode_tool_request_widens_when_no_capable_backend() {
        // Only a tool-incapable deployment exists: a tool request must still be
        // served by it (relay handles the signature) rather than fail.
        let mut no_tools = test_model("g", "g-up", Some(10), None);
        no_tools.upstream_models[0].tool_calling = Some(false);
        let router = Router::new(&[no_tools]);

        let d = router.select_any(Instant::now(), 0, true).await.unwrap();
        assert_eq!(d.id, "g");
    }

    #[tokio::test]
    async fn pool_prefers_smaller_token_limit_when_request_fits() {
        // Pool with small-TPM (8k), large-TPM (100k), and unlimited fallback.
        let router = Router::new(&[
            test_model("m", "large", Some(10), Some(100_000)),
            test_model("m", "small", Some(10), Some(8_000)),
            test_model("m", "unlim", None, None),
        ]);
        let now = Instant::now();

        // Small request (1k tokens) fits both: small-TPM must win.
        let d1 = router.select("m", now, 1_000).await.unwrap();
        assert_eq!(d1.upstream_model, "small");

        // Second small request: even though `small` now has higher load_score,
        // it still has headroom so it continues to serve small requests first.
        let d2 = router.select("m", now, 1_000).await.unwrap();
        assert_eq!(d2.upstream_model, "small");

        // Large request (20k tokens) exceeds small-TPM (8k): skips straight to
        // large-TPM.
        let d3 = router.select("m", now, 20_000).await.unwrap();
        assert_eq!(d3.upstream_model, "large");

        // Saturate `small` tokens (record 7_500 tokens used); a 1k request now
        // spills to `large`.
        router.record_tokens(&d1, now, 7_500).await;
        let d4 = router.select("m", now, 1_000).await.unwrap();
        assert_eq!(d4.upstream_model, "large");

        // Exhaust `large` as well; falls back to unlimited.
        router.record_tokens(&d3, now, 100_000).await;
        let d5 = router.select("m", now, 1_000).await.unwrap();
        assert_eq!(d5.upstream_model, "unlim");
    }

    #[tokio::test]
    async fn compaction_only_models_are_excluded_from_selection() {
        let router = Router::new(&[
            test_model_ctx("normal", "normal-up", Some(1000), false, Some(10), None),
            test_model_ctx("compactor", "compactor-up", Some(1000), true, Some(10), None),
        ]);
        let now = Instant::now();

        // Normal model should be selected.
        let d = router.select("normal", now, 100).await.unwrap();
        assert_eq!(d.id, "normal");

        // Compaction-only model should not be selectable.
        let err = router.select("compactor", now, 100).await.unwrap_err();
        assert!(matches!(err, RouteError::Blocked { .. }));
    }

    #[tokio::test]
    async fn context_window_check_filters_deployments() {
        let router = Router::new(&[
            test_model_ctx("m", "small", Some(100), false, Some(10), None),
            test_model_ctx("m", "large", Some(1000), false, Some(10), None),
        ]);
        let now = Instant::now();

        // Request fits both: should pick one (least loaded).
        let d = router.select("m", now, 50).await.unwrap();
        assert!(d.upstream_model == "small" || d.upstream_model == "large");

        // Request exceeds small's context (100): should pick large.
        let d = router.select("m", now, 500).await.unwrap();
        assert_eq!(d.upstream_model, "large");

        // Request exceeds both: should be blocked.
        let err = router.select("m", now, 2000).await.unwrap_err();
        assert!(matches!(err, RouteError::Blocked { .. }));
    }

    #[tokio::test]
    async fn needs_compaction_mix_logic() {
        // Two pools: small-context (100), large-context (1000), and one
        // compactor in another pool.
        let router = Router::new(&[
            test_model_ctx("m", "small", Some(100), false, Some(10), None),
            test_model_ctx("m", "large", Some(1000), false, Some(10), None),
            test_model_ctx("c", "compactor", None, true, Some(10), None),
        ]);

        // Request fits a response cap and no threshold is set: no compaction.
        assert!(!router.needs_compaction_mix(50, 50));
        // A small-cap model alone never triggers; only when nothing at all
        // fits does the safety net fire.
        assert!(!router.needs_compaction_mix(500, 500));
        // Nothing fits any response deployment: safety-net compaction.
        assert!(router.needs_compaction_mix(5000, 500));
        // No response caps anywhere: never compact.
        let uncapped = Router::new(&[test_model("m", "big", Some(10), None)]);
        assert!(!uncapped.needs_compaction_mix(10_000, 10_000));
    }

    #[tokio::test]
    async fn needs_compaction_mix_threshold() {
        // Large response caps, so only the configured threshold can trigger
        // compaction.
        let router = Router::new(&[
            test_model_ctx("m", "big", Some(1_000_000), false, Some(10), None),
            test_model_ctx("c", "compactor", None, true, Some(10), None),
        ])
        .with_compaction_threshold(Some(2000));

        assert!(!router.needs_compaction_mix(1500, 1500));
        assert!(router.needs_compaction_mix(2500, 2500));

        // The threshold applies to the conversation tokens (non-system/
        // developer): a huge estimate from a giant system prompt alone does
        // not trigger compaction.
        assert!(!router.needs_compaction_mix(100_000, 1500));
        assert!(router.needs_compaction_mix(100_000, 2500));

        // No threshold configured: only the safety net can trigger, and this
        // request fits the response cap, so no compaction.
        let no_threshold = Router::new(&[
            test_model_ctx("m", "big", Some(1_000_000), false, Some(10), None),
            test_model_ctx("c", "compactor", None, true, Some(10), None),
        ]);
        assert!(!no_threshold.needs_compaction_mix(2500, 2500));
    }

    #[tokio::test]
    async fn has_compactor_any_and_fits_any_mix_response() {
        let router = Router::new(&[
            test_model_ctx("m", "normal", Some(100), false, Some(10), None),
            test_model_ctx("c", "compactor", None, true, Some(10), None),
        ]);

        assert!(router.has_compactor_any());
        assert!(!Router::new(&[test_model("m", "normal", Some(10), None)]).has_compactor_any());
        assert!(router.fits_any_mix_response(50));
        assert!(!router.fits_any_mix_response(10_000));
    }

    #[tokio::test]
    async fn compactor_candidates_sorted_by_budget() {
        let router = Router::new(&[
            test_model_ctx("m", "normal", Some(100), false, Some(10), None),
            test_model_ctx("big-c", "big-compactor", Some(15_000), true, None, Some(16_000)),
            test_model_ctx("small-c", "small-compactor", Some(6_000), true, None, Some(6_000)),
        ]);
        let now = Instant::now();

        let candidates = router.compactor_candidates(now).unwrap();
        let ids: Vec<&str> = candidates.iter().map(|d| d.id.as_str()).collect();
        assert_eq!(ids, vec!["small-c", "big-c"]);
    }

    #[tokio::test]
    async fn compactor_candidates_keeps_limited_compactors() {
        // A small TPM limit does not exclude a candidate from the list; the
        // runner checks per-chunk availability later.
        let router = Router::new(&[
            test_model_ctx("m", "normal", Some(100), false, Some(10), None),
            test_model_ctx("c", "compactor", Some(4000), true, None, Some(5000)),
        ]);
        let now = Instant::now();
        let candidates = router.compactor_candidates(now).unwrap();
        assert_eq!(candidates.len(), 1);
        assert!(router.compactor_available_chunk(candidates[0].as_ref(), now, 2000));
    }

    #[tokio::test]
    async fn compactor_candidates_returns_unknown_when_no_compactor() {
        let router = Router::new(&[
            test_model_ctx("m", "normal", Some(100), false, Some(10), None),
        ]);

        let err = router.compactor_candidates(Instant::now()).unwrap_err();
        assert!(matches!(err, RouteError::UnknownModel(_)));
    }

    #[tokio::test]
    async fn mix_prefers_smaller_token_limit_when_request_fits() {
        let router = Router::new(&[
            test_model("big", "big-up", Some(10), Some(100_000)),
            test_model("tiny", "tiny-up", Some(10), Some(8_000)),
            test_model("rpm_only", "rpm-up", Some(10), None),
        ]);
        let now = Instant::now();

        // Small request picks tiny-TPM first, preserving big-TPM and rpm-only
        // (no TPM cap).
        let d1 = router.select_any(now, 1_000, false).await.unwrap();
        assert_eq!(d1.id, "tiny");

        // Large request (20k) cannot fit tiny (8k); picks big (100k) before
        // rpm-only (u64::MAX).
        let d2 = router.select_any(now, 20_000, false).await.unwrap();
        assert_eq!(d2.id, "big");

        // Huge request (200k) exceeds both tiny and big; falls through to
        // rpm-only (no token limit).
        let d3 = router.select_any(now, 200_000, false).await.unwrap();
        assert_eq!(d3.id, "rpm_only");
    }

    #[tokio::test]
    async fn equal_token_limits_still_cycle_by_load_and_round_robin() {
        let router = Router::new(&[
            test_model("m", "a", Some(10), Some(10_000)),
            test_model("m", "b", Some(10), Some(10_000)),
        ]);
        let now = Instant::now();

        let d1 = router.select("m", now, 100).await.unwrap();
        let d2 = router.select("m", now, 100).await.unwrap();
        assert_ne!(
            d1.upstream_model, d2.upstream_model,
            "equal-TPM deployments must still cycle"
        );
    }

    #[tokio::test]
    async fn shared_quota_group_limits_both_deployments() {
        let config: Config = laxjson::from_str(r#"{
            "listen_addr": "127.0.0.1:0",
            "quota_groups": {
                "g": { "requests": [ { "value": 1, "time": 60 } ], "tokens": [] }
            },
            "models": [
                {
                    "id": "ep1",
                    "base_url": "http://1",
                    "upstream_models": [ { "id": "m", "quota_group": "g" } ]
                },
                {
                    "id": "ep2",
                    "base_url": "http://2",
                    "upstream_models": [ { "id": "m", "quota_group": "g" } ]
                }
            ]
        }"#).unwrap();
        let router = Router::from_config(&config);
        let now = Instant::now();

        // First request succeeds
        router.select("m", now, 100).await.unwrap();
        // Second request fails (group limit 1)
        let err = router.select("m", now, 100).await.unwrap_err();
        assert!(matches!(err, RouteError::Blocked { .. }));
    }

    #[tokio::test]
    async fn shared_quota_group_retry_at_is_max_of_deployment_and_group() {
        // The deployment's own limit clears at 10s, but the group's limit
        // clears at 60s; since both must clear, retry_at must be ~60s.
        let config: Config = laxjson::from_str(r#"{
            "listen_addr": "127.0.0.1:0",
            "quota_groups": {
                "g": { "requests": [ { "value": 1, "time": 60 } ], "tokens": [] }
            },
            "models": [
                {
                    "id": "ep",
                    "base_url": "http://1",
                    "upstream_models": [
                        {
                            "id": "m",
                            "quota_group": "g",
                            "request_limits": [ { "value": 1, "time": 10 } ]
                        }
                    ]
                }
            ]
        }"#).unwrap();
        let router = Router::from_config(&config);
        let now = Instant::now();

        router.select("m", now, 100).await.unwrap();
        let err = router.select("m", now, 100).await.unwrap_err();
        match err {
            RouteError::Blocked { retry_at, .. } => {
                let wait = retry_at.duration_since(now);
                assert!(
                    wait >= Duration::from_secs(55) && wait <= Duration::from_secs(65),
                    "expected ~60s wait, got {wait:?}"
                );
            },
            other => panic!("expected Blocked, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn unlimited_deployment_in_limited_group_is_group_bounded() {
        // Deployment has no private limits but belongs to a group with a 1/min
        // request budget: after the group slot is used, selection is blocked.
        let config: Config = laxjson::from_str(r#"{
            "listen_addr": "127.0.0.1:0",
            "quota_groups": {
                "g": { "requests": [ { "value": 1, "time": 60 } ], "tokens": [] }
            },
            "models": [
                {
                    "id": "ep",
                    "base_url": "http://1",
                    "upstream_models": [
                        { "id": "m", "quota_group": "g" }
                    ]
                }
            ]
        }"#).unwrap();
        let router = Router::from_config(&config);
        let now = Instant::now();

        router.select("m", now, 100).await.unwrap();
        let err = router.select("m", now, 100).await.unwrap_err();
        assert!(matches!(err, RouteError::Blocked { .. }));
    }

    #[tokio::test]
    async fn concurrent_selections_cannot_overshoot_shared_group() {
        let config: Config = laxjson::from_str(r#"{
            "listen_addr": "127.0.0.1:0",
            "quota_groups": {
                "g": { "requests": [ { "value": 5, "time": 60 } ], "tokens": [] }
            },
            "models": [
                {
                    "id": "ep1",
                    "base_url": "http://1",
                    "upstream_models": [ { "id": "m", "quota_group": "g" } ]
                },
                {
                    "id": "ep2",
                    "base_url": "http://2",
                    "upstream_models": [ { "id": "m", "quota_group": "g" } ]
                }
            ]
        }"#).unwrap();
        let router = std::sync::Arc::new(Router::from_config(&config));
        let now = Instant::now();

        let mut handles = Vec::new();
        for _ in 0..12 {
            let router = router.clone();
            handles.push(tokio::spawn(async move {
                router.select("m", now, 100).await.is_ok()
            }));
        }
        let mut ok_count = 0;
        for h in handles {
            if h.await.unwrap() {
                ok_count += 1;
            }
        }
        assert!(
            ok_count <= 5,
            "shared group overshot: {ok_count}/12 succeeded (limit 5)"
        );
    }

    #[tokio::test]
    async fn snapshot_restore_roundtrip_preserves_shared_group_state() {
        let config: Config = laxjson::from_str(r#"{
            "listen_addr": "127.0.0.1:0",
            "quota_groups": {
                "g": { "requests": [ { "value": 1, "time": 60 } ], "tokens": [] }
            },
            "models": [
                {
                    "id": "ep",
                    "base_url": "http://1",
                    "upstream_models": [
                        { "id": "m", "quota_group": "g" }
                    ]
                }
            ]
        }"#).unwrap();
        let router = Router::from_config(&config);
        let now = Instant::now();

        router.select("m", now, 100).await.unwrap();

        // Snapshot includes the group under its "group:<id>" key.
        let snaps = router.limiter_snapshot();
        assert!(
            snaps.iter().any(|(k, _)| k == "group:g"),
            "snapshot missing group key: {snaps:?}"
        );

        // A fresh router built from the same config restores the group window
        // and stays blocked until it clears.
        let restored = Router::from_config(&config);
        restored.restore_limiter_snapshots(&snaps);
        let err = restored.select("m", now, 100).await.unwrap_err();
        assert!(matches!(err, RouteError::Blocked { .. }));
    }


    #[test]
    fn retry_jitter_is_bounded_when_configured() {
        let cfg = test_model("m", "m", None, None);
        let config: Config = laxjson::from_str(r#"{
            "retry_jitter_secs": 5.0,
            "models": []
        }"#).unwrap();
        let router = Router::from_config(&config);
        let d = Arc::new(Deployment::new(
            &cfg,
            &cfg.upstream_models[0],
        ));
        let now = Instant::now();
        let until = router.cooldown_exp(
            &d,
            Duration::from_secs(10),
            2.0,
            Duration::from_secs(60),
            None,
            now,
        );
        let wait = until.saturating_duration_since(now).as_secs_f64();
        assert!(wait >= 10.0, "wait {wait} shorter than base");
        assert!(wait <= 15.0, "wait {wait} exceeds base + jitter");
    }

    #[test]
    fn retry_jitter_never_exceeds_cap() {
        let cfg = test_model("m", "m", None, None);
        let config: Config = laxjson::from_str(r#"{
            "retry_jitter_secs": 60.0,
            "models": []
        }"#).unwrap();
        let router = Router::from_config(&config);
        let d = Arc::new(Deployment::new(
            &cfg,
            &cfg.upstream_models[0],
        ));
        let now = Instant::now();
        let until = router.cooldown_exp(
            &d,
            Duration::from_secs(10),
            2.0,
            Duration::from_secs(12), // cap: 10s base + 2s slack
            None,
            now,
        );
        let wait = until.saturating_duration_since(now).as_secs_f64();
        assert!(wait <= 12.0, "wait {wait} exceeds cap");
    }

    #[test]
    fn retry_jitter_is_zero_by_default() {
        let cfg = test_model("m", "m", None, None);
        let config: Config = laxjson::from_str(r#"{
            "models": []
        }"#).unwrap();
        let router = Router::from_config(&config);
        let d = Arc::new(Deployment::new(
            &cfg,
            &cfg.upstream_models[0],
        ));
        let now = Instant::now();
        let until = router.cooldown_exp(
            &d,
            Duration::from_secs(10),
            2.0,
            Duration::from_secs(60),
            None,
            now,
        );
        let wait = until.saturating_duration_since(now).as_secs_f64();
        assert!((wait - 10.0).abs() < f64::EPSILON, "expected no jitter, got {wait}");
    }

    #[test]
    fn last_served_records_deployment_per_model() {
        let router = Router::new(&[
            test_model("m", "m", Some(10), None),
            test_model("n", "n", None, None),
        ]);
        assert!(router.last_served("m").is_none());

        let pool = router.pools.get("m").unwrap();
        router.record_served("m", &pool[0]);
        let key = router.last_served("m").unwrap();
        assert_eq!(key, pool[0].key);
    }

    /// Like [`test_model`] but with reasoning support set per the arguments.
    fn test_model_with_reasoning(id: &str, effort: Option<&str>, thinking: Option<bool>) -> ModelConfig {
        let mut m = test_model(id, id, None, None);
        m.upstream_models[0].reasoning_effort = effort.map(str::to_string);
        m.upstream_models[0].request_thinking = thinking;
        m
    }

    #[test]
    fn model_supports_reasoning_false_when_nothing_requests_it() {
        let router = Router::new(&[
            test_model_with_reasoning("m", None, None),
            test_model_with_reasoning("n", None, None),
        ]);
        assert!(!router.model_supports_reasoning(Some("m")));
        assert!(!router.model_supports_reasoning(Some("n")));
        assert!(!router.model_supports_reasoning(None));
    }

    #[test]
    fn model_supports_reasoning_true_for_configured_effort() {
        let router = Router::new(&[
            test_model_with_reasoning("m", Some("high"), None),
            test_model_with_reasoning("n", None, None),
        ]);
        assert!(router.model_supports_reasoning(Some("m")));
        assert!(!router.model_supports_reasoning(Some("n")));
        assert!(router.model_supports_reasoning(None));
    }

    #[test]
    fn model_supports_reasoning_true_for_request_thinking() {
        let router = Router::new(&[test_model_with_reasoning("m", None, Some(true))]);
        assert!(router.model_supports_reasoning(Some("m")));
        assert!(router.model_supports_reasoning(None));
    }

    #[test]
    fn model_supports_reasoning_unknown_model_false() {
        let router = Router::new(&[test_model_with_reasoning("m", Some("low"), None)]);
        assert!(!router.model_supports_reasoning(Some("missing")));
    }

    #[test]
    fn model_reasoning_efforts_model_overrides_provider() {
        let router = Router::new(&[test_model_with_effort_lists(
            "m",
            Some(vec!["low".into(), "medium".into()]),
            Some(vec!["high".into()]),
        )]);
        assert_eq!(router.model_reasoning_efforts(Some("m")), vec!["high"]);
    }

    #[test]
    fn model_reasoning_efforts_falls_back_to_provider_list() {
        let router = Router::new(&[test_model_with_effort_lists(
            "m",
            Some(vec!["low".into(), "medium".into()]),
            None,
        )]);
        assert_eq!(
            router.model_reasoning_efforts(Some("m")),
            vec!["low", "medium"]
        );
    }

    #[test]
    fn model_reasoning_efforts_defaults_when_unset() {
        let router = Router::new(&[test_model_with_effort_lists("m", None, None)]);
        assert_eq!(
            router.model_reasoning_efforts(Some("m")),
            vec!["none", "minimal", "low", "medium", "high", "xhigh"]
        );
    }

    #[test]
    fn model_reasoning_efforts_mix_returns_deterministic_union() {
        let router = Router::new(&[
            test_model_with_effort_lists(
                "m",
                None,
                Some(vec!["low".into(), "medium".into()]),
            ),
            test_model_with_effort_lists(
                "n",
                None,
                Some(vec!["high".into(), "low".into()]),
            ),
        ]);
        // Canonical order, deduped across pools.
        assert_eq!(
            router.model_reasoning_efforts(None),
            vec!["low", "medium", "high"]
        );
    }

    #[test]
    fn model_reasoning_efforts_unknown_model_is_empty() {
        let router = Router::new(&[test_model_with_effort_lists("m", None, None)]);
        assert!(router.model_reasoning_efforts(Some("missing")).is_empty());
    }

    /// Like [`test_model`] but with `reasoning_efforts` lists set per the
    /// arguments (provider-level and model-level).
    fn test_model_with_effort_lists(
        id: &str,
        provider_list: Option<Vec<String>>,
        model_list: Option<Vec<String>>,
    ) -> ModelConfig {
        let mut m = test_model(id, id, None, None);
        m.reasoning_efforts = provider_list;
        m.upstream_models[0].reasoning_efforts = model_list;
        m
    }
