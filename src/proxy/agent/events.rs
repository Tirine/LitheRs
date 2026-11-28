//! Structured events emitted by the agent loop, consumed by UI inspectors.

use serde_json::Value;

/// Build the conversation-visible JSON value for a completed tool step: the
/// call name and serialized arguments plus the result string. Mirrors the
/// shape of upstream OpenAI tool-call chunks so the message-list renderer can
/// treat both uniformly.
pub fn tool_call_step_value(id: &str, name: &str, arguments: &Value, result: &str) -> Value {
    serde_json::json!({
        "id": id,
        "function": {
            "name": name,
            "arguments": serde_json::to_string(arguments).unwrap_or_default(),
        },
        "result": result,
    })
}

/// An event emitted during an agent run.
#[derive(Debug, Clone, PartialEq)]
pub enum AgentEvent {
    /// A tool call was requested by the model.
    ToolCallStarted {
        call_id:   String,
        name:      String,
        arguments: Value,
    },
    /// A tool call finished with a result (or an error string).
    ToolCallFinished {
        call_id: String,
        name:    String,
        result:  String,
    },
    /// The agent produced a final text answer.
    AgentFinished { content: String },
    /// The agent hit the iteration cap.
    AgentCapReached { iterations: usize },
    /// The agent run errored out.
    AgentError { message: String },
}

/// A tool's broad category, used to pick a deterministic badge color in the
/// UI timeline. Classified by name prefix so no registry lookup is needed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolKind {
    /// `read_file`.
    Read,
    /// `write_file`.
    Write,
    /// `search`.
    Search,
    /// `run_command`.
    Command,
    /// `list_dir`.
    List,
    /// Any other tool (MCP, skills, unknown).
    Generic,
}

impl AgentEvent {
    /// One-line rendering for the inspector's raw debug dump.
    pub fn raw_line(&self) -> String {
        match self {
            AgentEvent::ToolCallStarted {
                name, arguments, ..
            } => {
                format!("tool {name} start: {arguments}")
            },
            AgentEvent::ToolCallFinished { name, result, .. } => {
                format!("tool {name} finish: {result}")
            },
            AgentEvent::AgentFinished { content } => format!("agent finished: {content}"),
            AgentEvent::AgentCapReached { iterations } => {
                format!("iteration cap reached: {iterations}")
            },
            AgentEvent::AgentError { message } => format!("agent error: {message}"),
        }
    }

    /// Short detail line for the timeline view, paired with the event's tool
    /// kind so the UI can pick a deterministic badge color.
    pub fn timeline_row(&self) -> (ToolKind, String) {
        match self {
            AgentEvent::ToolCallStarted {
                name, arguments, ..
            } => (ToolKind::of(name), format!("{name} <- {arguments}")),
            AgentEvent::ToolCallFinished { name, result, .. } => {
                (ToolKind::of(name), format!("{name} -> {result}"))
            },
            AgentEvent::AgentFinished { content } => {
                (ToolKind::Generic, format!("finished: {content}"))
            },
            AgentEvent::AgentCapReached { iterations } => {
                (
                    ToolKind::Generic,
                    format!("iteration cap reached after {iterations} turns"),
                )
            },
            AgentEvent::AgentError { message } => (ToolKind::Generic, format!("error: {message}")),
        }
    }
}

impl ToolKind {
    /// Classify a tool name by its known prefix; unknown names fall back to
    /// [`ToolKind::Generic`].
    pub fn of(name: &str) -> ToolKind {
        if name.starts_with("read_file") {
            ToolKind::Read
        } else if name.starts_with("write_file") {
            ToolKind::Write
        } else if name.starts_with("search") {
            ToolKind::Search
        } else if name.starts_with("run_command") {
            ToolKind::Command
        } else if name.starts_with("list_dir") {
            ToolKind::List
        } else {
            ToolKind::Generic
        }
    }
}

/// Condensed outcome of an agent turn, shown as the timeline summary once the
/// run finishes. The outcome label is a fixed string, so no lifetime is
/// needed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurnSummary {
    /// Tool calls started during the turn.
    pub tool_calls:    usize,
    /// Completed read/write file operations during the turn.
    pub files_touched: usize,
    /// Terminal state of the turn, if it has finished.
    pub outcome:       Option<&'static str>,
}

/// Summarize an agent turn from its events. The late terminal event wins, so
/// iterating in arrival order yields the true final outcome.
pub fn summarize_turn<'a>(events: impl IntoIterator<Item = &'a AgentEvent>) -> TurnSummary {
    let mut summary = TurnSummary {
        tool_calls:    0,
        files_touched: 0,
        outcome:       None,
    };
    for event in events {
        match event {
            AgentEvent::ToolCallStarted { .. } => summary.tool_calls += 1,
            AgentEvent::ToolCallFinished { name, .. } => {
                if matches!(ToolKind::of(name), ToolKind::Read | ToolKind::Write) {
                    summary.files_touched += 1;
                }
            },
            AgentEvent::AgentFinished { .. } => summary.outcome = Some("finished"),
            AgentEvent::AgentCapReached { .. } => summary.outcome = Some("iteration cap"),
            AgentEvent::AgentError { .. } => summary.outcome = Some("error"),
        }
    }
    summary
}

/// Format a [`TurnSummary`] as one readable line, e.g.
/// `"2 tool calls, 1 file touched, finished"`.
pub fn summary_line(summary: &TurnSummary) -> String {
    let calls = if summary.tool_calls == 1 {
        "1 tool call".to_string()
    } else {
        format!("{} tool calls", summary.tool_calls)
    };
    let files = if summary.files_touched == 1 {
        "1 file touched".to_string()
    } else {
        format!("{} files touched", summary.files_touched)
    };
    match summary.outcome {
        Some(outcome) => format!("{calls}, {files}, {outcome}"),
        None => format!("{calls}, {files}"),
    }
}

/// A file referenced by a tool call during a turn (working-set entry).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkingFile {
    /// Workspace-relative path.
    pub path: String,
    /// How the file was touched.
    pub kind: ToolKind,
}

/// Collect files opened/read/written during a turn, most recent first.
///
/// Only file-touching tools (`read_file`, `write_file`) contribute; each path
/// appears once, keeping its latest kind.
pub fn working_files<'a>(events: impl IntoIterator<Item = &'a AgentEvent>) -> Vec<WorkingFile> {
    let mut out: Vec<WorkingFile> = Vec::new();
    for event in events {
        let AgentEvent::ToolCallStarted {
            name, arguments, ..
        } = event
        else {
            continue;
        };
        let kind = match ToolKind::of(name) {
            kind @ (ToolKind::Read | ToolKind::Write) => kind,
            _ => continue,
        };
        let Some(path) = arguments.get("path").and_then(|v| v.as_str()) else {
            continue;
        };
        if path.is_empty() {
            continue;
        }
        if let Some(pos) = out.iter().position(|w| w.path == path) {
            out.remove(pos);
        }
        out.push(WorkingFile {
            path: path.to_string(),
            kind,
        });
    }
    out.reverse();
    out
}

#[cfg(test)]
mod tests {
    use {super::tool_call_step_value, serde_json::json};

    #[test]
    fn tool_step_value_includes_id_name_arguments_and_result() {
        let value = tool_call_step_value(
            "call_1",
            "read_file",
            &json!({ "path": "src/main.rs" }),
            "ok",
        );
        assert_eq!(value["id"], "call_1");
        assert_eq!(value["function"]["name"], "read_file");
        assert_eq!(value["function"]["arguments"], r#"{"path":"src/main.rs"}"#);
        assert_eq!(value["result"], "ok");
    }

    #[test]
    fn tool_step_value_serializes_non_string_arguments() {
        let value = tool_call_step_value("call_2", "search", &json!([1, 2]), "done");
        assert_eq!(value["function"]["arguments"], "[1,2]");
    }

    #[test]
    fn tool_kind_maps_known_name_prefixes() {
        use super::ToolKind::*;
        assert_eq!(super::ToolKind::of("read_file"), Read);
        assert_eq!(super::ToolKind::of("write_file"), Write);
        assert_eq!(super::ToolKind::of("search"), Search);
        assert_eq!(super::ToolKind::of("run_command"), Command);
        assert_eq!(super::ToolKind::of("list_dir"), List);
        // Merged board/claim tools are not file-touching; they must fall back
        // to Generic rather than colliding with read/write prefixes.
        assert_eq!(super::ToolKind::of("board"), Generic);
        assert_eq!(super::ToolKind::of("file_claim"), Generic);
        assert_eq!(super::ToolKind::of("mcp_some_tool"), Generic);
        assert_eq!(super::ToolKind::of("unknown"), Generic);
    }

    #[test]
    fn summarize_counts_calls_files_and_keeps_last_outcome() {
        use super::AgentEvent;
        let events = [
            AgentEvent::ToolCallStarted {
                call_id:   "1".into(),
                name:      "read_file".into(),
                arguments: json!({ "path": "a.rs" }),
            },
            AgentEvent::ToolCallFinished {
                call_id: "1".into(),
                name:    "read_file".into(),
                result:  "ok".into(),
            },
            AgentEvent::ToolCallStarted {
                call_id:   "2".into(),
                name:      "run_command".into(),
                arguments: json!({}),
            },
            AgentEvent::AgentCapReached { iterations: 5 },
            AgentEvent::AgentError {
                message: "boom".into(),
            },
        ];
        let summary = super::summarize_turn(events.iter());
        assert_eq!(summary.tool_calls, 2);
        assert_eq!(summary.files_touched, 1);
        assert_eq!(summary.outcome, Some("error"));
    }

    #[test]
    fn summarize_no_events_yields_zeroes_and_no_outcome() {
        let summary = super::summarize_turn(std::iter::empty());
        assert_eq!(summary.tool_calls, 0);
        assert_eq!(summary.files_touched, 0);
        assert_eq!(summary.outcome, None);
    }

    #[test]
    fn summary_line_formats_counts_and_outcome() {
        use super::TurnSummary;
        let finished = TurnSummary {
            tool_calls:    2,
            files_touched: 1,
            outcome:       Some("finished"),
        };
        assert_eq!(
            super::summary_line(&finished),
            "2 tool calls, 1 file touched, finished"
        );
        let running = TurnSummary {
            tool_calls:    0,
            files_touched: 0,
            outcome:       None,
        };
        assert_eq!(
            super::summary_line(&running),
            "0 tool calls, 0 files touched"
        );
    }

    #[test]
    fn working_files_lists_read_write_most_recent_first_and_dedups() {
        use super::{AgentEvent, ToolKind, WorkingFile};
        let events = [
            AgentEvent::ToolCallStarted {
                call_id:   "1".into(),
                name:      "read_file".into(),
                arguments: json!({ "path": "a.rs" }),
            },
            AgentEvent::ToolCallStarted {
                call_id:   "2".into(),
                name:      "write_file".into(),
                arguments: json!({ "path": "a.rs", "content": "x" }),
            },
            AgentEvent::ToolCallStarted {
                call_id:   "3".into(),
                name:      "run_command".into(),
                arguments: json!({ "cmd": "ls" }),
            },
            AgentEvent::ToolCallStarted {
                call_id:   "4".into(),
                name:      "read_file".into(),
                arguments: json!({ "path": "src/b.rs" }),
            },
            AgentEvent::AgentFinished {
                content: "done".into(),
            },
        ];
        let files = super::working_files(events.iter());
        assert_eq!(files.len(), 2);
        assert_eq!(
            files[0],
            WorkingFile {
                path: "src/b.rs".into(),
                kind: ToolKind::Read,
            }
        );
        assert_eq!(
            files[1],
            WorkingFile {
                path: "a.rs".into(),
                kind: ToolKind::Write,
            }
        );
    }

    #[test]
    fn working_files_ignores_non_file_tools_and_missing_path() {
        use super::AgentEvent;
        let events = [
            AgentEvent::ToolCallStarted {
                call_id:   "1".into(),
                name:      "search".into(),
                arguments: json!({ "query": "x" }),
            },
            AgentEvent::ToolCallStarted {
                call_id:   "2".into(),
                name:      "read_file".into(),
                arguments: json!({}),
            },
        ];
        assert!(super::working_files(events.iter()).is_empty());
    }
}
