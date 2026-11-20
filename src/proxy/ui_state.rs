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
    pub mode:            Option<String>,
    /// Whether tool calls are rendered inside the conversation.
    pub show_tool_calls: Option<bool>,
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
    std::fs::write(path, serde_json::to_vec(&serde_json::Value::Object(obj))?)
}

/// Read the persisted state from `path`. Missing, unreadable, or invalid files
/// yield the default (all `None`); individual fields may still be absent.
pub fn load_ui_state(path: &Path) -> UiState {
    let Ok(bytes) = std::fs::read(path) else {
        return UiState::default();
    };
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return UiState::default();
    };
    UiState {
        mode:            value
            .get("mode")
            .and_then(|m| m.as_str())
            .map(str::to_string),
        show_tool_calls: value.get("show_tool_calls").and_then(|t| t.as_bool()),
    }
}

#[cfg(test)]
mod tests {
    use {
        super::{UiState, load_ui_state, save_ui_state, ui_state_path},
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
                mode:            Some("agent".to_string()),
                show_tool_calls: Some(true),
            },
        )
        .unwrap();
        assert_eq!(
            load_ui_state(&path),
            UiState {
                mode:            Some("agent".to_string()),
                show_tool_calls: Some(true),
            }
        );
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
                mode:            Some("chat".to_string()),
                show_tool_calls: None,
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
