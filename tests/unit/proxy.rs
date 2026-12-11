use {super::*, crate::router::cooldown_until};

#[test]
fn remaining_spacing_covers_only_additional_delay() {
    assert_eq!(
        remaining_spacing(Duration::from_secs(1), Duration::from_secs(2)),
        Duration::ZERO
    );
    assert_eq!(
        remaining_spacing(Duration::from_secs(3), Duration::from_secs(2)),
        Duration::from_secs(1)
    );
}

#[test]
fn retryable_status_reselects_only_transient_failures() {
    // Client-side 4xx mean the request itself was rejected; they must not
    // churn through every deployment.
    assert!(!retryable_status(400));
    assert!(!retryable_status(404));
    assert!(!retryable_status(422));
    // Transient provider-side failures are worth re-routing.
    assert!(retryable_status(408));
    assert!(retryable_status(429));
    assert!(retryable_status(500));
    assert!(retryable_status(503));
    // 2xx never enters the retry path.
    assert!(!retryable_status(200));
}

#[tokio::test]
async fn inflight_registry_aborts_tracked_tasks() {
    let registry = InflightSseRegistry::default();
    let task = tokio::spawn(std::future::pending::<()>());
    let handle = task.abort_handle();
    registry.register(handle.clone());
    assert_eq!(registry.abort_all(), 1);
    assert!(task.await.is_err(), "task should be aborted");
}

#[tokio::test]
async fn inflight_registry_unregister_stops_tracking() {
    let registry = InflightSseRegistry::default();
    let task = tokio::spawn(std::future::pending::<()>());
    let handle = task.abort_handle();
    registry.register(handle.clone());
    registry.unregister(&handle);
    assert_eq!(
        registry.abort_all(),
        0,
        "unregistered task must not be aborted"
    );
    handle.abort();
    let _ = task.await;
}

#[tokio::test]
async fn graceful_shutdown_aborts_idle_forwarder() {
    // A forwarder that never finishes on its own (idle upstream) must be
    // cancelled by the shutdown abort path.
    let registry = InflightSseRegistry::default();
    let release = Arc::new(tokio::sync::Notify::new());
    let task = tokio::spawn({
        let release = release.clone();
        async move {
            release.notified().await;
        }
    });
    registry.register(task.abort_handle());

    tokio::time::sleep(Duration::from_millis(10)).await;
    assert_eq!(registry.abort_all(), 1);
    let result = task.await;
    assert!(result.is_err(), "task should be aborted after grace period");
}

#[test]
fn should_sample_counter_modulo_is_exact() {
    assert!(!should_sample(0, 0, 0.0), "both disabled -> never sample");
    assert!(should_sample(0, 3, 0.0));
    assert!(!should_sample(1, 3, 0.0));
    assert!(!should_sample(2, 3, 0.0));
    assert!(should_sample(3, 3, 0.0));
    assert!(!should_sample(10, 3, 0.0));
    assert!(should_sample(30, 3, 0.0));
}

#[test]
fn should_sample_rate_is_bounded_deterministic_and_deferred_to_every_n() {
    for c in 0..64u64 {
        // Rate bounds: non-positive never, >=1 always.
        assert!(!should_sample(c, 0, 0.0));
        assert!(!should_sample(c, 0, -0.5));
        assert!(should_sample(c, 0, 1.0));
        assert!(should_sample(c, 0, 2.0));
        // Deterministic: same inputs, same decision.
        assert_eq!(should_sample(c, 0, 0.5), should_sample(c, 0, 0.5));
        // every_n takes precedence over a nonzero rate.
        assert_eq!(should_sample(c, 4, 1.0), c % 4 == 0);
    }
    // A 50% rate samples some but not all counters.
    let sampled: Vec<u64> = (0..64u64).filter(|&c| should_sample(c, 0, 0.5)).collect();
    assert!(!sampled.is_empty());
    assert!(sampled.len() < 64);
}

#[test]
fn hash_bytes_is_stable_and_sensitive() {
    assert_eq!(hash_bytes(b"abc"), hash_bytes(b"abc"));
    assert_ne!(hash_bytes(b"abc"), hash_bytes(b"abd"));
    assert_ne!(hash_bytes(b""), hash_bytes(b"a"));
    assert_eq!(hash_bytes(&[1, 2, 3]), hash_bytes(&[1, 2, 3]));
}

#[test]
fn sample_transcript_caps_and_flags_truncation() {
    let small = b"{\"model\":\"m\"}";
    let (t, truncated) = sample_transcript(small);
    assert!(!truncated);
    assert_eq!(t, small);

    let big = vec![b'x'; SAMPLE_TRANSCRIPT_CAP * 4];
    let (t, truncated) = sample_transcript(&big);
    assert!(truncated);
    assert!(t.len() <= SAMPLE_TRANSCRIPT_CAP);
    // Newest bytes survive (tail kept).
    assert_eq!(t, big[big.len() - t.len()..]);
}

#[test]
fn estimate_counts_prompt_and_reserve() {
    let body = json!({
        "model": "m",
        "messages": [{"role": "user", "content": "hello world"}],
        "max_tokens": 100
    });
    // 11 chars / 4 = 2, + reserve 100
    assert_eq!(estimate_tokens(&body), 102);
}

#[test]
fn estimate_conversation_tokens_excludes_system_and_developer() {
    let body = json!({
        "model": "m",
        "messages": [
            {"role": "system", "content": "x".repeat(4000)},
            {"role": "developer", "content": "x".repeat(4000)},
            {"role": "user", "content": "hello world"},
            {"role": "assistant", "content": "hi"}
        ],
        "max_tokens": 100
    });
    // Conversation only: (11 + 2) chars / 4 = 3, + reserve 100.
    assert_eq!(estimate_conversation_tokens(&body), 103);
    // Full estimate still counts the system/developer head: 8013 chars /
    // 4 = 2003, + reserve 100.
    assert_eq!(estimate_tokens(&body), 2103);
}

#[test]
fn estimate_defaults_reserve() {
    let body = json!({"model": "m", "messages": [{"role": "user", "content": "abcd"}]});
    assert_eq!(estimate_tokens(&body), 1 + 512);
}

#[test]
fn usage_tokens_sums_fields() {
    let payload = json!({"usage": {"prompt_tokens": 10, "completion_tokens": 20}});
    assert_eq!(usage_tokens(&payload), Some(30));
}

#[test]
fn usage_tokens_none_when_absent() {
    assert_eq!(usage_tokens(&json!({"id": "x"})), None);
}

#[test]
fn extract_error_message_handles_gemini_array_body() {
    assert_eq!(
        extract_error_message(&json!({"error": {"message": "boom"}})),
        Some("boom".to_string())
    );
    assert_eq!(
        extract_error_message(
            &json!([{"error": {"message": "Function call is missing a thought_signature"}}])
        ),
        Some("Function call is missing a thought_signature".to_string())
    );
    assert_eq!(extract_error_message(&json!([{"foo": 1}])), None);
}

#[test]
fn content_filter_detection_matches_standard_and_text_shapes() {
    // OpenAI-style: type + code set.
    assert!(is_content_filter_error(&json!({
        "error": {
            "message": "I'm sorry, but I can't help with this.",
            "type": "content_filter_error",
            "param": null,
            "code": "content_filter",
        }
    })));
    // Text-only refusal (provider omits type/code).
    assert!(is_content_filter_error(&json!({
        "error": {"message": "this involves potentially dangerous or harmful content"}
    })));
    // Generic errors are not content-filter refusals.
    assert!(!is_content_filter_error(&json!({
        "error": {"message": "quota exceeded", "type": "rate_limit_error"}
    })));
    assert!(!is_content_filter_error(&json!({"id": "x"})));
}

#[test]
fn parse_usage_from_sse_finds_usage() {
    let sse = "data: {\"choices\":[]}\n\ndata: \
               {\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":7}}\n\n";
    assert_eq!(parse_usage_from_sse(sse), Some(12));
}

#[test]
fn parse_usage_from_sse_none_when_absent() {
    assert_eq!(parse_usage_from_sse("data: {\"choices\":[]}\n\n"), None);
}

#[test]
fn chat_request_validation_accepts_valid_bodies() {
    let valid = json!({
        "model": "gemini-3.5-flash-lite",
        "messages": [
            {"role": "system", "content": "be brief"},
            {"role": "user", "content": [{"type": "text", "text": "hi"}]},
            {"role": "assistant", "content": null,
             "tool_calls": [{"id": "call_1", "type": "function",
                             "function": {"name": "get_weather", "arguments": "{}"}}]},
            {"role": "tool", "content": "sunny", "tool_call_id": "call_1"}
        ],
        "stream": true,
        "tools": [{"type": "function", "function": {"name": "get_weather",
                    "description": "w", "parameters": {}}}],
        "tool_choice": "auto",
        "temperature": 0.7,
        "max_tokens": 512,
        "stop": ["\n\n"],
        "response_format": {"type": "json_object"},
        "stream_options": {"include_usage": true}
    });
    assert_eq!(validate_chat_request(&valid, true), Ok(()));

    let minimal = json!({"messages": [{"role": "user", "content": "hi"}]});
    assert_eq!(validate_chat_request(&minimal, true), Ok(()));
}

#[test]
fn chat_request_validation_rejects_invalid_bodies() {
    let cases = [
        (json!([1, 2]), "request body must be a JSON object"),
        (
            json!({"model": 5, "messages": [{"role": "user", "content": "x"}]}),
            "'model' must be a non-empty string",
        ),
        (
            json!({"messages": []}),
            "'messages' must be a non-empty array",
        ),
        (json!({}), "missing required field 'messages'"),
        (
            json!({"messages": [{"role": "system", "content": "x"},
                                 {"role": "klingon", "content": "x"}]}),
            "role 'klingon' is not allowed",
        ),
        (
            json!({"messages": [{"role": "user", "content": 3}]}),
            "must be a string, array, or null",
        ),
        (
            json!({"messages": [{"role": "user", "content": "x"}], "stream": "yes"}),
            "'stream' must be a boolean",
        ),
        (
            json!({"messages": [{"role": "user", "content": "x"}],
                    "tools": [{"type": "web_search"}]}),
            "tools[0].type must be \"function\"",
        ),
        (
            json!({"messages": [{"role": "user", "content": "x"}],
                    "tools": [{"type": "function", "function": {}}]}),
            "tools[0].function.name must be a non-empty string",
        ),
        (
            json!({"messages": [{"role": "user", "content": "x"}],
                    "tool_choice": {"function": {}}}),
            "'tool_choice' function must have a non-empty name",
        ),
        (
            json!({"messages": [{"role": "user", "content": "x"}],
                    "max_tokens": "lots"}),
            "'max_tokens' must be a number",
        ),
        (
            json!({"messages": [{"role": "user", "content": "x"}],
                    "stop": [1, 2]}),
            "'stop' must be a string or an array of strings",
        ),
    ];
    for (body, expected) in cases {
        let err = validate_chat_request(&body, true).unwrap_err();
        assert!(
            err.contains(expected),
            "body {body}: got '{err}', expected '{expected}'"
        );
    }
}

#[test]
fn chat_request_validation_non_strict_ignores_optional_field_errors() {
    // Malformed optional fields are tolerated in non-strict mode.
    let with_bad_optional = json!({
        "messages": [{"role": "user", "content": "x"}],
        "stream": "yes",
        "tool_choice": {"function": {}},
        "max_tokens": "lots",
        "stop": [1, 2],
    });
    assert_eq!(validate_chat_request(&with_bad_optional, false), Ok(()));

    // Required-field errors are still enforced.
    let err = validate_chat_request(&json!({}), false).unwrap_err();
    assert!(
        err.contains("missing required field 'messages'"),
        "got {err}"
    );
    let err = validate_chat_request(&json!([1, 2]), false).unwrap_err();
    assert!(
        err.contains("request body must be a JSON object"),
        "got {err}"
    );
}

#[test]
fn has_tool_calls_detects_tools_and_calls() {
    assert!(has_tool_calls(&json!({
        "model": "m",
        "tools": [{"type": "function", "function": {"name": "bash"}}]
    })));
    assert!(has_tool_calls(&json!({
        "model": "m",
        "messages": [
            {"role": "assistant", "tool_calls": [
                {"id": "call_1", "type": "function", "function": {"name": "bash"}}
            ]},
            {"role": "tool", "tool_call_id": "call_1", "content": "ok"}
        ]
    })));
    assert!(!has_tool_calls(&json!({
        "model": "m",
        "messages": [{"role": "user", "content": "hi"}]
    })));
}

#[test]
fn missing_echo_signatures_detects_unrepairable_calls() {
    let empty = HashMap::new();
    // Fresh tool request (no echoes) -> repairable/none needed.
    assert!(!missing_echo_signatures(
        &json!({
            "model": "m",
            "tools": [{"type": "function", "function": {"name": "bash"}}],
            "messages": [{"role": "user", "content": "hi"}]
        }),
        &empty
    ));
    // Echo with a stored signature -> repairable.
    let sigs = HashMap::from([("call_1".to_string(), "ts-1".to_string())]);
    assert!(!missing_echo_signatures(
        &json!({
            "messages": [
                {"role": "assistant", "tool_calls": [
                    {"id": "call_1", "type": "function",
                     "function": {"name": "bash", "arguments": "{}"}}
                ]}
            ]
        }),
        &sigs
    ));
    // Echo with an inline (client-supplied) signature -> NOT trusted:
    // unrepairable when not stored.
    assert!(missing_echo_signatures(
        &json!({
            "messages": [
                {"role": "assistant", "tool_calls": [
                    {"id": "call_2", "type": "function",
                     "function": {"name": "bash", "arguments": "{}",
                                  "thought_signature": "inline"}}
                ]}
            ]
        }),
        &empty
    ));
    // Echo missing both stored and inline -> unrepairable.
    assert!(missing_echo_signatures(
        &json!({
            "messages": [
                {"role": "assistant", "tool_calls": [
                    {"id": "call_9", "type": "function",
                     "function": {"name": "bash", "arguments": "{}"}}
                ]},
                {"role": "tool", "tool_call_id": "call_9", "content": "ok"}
            ]
        }),
        &empty
    ));
}

#[test]
fn inject_thought_signatures_patches_echoed_calls() {
    let mut body = json!({
        "model": "m",
        "messages": [
            {"role": "assistant", "tool_calls": [
                {"id": "call_1", "type": "function",
                 "function": {"name": "bash", "arguments": "{}"}},
                {"id": "call_2", "type": "function",
                 "function": {"name": "ls", "arguments": "{}",
                              "thought_signature": "already"}},
                {"id": "call_3", "type": "function",
                 "function": {"name": "curl", "arguments": "{}"}}
            ]}
        ]
    });
    let sigs = HashMap::from([("call_1".to_string(), "sig-1".to_string())]);
    let (stored, fallback) = inject_thought_signatures(&mut body, &sigs, Some("fb-sig"), true);
    // call_1 patched from stored sig; call_2 (inline) and call_3 patched
    // from fallback.
    assert_eq!(stored, 1);
    assert_eq!(fallback, 2);
    let calls = body["messages"][0]["tool_calls"].as_array().unwrap();
    assert_eq!(calls[0]["function"]["thought_signature"], "sig-1");
    assert_eq!(calls[0]["thought_signature"], "sig-1");
    // Stored signature also lands in the `extra_content.google` nesting
    // that Gemini itself uses for responses.
    assert_eq!(
        calls[0]["extra_content"]["google"]["thought_signature"],
        "sig-1"
    );
    // Inline (client-supplied) signatures are overwritten: call_2 has no
    // stored signature, so it falls back to the fallback value.
    assert_eq!(calls[1]["function"]["thought_signature"], "fb-sig");
    assert_eq!(calls[1]["thought_signature"], "fb-sig");
    // Unknown id with no fallback -> untouched; with fallback -> patched.
    assert_eq!(calls[2]["function"]["thought_signature"], "fb-sig");
    assert_eq!(calls[2]["thought_signature"], "fb-sig");
}

#[test]
fn thought_signature_injection_can_be_disabled_for_a_model() {
    let mut body = json!({
        "messages": [{
            "role": "assistant",
            "tool_calls": [{
                "id": "call_1",
                "type": "function",
                "function": {"name": "bash", "arguments": "{}"}
            }]
        }]
    });
    let original = body.clone();
    let signatures = HashMap::from([("call_1".to_string(), "gemini-signature".to_string())]);

    let (stored, fallback) = inject_thought_signatures(
        &mut body,
        &signatures,
        Some("fallback"),
        false,
    );

    assert_eq!((stored, fallback), (0, 0));
    assert_eq!(body, original);
}

#[test]
fn inject_thought_signatures_patches_content_function_call_parts() {
    // Some clients express tool calls as `content` array parts typed
    // `function_call` instead of `tool_calls`; these must be patched too,
    // otherwise Gemini still 400s on a call it sees but we never touched.
    let mut body = json!({
        "model": "m",
        "messages": [
            {"role": "assistant", "content": [
                {"type": "text", "text": "let me check"},
                {"type": "function_call", "id": "call_1",
                 "function": {"name": "bash", "arguments": "{}"}},
                {"type": "function_call", "id": "call_x",
                 "function": {"name": "view", "arguments": "{}"}}
            ]}
        ]
    });
    let sigs = HashMap::from([("call_1".to_string(), "sig-1".to_string())]);
    let (stored, fallback) = inject_thought_signatures(&mut body, &sigs, Some("fb"), true);
    assert_eq!(stored, 1);
    assert_eq!(fallback, 1);
    let parts = body["messages"][0]["content"].as_array().unwrap();
    assert_eq!(parts[1]["function"]["thought_signature"], "sig-1");
    assert_eq!(parts[2]["function"]["thought_signature"], "fb");
}

#[test]
fn inject_thought_signatures_matches_by_function_name() {
    // Client rewrote the call id; only the function name matches a stored
    // signature.
    let mut body = json!({
        "model": "m",
        "messages": [
            {"role": "assistant", "tool_calls": [
                {"id": "client_xyz", "type": "function",
                 "function": {"name": "bash", "arguments": "{}"}}
            ]}
        ]
    });
    let sigs = HashMap::from([
        ("call_1".to_string(), "sig-by-id".to_string()),
        ("fn:bash".to_string(), "sig-by-name".to_string()),
    ]);
    let (stored, fallback) = inject_thought_signatures(&mut body, &sigs, Some("fb"), true);
    assert_eq!(stored, 1);
    assert_eq!(fallback, 0);
    assert_eq!(
        body["messages"][0]["tool_calls"][0]["function"]["thought_signature"],
        "sig-by-name"
    );
}

#[test]
fn inject_thought_signatures_no_fallback_leaves_unknown_untouched() {
    let mut body = json!({
        "model": "m",
        "messages": [
            {"role": "assistant", "tool_calls": [
                {"id": "call_9", "type": "function",
                 "function": {"name": "bash", "arguments": "{}"}}
            ]}
        ]
    });
    let sigs = HashMap::new();
    let (stored, fallback) = inject_thought_signatures(&mut body, &sigs, None, true);
    assert_eq!((stored, fallback), (0, 0));
    assert!(
        body["messages"][0]["tool_calls"][0]
            .get("thought_signature")
            .is_none()
    );
}

#[test]
fn parse_thought_signatures_from_sse_pairs_id_and_signature() {
    // id before the signature.
    let sse = "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"id\":\"call_x\",\"function\":{\"\
               name\":\"bash\",\"thought_signature\":\"ts-abc\"}}]}}]}\n\n";
    let found = parse_thought_signatures_from_sse(sse);
    assert_eq!(
        found,
        vec![(
            "call_x".to_string(),
            Some("bash".to_string()),
            "ts-abc".to_string()
        )]
    );

    // Gemini shape: signature before the id in the same delta object.
    let gemini = "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\",\"tool_calls\":[{\"\
                  extra_content\":{\"google\":{\"thought_signature\":\"ts-g\"}},\"function\":{\"\
                  name\":\"bash\"},\"id\":\"call_y\",\"index\":0,\"type\":\"function\"}]}}]}\n\n";
    let found = parse_thought_signatures_from_sse(gemini);
    assert_eq!(
        found,
        vec![(
            "call_y".to_string(),
            Some("bash".to_string()),
            "ts-g".to_string()
        )]
    );
}

fn deployment_with_effort(effort: Option<&str>) -> Deployment {
    deployment_with_options(effort, false)
}

fn deployment_with_options(effort: Option<&str>, request_thinking: bool) -> Deployment {
    let model = crate::config::UpstreamModel {
        id:                         "m".to_string(),
        quota_group:                None,
        upstream_model:             None,
        tool_calling:               None,
        rpm_limit:                  None,
        tpm_limit:                  None,
        rpd_limit:                  None,
        tpd_limit:                  None,
        request_limits:             vec![],
        token_limits:               vec![],
        request_thinking:           Some(request_thinking),
        spacing_ratio:              None,
        sleep_between_calls_secs:   None,
        reasoning_effort:           effort.map(str::to_string),
        reasoning_efforts:          None,
        inject_thought_signatures: true,
        fallback_thought_signature: None,
        context_window_tokens:      None,
        compaction_only:            false,
        extra:                      HashMap::new(),
    };
    let endpoint = crate::config::ModelConfig {
        id:              "e".to_string(),
        base_url:        "http://127.0.0.1:9/v1".to_string(),
        api_key:         None,
        reasoning_efforts: None,
        upstream_models: vec![model.clone()],
        extra:           HashMap::new(),
    };
    Deployment::new(&endpoint, &model)
}

#[test]
fn apply_effort_level_injects_reasoning_effort() {
    let deployment = deployment_with_effort(Some("high"));
    let mut body = json!({"model": "m", "messages": []});
    assert!(apply_effort_level(&mut body, &deployment));
    assert_eq!(body["reasoning_effort"], "high");
}

#[test]
fn apply_effort_level_without_config_injects_nothing() {
    let deployment = deployment_with_effort(None);
    let mut body = json!({"model": "m", "messages": []});
    assert!(!apply_effort_level(&mut body, &deployment));
    assert!(body.get("reasoning_effort").is_none());
}

#[test]
fn client_thinking_param_wins_over_config() {
    let deployment = deployment_with_effort(Some("high"));
    let mut body =
        json!({"model": "m", "messages": [], "thinkingConfig": {"thinkingLevel": "LOW"}});
    assert!(!apply_effort_level(&mut body, &deployment));
    assert_eq!(body["thinkingConfig"]["thinkingLevel"], "LOW");
}

#[test]
fn client_reasoning_effort_wins_over_config() {
    let deployment = deployment_with_effort(Some("high"));
    let mut body = json!({"model": "m", "messages": [], "reasoning_effort": "low"});
    assert!(!apply_effort_level(&mut body, &deployment));
    assert_eq!(body["reasoning_effort"], "low");
}

#[test]
fn client_internal_reasoning_wins_over_config() {
    let deployment = deployment_with_effort(Some("high"));
    let mut body = json!({"model": "m", "messages": [], "internal_reasoning": true});
    assert!(!apply_effort_level(&mut body, &deployment));
    assert!(body.get("reasoning_effort").is_none());
}

#[test]
fn request_thinking_injects_default_effort_when_none_configured() {
    let deployment = deployment_with_options(None, true);
    let mut body = json!({"model": "m", "messages": []});
    assert!(apply_effort_level(&mut body, &deployment));
    assert_eq!(body["reasoning_effort"], "medium");
}

#[test]
fn request_thinking_uses_configured_effort_when_present() {
    let deployment = deployment_with_options(Some("high"), true);
    let mut body = json!({"model": "m", "messages": []});
    assert!(apply_effort_level(&mut body, &deployment));
    assert_eq!(body["reasoning_effort"], "high");
}

#[test]
fn request_thinking_respects_client_thinking_param() {
    let deployment = deployment_with_options(None, true);
    let mut body = json!({"model": "m", "messages": [], "reasoning_effort": "low"});
    assert!(!apply_effort_level(&mut body, &deployment));
    assert_eq!(body["reasoning_effort"], "low");
}

#[test]
fn limit_reset_time_parses_integer_retry_after() {
    let mut headers = header::HeaderMap::new();
    headers.insert("retry-after", HeaderValue::from_static("90"));
    let (d, src, scheme) = limit_reset_time(&headers, None).unwrap();
    assert_eq!(d.as_secs(), 90);
    assert_eq!(src, "retry-after");
    assert_eq!(scheme, "delta-seconds");
}

#[test]
fn limit_reset_time_parses_fractional_retry_after() {
    let mut headers = header::HeaderMap::new();
    headers.insert("retry-after", HeaderValue::from_static("1.5"));
    let (d, src, scheme) = limit_reset_time(&headers, None).unwrap();
    assert_eq!(src, "retry-after");
    assert_eq!(scheme, "fractional-seconds");
    assert!((d.as_secs_f64() - 1.5).abs() < 1e-6);
}

#[test]
fn limit_reset_time_parses_http_date_retry_after() {
    let future = std::time::SystemTime::now() + Duration::from_secs(3600);
    let date = httpdate::fmt_http_date(future);
    let mut headers = header::HeaderMap::new();
    headers.insert("retry-after", HeaderValue::from_str(&date).unwrap());
    let (d, src, scheme) = limit_reset_time(&headers, None).unwrap();
    assert_eq!(src, "retry-after");
    assert_eq!(scheme, "http-date");
    assert!((3595..3605).contains(&d.as_secs()));
}

#[test]
fn limit_reset_time_parses_epoch_seconds_header_reset() {
    let future_epoch = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 120;
    let mut headers = header::HeaderMap::new();
    headers.insert(
        "x-ratelimit-reset",
        HeaderValue::from_str(&future_epoch.to_string()).unwrap(),
    );
    let (d, src, scheme) = limit_reset_time(&headers, None).unwrap();
    assert_eq!(src, "header-reset");
    assert_eq!(scheme, "epoch-seconds");
    assert!((115..125).contains(&d.as_secs()));
}

#[test]
fn limit_reset_time_parses_epoch_millis_header_reset() {
    // Providers disagree on units: epoch milliseconds (as OpenRouter sends)
    // must decode to a sane duration, not ~57k years.
    let future_epoch_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis()
        + 120_000;
    let mut headers = header::HeaderMap::new();
    headers.insert(
        "x-ratelimit-reset",
        HeaderValue::from_str(&future_epoch_ms.to_string()).unwrap(),
    );
    let (d, src, scheme) = limit_reset_time(&headers, None).unwrap();
    assert_eq!(src, "header-reset");
    assert_eq!(scheme, "epoch-millis");
    assert!((115..125).contains(&d.as_secs()));
}

#[test]
fn normalize_reset_parses_delta_seconds() {
    let (d, scheme) = normalize_reset(300).unwrap();
    assert_eq!(d.as_secs(), 300);
    assert_eq!(scheme, "delta-seconds");
}

#[test]
fn normalize_reset_parses_delta_millis() {
    // 3,000,000 ms = 3000 s is above the delta-seconds plausibility
    // window (7 days), so only the delta-millis interpretation survives.
    let (d, scheme) = normalize_reset(3_000_000).unwrap();
    assert_eq!(d.as_secs(), 3000);
    assert_eq!(scheme, "delta-millis");
}

#[test]
fn normalize_reset_parses_epoch_seconds() {
    let now_s = unix_now_secs();
    let (d, scheme) = normalize_reset(now_s + 120).unwrap();
    assert_eq!(d.as_secs(), 120);
    assert_eq!(scheme, "epoch-seconds");
}

#[test]
fn normalize_reset_parses_epoch_millis() {
    let now_s = unix_now_secs();
    let (d, scheme) = normalize_reset((now_s + 120) * 1000).unwrap();
    assert_eq!(d.as_secs(), 120);
    assert_eq!(scheme, "epoch-millis");
}

#[test]
fn normalize_reset_rejects_past_or_absurd_values() {
    let now_s = unix_now_secs();
    // Epoch in the past.
    assert!(normalize_reset(now_s - 10).is_none());
    // Epoch milliseconds in the past.
    assert!(normalize_reset((now_s - 10) * 1000).is_none());
    // Beyond every plausibility window (delta-ms included).
    assert!(normalize_reset(MAX_PLAUSIBLE_RESET_SECS * 1000 + 1).is_none());
    assert!(normalize_reset(u64::MAX).is_none());
}

#[test]
fn limit_reset_time_parses_body_reset_field() {
    let body = json!({"error": {"message": "quota", "retry_after": 300}});
    let headers = header::HeaderMap::new();
    let (d, src, scheme) = limit_reset_time(&headers, Some(&body)).unwrap();
    assert_eq!(d.as_secs(), 300);
    assert_eq!(src, "body-reset");
    assert_eq!(scheme, "delta-seconds");
}

#[test]
fn limit_reset_time_none_when_nothing_parseable() {
    assert!(limit_reset_time(&header::HeaderMap::new(), None).is_none());
    let mut headers = header::HeaderMap::new();
    headers.insert("retry-after", HeaderValue::from_static("not-a-date"));
    assert!(limit_reset_time(&headers, None).is_none());
}

#[test]
fn limit_reset_time_rejects_nonfinite_or_negative_retry_after() {
    for value in ["nan", "-5", "inf", "-inf"] {
        let mut headers = header::HeaderMap::new();
        headers.insert("retry-after", HeaderValue::from_static(value));
        assert!(
            limit_reset_time(&headers, None).is_none(),
            "expected None for Retry-After = {value}"
        );
    }
}

#[test]
fn error_response_with_retry_sets_ceiled_header() {
    // 1.9s must ceil to "2" so clients do not retry before clear.
    let resp = error_response_with_retry(
        StatusCode::TOO_MANY_REQUESTS,
        "blocked",
        Some(Duration::from_millis(1900)),
    );
    assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(resp.headers().get("Retry-After").unwrap(), "2");

    // Whole seconds pass through unchanged.
    let resp = error_response_with_retry(
        StatusCode::TOO_MANY_REQUESTS,
        "blocked",
        Some(Duration::from_secs(5)),
    );
    assert_eq!(resp.headers().get("Retry-After").unwrap(), "5");
}

#[test]
fn error_response_with_retry_omits_header_when_none() {
    let resp = error_response_with_retry(StatusCode::TOO_MANY_REQUESTS, "blocked", None);
    assert!(resp.headers().get("Retry-After").is_none());
}

#[test]
fn blocked_sleep_short_window_within_cap_is_unchanged() {
    let now = Instant::now();
    let retry_at = now + Duration::from_secs(10);
    let (sleep, probed) = blocked_sleep(
        retry_at,
        now,
        Duration::from_secs(300),
        false,
        Duration::from_secs(300),
    );
    assert_eq!(sleep, Duration::from_secs(10));
    assert!(!probed);
}

#[test]
fn blocked_sleep_long_window_probe_is_capped_and_flagged() {
    let now = Instant::now();
    let retry_at = now + Duration::from_secs(86400);
    let (sleep, probed) = blocked_sleep(
        retry_at,
        now,
        Duration::from_secs(300),
        true,
        Duration::from_secs(60),
    );
    assert_eq!(sleep, Duration::from_secs(60));
    assert!(probed);
}

#[test]
fn blocked_sleep_non_probe_caps_at_cap() {
    let now = Instant::now();
    let retry_at = now + Duration::from_secs(86400);
    let (sleep, probed) = blocked_sleep(
        retry_at,
        now,
        Duration::from_secs(300),
        false,
        Duration::from_secs(60),
    );
    assert_eq!(sleep, Duration::from_secs(300));
    assert!(!probed);
}

#[test]
fn blocked_sleep_past_retry_at_is_zero() {
    let now = Instant::now();
    let retry_at = now - Duration::from_secs(5);
    let (sleep, probed) = blocked_sleep(
        retry_at,
        now,
        Duration::from_secs(300),
        true,
        Duration::from_secs(60),
    );
    assert_eq!(sleep, Duration::ZERO);
    assert!(!probed);
}

#[test]
fn cooldown_until_floors_at_base_and_caps_at_max_wait() {
    let max_wait = Duration::from_secs(300);
    let now = Instant::now();

    // Parsed sooner than the base -> base wins (floor).
    let parsed = now + Duration::from_secs(1);
    let eff = cooldown_until(Duration::from_secs(30), Some(parsed), max_wait, now);
    assert!(eff >= now + Duration::from_secs(30));

    // Parsed far out -> honored but capped at max_wait.
    let parsed = now + Duration::from_secs(86400);
    let eff = cooldown_until(Duration::from_secs(30), Some(parsed), max_wait, now);
    let slack = Duration::from_millis(50);
    assert!(eff <= now + max_wait + slack);
    assert!(eff > now + Duration::from_secs(290));

    // No parsed value -> base only.
    let eff = cooldown_until(Duration::from_secs(30), None, max_wait, now);
    assert!(eff >= now + Duration::from_secs(30));
}

#[test]
fn capped_tail_keeps_only_newest_bytes() {
    let mut buf = Vec::new();
    for i in 0..10u8 {
        push_capped_tail(&mut buf, &[i; 100], 256);
    }
    assert_eq!(buf.len(), 256);
    assert_eq!(*buf.first().unwrap(), 7); // oldest surviving chunk
    assert_eq!(*buf.last().unwrap(), 9);
}

#[test]
fn full_capture_no_truncation_within_cap() {
    let mut buf = Vec::new();
    let mut truncated = false;
    truncated |= push_full_capture(&mut buf, b"ab", 8);
    truncated |= push_full_capture(&mut buf, b"cdef", 8);
    assert!(!truncated);
    assert_eq!(buf, b"abcdef");
}

#[test]
fn full_capture_stops_at_cap_and_flags_truncation() {
    let cap = 250usize;
    let mut buf = Vec::new();
    let mut truncated = false;
    for i in 0..5u8 {
        truncated |= push_full_capture(&mut buf, &[i; 100], cap);
    }
    assert_eq!(buf.len(), cap);
    assert!(truncated);
    assert_eq!(*buf.first().unwrap(), 0);
    assert_eq!(*buf.last().unwrap(), 2);
}

#[test]
fn remove_none_reasoning_strips_only_when_enabled_and_string_none() {
    // Enabled + `reasoning: "none"` removes the field, leaves the rest.
    let mut body = json!({ "model": "m", "reasoning": "none", "messages": [] });
    assert!(maybe_remove_none_reasoning(&mut body, true));
    assert_eq!(body.get("reasoning"), None);
    assert_eq!(body["model"], "m");

    // Disabled: body is untouched.
    let mut body = json!({ "reasoning": "none" });
    assert!(!maybe_remove_none_reasoning(&mut body, false));
    assert_eq!(body["reasoning"], "none");

    // Other reasoning values are left alone.
    let mut body = json!({ "reasoning": "high" });
    assert!(!maybe_remove_none_reasoning(&mut body, true));
    assert_eq!(body["reasoning"], "high");

    // Missing key is a no-op.
    let mut body = json!({ "model": "m" });
    assert!(!maybe_remove_none_reasoning(&mut body, true));
}

#[test]
fn steering_disabled_never_steers_even_when_unrepairable() {
    // `enable_tool_steering: false` (effect test): an unrepairable tool echo
    // with no fallback must NOT be steered, so `only_capable` stays false.
    let body = json!({
        "messages": [
            {"role": "assistant", "tool_calls": [
                {"id": "call_1", "type": "function",
                 "function": {"name": "bash", "arguments": "{}"}}
            ]},
            {"role": "tool", "tool_call_id": "call_1", "content": "ok"}
        ]
    });
    assert!(!should_steer_only_capable(
        false,
        &body,
        &HashMap::new(),
        false
    ));
}

#[test]
fn steering_enabled_steers_unrepairable_without_fallback() {
    let body = json!({
        "messages": [
            {"role": "assistant", "tool_calls": [
                {"id": "call_1", "type": "function",
                 "function": {"name": "bash", "arguments": "{}"}}
            ]},
            {"role": "tool", "tool_call_id": "call_1", "content": "ok"}
        ]
    });
    assert!(should_steer_only_capable(
        true,
        &body,
        &HashMap::new(),
        false
    ));
}

#[test]
fn steering_enabled_does_not_steer_when_fallback_exists() {
    let body = json!({
        "messages": [
            {"role": "assistant", "tool_calls": [
                {"id": "call_1", "type": "function",
                 "function": {"name": "bash", "arguments": "{}"}}
            ]}
        ]
    });
    assert!(!should_steer_only_capable(
        true,
        &body,
        &HashMap::new(),
        true
    ));
}

#[test]
fn steering_enabled_does_not_steer_when_signature_stored() {
    let sigs = HashMap::from([("call_1".to_string(), "ts-1".to_string())]);
    let body = json!({
        "messages": [
            {"role": "assistant", "tool_calls": [
                {"id": "call_1", "type": "function",
                 "function": {"name": "bash", "arguments": "{}"}}
            ]}
        ]
    });
    assert!(!should_steer_only_capable(true, &body, &sigs, false));
}

#[test]
fn steering_enabled_does_not_steer_without_tool_calls() {
    let body = json!({
        "messages": [{"role": "user", "content": "hi"}]
    });
    assert!(!should_steer_only_capable(
        true,
        &body,
        &HashMap::new(),
        false
    ));
}
