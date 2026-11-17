use super::*;

    fn parse(text: &str) -> Config { laxjson::from_str(text).unwrap() }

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
            fallback_thought_signature: None,
            extra:                      HashMap::new(),
        };
        let limits = model.limits();
        assert_eq!(limits.requests.len(), 1); // rpm only
        assert_eq!(limits.requests[0].value, 5);
        assert_eq!(limits.tokens.len(), 1); // tpm only
        assert_eq!(limits.tokens[0].value, 1000);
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
    }
