use crate::*;

/// Separator positions in `DATETIME_FORMAT_HINT` (`YYYY-MM-DDTHH:MM:SSZ`),
/// as (character index after which a separator is inserted, separator).
const DATETIME_SEPARATORS: [(usize, char); 5] =
    [(4, '-'), (7, '-'), (10, 'T'), (13, ':'), (16, ':')];

/// Insert the next datetime separator as soon as a segment is complete while
/// typing a `DATETIME_FORMAT_HINT` string. Only fires when the length exactly
/// matches a segment boundary, so deleting never forces a character back.
pub(crate) fn autofill_datetime_separators(input: &str) -> String {
    let mut result = input.to_string();
    for (len, sep) in DATETIME_SEPARATORS {
        if result.len() == len {
            result.push(sep);
        }
    }
    result
}

pub(crate) const DEFAULT_MODEL: &str = "mix (default)";

/// Upper bound on global search results shown at once.
pub(crate) const MAX_GLOBAL_SEARCH_HITS: usize = 50;
/// Upper bound on the in-memory agent-event ring buffer.
pub(crate) const TIMELINE_EVENTS: usize = lithe_rs::utils::budgets::ui::TIMELINE_EVENTS;
/// Vertical space reserved below the message list (input area + footer). This
/// must cover the chat input's maximum grown height (see CHAT_INPUT_MAX_ROWS)
/// plus its action buttons, so the input never pushes past the window bottom.
pub(crate) const MESSAGE_LIST_BOTTOM_RESERVE: f32 = 180.0;
/// Minimum height of the file editor scroll area.
pub(crate) const FILE_EDITOR_HEIGHT: f32 = 160.0;
/// Vertical space reserved below the open file editor for the input area
/// (draft editor + action buttons + separators).
pub(crate) const FILE_EDITOR_BOTTOM_RESERVE: f32 = 140.0;
/// Maximum rows the chat input auto-grows to before its scroll area takes over.
pub(crate) const CHAT_INPUT_MAX_ROWS: usize = 6;
/// Assumed characters per row when estimating the chat input's wrapped-line
/// count. Kept conservative (low) so the estimate never undercounts and hides
/// text behind the editor's box.
pub(crate) const CHAT_INPUT_CHARS_PER_ROW: usize = 60;
/// Max characters of a tool-result snippet shown inline in the conversation.
pub(crate) const TOOL_RESULT_SNIPPET_LEN: usize = 160;
/// Max characters of a tool result persisted into session history.
pub(crate) const MAX_STORED_TOOL_RESULT_LEN: usize = 4096;
/// Max characters of a tool-result snippet shown in the event timeline.
pub(crate) const TIMELINE_RESULT_SNIPPET_LEN: usize = 120;
/// Debounce window for coalescing a burst of file-watcher events into one
/// workspace scan (76.1).
pub(crate) const WATCHER_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(300);
/// Skip OS notifications for this long after the app itself writes files
/// (76.2).
pub(crate) const SELF_WRITE_SUPPRESS_WINDOW: std::time::Duration =
    std::time::Duration::from_secs(2);
/// Upper bound on distinct cached file-reference scans (R18). Overflow clears
/// the whole cache; entries are cheap to recompute.
pub(crate) const REFERENCE_CACHE_MAX: usize = 256;
/// Upper bound on cached workspace-tree directory listings (M8); overflow
/// clears the cache, and entries are re-read on the next frame.
pub(crate) const TREE_DIR_CACHE_MAX: usize = 256;
/// Max characters of the editor selection injected by the "+ Selection" button.
pub(crate) const SELECTION_CONTEXT_MAX_LEN: usize = 4000;
/// Max width of the left side panels; keeps the conversation area usable at
/// narrow window sizes (the panels are resizable up to this bound).
pub(crate) const SIDE_PANEL_MAX_WIDTH: f32 = 300.0;
/// Max characters of a session row's last-message preview (74.5.3).
pub(crate) const SESSION_PREVIEW_LEN: usize = 40;
/// Maximum wrap width for prose paragraphs on wide windows; preserving the
/// measure aids long-text scanning (74.2.2). Code blocks keep their own
/// horizontal scrolling.
pub(crate) const PROSE_MAX_WIDTH: f32 = 960.0;
/// Upper bound on cached session previews; overflow clears the cache (74.5.3).
pub(crate) const SESSION_PREVIEW_CACHE_MAX: usize = 128;
/// Minimum width kept for the central pane when side panels are open, so
/// conversation/input controls never get crushed below a usable size.
pub(crate) const MIN_CENTRAL_WIDTH: f32 = 460.0;
/// Floor width kept for every other window when one panel is enlarged, so a
/// single panel can grow until the rest are just barely visible (10–20 px).
pub(crate) const MIN_PANEL_SIZE: f32 = 16.0;

/// Max width available to one panel: the full available width minus one floor
/// (`MIN_PANEL_SIZE`) per reserved window (central pane + every other visible
/// panel). Never below the floor itself.
pub(crate) fn panel_max_width(available: f32, reserved_slots: usize) -> f32 {
    (available - MIN_PANEL_SIZE * reserved_slots as f32).max(MIN_PANEL_SIZE)
}
/// Preferred default width of a side panel (clamped by the per-panel budget).
pub(crate) const DEFAULT_SIDE_PANEL_WIDTH: f32 = 220.0;
/// Default width of the agent timeline (right) panel.
pub(crate) const AGENT_TIMELINE_DEFAULT_WIDTH: f32 = 320.0;
/// Default inner viewport size for the window (L8).
pub(crate) const DEFAULT_VIEWPORT_SIZE: [f32; 2] = [900.0, 700.0];
/// Delay value used when the send-later form opens (L8).
pub(crate) const DEFAULT_SEND_LATER_DELAY: u64 = 1;
/// Interval value used by a new automation draft (L8).
pub(crate) const DEFAULT_AUTOMATION_INTERVAL_VALUE: u64 = 1;
/// Seconds between background scheduler/automation ticks (L8).
pub(crate) const BACKGROUND_TICKER_INTERVAL_SECS: u64 = 1;
/// Seconds between pending/automation list refreshes while the UI is open (L9).
pub(crate) const UI_LISTS_REFRESH_INTERVAL_SECS: u64 = 1;
/// Fraction of the context window at which the usage bar turns red (L9).
pub(crate) const CONTEXT_USAGE_WARN_FRAC: f32 = 0.8;
/// Width of the context-window usage progress bar (L9).
pub(crate) const CONTEXT_USAGE_BAR_WIDTH: f32 = 100.0;
/// Width of the in-conversation search input (L9).
pub(crate) const SEARCH_BAR_WIDTH: f32 = 180.0;
/// Width of the inline rename editor in the sessions panel (L9).
pub(crate) const SESSION_RENAME_WIDTH: f32 = 120.0;
/// Width of the global search input (L9).
pub(crate) const GLOBAL_SEARCH_WIDTH: f32 = 140.0;
/// Widths of the skill-override model/temperature/max-tokens inputs (L9).
pub(crate) const SKILL_OVERRIDE_MODEL_WIDTH: f32 = 160.0;
pub(crate) const SKILL_OVERRIDE_TEMP_WIDTH: f32 = 60.0;
pub(crate) const SKILL_OVERRIDE_MAX_TOKENS_WIDTH: f32 = 80.0;
/// Widths of the manual tool-test form inputs (L9).
pub(crate) const TOOL_TEST_TEXT_WIDTH: f32 = 180.0;
pub(crate) const TOOL_TEST_NUMBER_WIDTH: f32 = 80.0;
/// Widths of the automation editor name/prompt inputs (L9).
pub(crate) const AUTOMATION_NAME_WIDTH: f32 = 160.0;
pub(crate) const AUTOMATION_PROMPT_WIDTH: f32 = 220.0;
/// Expected UTC datetime format for send-later and automations (L10).
pub(crate) const DATETIME_FORMAT_HINT: &str = "YYYY-MM-DDTHH:MM[:SS]Z";

/// Background for non-current search matches.
pub(crate) const SEARCH_MATCH_BACKGROUND: egui::Color32 = egui::Color32::from_rgb(110, 95, 60);
/// Background for the active search match.
pub(crate) const SEARCH_CURRENT_BACKGROUND: egui::Color32 = egui::Color32::from_rgb(190, 150, 40);

pub(crate) const GIT_MODIFIED_COLOR: egui::Color32 = egui::Color32::from_rgb(230, 180, 60);
pub(crate) const GIT_STAGED_COLOR: egui::Color32 = egui::Color32::from_rgb(100, 200, 120);
pub(crate) const GIT_UNTRACKED_COLOR: egui::Color32 = egui::Color32::from_rgb(150, 150, 160);

/// Truncate `s` to at most `max` characters without splitting a UTF-8 scalar.
/// Borrows when no truncation is needed (L5).
pub(crate) fn truncate_chars(s: &str, max: usize) -> std::borrow::Cow<'_, str> {
    if s.chars().count() <= max {
        std::borrow::Cow::Borrowed(s)
    } else {
        std::borrow::Cow::Owned(s.chars().take(max).collect())
    }
}

/// Hint text shown in the chat input. The queue state is always visible
/// (57.7.2): when messages are queued behind the running turn, the count is
/// part of the hint instead of a separate transient label. Alt+Enter steers
/// a running agent (2026-11-22).
pub(crate) fn chat_input_hint(queued: usize) -> std::borrow::Cow<'static, str> {
    let base = "Type a message… (Enter send, Alt+Enter steer, Shift+Enter newline)";
    if queued == 0 {
        std::borrow::Cow::Borrowed(base)
    } else {
        std::borrow::Cow::Owned(format!("{base} — {queued} queued"))
    }
}

/// Max characters shown in a folded Thinking-block summary line.
pub(crate) const REASONING_SUMMARY_LEN: usize = 80;

/// Compact one-line summary for a folded thinking block: the head of the
/// reasoning text, with an ellipsis when it was truncated.
pub(crate) fn reasoning_summary(reasoning: &str) -> String {
    match truncate_chars(reasoning, REASONING_SUMMARY_LEN) {
        std::borrow::Cow::Borrowed(_) => reasoning.to_string(),
        std::borrow::Cow::Owned(head) => format!("{head}…"),
    }
}

/// Estimate the visual rows a chat draft occupies: one row per hard line plus
/// an allowance for soft-wrapped continuation lines. Used to auto-grow the
/// input editor with its content (conservative per-row width means the estimate
/// over-counts rather than hiding text).
pub(crate) fn draft_visual_rows(draft: &str) -> usize {
    let mut rows = 0usize;
    for line in draft.split('\n') {
        rows += 1 + line.chars().count().saturating_sub(1) / CHAT_INPUT_CHARS_PER_ROW;
    }
    rows.max(1)
}

/// Byte index of the start of 1-based `line` in `content`, clamped to the end
/// when the line does not exist.
pub(crate) fn line_start_byte_index(content: &str, line: usize) -> usize {
    content
        .split_inclusive('\n')
        .take(line.saturating_sub(1))
        .map(str::len)
        .sum()
}

/// A file/line reference found in chat text (`path[:line]`). Byte offsets are
/// into the original text so the UI can render it as a clickable link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FileReference {
    pub(crate) path:  String,
    pub(crate) line:  Option<usize>,
    pub(crate) start: usize,
    pub(crate) end:   usize,
}

/// Source extensions considered for file references. Other extensions are
/// unlikely to be code paths and would only add noise / false positives.
pub(crate) const FILE_REF_EXTENSIONS: &[&str] = &[
    "c", "cc", "cpp", "go", "h", "hpp", "html", "java", "js", "json", "lock", "lua", "md", "mod",
    "py", "rb", "rs", "sh", "sql", "sum", "toml", "ts", "txt", "yaml", "yml", "zig",
];

pub(crate) static FILE_REF_RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    let exts = FILE_REF_EXTENSIONS.join("|");
    regex::Regex::new(&format!(
        r"(?m)((?:/|\.{{0,2}}/)?[\w./\-]+\.(?:{exts}))(?::(\d+))?"
    ))
    .unwrap()
});

/// Find file/line references in `text` that resolve to existing regular files
/// under `workspace_root` (or absolute paths). Results are ordered by byte
/// offset in `text`.
pub(crate) fn find_file_references(
    text: &str,
    workspace_root: &std::path::Path,
) -> Vec<FileReference> {
    let mut refs = Vec::new();
    for caps in FILE_REF_RE.captures_iter(text) {
        let m = caps.get(0).expect("capture 0 always present");
        let Some(path_m) = caps.get(1) else {
            continue;
        };
        let path = path_m.as_str();
        let candidate = PathBuf::from(path);
        let resolved = if candidate.is_absolute() {
            candidate
        } else {
            workspace_root.join(&candidate)
        };
        if !resolved.is_file() {
            continue;
        }
        let line = caps.get(2).and_then(|g| g.as_str().parse::<usize>().ok());
        refs.push(FileReference {
            path: path.to_string(),
            line,
            start: m.start(),
            end: m.end(),
        });
    }
    refs
}

/// Build the conversation-visible JSON for a completed tool step, capping the
/// stored result length so large tool outputs cannot bloat persisted sessions.
pub(crate) fn build_tool_step(
    id: &str,
    name: &str,
    arguments: &serde_json::Value,
    result: &str,
) -> serde_json::Value {
    let result = truncate_chars(result, MAX_STORED_TOOL_RESULT_LEN);
    lithe_rs::proxy::agent::tool_call_step_value(id, name, arguments, &result)
}

/// Truncate preserved agent history to just before the assistant message that
/// issued the given tool call, so re-running lets the model re-attempt that
/// step with prior context intact (70.2). `None` if the call id is not found.
pub(crate) fn truncated_history_for_retry(history: &[Value], call_id: &str) -> Option<Vec<Value>> {
    for (i, msg) in history.iter().enumerate() {
        let issued = msg
            .get("tool_calls")
            .and_then(|c| c.as_array())
            .is_some_and(|calls| {
                calls
                    .iter()
                    .any(|c| c.get("id").and_then(|i| i.as_str()) == Some(call_id))
            });
        if issued {
            return Some(history[..i].to_vec());
        }
    }
    None
}

/// Label/color pair for a tool-kind badge in timeline views (L13).
#[derive(Clone, Copy)]
pub(crate) struct Badge {
    pub(crate) label: &'static str,
    pub(crate) color: egui::Color32,
}

/// Deterministic badge for a tool kind in the event timeline.
pub(crate) fn tool_kind_badge(kind: ToolKind) -> Badge {
    let (label, color) = match kind {
        ToolKind::Read => ("READ", egui::Color32::GREEN),
        ToolKind::Write => ("WRITE", egui::Color32::ORANGE),
        ToolKind::Search => ("SEARCH", egui::Color32::PURPLE),
        ToolKind::Command => ("CMD", egui::Color32::RED),
        ToolKind::List => ("LIST", egui::Color32::BLUE),
        ToolKind::Generic => ("TOOL", egui::Color32::LIGHT_BLUE),
    };
    Badge { label, color }
}

/// Deterministic badge for a tool name in the event timeline.
pub(crate) fn tool_badge(name: &str) -> Badge { tool_kind_badge(ToolKind::of(name)) }

/// Log a failed persistence write instead of silently ignoring it.
pub(crate) fn log_io_error(action: &str, result: std::io::Result<()>) {
    if let Err(e) = result {
        tracing::warn!(action, error = %e, "persist failed");
    }
}

pub(crate) fn load_history(path: &PathBuf) -> Vec<Message> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}
