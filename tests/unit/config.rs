use super::*;

fn parse(text: &str) -> Config { laxjson::from_str(text).unwrap() }

#[test]
fn parses_extra_fonts_list() {
    let config: Config = parse(
        r#"{
                "extra_fonts": ["/usr/share/fonts/a.ttf", "relative/b.ttf"],
                "models": [
                    {
                        "id": "ep",
                        "base_url": "https://example.com/v1",
                        "upstream_models": [
                            {
                                "id": "m",
                            },
                        ],
                    },
                ],
            }"#,
    );
    assert_eq!(
        config.extra_fonts,
        vec!["/usr/share/fonts/a.ttf", "relative/b.ttf"]
    );
}

#[test]
fn parses_font_dir() {
    let config: Config = parse(
        r#"{
                "font_dir": "/usr/share/fonts",
                "models": [],
            }"#,
    );
    assert_eq!(config.font_dir.as_deref(), Some("/usr/share/fonts"));
}

#[test]
fn font_dir_defaults_to_none() {
    let config: Config = parse(r#"{"models": []}"#);
    assert_eq!(config.font_dir, None);
}

#[test]
fn load_accepts_comments_and_trailing_commas() {
    let config: Config = parse(
        r#"{
                // top-level comment
                "listen_addr": "127.0.0.1:0",
                "max_wait_secs": 300, // trailing comment
                "upstream_timeout_secs": 45,
                "models": [
                    {
                        "id": "ep",
                        "base_url": "https://example.com/v1",
                        "upstream_models": [
                            {
                                "id": "m",
                                "rpm_limit": 5, /* block comment */
                                "tpm_limit": 1000,
                                "context_window_tokens": 8192,
                                "compaction_only": false,
                            },
                        ],
                    },
                ],
            }"#,
    );
    assert_eq!(config.models.len(), 1);
    assert_eq!(config.models[0].upstream_models.len(), 1);
    assert_eq!(config.models[0].upstream_models[0].rpm_limit, Some(5));
}

#[test]
fn keeps_slashes_inside_strings() {
    let config: Config = parse(
        r#"{
                "listen_addr": "127.0.0.1:0",
                "models": [
                    {
                        "id": "ep",
                        "base_url": "https://example.com/v1//x",
                        "upstream_models": [ { "id": "m" } ],
                    },
                ],
            }"#,
    );
    assert_eq!(config.models[0].base_url, "https://example.com/v1//x");
}

#[test]
fn zero_value_limits_are_disabled() {
    let model = UpstreamModel {
        id:                         "m".into(),
        quota_group:                None,
        upstream_model:             None,
        tool_calling:               Some(true),
        rpm_limit:                  Some(5),
        tpm_limit:                  Some(1000),
        rpd_limit:                  Some(0),
        tpd_limit:                  Some(0),
        request_limits:             vec![RateLimit {
            value: 0,
            time:  1.0,
        }],
        token_limits:               vec![RateLimit {
            value: 0,
            time:  1.0,
        }],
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
    };
    let limits = model.limits();
    assert_eq!(limits.requests.len(), 1); // rpm only
    assert_eq!(limits.requests[0].value, 5);
    assert_eq!(limits.tokens.len(), 1); // tpm only
    assert_eq!(limits.tokens[0].value, 1000);
}

#[test]
fn parses_quota_groups_and_model_group_reference() {
    let config: Config = parse(
        r#"{
                "listen_addr": "127.0.0.1:0",
                "quota_groups": {
                    "mistral": {
                        "requests": [ { "value": 100, "time": 60 } ],
                        "tokens": [ { "value": 100000, "time": 60 } ],
                    },
                },
                "models": [
                    {
                        "id": "ep",
                        "base_url": "https://example.com/v1",
                        "upstream_models": [
                            { "id": "m", "quota_group": "mistral" },
                        ],
                    },
                ],
            }"#,
    );
    let group = config.quota_groups.get("mistral").unwrap();
    assert_eq!(group.requests[0].value, 100);
    assert_eq!(group.requests[0].time, 60.0);
    assert_eq!(group.tokens[0].value, 100000);
    assert_eq!(
        config.models[0].upstream_models[0].quota_group.as_deref(),
        Some("mistral")
    );
}

#[test]
fn validate_rejects_model_referencing_undefined_quota_group() {
    let config = parse(
        r#"{
                "listen_addr": "127.0.0.1:0",
                "models": [
                    {
                        "id": "ep",
                        "base_url": "https://example.com/v1",
                        "upstream_models": [
                            { "id": "m", "quota_group": "missing" },
                        ],
                    },
                ],
            }"#,
    );
    let err = config.validate().unwrap_err().to_string();
    assert!(err.contains("quota_group"), "got {err}");
}

#[test]
fn validate_accepts_defined_quota_group_and_rejects_zero_value_group_limits() {
    let ok = parse(
        r#"{
                "listen_addr": "127.0.0.1:0",
                "quota_groups": {
                    "group-a": { "requests": [ { "value": 5, "time": 60 } ], "tokens": [] },
                },
                "models": [
                    {
                        "id": "ep",
                        "base_url": "https://example.com/v1",
                        "upstream_models": [
                            { "id": "m", "quota_group": "group-a" },
                        ],
                    },
                ],
            }"#,
    );
    ok.validate().unwrap();

    let zero = parse(
        r#"{
                "listen_addr": "127.0.0.1:0",
                "quota_groups": {
                    "group-a": { "requests": [ { "value": 0, "time": 60 } ], "tokens": [] },
                },
                "models": [
                    {
                        "id": "ep",
                        "base_url": "https://example.com/v1",
                        "upstream_models": [
                            { "id": "m", "quota_group": "group-a" },
                        ],
                    },
                ],
            }"#,
    );
    let err = zero.validate().unwrap_err().to_string();
    assert!(
        err.contains("quota_group") || err.contains("limit"),
        "got {err}"
    );
}

#[test]
fn validate_rejects_unknown_reasoning_efforts() {
    let config = parse(
        r#"{
                "listen_addr": "127.0.0.1:0",
                "models": [
                    {
                        "id": "ep",
                        "base_url": "https://example.com/v1",
                        "upstream_models": [
                            { "id": "m", "reasoning_effort": "turbo" },
                        ],
                    },
                ],
            }"#,
    );
    let err = config.validate().unwrap_err().to_string();
    assert!(err.contains("reasoning_effort"), "got {err}");

    // Valid levels pass.
    let valid = parse(
        r#"{
                "listen_addr": "127.0.0.1:0",
                "models": [
                    {
                        "id": "ep",
                        "base_url": "https://example.com/v1",
                        "upstream_models": [
                            { "id": "m", "reasoning_effort": "xhigh" },
                        ],
                    },
                ],
            }"#,
    );
    valid.validate().unwrap();

    // "none" (explicitly disable thinking) is also accepted.
    let none = parse(
        r#"{
                "listen_addr": "127.0.0.1:0",
                "models": [
                    {
                        "id": "ep",
                        "base_url": "https://example.com/v1",
                        "upstream_models": [
                            { "id": "m", "reasoning_effort": "none" },
                        ],
                    },
                ],
            }"#,
    );
    none.validate().unwrap();
}

#[test]
fn validate_accepts_reasoning_effort_lists() {
    // Provider-level list accepted.
    let provider = parse(
        r#"{
                "listen_addr": "127.0.0.1:0",
                "models": [
                    {
                        "id": "ep",
                        "base_url": "https://example.com/v1",
                        "reasoning_efforts": ["low", "medium"],
                        "upstream_models": [
                            { "id": "m" },
                        ],
                    },
                ],
            }"#,
    );
    provider.validate().unwrap();

    // Model-level list wins over provider.
    let model = parse(
        r#"{
                "listen_addr": "127.0.0.1:0",
                "models": [
                    {
                        "id": "ep",
                        "base_url": "https://example.com/v1",
                        "reasoning_efforts": ["low", "medium"],
                        "upstream_models": [
                            { "id": "m", "reasoning_efforts": ["none", "high"] },
                        ],
                    },
                ],
            }"#,
    );
    model.validate().unwrap();
}

#[test]
fn validate_rejects_unknown_reasoning_effort_list_entries() {
    for (label, list) in [
        ("model", "\"reasoning_efforts\": [\"turbo\"]"),
        ("provider", "\"reasoning_efforts\": [\"turbo\"],"),
    ] {
        let config = parse(&format!(
            r#"{{
                "listen_addr": "127.0.0.1:0",
                "models": [
                    {{
                        "id": "ep",
                        "base_url": "https://example.com/v1",
                        {provider_list}
                        "upstream_models": [
                            {{ "id": "m", {model_list} }},
                        ],
                    }},
                ],
            }}"#,
            provider_list = if label == "provider" { list } else { "" },
            model_list = if label == "model" { list } else { "" },
        ));
        let err = config.validate().unwrap_err().to_string();
        assert!(err.contains("reasoning_efforts"), "{label}: got {err}");
        assert!(err.contains("turbo"), "{label}: got {err}");
    }
}

#[test]
fn validate_rejects_empty_or_duplicate_reasoning_effort_lists() {
    // Empty list is ambiguous (absent means fall back), so reject it.
    let empty = parse(
        r#"{
                "listen_addr": "127.0.0.1:0",
                "models": [
                    {
                        "id": "ep",
                        "base_url": "https://example.com/v1",
                        "upstream_models": [
                            { "id": "m", "reasoning_efforts": [] },
                        ],
                    },
                ],
            }"#,
    );
    let err = empty.validate().unwrap_err().to_string();
    assert!(
        err.contains("reasoning_efforts") && err.contains("empty"),
        "got {err}"
    );

    // Duplicate entries are ambiguous too.
    let dup = parse(
        r#"{
                "listen_addr": "127.0.0.1:0",
                "models": [
                    {
                        "id": "ep",
                        "base_url": "https://example.com/v1",
                        "upstream_models": [
                            { "id": "m", "reasoning_efforts": ["low", "low"] },
                        ],
                    },
                ],
            }"#,
    );
    let err = dup.validate().unwrap_err().to_string();
    assert!(
        err.contains("reasoning_efforts") && err.contains("low"),
        "got {err}"
    );
}

#[test]
fn show_tool_calls_in_conversation_defaults_and_parses() {
    // Missing field defaults to false.
    let cfg: Config = parse(
        r#"{
                "listen_addr": "127.0.0.1:0",
                "models": [ { "id": "ep", "base_url": "u", "upstream_models": [ { "id": "m" } ] } ],
            }"#,
    );
    assert!(!cfg.show_tool_calls_in_conversation);

    // Explicit true is honored.
    let cfg: Config = parse(
        r#"{
                "listen_addr": "127.0.0.1:0",
                "show_tool_calls_in_conversation": true,
                "models": [ { "id": "ep", "base_url": "u", "upstream_models": [ { "id": "m" } ] } ],
            }"#,
    );
    assert!(cfg.show_tool_calls_in_conversation);
}

#[test]
fn remove_none_reasoning_defaults_and_parses() {
    // Missing field defaults to false.
    let cfg: Config = parse(
        r#"{
                "listen_addr": "127.0.0.1:0",
                "models": [ { "id": "ep", "base_url": "u", "upstream_models": [ { "id": "m" } ] } ],
            }"#,
    );
    assert!(!cfg.remove_none_reasoning);

    // Explicit true is honored.
    let cfg: Config = parse(
        r#"{
                "listen_addr": "127.0.0.1:0",
                "remove_none_reasoning": true,
                "models": [ { "id": "ep", "base_url": "u", "upstream_models": [ { "id": "m" } ] } ],
            }"#,
    );
    assert!(cfg.remove_none_reasoning);
}

#[test]
fn show_reasoning_defaults_and_parses() {
    // Missing fields default to true.
    let cfg: Config = parse(
        r#"{
                "listen_addr": "127.0.0.1:0",
                "models": [ { "id": "ep", "base_url": "u", "upstream_models": [ { "id": "m" } ] } ],
            }"#,
    );
    assert!(cfg.show_reasoning_in_conversation);
    assert!(cfg.auto_fold_reasoning);

    // Explicit false is honored.
    let cfg: Config = parse(
        r#"{
                "listen_addr": "127.0.0.1:0",
                "show_reasoning_in_conversation": false,
                "auto_fold_reasoning": false,
                "models": [ { "id": "ep", "base_url": "u", "upstream_models": [ { "id": "m" } ] } ],
            }"#,
    );
    assert!(!cfg.show_reasoning_in_conversation);
    assert!(!cfg.auto_fold_reasoning);
}

#[test]
fn validate_rejects_zero_run_command_timeout() {
    let config = parse(
        r#"{
                "listen_addr": "127.0.0.1:0",
                "run_command_timeout_secs": 0,
                "models": [
                    {
                        "id": "ep",
                        "base_url": "https://example.com/v1",
                        "upstream_models": [ { "id": "m" } ],
                    },
                ],
            }"#,
    );
    let err = config.validate().unwrap_err().to_string();
    assert!(err.contains("run_command_timeout_secs"), "got {err}");
}

#[test]
fn validate_rejects_zero_workspace_refresh_interval() {
    let config = parse(
        r#"{
                "listen_addr": "127.0.0.1:0",
                "workspace_refresh_interval_secs": 0,
                "models": [
                    {
                        "id": "ep",
                        "base_url": "https://example.com/v1",
                        "upstream_models": [ { "id": "m" } ],
                    },
                ],
            }"#,
    );
    let err = config.validate().unwrap_err().to_string();
    assert!(err.contains("workspace_refresh_interval_secs"), "got {err}");
}

#[test]
fn example_config_file_loads_and_validates() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("config.example.json");
    let text = std::fs::read_to_string(path).unwrap();
    let config: Config = laxjson::from_str(&text).unwrap();
    config.validate().unwrap();
    assert_eq!(config.models.len(), 2);
}

#[test]
fn validate_rejects_negative_retry_jitter() {
    let cfg = r#"{
            "listen_addr": "127.0.0.1:0",
            "retry_jitter_secs": __JITTER__,
            "models": [
                {
                    "id": "ep",
                    "base_url": "https://example.com/v1",
                    "upstream_models": [
                        { "id": "m" },
                    ],
                },
            ],
        }"#;

    let text = cfg.replace("__JITTER__", "-1.0");
    let config: Config = laxjson::from_str(&text).unwrap();
    let err = config.validate().unwrap_err().to_string();
    assert!(err.contains("retry_jitter_secs"), "got {err}");

    let text = cfg.replace("__JITTER__", "0.0");
    let zero: Config = laxjson::from_str(&text).unwrap();
    zero.validate().unwrap();
}

#[test]
fn phase62_flags_default_and_parse() {
    // Missing fields default.
    let cfg: Config = parse(
        r#"{
                "listen_addr": "127.0.0.1:0",
                "models": [ { "id": "ep", "base_url": "u", "upstream_models": [ { "id": "m" } ] } ],
            }"#,
    );
    assert_eq!(cfg.compaction_summarize_instruction, SUMMARIZE_INSTRUCTION);
    assert_eq!(cfg.tool_elision_placeholder, TOOL_ELISION_PLACEHOLDER);
    assert!(cfg.normalize_finish_reason);
    assert_eq!(cfg.context_buffer_size_turns, 0);
    assert!(cfg.treat_content_filter_as_terminal);
    assert!(cfg.enable_tool_steering);
    assert!(cfg.inject_active_skill_instructions);
    assert!(cfg.strict_request_validation);
    assert!(!cfg.compact_tool_payloads);

    // Explicit overrides are honored.
    let cfg: Config = parse(
        r#"{
                "listen_addr": "127.0.0.1:0",
                "compaction_summarize_instruction": "custom summarize",
                "tool_elision_placeholder": "[redacted]",
                "normalize_finish_reason": false,
                "treat_content_filter_as_terminal": false,
                "enable_tool_steering": false,
                "inject_active_skill_instructions": false,
                "strict_request_validation": false,
                "compact_tool_payloads": true,
                "models": [ { "id": "ep", "base_url": "u", "upstream_models": [ { "id": "m" } ] } ],
            }"#,
    );
    assert_eq!(cfg.compaction_summarize_instruction, "custom summarize");
    assert_eq!(cfg.tool_elision_placeholder, "[redacted]");
    assert!(!cfg.normalize_finish_reason);
    assert!(!cfg.treat_content_filter_as_terminal);
    assert!(!cfg.enable_tool_steering);
    assert!(!cfg.inject_active_skill_instructions);
    assert!(!cfg.strict_request_validation);
    assert!(cfg.compact_tool_payloads);
}

#[test]
fn per_model_thought_signature_injection_defaults_on_and_can_be_disabled() {
    let defaulted = parse(
        r#"{
                "listen_addr": "127.0.0.1:0",
                "models": [ { "id": "ep", "base_url": "u", "upstream_models": [ { "id": "m" } ] } ],
            }"#,
    );
    assert!(defaulted.models[0].upstream_models[0].inject_thought_signatures);

    let disabled = parse(
        r#"{
                "listen_addr": "127.0.0.1:0",
                "models": [ { "id": "ep", "base_url": "u", "upstream_models": [ { "id": "m", "inject_thought_signatures": false } ] } ],
            }"#,
    );
    assert!(!disabled.models[0].upstream_models[0].inject_thought_signatures);
}

#[test]
fn has_compactor_detects_compaction_only_models() {
    let no_compactor = parse(
        r#"{
                "listen_addr": "127.0.0.1:0",
                "models": [ { "id": "ep", "base_url": "u", "upstream_models": [ { "id": "m" } ] } ],
            }"#,
    );
    assert!(!no_compactor.has_compactor());

    let with_compactor = parse(
        r#"{
                "listen_addr": "127.0.0.1:0",
                "models": [
                    {
                        "id": "ep",
                        "base_url": "u",
                        "upstream_models": [
                            { "id": "c", "compaction_only": true },
                            { "id": "m" },
                        ],
                    },
                ],
            }"#,
    );
    assert!(with_compactor.has_compactor());
}

#[test]
fn otel_exporter_endpoint_defaults_and_parses() {
    // Missing field defaults to None (OTel disabled).
    let cfg: Config = parse(
        r#"{
                "listen_addr": "127.0.0.1:0",
                "models": [ { "id": "ep", "base_url": "u", "upstream_models": [ { "id": "m" } ] } ],
            }"#,
    );
    assert_eq!(cfg.otel_exporter_otlp_endpoint, None);

    // Explicit endpoint is honored.
    let cfg: Config = parse(
        r#"{
                "listen_addr": "127.0.0.1:0",
                "otel_exporter_otlp_endpoint": "http://localhost:4318",
                "models": [ { "id": "ep", "base_url": "u", "upstream_models": [ { "id": "m" } ] } ],
            }"#,
    );
    assert_eq!(
        cfg.otel_exporter_otlp_endpoint.as_deref(),
        Some("http://localhost:4318")
    );
}

#[test]
fn workspace_refresh_interval_supports_subsecond() {
    let config = parse(
        r#"{
                "listen_addr": "127.0.0.1:0",
                "workspace_refresh_interval_secs": 0.1,
                "models": [
                    {
                        "id": "ep",
                        "base_url": "https://example.com/v1",
                        "upstream_models": [ { "id": "m" } ],
                    },
                ],
            }"#,
    );
    config.validate().unwrap();
    assert_eq!(config.workspace_refresh_interval_secs, 0.1);
}

#[test]
fn workspace_refresh_default_is_fallback_10() {
    // Phase 76: the file watcher is the primary trigger; the poll default is
    // the fallback interval.
    let config = parse(
        r#"{
                "listen_addr": "127.0.0.1:0",
                "models": [ { "id": "ep", "base_url": "u", "upstream_models": [ { "id": "m" } ] } ],
            }"#,
    );
    assert_eq!(config.workspace_refresh_interval_secs, 10.0);
}

#[test]
fn validate_rejects_non_positive_workspace_refresh_interval() {
    // NaN is rejected by the parser itself, so only finite non-positive
    // values reach Config::validate.
    for bad in ["-1", "0"] {
        let text = format!(
            r#"{{ "listen_addr": "127.0.0.1:0", "workspace_refresh_interval_secs": {bad}, "models": [ {{ "id": "ep", "base_url": "https://example.com/v1", "upstream_models": [ {{ "id": "m" }} ] }} ] }}"#
        );
        let config = parse(&text);
        let err = config.validate().unwrap_err().to_string();
        assert!(err.contains("workspace_refresh_interval_secs"), "{bad}: got {err}");
    }
}
