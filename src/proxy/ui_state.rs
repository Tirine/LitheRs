//! Persistence for small UI state values (currently the Chat/Agent mode and
//! the show-tool-calls-in-conversation toggle) across app restarts. egui-free
//! so it is unit-testable without a UI.
//!
//! Stored as a tiny JSON file next to the session store. Missing or invalid
//! files fall back to defaults (the caller decides what the default is).

use std::path::Path;

/// File name of the UI-state file inside the session directory.
pub const UI_STATE_FILE: &str = "ui_state.json";

/// Full path of the UI-state file inside `session_dir`.
pub fn ui_state_path(session_dir: &Path) -> std::path::PathBuf { session_dir.join(UI_STATE_FILE) }

/// Persisted UI state. `None` fields mean "not stored; use the default".
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UiState {
    /// Active mode ("chat" | "agent").
    pub mode:                          Option<String>,
    /// Whether tool calls are rendered inside the conversation.
    pub show_tool_calls:               Option<bool>,
    /// Whether reasoning/thinking blocks are rendered inside the conversation.
    pub show_reasoning:                Option<bool>,
    /// Per-run reasoning effort override (`none`/`minimal`/`low`/`medium`/
    /// `high`/`xhigh`); `None` means off (let the proxy's per-model config
    /// apply). `none` explicitly disables thinking.
    pub reasoning_effort:              Option<String>,
    /// Whether the session's scratchpad notes are fed to the agent as system
    /// context on each run (69.3).
    pub include_scratchpad_in_context: Option<bool>,
    /// Whether the UI raises an OS notification when a workspace scan finds
    /// file changes (76.2).
    pub notify_os_on_change:           Option<bool>,
}

/// Write `state` to `path`.
pub fn save_ui_state(path: &Path, state: &UiState) -> std::io::Result<()> {
    let mut obj = serde_json::Map::new();
    if let Some(mode) = &state.mode {
        obj.insert("mode".to_string(), serde_json::json!(mode));
    }
    if let Some(show) = state.show_tool_calls {
        obj.insert("show_tool_calls".to_string(), serde_json::json!(show));
    }
    if let Some(show) = state.show_reasoning {
        obj.insert("show_reasoning".to_string(), serde_json::json!(show));
    }
    if let Some(effort) = &state.reasoning_effort {
        obj.insert("reasoning_effort".to_string(), serde_json::json!(effort));
    }
    if let Some(include) = state.include_scratchpad_in_context {
        obj.insert(
            "include_scratchpad_in_context".to_string(),
            serde_json::json!(include),
        );
    }
    if let Some(notify) = state.notify_os_on_change {
        obj.insert("notify_os_on_change".to_string(), serde_json::json!(notify));
    }
    std::fs::write(path, serde_json::to_vec(&serde_json::Value::Object(obj))?)
}

/// Read the persisted state from `path`. Missing, unreadable, or invalid files
/// yield the default (all `None`); individual fields may still be absent.
/// Reasoning effort values the proxy and upstream models agree on; anything
/// else in persisted state is stale/foreign and must not be forwarded.
const VALID_REASONING_EFFORTS: [&str; 6] = ["none", "minimal", "low", "medium", "high", "xhigh"];

/// Whether `value` is an accepted reasoning-effort level.
pub fn is_valid_reasoning_effort(value: &str) -> bool { VALID_REASONING_EFFORTS.contains(&value) }

/// Load persisted UI state from `path`. A missing/corrupt file and per-field
/// parse failures yield the default (all `None`); individual fields may still
/// be absent.
pub fn load_ui_state(path: &Path) -> UiState {
    let Ok(bytes) = std::fs::read(path) else {
        return UiState::default();
    };
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return UiState::default();
    };
    UiState {
        mode:                          value
            .get("mode")
            .and_then(|m| m.as_str())
            .map(str::to_string),
        show_tool_calls:               value.get("show_tool_calls").and_then(|t| t.as_bool()),
        show_reasoning:                value.get("show_reasoning").and_then(|r| r.as_bool()),
        reasoning_effort:              value
            .get("reasoning_effort")
            .and_then(|e| e.as_str())
            .filter(|e| VALID_REASONING_EFFORTS.contains(e))
            .map(str::to_string),
        include_scratchpad_in_context: value
            .get("include_scratchpad_in_context")
            .and_then(|i| i.as_bool()),
        notify_os_on_change:           value.get("notify_os_on_change").and_then(|n| n.as_bool()),
    }
}

#[cfg(test)]
mod tests {
    use {
        super::{UiState, is_valid_reasoning_effort, load_ui_state, save_ui_state, ui_state_path},
        std::path::Path,
    };

    fn temp_path(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("lithe-ui-state-{tag}"));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("ui_state.json")
    }

    #[test]
    fn save_then_load_round_trips_all_fields() {
        let path = temp_path("rt");
        save_ui_state(
            &path,
            &UiState {
                mode:                          Some("agent".to_string()),
                show_tool_calls:               Some(true),
                show_reasoning:                Some(false),
                reasoning_effort:              Some("high".to_string()),
                include_scratchpad_in_context: Some(true),
                notify_os_on_change:           Some(true),
            },
        )
        .unwrap();
        assert_eq!(
            load_ui_state(&path),
            UiState {
                mode:                          Some("agent".to_string()),
                show_tool_calls:               Some(true),
                show_reasoning:                Some(false),
                reasoning_effort:              Some("high".to_string()),
                include_scratchpad_in_context: Some(true),
                notify_os_on_change:           Some(true),
            }
        );
    }

    #[test]
    fn load_missing_notify_key_defaults_none() {
        let path = temp_path("no-notify");
        std::fs::write(&path, r#"{"mode":"chat"}"#).unwrap();
        assert_eq!(load_ui_state(&path).notify_os_on_change, None);
    }

    #[test]
    fn load_keeps_none_reasoning_effort() {
        let path = temp_path("none-effort");
        std::fs::write(&path, r#"{"reasoning_effort":"none"}"#).unwrap();
        assert_eq!(
            load_ui_state(&path).reasoning_effort.as_deref(),
            Some("none")
        );
    }

    #[test]
    fn load_discards_invalid_reasoning_effort() {
        let path = temp_path("bad-effort");

        // A stale/foreign value (e.g. "Off" written by an older build) must
        // not be forwarded upstream: every backend rejects it with a 400.
        std::fs::write(&path, r#"{"reasoning_effort":"Off"}"#).unwrap();
        assert_eq!(load_ui_state(&path).reasoning_effort, None);

        // The toolbar's own "off" selection is stored as `None`, never as a
        // string; tolerate it anyway.
        std::fs::write(&path, r#"{"reasoning_effort":"off"}"#).unwrap();
        assert_eq!(load_ui_state(&path).reasoning_effort, None);

        // Valid values survive.
        std::fs::write(&path, r#"{"reasoning_effort":"high"}"#).unwrap();
        assert_eq!(
            load_ui_state(&path).reasoning_effort.as_deref(),
            Some("high")
        );
    }

    #[test]
    fn old_format_file_yields_defaults_for_new_fields() {
        // A file written before the reasoning fields existed loads with those
        // fields as `None` (so callers fall back to their defaults).
        let path = temp_path("old");
        std::fs::write(&path, r#"{"mode": "agent", "show_tool_calls": true}"#).unwrap();
        assert_eq!(
            load_ui_state(&path),
            UiState {
                mode:                          Some("agent".to_string()),
                show_tool_calls:               Some(true),
                show_reasoning:                None,
                reasoning_effort:              None,
                include_scratchpad_in_context: None,
                notify_os_on_change:           None,
            }
        );
    }

    #[test]
    fn valid_effort_check_accepts_only_listed_levels() {
        assert!(is_valid_reasoning_effort("none"));
        assert!(is_valid_reasoning_effort("xhigh"));
        assert!(!is_valid_reasoning_effort("Off"));
        assert!(!is_valid_reasoning_effort(""));
    }

    #[test]
    fn missing_file_falls_back_to_default() {
        let path = temp_path("missing");
        let _ = std::fs::remove_file(&path);
        assert_eq!(load_ui_state(&path), UiState::default());
    }

    #[test]
    fn corrupt_file_falls_back_to_default() {
        let path = temp_path("corrupt");
        std::fs::write(&path, "not json").unwrap();
        assert_eq!(load_ui_state(&path), UiState::default());
    }

    #[test]
    fn absent_fields_fall_back_to_none() {
        let path = temp_path("absent");
        std::fs::write(&path, r#"{"mode":"chat"}"#).unwrap();
        assert_eq!(
            load_ui_state(&path),
            UiState {
                mode:                          Some("chat".to_string()),
                show_tool_calls:               None,
                show_reasoning:                None,
                reasoning_effort:              None,
                include_scratchpad_in_context: None,
                notify_os_on_change:           None,
            }
        );
    }

    #[test]
    fn wrong_typed_fields_fall_back_to_none() {
        let path = temp_path("wrongtype");
        std::fs::write(&path, r#"{"mode":42,"show_tool_calls":"yes"}"#).unwrap();
        assert_eq!(load_ui_state(&path), UiState::default());
    }

    #[test]
    fn path_helper_resolves_inside_session_dir() {
        let session_dir = Path::new(".lithe_sessions");
        assert_eq!(
            ui_state_path(session_dir),
            session_dir.join("ui_state.json")
        );
    }
}
