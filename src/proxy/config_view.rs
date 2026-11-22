//! Read-only snapshot formatting for the effective proxy config.
//!
//! The UI renders this instead of the raw JSON so secrets (e.g. `admin_token`)
//! never appear on screen and the output is compact and deterministic.

use crate::config::Config;

/// Max characters of the compaction instruction shown in the config snapshot;
/// the full value stays in `config.json`.
const MAX_COMPACTION_PROMPT_PREVIEW: usize = 80;

fn truncate_prompt_preview(prompt: &str) -> String {
    if prompt.chars().count() > MAX_COMPACTION_PROMPT_PREVIEW {
        let mut preview: String = prompt.chars().take(MAX_COMPACTION_PROMPT_PREVIEW).collect();
        preview.push('…');
        preview
    } else {
        prompt.to_string()
    }
}

/// Format the top-level operational fields plus one line per model into a
/// deterministic, human-readable summary.
pub fn config_snapshot_lines(config: &Config) -> Vec<String> {
    let mut lines = Vec::new();
    lines.push(format!("listen_addr: {}", config.listen_addr));
    lines.push(format!("max_wait_secs: {}", config.max_wait_secs));
    lines.push(format!(
        "max_concurrent_requests: {}",
        config.max_concurrent_requests
    ));
    lines.push(format!(
        "upstream_timeout_secs: {} (proxy-to-provider)",
        config.upstream_timeout_secs
    ));
    lines.push(format!(
        "run_command_timeout_secs: {} (agent shell tools)",
        config.run_command_timeout_secs
    ));
    lines.push(format!(
        "upstream_cooldown_secs: {}",
        config.upstream_cooldown_secs
    ));
    lines.push(format!(
        "max_agent_iterations: {}",
        config.max_agent_iterations
    ));
    lines.push(format!(
        "inject_active_skill_instructions: {}",
        config.inject_active_skill_instructions
    ));
    lines.push(format!(
        "normalize_finish_reason: {}",
        config.normalize_finish_reason
    ));
    lines.push(format!(
        "treat_content_filter_as_terminal: {}",
        config.treat_content_filter_as_terminal
    ));
    lines.push(format!(
        "enable_tool_steering: {}",
        config.enable_tool_steering
    ));
    lines.push(format!(
        "show_tool_calls_in_conversation: {}",
        config.show_tool_calls_in_conversation
    ));
    lines.push(format!(
        "show_reasoning_in_conversation: {}",
        config.show_reasoning_in_conversation
    ));
    lines.push(format!(
        "auto_fold_reasoning: {}",
        config.auto_fold_reasoning
    ));
    lines.push(format!(
        "context_buffer_size_turns: {}",
        if config.context_buffer_size_turns == 0 {
            "disabled".to_string()
        } else {
            config.context_buffer_size_turns.to_string()
        }
    ));
    lines.push(format!(
        "otel_exporter_otlp_endpoint: {}",
        config
            .otel_exporter_otlp_endpoint
            .as_deref()
            .unwrap_or("disabled")
    ));
    let preview = truncate_prompt_preview(&config.compaction_summarize_instruction);
    lines.push(format!("compaction_summarize_instruction: {preview}"));
    lines.push(format!(
        "tool_elision_placeholder: {}",
        config.tool_elision_placeholder
    ));
    lines.push(format!(
        "compact_tool_payloads: {}",
        config.compact_tool_payloads
    ));
    lines.push(format!("visible_messages: {}", config.visible_messages));
    lines.push(format!(
        "show_more_increment: {}",
        config.show_more_increment
    ));
    lines.push(format!(
        "session_list_page_size: {}",
        config.session_list_page_size
    ));
    lines.push(format!("models ({}):", config.models.len()));
    for m in &config.models {
        for u in &m.upstream_models {
            let mut parts = vec![u.id.clone()];
            if let Some(qg) = &u.quota_group {
                parts.push(format!("quota_group={qg}"));
            }
            if let Some(rpm) = u.rpm_limit {
                parts.push(format!("rpm={rpm}"));
            }
            if let Some(tpm) = u.tpm_limit {
                parts.push(format!("tpm={tpm}"));
            }
            if let Some(rpd) = u.rpd_limit {
                parts.push(format!("rpd={rpd}"));
            }
            if let Some(tpd) = u.tpd_limit {
                parts.push(format!("tpd={tpd}"));
            }
            if u.compaction_only {
                parts.push("compaction_only".to_string());
            }
            lines.push(parts.join(" "));
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use {super::config_snapshot_lines, crate::config::Config};

    fn load(tmp: &std::path::Path, json: &str) -> Config {
        std::fs::write(tmp, json).unwrap();
        Config::load(tmp).unwrap()
    }

    #[test]
    fn top_level_fields_are_listed() {
        let dir = std::env::temp_dir().join("lithe-config-view-1.json");
        let json = r#"{"listen_addr":"127.0.0.1:8080","max_wait_secs":30,
            "models":[{"id":"ep1","base_url":"http://localhost",
            "upstream_models":[{"id":"m1"}]}]}"#;
        let config = load(&dir, json);
        let lines = config_snapshot_lines(&config);
        assert!(lines.iter().any(|l| l == "listen_addr: 127.0.0.1:8080"));
        assert!(lines.iter().any(|l| l == "max_wait_secs: 30"));
        assert!(lines.iter().any(|l| l == "models (1):"));
    }

    #[test]
    fn model_lines_include_limits() {
        let dir = std::env::temp_dir().join("lithe-config-view-2.json");
        let json = r#"{"quota_groups":{"g":{"requests":[],"tokens":[]}},
            "models":[{"id":"ep1","base_url":"http://localhost",
            "upstream_models":[{"id":"m1","rpm_limit":60,"tpm_limit":1000,
            "rpd_limit":100,"tpd_limit":20000,"quota_group":"g"}]}]}"#;
        let config = load(&dir, json);
        let lines = config_snapshot_lines(&config);
        assert!(
            lines
                .iter()
                .any(|l| l == "m1 quota_group=g rpm=60 tpm=1000 rpd=100 tpd=20000")
        );
    }

    #[test]
    fn no_limit_model_lists_only_its_id() {
        let dir = std::env::temp_dir().join("lithe-config-view-3.json");
        let json = r#"{"models":[{"id":"ep1","base_url":"http://localhost",
            "upstream_models":[{"id":"m1"}]}]}"#;
        let config = load(&dir, json);
        let lines = config_snapshot_lines(&config);
        assert!(lines.iter().any(|l| l == "m1"));
    }

    #[test]
    fn secrets_are_never_part_of_the_snapshot() {
        let dir = std::env::temp_dir().join("lithe-config-view-4.json");
        let json = r#"{"admin_token":"hunter2","models":[{"id":"ep1",
            "base_url":"http://localhost","api_key":"sk-secret",
            "upstream_models":[{"id":"m1"}]}]}"#;
        let config = load(&dir, json);
        let lines = config_snapshot_lines(&config);
        let joined = lines.join("\n");
        assert!(!joined.contains("hunter2"));
        assert!(!joined.contains("sk-secret"));
    }

    #[test]
    fn long_compaction_prompt_is_truncated_in_snapshot() {
        let dir = std::env::temp_dir().join("lithe-config-view-6.json");
        let long = "x".repeat(200);
        let json = format!(
            r#"{{"compaction_summarize_instruction":"{long}",
            "models":[{{"id":"ep1","base_url":"http://localhost",
            "upstream_models":[{{"id":"m1"}}]}}]}}"#
        );
        let config = load(&dir, &json);
        let lines = config_snapshot_lines(&config);
        let line = lines
            .iter()
            .find(|l| l.starts_with("compaction_summarize_instruction:"))
            .expect("compaction line present");
        assert!(line.ends_with('…'), "got {line}");
        assert!(
            line.chars().count()
                <= "compaction_summarize_instruction: ".chars().count()
                    + super::MAX_COMPACTION_PROMPT_PREVIEW
                    + 1,
            "line too long: {line}"
        );
    }

    #[test]
    fn short_compaction_prompt_is_not_truncated() {
        let dir = std::env::temp_dir().join("lithe-config-view-7.json");
        let json = r#"{"compaction_summarize_instruction":"summarize concisely",
            "models":[{"id":"ep1","base_url":"http://localhost",
            "upstream_models":[{"id":"m1"}]}]}"#;
        let config = load(&dir, json);
        let lines = config_snapshot_lines(&config);
        assert!(
            lines
                .iter()
                .any(|l| l == "compaction_summarize_instruction: summarize concisely")
        );
    }

    #[test]
    fn defaults_are_reflected_without_json() {
        let dir = std::env::temp_dir().join("lithe-config-view-5.json");
        let json = r#"{"models":[{"id":"ep1","base_url":"http://localhost",
            "upstream_models":[{"id":"m1"}]}]}"#;
        let config = load(&dir, json);
        let lines = config_snapshot_lines(&config);
        // Defaults come from `default_*` fns; only assert the lines render.
        assert!(lines.iter().any(|l| l.starts_with("listen_addr:")));
        assert!(lines.iter().any(|l| l.starts_with("visible_messages:")));
    }
}
