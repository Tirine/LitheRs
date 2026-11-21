use {
    eframe::egui,
    lithe_proxy::{
        bootstrap,
        config::Config,
        proxy::{
            agent::{
                AgentEvent,
                AgentState,
                FieldKind,
                FormModel,
                ListDirTool,
                ReadFileTool,
                RunCommandTool,
                SearchTool,
                Skill,
                Tool,
                ToolKind,
                WriteFileTool,
                git_status::{FileDiff, FileStatus, GitStatus, StatusKind, display_kind},
                summarize_turn,
                summary_line,
            },
            chat_session::{AgentRunOptions, ChatSession},
            markdown,
            panels,
            session_store::{SessionMessage, SessionStore},
            ui_state,
        },
        router::DEFAULT_COMPACTOR_BUDGET,
    },
    serde::{Deserialize, Serialize},
    serde_json::{Value, json},
    std::{
        cell::RefCell,
        collections::{HashMap, HashSet, VecDeque},
        hash::{Hash, Hasher},
        path::PathBuf,
        sync::{Arc, Mutex},
    },
};

const DEFAULT_MODEL: &str = "mix (default)";

/// Upper bound on global search results shown at once.
const MAX_GLOBAL_SEARCH_HITS: usize = 50;
/// Upper bound on the in-memory agent-event ring buffer.
const MAX_EVENT_LOG_LEN: usize = 500;
/// Vertical space reserved below the message list (input area + footer). This
/// must cover the chat input's maximum grown height (see CHAT_INPUT_MAX_ROWS)
/// plus its action buttons, so the input never pushes past the window bottom.
const MESSAGE_LIST_BOTTOM_RESERVE: f32 = 180.0;
/// Minimum height of the file editor scroll area.
const FILE_EDITOR_HEIGHT: f32 = 160.0;
/// Vertical space reserved below the open file editor for the input area
/// (draft editor + action buttons + separators).
const FILE_EDITOR_BOTTOM_RESERVE: f32 = 140.0;
/// Maximum rows the chat input auto-grows to before its scroll area takes over.
const CHAT_INPUT_MAX_ROWS: usize = 6;
/// Assumed characters per row when estimating the chat input's wrapped-line
/// count. Kept conservative (low) so the estimate never undercounts and hides
/// text behind the editor's box.
const CHAT_INPUT_CHARS_PER_ROW: usize = 60;
/// Max characters of a tool-result snippet shown inline in the conversation.
const TOOL_RESULT_SNIPPET_LEN: usize = 160;
/// Max characters of a tool result persisted into session history.
const MAX_STORED_TOOL_RESULT_LEN: usize = 4096;
/// Max characters of a tool-result snippet shown in the event timeline.
const TIMELINE_RESULT_SNIPPET_LEN: usize = 120;
/// Upper bound on distinct cached file-reference scans (R18). Overflow clears
/// the whole cache; entries are cheap to recompute.
const REFERENCE_CACHE_MAX: usize = 256;
/// Max characters of the editor selection injected by the "+ Selection" button.
const SELECTION_CONTEXT_MAX_LEN: usize = 4000;
/// Max width of the left side panels; keeps the conversation area usable at
/// narrow window sizes (the panels are resizable up to this bound).
const SIDE_PANEL_MAX_WIDTH: f32 = 300.0;
/// Minimum width kept for the central pane when side panels are open, so
/// conversation/input controls never get crushed below a usable size.
const MIN_CENTRAL_WIDTH: f32 = 460.0;
/// Preferred default width of a side panel (clamped by the per-panel budget).
const DEFAULT_SIDE_PANEL_WIDTH: f32 = 220.0;
/// Default width of the agent timeline (right) panel.
const AGENT_TIMELINE_DEFAULT_WIDTH: f32 = 320.0;

/// Background for non-current search matches.
const SEARCH_MATCH_BACKGROUND: egui::Color32 = egui::Color32::from_rgb(110, 95, 60);
/// Background for the active search match.
const SEARCH_CURRENT_BACKGROUND: egui::Color32 = egui::Color32::from_rgb(190, 150, 40);

const GIT_MODIFIED_COLOR: egui::Color32 = egui::Color32::from_rgb(230, 180, 60);
const GIT_STAGED_COLOR: egui::Color32 = egui::Color32::from_rgb(100, 200, 120);
const GIT_UNTRACKED_COLOR: egui::Color32 = egui::Color32::from_rgb(150, 150, 160);

/// Truncate `s` to at most `max` characters without splitting a UTF-8 scalar.
fn truncate_chars(s: &str, max: usize) -> String { s.chars().take(max).collect() }

/// Max characters shown in a folded Thinking-block summary line.
const REASONING_SUMMARY_LEN: usize = 80;

/// Compact one-line summary for a folded thinking block: the head of the
/// reasoning text, with an ellipsis when it was truncated.
fn reasoning_summary(reasoning: &str) -> String {
    let total_chars = reasoning.chars().count();
    let head = truncate_chars(reasoning, REASONING_SUMMARY_LEN);
    if head.chars().count() < total_chars {
        format!("{head}…")
    } else {
        head
    }
}

/// Estimate the visual rows a chat draft occupies: one row per hard line plus
/// an allowance for soft-wrapped continuation lines. Used to auto-grow the
/// input editor with its content (conservative per-row width means the estimate
/// over-counts rather than hiding text).
fn draft_visual_rows(draft: &str) -> usize {
    let mut rows = 0usize;
    for line in draft.split('\n') {
        rows += 1 + line.chars().count().saturating_sub(1) / CHAT_INPUT_CHARS_PER_ROW;
    }
    rows.max(1)
}

/// Byte index of the start of 1-based `line` in `content`, clamped to the end
/// when the line does not exist.
fn line_start_byte_index(content: &str, line: usize) -> usize {
    content
        .split_inclusive('\n')
        .take(line.saturating_sub(1))
        .map(str::len)
        .sum()
}

/// A file/line reference found in chat text (`path[:line]`). Byte offsets are
/// into the original text so the UI can render it as a clickable link.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FileReference {
    path:  String,
    line:  Option<usize>,
    start: usize,
    end:   usize,
}

/// Source extensions considered for file references. Other extensions are
/// unlikely to be code paths and would only add noise / false positives.
const FILE_REF_EXTENSIONS: &[&str] = &[
    "c", "cc", "cpp", "go", "h", "hpp", "html", "java", "js", "json", "lock", "lua", "md", "mod",
    "py", "rb", "rs", "sh", "sql", "sum", "toml", "ts", "txt", "yaml", "yml", "zig",
];

static FILE_REF_RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    let exts = FILE_REF_EXTENSIONS.join("|");
    regex::Regex::new(&format!(
        r"(?m)((?:/|\.{{0,2}}/)?[\w./\-]+\.(?:{exts}))(?::(\d+))?"
    ))
    .unwrap()
});

/// Find file/line references in `text` that resolve to existing regular files
/// under `workspace_root` (or absolute paths). Results are ordered by byte
/// offset in `text`.
fn find_file_references(text: &str, workspace_root: &std::path::Path) -> Vec<FileReference> {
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
fn build_tool_step(
    id: &str,
    name: &str,
    arguments: &serde_json::Value,
    result: &str,
) -> serde_json::Value {
    let result = truncate_chars(result, MAX_STORED_TOOL_RESULT_LEN);
    lithe_proxy::proxy::agent::tool_call_step_value(id, name, arguments, &result)
}

/// Truncate preserved agent history to just before the assistant message that
/// issued the given tool call, so re-running lets the model re-attempt that
/// step with prior context intact (70.2). `None` if the call id is not found.
fn truncated_history_for_retry(history: &[Value], call_id: &str) -> Option<Vec<Value>> {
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

/// Deterministic badge label and color for a tool kind in the event timeline.
fn tool_kind_badge(kind: ToolKind) -> (&'static str, egui::Color32) {
    match kind {
        ToolKind::Read => ("READ", egui::Color32::GREEN),
        ToolKind::Write => ("WRITE", egui::Color32::ORANGE),
        ToolKind::Search => ("SEARCH", egui::Color32::PURPLE),
        ToolKind::Command => ("CMD", egui::Color32::RED),
        ToolKind::List => ("LIST", egui::Color32::BLUE),
        ToolKind::Generic => ("TOOL", egui::Color32::LIGHT_BLUE),
    }
}

/// Deterministic badge label and color for a tool name in the event timeline.
fn tool_badge(name: &str) -> (&'static str, egui::Color32) { tool_kind_badge(ToolKind::of(name)) }

fn main() -> eframe::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("failed to start tokio runtime");
    let _guard = runtime.enter();

    let config_path = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("config.json"));
    let config = Config::load(&config_path).expect("failed to load config");

    let boot = bootstrap::build_state(&config).expect("failed to build state");
    bootstrap::spawn_reload(boot.state.0.clone(), config_path.clone());

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([900.0, 700.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Lithe UI",
        options,
        Box::new(move |cc| {
            install_fonts(&cc.egui_ctx, &config.extra_fonts);
            Ok(Box::new(LitheApp::new(
                boot,
                runtime,
                config.max_agent_iterations,
                config.visible_messages,
                config.show_more_increment,
                config.session_list_page_size,
                config.history_file.clone(),
                config.session_dir.clone(),
                config_path.clone(),
            )))
        }),
    )
}

/// Candidate system font files, in load order, covering the scripts we want
/// to render. Each file is appended as a fallback to the proportional and
/// monospace families, so glyphs missing from the previous font fall through
/// to the next. Missing files are simply skipped (egui defaults remain).
const FONT_CANDIDATES: &[&str] = &[
    // Latin, Cyrillic, Greek
    "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
    // CJK (Chinese / Japanese / Korean) — TrueType collection, face index 0
    "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
    // Arabic
    "/usr/share/fonts/truetype/noto/NotoSansArabic-Regular.ttf",
    // Devanagari (Hindi, etc.)
    "/usr/share/fonts/truetype/noto/NotoSansDevanagari-Regular.ttf",
    // Thai
    "/usr/share/fonts/truetype/noto/NotoSansThai-Regular.ttf",
    // Hebrew
    "/usr/share/fonts/truetype/noto/NotoSansHebrew-Regular.ttf",
    // Korean / Japanese single-face fallbacks (if the TTC is unavailable)
    "/usr/share/fonts/truetype/noto/NotoSansKR-Regular.ttf",
    "/usr/share/fonts/truetype/noto/NotoSansJP-Regular.ttf",
    "/usr/share/fonts/truetype/noto/NotoSansSC-Regular.ttf",
];

fn install_fonts(ctx: &egui::Context, extra: &[String]) {
    let mut fonts = egui::FontDefinitions::default();
    let mut installed = 0usize;

    // Configured fonts go first in the fallback chain, so a user's preferred
    // font wins over the built-in candidates for the glyphs it covers.
    for (i, path) in extra.iter().enumerate() {
        let Ok(bytes) = std::fs::read(path) else {
            tracing::warn!(path, "extra font missing; skipping");
            continue;
        };
        let name = format!("extra-font-{i}");
        fonts
            .font_data
            .insert(name.clone(), egui::FontData::from_owned(bytes).into());
        for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
            if let Some(list) = fonts.families.get_mut(&family) {
                list.push(name.clone());
            }
        }
        installed += 1;
    }

    for (i, path) in FONT_CANDIDATES.iter().enumerate() {
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        let name = format!("noto-fallback-{i}");
        fonts
            .font_data
            .insert(name.clone(), egui::FontData::from_owned(bytes).into());
        for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
            if let Some(list) = fonts.families.get_mut(&family) {
                list.push(name.clone());
            }
        }
        installed += 1;
    }
    tracing::info!(installed, "installed fallback fonts for non-Latin scripts");
    ctx.set_fonts(fonts);
}

#[derive(Serialize, Deserialize, Default)]
struct Message {
    role:       String,
    content:    String,
    /// Optional reasoning/thinking text, rendered separately from content.
    reasoning:  Option<String>,
    tool_calls: Vec<serde_json::Value>,
}

/// A tool call that has started but not yet finished. `interrupted` is set
/// when Stop aborts the run while the tool is still executing, so the row
/// remains visible (marked stopped) instead of disappearing.
struct PendingToolCall {
    name:        String,
    arguments:   serde_json::Value,
    interrupted: bool,
}

impl From<SessionMessage> for Message {
    fn from(m: SessionMessage) -> Self {
        Self {
            role:       m.role,
            content:    m.content,
            reasoning:  m.reasoning,
            tool_calls: m.tool_calls.unwrap_or_default(),
        }
    }
}

impl From<&Message> for SessionMessage {
    fn from(m: &Message) -> Self {
        Self {
            role:       m.role.clone(),
            content:    m.content.clone(),
            reasoning:  m.reasoning.clone(),
            tool_calls: Some(m.tool_calls.clone()),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Chat,
    Agent,
}

/// How the most recent agent run ended, parsed from the `_lithe_agent` meta
/// field. Drives the Continue / Try again buttons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AgentOutcome {
    /// Hit the iteration cap; the run can continue from preserved history.
    Cap,
    /// Ended in a genuine error; the last turn can be retried.
    Error,
}

impl AgentOutcome {
    fn from_meta(value: &str) -> Option<Self> {
        match value {
            "cap" => Some(Self::Cap),
            "error" => Some(Self::Error),
            _ => None,
        }
    }
}

/// Outcome of a background manual-summarize (Phase 65.3).
enum SummarizeOutcome {
    /// The rebuilt message array (head + summary + retained tail).
    Done(Vec<serde_json::Value>),
    /// The compactor rejected the request (e.g. no compactor configured).
    Failed(String),
}

/// Editable per-skill override draft. Empty strings mean "unset".
#[derive(Clone, Default)]
struct SkillOverrideDraft {
    model:       String,
    temperature: String,
    max_tokens:  String,
}

impl SkillOverrideDraft {
    fn from_override(spec: &lithe_proxy::config::SkillOverride) -> Self {
        Self {
            model:       spec.model.clone().unwrap_or_default(),
            temperature: spec.temperature.map(|t| t.to_string()).unwrap_or_default(),
            max_tokens:  spec.max_tokens.map(|t| t.to_string()).unwrap_or_default(),
        }
    }

    fn to_override(&self) -> lithe_proxy::config::SkillOverride {
        lithe_proxy::config::SkillOverride {
            model:       (!self.model.trim().is_empty()).then(|| self.model.trim().to_string()),
            temperature: self.temperature.trim().parse::<f64>().ok(),
            max_tokens:  self.max_tokens.trim().parse::<u64>().ok(),
        }
    }
}

struct LitheApp {
    state:                         lithe_proxy::proxy::SharedState,
    session:                       ChatSession,
    runtime:                       tokio::runtime::Runtime,
    messages:                      Vec<Message>,
    /// Monotonic version of `messages`, bumped on every mutation; lets the
    /// status footer cache its token estimate across frames (R14).
    messages_version:              u64,
    /// Cached conversation token estimate for the last `messages_version`.
    cached_token_estimate:         u64,
    /// The `messages_version` the cached estimate was computed for.
    cached_token_estimate_version: u64,
    models:                        Vec<String>,
    model:                         String,
    input:                         String,
    loading:                       bool,
    queue: lithe_proxy::utils::deque::HybridDeque<
        String,
        { lithe_proxy::utils::budgets::ui::PENDING_QUEUE },
    >,
    visible:                       usize,
    active_abort:                  Option<tokio::task::AbortHandle>,
    active_cancel:                 Option<tokio_util::sync::CancellationToken>,
    run_stopped:                   bool,
    mode:                          Mode,
    agent_state:                   Arc<Mutex<AgentState>>,
    skills:                        Vec<Arc<dyn Skill>>,
    expanded_dirs:                 HashSet<String>,
    open_file:                     Option<String>,
    /// Workspace-relative path highlighted in the tree (last opened).
    highlight_path:                Option<String>,
    edited_content:                String,
    /// Line to jump to after opening a file via a reference (66.1).
    open_file_line:                Option<usize>,
    /// One-shot line jump request for the file editor (consumed on the next
    /// frame the editor renders; R16).
    pending_editor_scroll_line:    Option<usize>,
    /// Memoized file-reference scans keyed by a hash of (text, workspace root),
    /// so per-frame rendering does not re-run the regex and `is_file` stat for
    /// unchanged messages (R18). `RefCell` keeps the cache mutable without
    /// forcing `&mut self` on the render path (which runs inside loops that
    /// borrow `self.messages`).
    reference_cache:               RefCell<HashMap<u64, std::sync::Arc<Vec<FileReference>>>>,
    max_agent_iterations:          usize,
    visible_messages:              usize,
    show_more_increment:           usize,
    /// Session store and current session ID.
    store:                         SessionStore,
    current_session_id:            Option<String>,
    session_list_page:             usize,
    session_list_page_size:        usize,
    session_dir:                   String,
    renaming_session:              bool,
    rename_buffer:                 String,
    /// deployment key that served the most recent completed turn (if any).
    last_served:                   Option<String>,
    /// Structured agent events from the most recent agent run (inspector).
    agent_events:                  std::collections::VecDeque<AgentEvent>,
    agent_events_rx:               Option<tokio::sync::mpsc::UnboundedReceiver<AgentEvent>>,
    show_agent_events:             bool,
    /// Show the raw one-line-per-event dump instead of the timeline/summary.
    agent_timeline_raw:            bool,
    /// Expand the timeline detail rows (summary is the default once a run
    /// ends).
    agent_timeline_details:        bool,
    config_path:                   PathBuf,
    /// Result of the most recent UI-triggered config reload.
    reload_status:                 String,
    /// Outcome of the most recent agent run (`cap` | `error`), from the
    /// `_lithe_agent` meta field. Drives Continue / Try again buttons.
    last_agent_outcome:            Option<AgentOutcome>,
    /// Preserved agent message history (assistant + tool results) from the
    /// most recent run, used to resume after the iteration cap.
    last_agent_history:            Option<Vec<serde_json::Value>>,
    /// Which left side panels are shown (session-scoped).
    panel_visibility:              lithe_proxy::proxy::panels::PanelVisibility,
    /// Pending sends received from the background scheduler.
    pending_due:                   VecDeque<lithe_proxy::proxy::scheduler::PendingSend>,
    /// Receiver for due pending sends.
    pending_rx:
        Option<tokio::sync::mpsc::UnboundedReceiver<lithe_proxy::proxy::scheduler::PendingSend>>,
    /// Delay amount for "Send later" quick scheduling.
    send_later_delay:              u64,
    /// Delay unit for "Send later" quick scheduling.
    send_later_unit:               lithe_proxy::proxy::delay::DelayUnit,
    /// Optional absolute UTC datetime text for "Send later".
    send_later_datetime:           String,
    /// Whether the schedule form is shown.
    show_schedule_form:            bool,
    /// Cached pending sends for the Pending list.
    pending_list:                  Vec<lithe_proxy::proxy::scheduler::PendingSend>,
    /// Last time the pending list was reloaded from disk.
    last_pending_refresh:          std::time::Instant,
    /// Automations received from the background scheduler.
    automation_fire:               VecDeque<lithe_proxy::proxy::automation::AutomationRun>,
    /// Receiver for due automations.
    automation_rx:
        Option<tokio::sync::mpsc::UnboundedReceiver<lithe_proxy::proxy::automation::AutomationRun>>,
    /// Cached automations for the Automations list/editor.
    automations:                   Vec<lithe_proxy::proxy::automation::Automation>,
    /// Editor draft state for a new automation.
    automation_editor:             Option<AutomationDraft>,
    /// Search query for in-conversation search.
    search_query:                  String,
    /// Whether search query is a regex.
    search_regex:                  bool,
    /// Indices of messages matching the search query.
    search_results: lithe_proxy::utils::vec::HybridVec<
        usize,
        { lithe_proxy::utils::budgets::ui::SEARCH_RESULTS },
    >,
    /// Currently selected match index in `search_results`.
    current_match:                 Option<usize>,
    /// Message index to scroll to (search navigation).
    need_scroll_to:                Option<usize>,
    /// Global (cross-session) search query.
    global_search_query:           String,
    /// Whether global search uses regex.
    global_search_regex:           bool,
    /// Cached global search results.
    global_search_hits:            Vec<lithe_proxy::proxy::search::GlobalHit>,
    /// Per-skill override editor drafts (keyed by skill name).
    skill_override_drafts:         HashMap<String, SkillOverrideDraft>,
    /// Status message from the last skill-override save.
    skill_override_status:         String,
    /// Git status markers for the workspace tree.
    git_status:                    lithe_proxy::proxy::agent::git_status::GitStatus,
    /// Unified diffs for tracked workspace changes (66.2), refreshed with
    /// `git_status`.
    git_diffs:                     Vec<lithe_proxy::proxy::agent::git_status::FileDiff>,
    /// Tool-test form: selected tool, its form model, and field input state.
    tool_test_tool:                Option<String>,
    tool_test_model:               Option<FormModel>,
    /// Tool name the current `tool_test_model` was built for.
    tool_test_model_for:           Option<String>,
    tool_test_texts:               HashMap<String, String>,
    tool_test_bools:               HashMap<String, bool>,
    tool_test_result:              String,
    /// Last time the workspace tree/git status auto-refreshed.
    last_workspace_refresh:        std::time::Instant,
    /// Receiver for an in-flight background workspace git scan (R15); `None`
    /// when no scan is running.
    workspace_rx: Option<tokio::sync::mpsc::UnboundedReceiver<(GitStatus, Vec<FileDiff>)>>,
    /// Whether tool calls are rendered inside the conversation (persisted
    /// across restarts; falls back to the config default).
    show_tool_calls:               bool,
    /// Whether reasoning/thinking blocks are rendered inside the conversation
    /// (persisted across restarts; falls back to the config default).
    show_reasoning:                bool,
    /// When true, completed messages open with their Thinking block collapsed
    /// to a summary line; while streaming the block stays open (config).
    auto_fold_reasoning:           bool,
    /// Per-run reasoning effort override for the active deployment (`minimal`/
    /// `low`/`medium`/`high`/`xhigh`); `None` = off (let the proxy's config
    /// apply). Persisted across restarts.
    reasoning_effort:              Option<String>,
    /// Message indices whose Thinking block the user has expanded (completed
    /// messages); streaming messages are always expanded regardless.
    expanded_thinking:             std::collections::HashSet<usize>,
    /// Tool calls started during an agent run but not yet finished, keyed by
    /// call id -> `PendingToolCall`, so a Finished event can pair with its
    /// Started event to render a complete tool step. Inline up to the budgeted
    /// capacity, spilling to the heap beyond it.
    pending_tool_calls: lithe_proxy::utils::map::HybridMap<
        String,
        PendingToolCall,
        { lithe_proxy::utils::budgets::ui::PENDING_TOOL_CALLS },
    >,
    /// Preview of a manual compaction: (plan, window_size_turns).
    summarize_preview:             Option<(lithe_proxy::proxy::compaction::BufferPreview, usize)>,
    /// Receiver for the result of an in-flight manual summarize (65.3).
    summarize_rx:                  Option<tokio::sync::mpsc::UnboundedReceiver<SummarizeOutcome>>,
    /// Status line from the last summarize attempt (empty when clean).
    summarize_status:              String,
    /// Free-form scratchpad notes for the current session (69.3).
    scratchpad:                    String,
    /// Scratchpad text edited since the last persist.
    scratchpad_dirty:              bool,
    /// Whether the scratchpad is fed to the agent as system context.
    include_scratchpad_in_context: bool,
    /// Current text selection in the open file editor (for the "+ Selection"
    /// context button), refreshed each frame while a file is open.
    editor_selection:              Option<String>,
}

/// Draft for the automation editor; built into an `Automation` on save.
#[derive(Clone)]
struct AutomationDraft {
    name:              String,
    prompt:            String,
    enabled:           bool,
    use_interval:      bool,
    interval_value:    u64,
    interval_unit:     lithe_proxy::proxy::delay::DelayUnit,
    use_datetime:      bool,
    datetime:          String,
    target_new:        bool,
    target_session_id: Option<String>,
    mode:              lithe_proxy::proxy::automation::AutomationMode,
}

impl AutomationDraft {
    fn new() -> Self {
        Self {
            name:              String::new(),
            prompt:            String::new(),
            enabled:           true,
            use_interval:      true,
            interval_value:    1,
            interval_unit:     lithe_proxy::proxy::delay::DelayUnit::Hours,
            use_datetime:      false,
            datetime:          String::new(),
            target_new:        false,
            target_session_id: None,
            mode:              lithe_proxy::proxy::automation::AutomationMode::Chat,
        }
    }
}

impl LitheApp {
    #[allow(clippy::too_many_arguments)]
    fn new(
        boot: bootstrap::Bootstrapped,
        runtime: tokio::runtime::Runtime,
        max_agent_iterations: usize,
        visible_messages: usize,
        show_more_increment: usize,
        session_list_page_size: usize,
        history_file: String,
        session_dir: String,
        config_path: PathBuf,
    ) -> Self {
        let mut models = boot.state.0.router().chat_model_ids();
        models.insert(0, DEFAULT_MODEL.to_string());

        let (store, current_session_id, messages, visible) = Self::bootstrap_session_store(
            &PathBuf::from(&history_file),
            &session_dir,
            visible_messages,
        );
        let cfg = boot.state.0.config.read().unwrap();
        let allowed_run_commands = cfg.allowed_run_commands.clone();
        let run_command_timeout_secs = cfg.run_command_timeout_secs;
        let (agent_state, skills) =
            Self::setup_agent_state(allowed_run_commands, run_command_timeout_secs);

        // Seed per-skill override editor drafts from config, covering both
        // loaded skills and any configured overrides for unloaded skills.
        let configured_overrides = boot.state.0.config.read().unwrap().skill_overrides.clone();
        let mut skill_override_drafts = HashMap::new();
        for skill in &skills {
            let name = skill.name().to_string();
            let draft = configured_overrides
                .get(&name)
                .map(SkillOverrideDraft::from_override)
                .unwrap_or_default();
            skill_override_drafts.insert(name, draft);
        }
        for (name, spec) in &configured_overrides {
            skill_override_drafts
                .entry(name.clone())
                .or_insert_with(|| SkillOverrideDraft::from_override(spec));
        }

        // Restore persisted UI state: Chat/Agent mode and the tool-call
        // toggle (falls back to defaults for absent fields).
        let ui_state =
            ui_state::load_ui_state(&ui_state::ui_state_path(std::path::Path::new(&session_dir)));
        let mode = match ui_state.mode.as_deref() {
            Some("agent") => Mode::Agent,
            _ => Mode::Chat,
        };
        let default_show_tool_calls = boot
            .state
            .0
            .config
            .read()
            .unwrap()
            .show_tool_calls_in_conversation;
        let show_tool_calls = ui_state.show_tool_calls.unwrap_or(default_show_tool_calls);

        let cfg = boot.state.0.config.read().unwrap();
        let default_show_reasoning = cfg.show_reasoning_in_conversation;
        let show_reasoning = ui_state.show_reasoning.unwrap_or(default_show_reasoning);
        let auto_fold_reasoning = cfg.auto_fold_reasoning;
        let reasoning_effort = ui_state.reasoning_effort.clone();
        drop(cfg);

        let include_scratchpad_in_context = ui_state.include_scratchpad_in_context.unwrap_or(false);
        let initial_scratchpad = current_session_id
            .as_ref()
            .map(|id| store.load_scratchpad(id))
            .unwrap_or_default();

        let mut app = Self {
            state: boot.state.clone(),
            session: ChatSession::new(boot.state.0.clone()),
            runtime,
            messages,
            models,
            model: DEFAULT_MODEL.to_string(),
            input: String::new(),
            loading: false,
            queue: lithe_proxy::utils::deque::HybridDeque::new(),
            visible,
            active_abort: None,
            active_cancel: None,
            run_stopped: false,
            mode,
            agent_state: Arc::new(Mutex::new(agent_state)),
            skills,
            expanded_dirs: HashSet::new(),
            open_file: None,
            highlight_path: None,
            edited_content: String::new(),
            open_file_line: None,
            pending_editor_scroll_line: None,
            reference_cache: RefCell::new(HashMap::new()),
            messages_version: 0,
            cached_token_estimate: 0,
            cached_token_estimate_version: u64::MAX,
            max_agent_iterations,
            visible_messages,
            show_more_increment,
            store,
            current_session_id,
            session_list_page: session_list_page_size,
            session_list_page_size,
            session_dir,
            renaming_session: false,
            rename_buffer: String::new(),
            last_served: None,
            agent_events: VecDeque::new(),
            agent_events_rx: None,
            show_agent_events: false,
            agent_timeline_raw: false,
            agent_timeline_details: false,
            config_path,
            reload_status: String::new(),
            last_agent_outcome: None,
            last_agent_history: None,
            panel_visibility: lithe_proxy::proxy::panels::PanelVisibility::default(),
            pending_due: VecDeque::new(),
            pending_rx: None,
            send_later_delay: 1,
            send_later_unit: lithe_proxy::proxy::delay::DelayUnit::Minutes,
            send_later_datetime: String::new(),
            show_schedule_form: false,
            pending_list: Vec::new(),
            last_pending_refresh: std::time::Instant::now(),
            automation_fire: VecDeque::new(),
            automation_rx: None,
            automations: Vec::new(),
            automation_editor: None,
            search_query: String::new(),
            search_regex: false,
            search_results: lithe_proxy::utils::vec::HybridVec::new(),
            current_match: None,
            need_scroll_to: None,
            global_search_query: String::new(),
            global_search_regex: false,
            global_search_hits: Vec::new(),
            skill_override_drafts,
            skill_override_status: String::new(),
            git_status: lithe_proxy::proxy::agent::git_status::GitStatus::default(),
            git_diffs: Vec::new(),
            tool_test_tool: None,
            tool_test_model: None,
            tool_test_model_for: None,
            tool_test_texts: HashMap::new(),
            tool_test_bools: HashMap::new(),
            tool_test_result: String::new(),
            last_workspace_refresh: std::time::Instant::now(),
            workspace_rx: None,
            show_tool_calls,
            show_reasoning,
            auto_fold_reasoning,
            reasoning_effort,
            expanded_thinking: HashSet::new(),
            pending_tool_calls: lithe_proxy::utils::map::HybridMap::new(),
            summarize_preview: None,
            summarize_rx: None,
            summarize_status: String::new(),
            scratchpad: initial_scratchpad,
            scratchpad_dirty: false,
            include_scratchpad_in_context,
            editor_selection: None,
        };

        app.spawn_background_tickers();
        app
    }

    /// Load the session store, restoring from the legacy single history file
    /// on first run. Returns the store, the active session id, its messages,
    /// and the initial number of visible messages.
    fn bootstrap_session_store(
        history_path: &PathBuf,
        session_dir: &str,
        visible_messages: usize,
    ) -> (SessionStore, Option<String>, Vec<Message>, usize) {
        let store = SessionStore::new(session_dir);
        let metas = store.list();
        let current_session_id = if metas.is_empty() {
            let old_msgs = load_history(history_path);
            let id = store.create("Default Session");
            if !old_msgs.is_empty() {
                let session_msgs: Vec<SessionMessage> =
                    old_msgs.iter().map(SessionMessage::from).collect();
                store.save(&id, &session_msgs);
            }
            Some(id)
        } else {
            Some(metas[0].id.clone())
        };

        let messages = if let Some(id) = &current_session_id {
            store.load(id).into_iter().map(Message::from).collect()
        } else {
            Vec::new()
        };
        let visible = messages.len().min(visible_messages);
        (store, current_session_id, messages, visible)
    }

    /// Register the built-in tools and load skills from `.agents/skills/`.
    fn setup_agent_state(
        allowed_run_commands: Option<Vec<String>>,
        run_command_timeout_secs: u64,
    ) -> (AgentState, Vec<Arc<dyn Skill>>) {
        let workspace_root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let mut agent_state = AgentState::new(workspace_root.clone());
        let pending = agent_state.pending_edits.clone();
        agent_state.register(Arc::new(ReadFileTool::with_pending(
            workspace_root.clone(),
            pending.clone(),
        )));
        agent_state.register(Arc::new(WriteFileTool::with_pending(
            workspace_root.clone(),
            pending,
        )));
        agent_state.register(Arc::new(ListDirTool::new(workspace_root.clone())));
        agent_state.register(Arc::new(SearchTool::new(workspace_root.clone())));
        agent_state.register(Arc::new(RunCommandTool::with_config(
            workspace_root,
            allowed_run_commands,
            run_command_timeout_secs,
        )));

        let mut skills = Vec::new();
        if let Ok(entries) = std::fs::read_dir(".agents/skills/") {
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_dir() {
                    continue;
                }
                let skill_md = path.join("SKILL.md");
                if skill_md.exists()
                    && let Ok(skill) = lithe_proxy::proxy::agent::load_skill_from_path(&skill_md)
                {
                    let skill = Arc::new(skill) as Arc<dyn Skill>;
                    agent_state.register_skill(skill.clone());
                    skills.push(skill);
                }
            }
        }
        (agent_state, skills)
    }

    /// Spawn a 1s background ticker that ships due pending sends and
    /// automations to the UI over unbounded channels.
    fn spawn_background_tickers(&mut self) {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        self.pending_rx = Some(rx);
        let (auto_tx, auto_rx) = tokio::sync::mpsc::unbounded_channel();
        self.automation_rx = Some(auto_rx);
        let session_dir = PathBuf::from(self.session_dir.clone());
        let runtime_handle = self.runtime.handle().clone();
        runtime_handle.spawn(async move {
            let mut ticker = tokio::time::interval(std::time::Duration::from_secs(1));
            loop {
                ticker.tick().await;
                let path = lithe_proxy::proxy::scheduler::pending_path(&session_dir);
                let pending = lithe_proxy::proxy::scheduler::load_pending(&path);
                let now = lithe_proxy::proxy::scheduler::now_secs();
                let (due, rest) = lithe_proxy::proxy::scheduler::partition_due(&pending, now);
                if !due.is_empty() {
                    for item in due {
                        let _ = tx.send(item);
                    }
                    log_io_error(
                        "save_pending",
                        lithe_proxy::proxy::scheduler::save_pending(&path, &rest),
                    );
                }

                // Automations: advance, persist the mutated state, and ship due
                // runs to the UI.
                let auto_path = lithe_proxy::proxy::automation::automations_path(&session_dir);
                let mut automations = lithe_proxy::proxy::automation::load_automations(&auto_path);
                let due_runs = lithe_proxy::proxy::automation::advance(&mut automations, now);
                if !due_runs.is_empty() {
                    for run in due_runs {
                        let _ = auto_tx.send(run);
                    }
                    log_io_error(
                        "save_automations",
                        lithe_proxy::proxy::automation::save_automations(&auto_path, &automations),
                    );
                }
            }
        });
    }

    /// Render the workspace file tree lazily: only directories in
    /// `expanded_dirs` are read and listed; all others are collapsed. Each
    /// expansion reads that directory on demand (no preload).
    fn show_tree(
        &mut self,
        ui: &mut egui::Ui,
        root: &std::path::Path,
        rel: &str,
        status: &HashMap<PathBuf, FileStatus>,
    ) {
        let Ok(entries) = lithe_proxy::proxy::agent::read_dir_entries(root, rel) else {
            return;
        };
        for entry in entries {
            let key = entry.rel_path.to_string_lossy().into_owned();
            if entry.is_dir {
                let open = self.expanded_dirs.contains(&key);
                let label = if open { "▼" } else { "▶" };
                ui.horizontal(|ui| {
                    if ui.small_button(label).clicked() {
                        if open {
                            self.expanded_dirs.remove(&key);
                        } else {
                            self.expanded_dirs.insert(key.clone());
                        }
                    }
                    if let Some(file_status) = status.get(&entry.rel_path).copied() {
                        self.git_marker(ui, file_status);
                    }
                    ui.label(format!("📁 {}", entry.name));
                });
                if open {
                    ui.indent(&key, |ui| {
                        self.show_tree(ui, root, &key, status);
                    });
                }
            } else {
                ui.horizontal(|ui| {
                    if ui.small_button("📄").clicked() {
                        self.open_file_by_path(&key);
                    }
                    if let Some(file_status) = status.get(&entry.rel_path).copied() {
                        self.git_marker(ui, file_status);
                    }
                    if self.highlight_path.as_deref() == Some(key.as_str()) {
                        ui.label(
                            egui::RichText::new(entry.name.clone())
                                .background_color(SEARCH_CURRENT_BACKGROUND),
                        );
                    } else {
                        ui.weak(entry.name.clone());
                    }
                });
            }
        }
    }

    /// Open a workspace-relative file in the editor (mirrors the tree's file
    /// button), expand its parent directories in the tree, and remember it as
    /// the highlighted path. Uses the same read path as the `read_file` tool.
    fn open_file_by_path(&mut self, path: &str) {
        let root = self.agent_state.lock().unwrap().workspace_root.clone();
        let read = lithe_proxy::proxy::agent::ReadFileTool::new(root);
        match read.execute(&json!({"path": path})) {
            Ok(text) => {
                tracing::debug!(path, len = text.len(), "open file in editor");
                self.open_file = Some(path.to_string());
                self.edited_content = text;
                self.open_file_line = None;
                self.pending_editor_scroll_line = None;
            },
            Err(e) => {
                tracing::warn!(path, error = %e, "failed to open file in editor");
                self.open_file = Some(path.to_string());
                self.edited_content = format!("# Error reading file\n{e}");
                self.open_file_line = None;
                self.pending_editor_scroll_line = None;
            },
        }
        let components: Vec<&str> = path.split('/').collect();
        let mut prefix = String::new();
        for component in &components[..components.len().saturating_sub(1)] {
            if component.is_empty() {
                continue;
            }
            if !prefix.is_empty() {
                prefix.push('/');
            }
            prefix.push_str(component);
            self.expanded_dirs.insert(prefix.clone());
        }
        self.highlight_path = Some(path.to_string());
    }

    /// Render the git status marker for a file-tree entry.
    fn git_marker(&self, ui: &mut egui::Ui, status: FileStatus) {
        let (glyph, color) = match display_kind(status) {
            Some(StatusKind::Staged) => ("+", GIT_STAGED_COLOR),
            Some(StatusKind::Modified) => ("M", GIT_MODIFIED_COLOR),
            Some(StatusKind::Untracked) => ("?", GIT_UNTRACKED_COLOR),
            None => return,
        };
        ui.colored_label(color, glyph);
    }

    fn submit(&mut self) {
        let prompt = self.input.clone();
        if prompt.trim().is_empty() {
            return;
        }
        self.input.clear();
        self.queue.push_back(prompt);
        self.drain_queue();
    }

    fn run_turn(&mut self, prompt: String) {
        // A fresh turn invalidates the previous agent run's outcome.
        self.last_agent_outcome = None;
        self.messages.push(Message {
            role:       "user".to_string(),
            content:    prompt.clone(),
            reasoning:  None,
            tool_calls: Vec::new(),
        });
        self.messages.push(Message {
            role:       "assistant".to_string(),
            content:    String::new(),
            reasoning:  None,
            tool_calls: Vec::new(),
        });
        self.mark_messages_changed();
        self.loading = true;
        self.run_stopped = false;

        let abort = match self.mode {
            Mode::Chat => {
                let body = self.build_chat_body(&prompt);
                self.session.send_on(&self.runtime.handle().clone(), body)
            },
            Mode::Agent => {
                let messages = self.agent_request_messages(&prompt);
                let model = if self.model == DEFAULT_MODEL {
                    "any".to_string()
                } else {
                    self.model.clone()
                };
                let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
                self.agent_events.clear();
                self.pending_tool_calls.clear();
                let cancel = tokio_util::sync::CancellationToken::new();
                self.active_cancel = Some(cancel.clone());
                self.agent_events_rx = Some(rx);
                self.session.run_agent_on_with_events(
                    &self.runtime.handle().clone(),
                    Arc::new(self.agent_state.lock().unwrap().clone()),
                    messages,
                    model,
                    self.max_agent_iterations,
                    AgentRunOptions {
                        events:           Some(tx),
                        reasoning_effort: self.reasoning_effort.clone(),
                        cancel:           Some(cancel),
                    },
                )
            },
        };
        self.active_abort = Some(abort);
    }

    /// System-context message carrying the scratchpad notes, when enabled and
    /// non-empty (69.3).
    fn scratchpad_system_message(&self) -> Option<Value> {
        if self.include_scratchpad_in_context {
            let notes = self.scratchpad.trim();
            if !notes.is_empty() {
                return Some(json!({"role": "system", "content": notes}));
            }
        }
        None
    }

    /// Build the agent-mode request messages from the visible conversation plus
    /// the new prompt, optionally prefixing the scratchpad as system context.
    fn agent_request_messages(&self, prompt: &str) -> Vec<Value> {
        let mut messages: Vec<Value> = self
            .messages
            .iter()
            .take(self.messages.len().saturating_sub(1))
            .filter(|m| !m.content.is_empty())
            .map(|m| json!({"role": m.role, "content": m.content}))
            .collect();
        messages.push(json!({"role": "user", "content": prompt}));
        if let Some(system) = self.scratchpad_system_message() {
            messages.insert(0, system);
        }
        messages
    }

    /// Snippet for the "+ File" context button: the open file's path.
    fn file_context_snippet(&self) -> Option<String> {
        self.open_file.as_ref().map(|p| format!("[file: {p}]"))
    }

    /// Snippet for the "+ Directory" context button: the open file's parent
    /// directory, falling back to the workspace root when no file is open.
    fn directory_context_snippet(&self) -> String {
        if let Some(path) = &self.open_file
            && let Some(parent) = std::path::Path::new(path).parent()
            && !parent.as_os_str().is_empty()
        {
            return format!("[directory: {}]", parent.display());
        }
        let root = self.agent_state.lock().unwrap().workspace_root.clone();
        format!("[directory: {}]", root.display())
    }

    /// Snippet for the "+ Selection" context button: the live editor
    /// selection, wrapped in a code block and truncated to a bound.
    fn selection_context_snippet(&self) -> Option<String> {
        let sel = self.editor_selection.as_ref()?.trim();
        if sel.is_empty() {
            return None;
        }
        let sel = truncate_chars(sel, SELECTION_CONTEXT_MAX_LEN);
        Some(format!("[selection]\n```\n{sel}\n```"))
    }

    /// Append a context snippet to the draft input.
    fn append_context(&mut self, snippet: String) {
        if self.input.is_empty() {
            self.input = snippet;
        } else {
            self.input.push('\n');
            self.input.push_str(&snippet);
        }
    }

    /// Build the chat-mode request body: the user prompt (streaming), the
    /// selected model when not mix mode, and the per-run reasoning-effort
    /// override when one is set (client-set, so it wins over config injection).
    fn build_chat_body(&self, prompt: &str) -> Value {
        let mut body = json!({
            "stream": true,
            "messages": [{"role": "user", "content": prompt}]
        });
        if self.model != DEFAULT_MODEL {
            body["model"] = json!(self.model);
        }
        if let Some(effort) = &self.reasoning_effort {
            body["reasoning_effort"] = json!(effort);
        }
        body
    }

    /// Re-run the last user turn: drop the trailing assistant response (and
    /// any system messages after the last user prompt), then resend that
    /// prompt through the normal submit path.
    fn retry(&mut self) {
        if self.loading {
            return;
        }
        let snapshot: Vec<(String, String)> = self
            .messages
            .iter()
            .map(|m| (m.role.clone(), m.content.clone()))
            .collect();
        let Some((prefix, prompt)) = lithe_proxy::proxy::retry::retry_target(&snapshot) else {
            return;
        };
        self.messages.truncate(prefix);
        self.mark_messages_changed();
        self.save_history();
        self.run_turn(prompt);
    }

    /// Resume the agent run from the preserved history of the last capped run,
    /// with a fresh iteration budget. The history (assistant messages and tool
    /// results) came from the `_lithe_agent` meta field of the previous run.
    fn continue_agent(&mut self) {
        if self.loading {
            return;
        }
        let Some(history) = self.last_agent_history.take() else {
            return;
        };
        self.resume_agent(history);
    }

    /// Retry a specific failed tool step: resume the agent from the history
    /// truncated to just before the assistant message that issued that tool
    /// call, so the model re-attempts it with prior context intact (70.2).
    fn retry_tool_step(&mut self, call_id: &str) {
        if self.loading {
            return;
        }
        let Some(history) = self.last_agent_history.take() else {
            return;
        };
        let Some(history) = truncated_history_for_retry(&history, call_id) else {
            return;
        };
        self.resume_agent(history);
    }

    /// Spawn a fresh agent run from a preserved (or truncated) history, with
    /// the scratchpad prefix, an appended assistant placeholder, and a fresh
    /// iteration budget.
    fn resume_agent(&mut self, mut history: Vec<Value>) {
        if let Some(system) = self.scratchpad_system_message() {
            history.insert(0, system);
        }
        self.messages.push(Message {
            role:       "assistant".to_string(),
            content:    String::new(),
            reasoning:  None,
            tool_calls: Vec::new(),
        });
        self.mark_messages_changed();
        self.loading = true;
        self.run_stopped = false;

        let model = if self.model == DEFAULT_MODEL {
            "any".to_string()
        } else {
            self.model.clone()
        };
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        self.agent_events.clear();
        // Keep pending (and interrupted) tool rows from the previous leg; a
        // fresh call in this continuation adds its own row.
        let cancel = tokio_util::sync::CancellationToken::new();
        self.active_cancel = Some(cancel.clone());
        self.agent_events_rx = Some(rx);
        let abort = self.session.continue_agent_on_with_events(
            &self.runtime.handle().clone(),
            Arc::new(self.agent_state.lock().unwrap().clone()),
            history,
            model,
            self.max_agent_iterations,
            AgentRunOptions {
                events:           Some(tx),
                reasoning_effort: self.reasoning_effort.clone(),
                cancel:           Some(cancel),
            },
        );
        self.active_abort = Some(abort);
    }

    fn fire_pending_send(&mut self, send: lithe_proxy::proxy::scheduler::PendingSend) {
        if let Some(target_id) = send.session_id {
            self.switch_session(&target_id);
        }
        self.run_turn(send.message);
    }

    fn drain_queue(&mut self) {
        if self.loading {
            return;
        }
        // Prioritize pending sends over user queue.
        if let Some(send) = self.pending_due.pop_front() {
            self.fire_pending_send(send);
            return;
        }
        let Some(prompt) = self.queue.pop_front() else {
            return;
        };
        self.run_turn(prompt);
    }

    /// Schedule the current input to be sent later. Returns a status string.
    fn schedule_send_later(&mut self) -> String {
        let prompt = self.input.clone();
        if prompt.trim().is_empty() {
            return "nothing to schedule — input is empty".to_string();
        }
        let delay_secs =
            lithe_proxy::proxy::delay::delay_secs(self.send_later_delay, self.send_later_unit);
        let due_at_secs = if !self.send_later_datetime.trim().is_empty() {
            match lithe_proxy::proxy::scheduler::parse_utc_datetime(&self.send_later_datetime) {
                Some(secs) => secs,
                None => {
                    return format!(
                        "invalid datetime {:?} — expected YYYY-MM-DDTHH:MM[:SS]Z",
                        self.send_later_datetime.trim()
                    );
                },
            }
        } else {
            lithe_proxy::proxy::scheduler::due_in_secs(delay_secs)
        };
        let id = format!(
            "send-{}-{}",
            due_at_secs,
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let path =
            lithe_proxy::proxy::scheduler::pending_path(std::path::Path::new(&self.session_dir));
        let mut pending = lithe_proxy::proxy::scheduler::load_pending(&path);
        pending.push(lithe_proxy::proxy::scheduler::PendingSend {
            id,
            due_at_secs,
            message: prompt,
            session_id: self.current_session_id.clone(),
        });
        match lithe_proxy::proxy::scheduler::save_pending(&path, &pending) {
            Ok(()) => {
                self.input.clear();
                self.send_later_datetime.clear();
                format!(
                    "scheduled for {} UTC",
                    lithe_proxy::proxy::scheduler::format_utc(due_at_secs)
                )
            },
            Err(e) => format!("failed to save pending send: {e}"),
        }
    }

    /// Reload the pending-send list from disk.
    fn refresh_pending_list(&mut self) {
        let path =
            lithe_proxy::proxy::scheduler::pending_path(std::path::Path::new(&self.session_dir));
        self.pending_list = lithe_proxy::proxy::scheduler::load_pending(&path);
    }

    /// Cancel a pending send by id and persist.
    fn cancel_pending_send(&mut self, id: &str) {
        let path =
            lithe_proxy::proxy::scheduler::pending_path(std::path::Path::new(&self.session_dir));
        let mut pending = lithe_proxy::proxy::scheduler::load_pending(&path);
        if lithe_proxy::proxy::scheduler::cancel_pending(&mut pending, id) {
            log_io_error(
                "save_pending",
                lithe_proxy::proxy::scheduler::save_pending(&path, &pending),
            );
        }
        self.refresh_pending_list();
    }

    /// Reload automations from disk.
    fn refresh_automations(&mut self) {
        let path = lithe_proxy::proxy::automation::automations_path(std::path::Path::new(
            &self.session_dir,
        ));
        self.automations = lithe_proxy::proxy::automation::load_automations(&path);
        // Keep the editor's target dropdown in sync with live session ids.
        if let Some(draft) = &mut self.automation_editor {
            let ids: Vec<String> = self.store.list().into_iter().map(|m| m.id).collect();
            if let Some(id) = &draft.target_session_id
                && !ids.iter().any(|i| i == id)
            {
                draft.target_session_id = None;
            }
        }
    }

    /// Persist the current automation list to disk.
    fn save_automations_now(&mut self) {
        let path = lithe_proxy::proxy::automation::automations_path(std::path::Path::new(
            &self.session_dir,
        ));
        log_io_error(
            "save_automations",
            lithe_proxy::proxy::automation::save_automations(&path, &self.automations),
        );
    }

    /// Delete an automation by id and persist.
    fn delete_automation(&mut self, id: &str) {
        self.automations.retain(|a| a.id != id);
        self.save_automations_now();
    }

    /// Build an `Automation` from the editor draft and persist it.
    fn save_automation_draft(&mut self) -> Result<(), String> {
        let Some(draft) = self.automation_editor.clone() else {
            return Ok(());
        };
        if draft.name.trim().is_empty() {
            return Err("name required".to_string());
        }
        if draft.prompt.trim().is_empty() {
            return Err("prompt required".to_string());
        }

        let interval_secs = if draft.use_interval {
            Some(lithe_proxy::proxy::delay::delay_secs(
                draft.interval_value,
                draft.interval_unit,
            ))
        } else {
            None
        };
        let times = if draft.use_datetime {
            let text = draft.datetime.trim();
            if text.is_empty() {
                return Err("absolute datetime empty but enabled".to_string());
            }
            match lithe_proxy::proxy::scheduler::parse_utc_datetime(text) {
                Some(secs) => vec![secs],
                None => return Err(format!("invalid datetime {text:?}")),
            }
        } else {
            Vec::new()
        };

        let id = format!(
            "auto-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        self.automations
            .push(lithe_proxy::proxy::automation::Automation {
                id,
                name: draft.name.trim().to_string(),
                enabled: draft.enabled,
                interval_secs,
                times,
                last_fired_at: None,
                target_session_id: draft.target_session_id.clone(),
                target_new: draft.target_new,
                prompt: draft.prompt.trim().to_string(),
                mode: draft.mode,
            });
        self.save_automations_now();
        self.automation_editor = None;
        Ok(())
    }

    /// Execute a due automation run: resolve the target conversation, apply the
    /// run mode, then either send immediately or push to the send queue.
    fn fire_automation(&mut self, run: lithe_proxy::proxy::automation::AutomationRun) {
        let existing_ids: Vec<String> = self.store.list().into_iter().map(|m| m.id).collect();
        match lithe_proxy::proxy::automation::resolve_target(
            &existing_ids,
            &run.target_session_id,
            run.target_new,
        ) {
            lithe_proxy::proxy::automation::TargetResolution::Existing(id) => {
                self.switch_session(&id);
            },
            lithe_proxy::proxy::automation::TargetResolution::New => {
                let id = self.store.create("Untitled");
                self.switch_session(&id);
            },
        }
        if run.mode == lithe_proxy::proxy::automation::AutomationMode::Agent {
            self.mode = Mode::Agent;
        } else {
            self.mode = Mode::Chat;
        }
        // Never start a turn while one is already streaming — the new
        // user/assistant pair would interleave with the active stream. If
        // busy, defer to the send queue (drained when the current turn
        // finishes). When idle, an automation always sends immediately.
        if self.loading {
            self.queue.push_back(run.prompt);
        } else {
            self.run_turn(run.prompt);
        }
    }

    /// Bump the config file's mtime so the watcher hot-reloads it. Returns a
    /// short status string for the UI.
    fn trigger_reload(&mut self) -> String {
        std::fs::OpenOptions::new()
            .write(true)
            .open(&self.config_path)
            .and_then(|file| {
                file.set_times(std::fs::FileTimes::new().set_modified(std::time::SystemTime::now()))
            })
            .map(|_| format!("reload triggered: {}", self.config_path.display()))
            .unwrap_or_else(|e| format!("reload failed: {e}"))
    }

    /// Persist the per-skill override drafts into the config file and hot-
    /// reload it. Drafts with every field empty are dropped, removing the
    /// override for that skill.
    fn save_skill_overrides(&mut self) -> String {
        let mut overrides = HashMap::new();
        for (name, draft) in &self.skill_override_drafts {
            let empty = draft.model.trim().is_empty()
                && draft.temperature.trim().is_empty()
                && draft.max_tokens.trim().is_empty();
            if !empty {
                overrides.insert(name.clone(), draft.to_override());
            }
        }
        let text = match std::fs::read_to_string(&self.config_path) {
            Ok(text) => text,
            Err(e) => return format!("cannot read config: {e}"),
        };
        let new_text =
            match lithe_proxy::proxy::config_edit::upsert_skill_overrides(&text, &overrides) {
                Ok(new_text) => new_text,
                Err(e) => return format!("skill overrides update failed: {e}"),
            };
        if let Err(e) = std::fs::write(&self.config_path, &new_text) {
            return format!("write config failed: {e}");
        }
        self.trigger_reload()
    }

    fn stop(&mut self) {
        if let Some(cancel) = &self.active_cancel {
            cancel.cancel();
        }
        if let Some(abort) = self.active_abort.take() {
            abort.abort();
        }
        self.run_stopped = true;
        // Keep started-but-unfinished tool calls visible, marked interrupted,
        // so the user sees what Stop cut off instead of it silently
        // disappearing. Late Finished events are dropped by
        // `record_agent_tool_step` while `run_stopped` is set, so these
        // rows stay interrupted.
        let ids: Vec<String> = self
            .pending_tool_calls
            .iter()
            .map(|(id, _)| id.clone())
            .collect();
        for id in ids {
            if let Some(call) = self.pending_tool_calls.get_mut(&id) {
                call.interrupted = true;
            }
        }
        self.loading = false;
        self.drain_queue();
    }

    fn finish_turn(&mut self) {
        self.loading = false;
        self.active_abort = None;
        self.active_cancel = None;
        // Surface which deployment served this turn (routing visibility).
        let route_model = if self.model == DEFAULT_MODEL {
            "any"
        } else {
            &self.model
        };
        self.last_served = self.state.0.router().last_served(route_model);
        self.save_history();

        // Debug: summarize reasoning presence on the last assistant message.
        if let Some(last) = self.messages.last()
            && last.role == "assistant"
        {
            tracing::debug!(
                role = %last.role,
                has_reasoning = last.reasoning.is_some(),
                reasoning_len = last.reasoning.as_ref().map_or(0, String::len),
                "turn assistant message"
            );
        }

        if !self.search_query.trim().is_empty() {
            self.recompute_search();
        }
        self.drain_queue();
    }

    fn save_history(&mut self) {
        let Some(id) = self.current_session_id.clone() else {
            return;
        };
        let msgs: Vec<SessionMessage> = self.messages.iter().map(SessionMessage::from).collect();
        self.store.save(&id, &msgs);
        if self.scratchpad_dirty {
            self.store.save_scratchpad(&id, &self.scratchpad);
            self.scratchpad_dirty = false;
        }
    }

    /// OpenAI-style message values for the visible conversation, used for
    /// token estimation and manual summarization.
    fn conversation_messages(&self) -> Vec<serde_json::Value> {
        self.messages
            .iter()
            .map(|m| serde_json::to_value(SessionMessage::from(m)).unwrap())
            .collect()
    }

    /// Token estimate for the current conversation, recomputed only when the
    /// messages changed since the last frame (R14). Serializing the whole
    /// conversation every frame is wasteful; the version gate keeps it cheap.
    fn conversation_tokens(&mut self) -> u64 {
        if self.cached_token_estimate_version != self.messages_version {
            let msgs = self.conversation_messages();
            self.cached_token_estimate = lithe_proxy::proxy::estimate_messages_tokens(&msgs);
            self.cached_token_estimate_version = self.messages_version;
        }
        self.cached_token_estimate
    }

    /// Estimate tokens for the pending turn: the current conversation plus the
    /// draft input (and any injected scratchpad context), via the proxy's
    /// estimate path (70.3).
    fn pending_turn_token_estimate(&self) -> u64 {
        let mut msgs = self.conversation_messages();
        if !self.input.trim().is_empty() {
            msgs.push(json!({"role": "user", "content": self.input}));
        }
        if let Some(system) = self.scratchpad_system_message() {
            msgs.insert(0, system);
        }
        lithe_proxy::proxy::estimate_messages_tokens(&msgs)
    }

    /// Bump the message version so cached per-frame values are recomputed.
    fn mark_messages_changed(&mut self) {
        self.messages_version = self.messages_version.wrapping_add(1);
    }

    /// Render `text`, turning file/line references into clickable links that
    /// request opening the file via `open_requested` (deferred because callers
    /// often hold a borrow of `self`).
    fn render_text_with_references(
        &self,
        ui: &mut egui::Ui,
        text: &str,
        open_requested: &mut Option<FileReference>,
    ) {
        let root = self.agent_state.lock().unwrap().workspace_root.clone();
        let key = {
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            root.hash(&mut hasher);
            text.hash(&mut hasher);
            hasher.finish()
        };
        let refs = {
            let mut cache = self.reference_cache.borrow_mut();
            if cache.len() >= REFERENCE_CACHE_MAX {
                cache.clear();
            }
            cache
                .entry(key)
                .or_insert_with(|| std::sync::Arc::new(find_file_references(text, &root)))
                .clone()
        };
        if refs.is_empty() {
            ui.label(text);
            return;
        }
        let mut cursor = 0usize;
        for r in refs.iter() {
            if r.start > cursor {
                ui.label(&text[cursor..r.start]);
            }
            if ui
                .link(&text[r.start..r.end])
                .on_hover_text("Open in editor")
                .clicked()
            {
                *open_requested = Some(r.clone());
            }
            cursor = r.end;
        }
        if cursor < text.len() {
            ui.label(&text[cursor..]);
        }
    }

    /// Open a referenced file in the editor (resolving relative paths against
    /// the workspace root) and remember the target line if one was given.
    fn open_file_at(&mut self, reference: &FileReference) {
        let root = self.agent_state.lock().unwrap().workspace_root.clone();
        let candidate = PathBuf::from(&reference.path);
        let resolved = if candidate.is_absolute() {
            candidate
        } else {
            root.join(candidate)
        };
        match std::fs::read_to_string(&resolved) {
            Ok(text) => {
                tracing::debug!(
                    path = %reference.path,
                    resolved = %resolved.display(),
                    len = text.len(),
                    "open referenced file in editor"
                );
                self.open_file = Some(reference.path.clone());
                self.edited_content = text;
                self.open_file_line = reference.line;
                self.pending_editor_scroll_line = reference.line;
            },
            Err(e) => {
                tracing::warn!(
                    path = %reference.path,
                    error = %e,
                    "failed to open referenced file"
                );
            },
        }
    }

    fn start_summarize(&mut self) {
        self.summarize_preview = None;
        self.summarize_status.clear();
        let msgs = self.conversation_messages();
        let body = serde_json::json!({"messages": msgs});
        let tokens = lithe_proxy::proxy::estimate_messages_tokens(&msgs);
        let state = self.state.0.clone();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        self.summarize_rx = Some(rx);
        self.runtime.handle().spawn(async move {
            let result = lithe_proxy::proxy::compaction::compact_history(
                &state,
                &body,
                tokens,
                "manual-summary",
            )
            .await;
            let outcome = match result {
                Ok(rebuilt) => {
                    let msgs = rebuilt["messages"].as_array().cloned().unwrap_or_default();
                    SummarizeOutcome::Done(msgs)
                },
                Err(e) => SummarizeOutcome::Failed(format!("compaction failed: {:?}", e)),
            };
            let _ = tx.send(outcome);
        });
    }

    /// Persist current session and load another one (lazily: only the selected
    /// session's messages are loaded).
    fn switch_session(&mut self, id: &str) {
        if self.current_session_id.as_deref() == Some(id) {
            return;
        }
        self.save_history();
        self.messages = self.store.load(id).into_iter().map(Message::from).collect();
        self.mark_messages_changed();
        self.visible = self.messages.len().min(self.visible_messages);
        self.current_session_id = Some(id.to_string());
        self.scratchpad = self.store.load_scratchpad(id);
        self.scratchpad_dirty = false;
        self.clear_search();
    }

    /// Recompute which messages match the search query.
    fn recompute_search(&mut self) {
        if self.search_query.trim().is_empty() {
            self.search_results.clear();
            self.current_match = None;
            return;
        }
        let contents: Vec<String> = self.messages.iter().map(|m| m.content.clone()).collect();
        self.search_results = lithe_proxy::proxy::search::find_matching_indices(
            &contents,
            &self.search_query,
            self.search_regex,
        )
        .into_iter()
        .collect();
        if self.search_results.is_empty() {
            self.current_match = None;
        } else {
            let idx = self
                .current_match
                .unwrap_or(0)
                .min(self.search_results.len() - 1);
            self.current_match = Some(idx);
            self.reveal_message(self.search_results[idx]);
        }
    }

    /// Clear all search state.
    fn clear_search(&mut self) {
        self.search_results.clear();
        self.current_match = None;
        self.need_scroll_to = None;
    }

    /// Ensure `index` is inside the visible message window, then scroll to it.
    fn reveal_message(&mut self, index: usize) {
        let needed = self.messages.len().min(self.visible_messages);
        if index >= needed {
            self.visible = index + 1;
        }
        self.need_scroll_to = Some(index);
    }

    /// Move the current match by `delta` (+1/-1), wrapping around.
    fn step_search(&mut self, delta: isize) {
        if self.search_results.is_empty() {
            return;
        }
        let len = self.search_results.len() as isize;
        let cur = self.current_match.unwrap_or(0) as isize;
        let next = (cur + delta).rem_euclid(len) as usize;
        self.current_match = Some(next);
        self.reveal_message(self.search_results[next]);
    }

    /// Recompute global (cross-session) search results on demand.
    fn recompute_global_search(&mut self) {
        if self.global_search_query.trim().is_empty() {
            self.global_search_hits.clear();
            return;
        }
        let metas = self.store.list();
        let mut sessions: Vec<(String, String, Vec<String>)> = Vec::new();
        for meta in metas {
            let messages: Vec<String> = self
                .store
                .load(&meta.id)
                .into_iter()
                .map(|m| m.content)
                .collect();
            sessions.push((meta.id, meta.title, messages));
        }
        self.global_search_hits = lithe_proxy::proxy::search::find_global_hits(
            &sessions,
            &self.global_search_query,
            self.global_search_regex,
            MAX_GLOBAL_SEARCH_HITS,
        );
    }

    /// Open the session and scroll to the message of a global hit.
    fn jump_to_global_hit(&mut self, hit: &lithe_proxy::proxy::search::GlobalHit) {
        if self.current_session_id.as_deref() != Some(&hit.session_id) {
            self.switch_session(&hit.session_id);
        }
        self.reveal_message(hit.message_index);
    }

    /// Drain the output channel non-blockingly. Returns true when the current
    /// turn finished (either `[DONE]` or a terminal chunk).
    fn poll_output_events(&mut self) -> bool {
        let mut finished = false;
        while let Ok(chunk) = self.session.output.try_recv() {
            let text = String::from_utf8_lossy(&chunk).into_owned();
            for line in text.lines() {
                let line = line.trim();
                if line.is_empty() {
                    continue;
                }
                let data = line.strip_prefix("data: ").unwrap_or(line);
                if data == "[DONE]" {
                    finished = true;
                    continue;
                }
                let Ok(val) = serde_json::from_str::<serde_json::Value>(data) else {
                    continue;
                };
                // Capture agent-run outcome metadata (cap vs error vs ok) plus
                // the preserved message history for Continue / Try again.
                if let Some(meta) = val.get("_lithe_agent") {
                    if let Some(outcome) = meta.get("outcome").and_then(|o| o.as_str()) {
                        self.last_agent_outcome = AgentOutcome::from_meta(outcome);
                    }
                    if let Some(msgs) = meta.get("messages").and_then(|m| m.as_array()) {
                        self.last_agent_history = Some(msgs.clone());
                    }
                }
                // Accumulate content and reasoning into the trailing assistant
                // placeholder (created in `submit`).
                let mut acc = lithe_proxy::proxy::delta::AssistantDeltas::default();
                let terminal = lithe_proxy::proxy::delta::apply_response_chunk(&mut acc, &val);
                if (!acc.content.is_empty()
                    || !acc.reasoning.is_empty()
                    || !acc.tool_calls.is_empty())
                    && let Some(last) = self.messages.last_mut()
                {
                    last.content.push_str(&acc.content);
                    last.tool_calls.append(&mut acc.tool_calls);
                    match &mut last.reasoning {
                        Some(r) => r.push_str(&acc.reasoning),
                        None if !acc.reasoning.is_empty() => {
                            last.reasoning = Some(acc.reasoning);
                        },
                        _ => {},
                    }
                    self.mark_messages_changed();
                }
                // Non-stream message/error chunks are terminal.
                if terminal {
                    finished = true;
                }
            }
        }
        finished
    }

    /// Start a background workspace git scan unless one is already running.
    /// Results are applied from `workspace_rx` in `drain_background`, keeping
    /// subprocess work off the UI thread (R15).
    fn request_workspace_refresh(&mut self) {
        if self.workspace_rx.is_some() {
            return;
        }
        let workspace_root = self.agent_state.lock().unwrap().workspace_root.clone();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        self.workspace_rx = Some(rx);
        self.runtime.handle().spawn_blocking(move || {
            let status = lithe_proxy::proxy::agent::git_status::worktree_status(&workspace_root);
            let diffs = lithe_proxy::proxy::agent::git_status::worktree_diffs(&workspace_root);
            let _ = tx.send((status, diffs));
        });
    }

    /// Drain background channels (agent events, pending sends, automations)
    /// and refresh scheduler lists at most once per second.
    fn drain_background(&mut self) {
        // Drain any pending agent events into the inspector log and, when the
        // tool-call view is enabled, surface completed tool steps into the
        // conversation. Events are collected first so processing does not
        // hold a borrow of `self` while mutating it.
        if let Some(rx) = &mut self.agent_events_rx {
            let mut events = Vec::new();
            while let Ok(ev) = rx.try_recv() {
                events.push(ev);
            }
            for ev in &events {
                tracing::debug!(event = ?ev, "agent event");
                self.record_agent_tool_step(ev);
            }
            for ev in events {
                self.agent_events.push_back(ev);
                if self.agent_events.len() > MAX_EVENT_LOG_LEN {
                    self.agent_events.pop_front();
                }
            }
        }

        // Drain due pending sends from the background scheduler.
        if let Some(rx) = &mut self.pending_rx {
            while let Ok(send) = rx.try_recv() {
                self.pending_due.push_back(send);
            }
        }
        if !self.pending_due.is_empty() && !self.loading {
            self.drain_queue();
        }

        // Drain due automation runs from the background scheduler.
        if let Some(rx) = &mut self.automation_rx {
            while let Ok(run) = rx.try_recv() {
                self.automation_fire.push_back(run);
            }
        }
        while let Some(run) = self.automation_fire.pop_front() {
            self.fire_automation(run);
        }

        // Drain manual summarize result (Phase 65.3).
        if let Some(rx) = &mut self.summarize_rx
            && let Ok(outcome) = rx.try_recv()
        {
            self.summarize_rx = None;
            match outcome {
                SummarizeOutcome::Done(msgs) => {
                    self.messages = msgs
                        .iter()
                        .map(|v| {
                            Message::from(
                                serde_json::from_value::<SessionMessage>(v.clone()).unwrap(),
                            )
                        })
                        .collect();
                    self.mark_messages_changed();
                    self.clear_search(); // stale match indices no longer apply
                    let retained = self.messages.len();
                    self.save_history();
                    self.summarize_status = format!("summarized; {retained} messages retained");
                },
                SummarizeOutcome::Failed(err) => {
                    self.summarize_status = format!("summarize failed: {err}");
                    tracing::error!(%err, "summarize failed");
                },
            }
        }

        // Refresh the pending-send list at most once per second.
        if self.last_pending_refresh.elapsed() >= std::time::Duration::from_secs(1) {
            self.refresh_pending_list();
            self.refresh_automations();
            self.last_pending_refresh = std::time::Instant::now();
        }

        // Apply a completed background workspace scan, then allow the next one.
        if let Some((status, diffs)) = self.workspace_rx.as_mut().and_then(|rx| rx.try_recv().ok())
        {
            self.git_status = status;
            self.git_diffs = diffs;
            self.last_workspace_refresh = std::time::Instant::now();
            self.workspace_rx = None;
        }

        // Periodic workspace refresh: kick off a background scan when the
        // panel is visible, the interval elapsed, and no scan is running.
        if self.panel_visibility.is_visible(panels::Panel::Workspace) && self.workspace_rx.is_none()
        {
            let interval = self
                .state
                .0
                .config
                .read()
                .unwrap()
                .workspace_refresh_interval_secs;
            if self.last_workspace_refresh.elapsed() >= std::time::Duration::from_secs(interval) {
                self.request_workspace_refresh();
            }
        }
    }

    /// Track started/tool tool calls so the live "Running tools" status row is
    /// always accurate, and surface a completed agent tool step into the
    /// trailing assistant message when the tool-call-in-conversation view is
    /// enabled. The pending map is maintained regardless of the conversation
    /// toggle; only the completed-step append is gated by it.
    fn record_agent_tool_step(&mut self, ev: &AgentEvent) {
        // An aborted run may still emit late events after Stop; drop them so
        // they can't land in the next turn's assistant message (61.6.3) or
        // un-interrupt an already-stopped row.
        if self.run_stopped {
            return;
        }
        match ev {
            AgentEvent::ToolCallStarted {
                call_id,
                name,
                arguments,
            } => {
                self.pending_tool_calls.insert(
                    call_id.clone(),
                    PendingToolCall {
                        name:        name.clone(),
                        arguments:   arguments.clone(),
                        interrupted: false,
                    },
                );
            },
            AgentEvent::ToolCallFinished {
                call_id,
                name,
                result,
            } => {
                let call = self.pending_tool_calls.remove(call_id).unwrap_or_else(|| {
                    PendingToolCall {
                        name:        name.clone(),
                        arguments:   serde_json::Value::Null,
                        interrupted: false,
                    }
                });
                if self.show_tool_calls {
                    let step = build_tool_step(call_id, &call.name, &call.arguments, result);
                    if let Some(last) = self.messages.last_mut()
                        && last.role == "assistant"
                    {
                        last.tool_calls.push(step);
                        self.mark_messages_changed();
                    }
                }
            },
            _ => {},
        }
    }

    fn sessions_panel(&mut self, ui: &mut egui::Ui) {
        ui.heading("Sessions");
        ui.separator();

        // New + delete buttons. Rename is inline below when active.
        ui.horizontal(|ui| {
            if ui.button("New").clicked() {
                let id = self.store.create("Untitled");
                self.switch_session(&id);
            }
            if ui.button("Delete").clicked()
                && let Some(id) = self.current_session_id.clone()
            {
                self.store.delete(&id);
                self.current_session_id = None;
                if let Some(next) = self.store.list().first().map(|m| m.id.clone()) {
                    self.switch_session(&next);
                } else {
                    let id = self.store.create("Untitled");
                    self.messages.clear();
                    self.mark_messages_changed();
                    self.current_session_id = Some(id);
                    self.scratchpad.clear();
                    self.scratchpad_dirty = false;
                }
            }
        });

        // Inline rename editor.
        if self.renaming_session {
            let mut new_title = self.rename_buffer.clone();
            let resp = ui.add(
                egui::TextEdit::singleline(&mut new_title)
                    .hint_text("New session name")
                    .desired_width(120.0),
            );
            if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                if let Some(id) = self.current_session_id.clone() {
                    self.store.rename(&id, new_title.trim());
                }
                self.renaming_session = false;
            }
        }
        if ui.button("Rename").clicked() {
            self.renaming_session = !self.renaming_session;
            if self.renaming_session {
                self.rename_buffer = self
                    .current_session_id
                    .clone()
                    .and_then(|id| {
                        self.store
                            .list()
                            .into_iter()
                            .find(|m| m.id == id)
                            .map(|m| m.title)
                    })
                    .unwrap_or_default();
            }
        }
        ui.separator();

        // Lazy conversation list: metadata only. Show
        // `session_list_page` newest sessions; "Show
        // more" reveals `session_list_page_size` more.
        egui::ScrollArea::vertical().show(ui, |ui| {
            let metas = self.store.list();
            let visible_count = metas.len().min(self.session_list_page);
            for meta in metas.iter().take(visible_count) {
                let is_current = self.current_session_id.as_deref() == Some(&meta.id);
                if ui.selectable_label(is_current, &meta.title).clicked() {
                    self.switch_session(&meta.id);
                }
            }
            if metas.len() > visible_count
                && ui
                    .button(format!("Show more… ({} more)", metas.len() - visible_count))
                    .clicked()
            {
                self.session_list_page += self.session_list_page_size;
            }
        });
        ui.separator();

        // Global search across all conversations (on-demand, no
        // preload). Results open the owning session at the hit.
        ui.collapsing("Search all sessions", |ui| {
            ui.horizontal(|ui| {
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut self.global_search_query)
                        .hint_text("search all conversations")
                        .desired_width(140.0),
                );
                if resp.changed() {
                    self.recompute_global_search();
                }
                if ui
                    .checkbox(&mut self.global_search_regex, "Regex")
                    .changed()
                {
                    self.recompute_global_search();
                }
            });
            if !self.global_search_query.trim().is_empty() {
                if self.global_search_hits.is_empty() {
                    ui.weak("no matches");
                } else {
                    ui.weak(format!("{} hit(s)", self.global_search_hits.len()));
                    for hit in self.global_search_hits.clone() {
                        let label = format!(
                            "{} · msg {} · {}",
                            hit.session_title, hit.message_index, hit.snippet
                        );
                        if ui.selectable_label(false, label).clicked() {
                            self.jump_to_global_hit(&hit);
                        }
                    }
                }
            }
        });
        ui.separator();

        // Read-only effective-config view with a hot-reload trigger.
        // The snapshot is rendered from the live
        // `Config` behind the state lock, so it
        // reflects the last applied reload.
        ui.collapsing("Config", |ui| {
            egui::ScrollArea::horizontal().show(ui, |ui| {
                let lines = {
                    let snapshot = self.state.0.config.read().unwrap();
                    lithe_proxy::proxy::config_view::config_snapshot_lines(&snapshot)
                };
                for line in lines {
                    ui.monospace(line);
                }
            });
            ui.separator();
            ui.horizontal(|ui| {
                if ui.button("Reload").clicked() {
                    self.reload_status = self.trigger_reload();
                }
                if ui.button("Copy").clicked() {
                    let text = {
                        let snapshot = self.state.0.config.read().unwrap();
                        lithe_proxy::proxy::config_view::config_snapshot_lines(&snapshot).join("\n")
                    };
                    ui.ctx().copy_text(text);
                }
            });
            if !self.reload_status.is_empty() {
                ui.weak(&self.reload_status);
            }
        });
    }

    fn workspace_panel(&mut self, ui: &mut egui::Ui) {
        ui.heading("Workspace");
        ui.separator();
        let workspace_root = self.agent_state.lock().unwrap().workspace_root.clone();
        ui.label(format!("Root: {:?}", workspace_root));
        ui.separator();
        // Active working set: files opened/read/written by the current agent
        // run, most recent first. Clicking a row opens it in the editor.
        let working = lithe_proxy::proxy::agent::working_files(self.agent_events.iter());
        ui.heading(format!("Working Set ({})", working.len()));
        if working.is_empty() {
            ui.weak("no files touched yet");
        } else {
            for file in &working {
                let (badge, color) = tool_kind_badge(file.kind);
                ui.horizontal(|ui| {
                    ui.colored_label(color, badge);
                    if ui.small_button(&file.path).clicked() {
                        self.open_file_by_path(&file.path);
                    }
                });
            }
        }
        ui.separator();
        ui.horizontal(|ui| {
            if ui.button("Refresh git status").clicked() {
                self.request_workspace_refresh();
            }
            if !self.git_status.is_repo {
                ui.weak("not a git repository");
            }
        });
        ui.separator();
        let status_map = self.git_status.entries.clone();
        egui::ScrollArea::vertical().show(ui, |ui| {
            self.show_tree(ui, &workspace_root, "", &status_map);
        });

        // Multi-file diff view (66.2): unified diffs for tracked changes.
        ui.separator();
        let diff_count = self.git_diffs.len();
        ui.collapsing(format!("Diffs ({diff_count})"), |ui| {
            if diff_count == 0 {
                ui.weak("no tracked changes");
                return;
            }
            for (i, file_diff) in self.git_diffs.iter().enumerate() {
                let path_display = file_diff.path.display().to_string();
                ui.push_id((i, "diff"), |ui| {
                    ui.collapsing(path_display, |ui| {
                        let diff = file_diff.diff.as_str();
                        ui.horizontal(|ui| {
                            if ui.small_button("Copy").clicked() {
                                ui.ctx().copy_text(diff.to_owned());
                            }
                        });
                        egui::ScrollArea::horizontal().show(ui, |ui| {
                            ui.monospace(diff);
                        });
                    });
                });
            }
        });

        // Pending file edits staged by the agent (66.3): apply/revert per file.
        ui.separator();
        let pending = self.agent_state.lock().unwrap().pending_edits.clone();
        let entries = pending.list();
        ui.collapsing(format!("Pending changes ({})", entries.len()), |ui| {
            if entries.is_empty() {
                ui.weak("no staged edits");
                return;
            }
            ui.horizontal(|ui| {
                if ui.small_button("Apply all").clicked() {
                    for entry in &entries {
                        if let Err(error) = pending.apply(&entry.path, &workspace_root) {
                            tracing::warn!(
                                action = "apply_pending_all",
                                error = %error,
                                "pending edit failed"
                            );
                        }
                    }
                }
                if ui.small_button("Revert all").clicked() {
                    pending.clear();
                }
            });
            ui.separator();
            for entry in entries {
                ui.push_id(&entry.path, |ui| {
                    ui.horizontal(|ui| {
                        ui.monospace(&entry.path);
                        if entry.original_content.is_none() {
                            ui.weak("new file");
                        }
                        if ui.small_button("Apply").clicked()
                            && let Err(error) = pending.apply(&entry.path, &workspace_root)
                        {
                            tracing::warn!(
                                action = "apply_pending",
                                error = %error,
                                "pending edit failed"
                            );
                        }
                        if ui.small_button("Revert").clicked() {
                            pending.revert(&entry.path);
                        }
                    });
                });
            }
        });
    }

    fn skills_panel(&mut self, ui: &mut egui::Ui) {
        ui.heading("Skills");
        ui.separator();
        egui::ScrollArea::vertical().show(ui, |ui| {
            let mut agent_state = self.agent_state.lock().unwrap();
            for skill in &self.skills {
                let mut active = agent_state
                    .active_skills()
                    .contains(&skill.name().to_string());
                if ui.checkbox(&mut active, skill.name()).changed() {
                    if active {
                        agent_state.activate_skill(skill.name());
                    } else {
                        agent_state.deactivate_skill(skill.name());
                    }
                }
            }
        });
        ui.separator();
        ui.collapsing("Skill overrides", |ui| {
            for (name, draft) in &mut self.skill_override_drafts {
                ui.push_id(name, |ui| {
                    ui.strong(name);
                    ui.horizontal(|ui| {
                        ui.label("Model:");
                        ui.add(
                            egui::TextEdit::singleline(&mut draft.model)
                                .hint_text("default")
                                .desired_width(160.0),
                        );
                    });
                    ui.horizontal(|ui| {
                        ui.label("Temp:");
                        ui.add(
                            egui::TextEdit::singleline(&mut draft.temperature)
                                .hint_text("unset")
                                .desired_width(60.0),
                        );
                        ui.label("Max tokens:");
                        ui.add(
                            egui::TextEdit::singleline(&mut draft.max_tokens)
                                .hint_text("unset")
                                .desired_width(80.0),
                        );
                    });
                });
            }
            ui.horizontal(|ui| {
                if ui.button("Apply skill overrides").clicked() {
                    self.skill_override_status = self.save_skill_overrides();
                }
                if !self.skill_override_status.is_empty() {
                    ui.label(&self.skill_override_status);
                }
            });
        });
        ui.separator();
        ui.collapsing("Agent context", |ui| {
            ui.label(format!("Model: {}", self.model));
            ui.label(format!("Max iterations: {}", self.max_agent_iterations));
            {
                let agent_state = self.agent_state.lock().unwrap();
                ui.label(format!("Workspace: {:?}", agent_state.workspace_root));
                let tool_names: Vec<String> = agent_state
                    .registry
                    .iter()
                    .map(|t| t.name().to_string())
                    .collect();
                ui.label(format!(
                    "Tools ({}): {}",
                    tool_names.len(),
                    tool_names.join(", ")
                ));
                let active = agent_state.active_skills();
                ui.label(format!(
                    "Active skills ({}): {}",
                    active.len(),
                    if active.is_empty() {
                        "none".to_string()
                    } else {
                        active.join(", ")
                    }
                ));
            }
            self.tool_test_section(ui);
        });
    }

    /// Manual tool runner: pick a registered tool, fill its parameter form,
    /// and execute it. Renders a `FormModel` (47.3.2).
    fn tool_test_section(&mut self, ui: &mut egui::Ui) {
        ui.separator();
        ui.strong("Tool test");
        let tool_names: Vec<String> = {
            let agent_state = self.agent_state.lock().unwrap();
            agent_state
                .registry
                .iter()
                .map(|t| t.name().to_string())
                .collect()
        };
        let current = self.tool_test_tool.clone();
        egui::ComboBox::from_id_salt("tool_test_select")
            .selected_text(current.as_deref().unwrap_or("select a tool"))
            .show_ui(ui, |ui| {
                for name in &tool_names {
                    ui.selectable_value(&mut self.tool_test_tool, Some(name.clone()), name);
                }
                ui.selectable_value(&mut self.tool_test_tool, None, "none");
            });
        if self.tool_test_tool != self.tool_test_model_for {
            match self.tool_test_tool.clone() {
                Some(name) => self.load_tool_test(&name),
                None => {
                    self.tool_test_model = None;
                    self.tool_test_model_for = None;
                },
            }
        }
        if let Some(model) = &self.tool_test_model {
            let model = model.clone();
            for field in &model.fields {
                ui.horizontal(|ui| {
                    let label = if field.required {
                        format!("* {}", field.label)
                    } else {
                        field.label.clone()
                    };
                    ui.label(label);
                    match field.kind {
                        FieldKind::Text => {
                            let buf = self.tool_test_texts.entry(field.name.clone()).or_default();
                            ui.add(egui::TextEdit::singleline(buf).desired_width(180.0));
                        },
                        FieldKind::Number => {
                            let buf = self.tool_test_texts.entry(field.name.clone()).or_default();
                            ui.add(
                                egui::TextEdit::singleline(buf)
                                    .hint_text("number")
                                    .desired_width(80.0),
                            );
                        },
                        FieldKind::Boolean => {
                            let val = self
                                .tool_test_bools
                                .entry(field.name.clone())
                                .or_insert(false);
                            ui.checkbox(val, "");
                        },
                        FieldKind::Enum(ref opts) => {
                            let sel = self.tool_test_texts.entry(field.name.clone()).or_default();
                            egui::ComboBox::from_id_salt(&field.name)
                                .selected_text(sel.clone())
                                .show_ui(ui, |ui| {
                                    for opt in opts {
                                        ui.selectable_value(sel, opt.clone(), opt);
                                    }
                                });
                        },
                        FieldKind::Object | FieldKind::Array => {
                            ui.weak("unsupported for manual entry");
                        },
                    }
                });
                if !field.description.is_empty() {
                    ui.weak(&field.description);
                }
            }
            if ui.button("Run tool").clicked() {
                self.run_tool_test();
            }
        }
        if !self.tool_test_result.is_empty() {
            ui.separator();
            ui.monospace(&self.tool_test_result);
        }
    }

    /// Build the form model and input state for a newly selected tool.
    fn load_tool_test(&mut self, name: &str) {
        let schema = {
            let agent_state = self.agent_state.lock().unwrap();
            agent_state
                .registry
                .get(name)
                .map(|t| t.parameters_schema())
        };
        let Some(schema) = schema else {
            self.tool_test_result = format!("unknown tool: {name}");
            self.tool_test_model_for = self.tool_test_tool.clone();
            return;
        };
        match FormModel::from_schema(&schema) {
            Ok(model) => {
                let mut texts = HashMap::new();
                let mut bools = HashMap::new();
                for field in &model.fields {
                    match field.kind {
                        FieldKind::Text | FieldKind::Enum(_) => {
                            let v = field
                                .default
                                .as_ref()
                                .and_then(|d| d.as_str())
                                .unwrap_or("")
                                .to_string();
                            texts.insert(field.name.clone(), v);
                        },
                        FieldKind::Number => {
                            let v = field
                                .default
                                .as_ref()
                                .map(|d| d.to_string())
                                .unwrap_or_default();
                            texts.insert(field.name.clone(), v);
                        },
                        FieldKind::Boolean => {
                            let v = field
                                .default
                                .as_ref()
                                .and_then(|d| d.as_bool())
                                .unwrap_or(false);
                            bools.insert(field.name.clone(), v);
                        },
                        FieldKind::Object | FieldKind::Array => {},
                    }
                }
                self.tool_test_model = Some(model);
                self.tool_test_texts = texts;
                self.tool_test_bools = bools;
                self.tool_test_result.clear();
            },
            Err(e) => self.tool_test_result = format!("form error: {e}"),
        }
        self.tool_test_model_for = self.tool_test_tool.clone();
    }

    /// Collect the form values and run the selected tool.
    fn run_tool_test(&mut self) {
        let Some(tool_name) = self.tool_test_tool.clone() else {
            return;
        };
        let Some(model) = self.tool_test_model.clone() else {
            return;
        };
        let mut values = Vec::new();
        for field in &model.fields {
            match field.kind {
                FieldKind::Text | FieldKind::Enum(_) => {
                    let s = self
                        .tool_test_texts
                        .get(&field.name)
                        .cloned()
                        .unwrap_or_default();
                    values.push((field.name.clone(), json!(s)));
                },
                FieldKind::Number => {
                    let s = self
                        .tool_test_texts
                        .get(&field.name)
                        .cloned()
                        .unwrap_or_default();
                    match s.trim().parse::<f64>() {
                        Ok(n) => {
                            // Emit integers for whole-number inputs so tools
                            // that read `as_u64`/
                            // `as_i64` (e.g. depth, timeout_secs)
                            // see a real integer instead of a float.
                            if n.fract() == 0.0 && n >= 0.0 && n <= u64::MAX as f64 {
                                values.push((field.name.clone(), json!(n as u64)));
                            } else {
                                values.push((field.name.clone(), json!(n)));
                            }
                        },
                        Err(_) => {
                            self.tool_test_result = format!("invalid number for '{}'", field.name);
                            return;
                        },
                    }
                },
                FieldKind::Boolean => {
                    let b = *self.tool_test_bools.get(&field.name).unwrap_or(&false);
                    values.push((field.name.clone(), json!(b)));
                },
                FieldKind::Object | FieldKind::Array => {},
            }
        }
        let args = match model.to_arguments(&values) {
            Ok(args) => args,
            Err(e) => {
                self.tool_test_result = format!("arguments error: {e}");
                return;
            },
        };
        let result = {
            let agent_state = self.agent_state.lock().unwrap();
            agent_state
                .registry
                .get(&tool_name)
                .map(|t| t.execute(&args))
        };
        self.tool_test_result = match result {
            Some(Ok(text)) => text,
            Some(Err(e)) => format!("error: {e}"),
            None => format!("unknown tool: {tool_name}"),
        };
    }

    fn automations_panel(&mut self, ui: &mut egui::Ui) {
        ui.heading("Automations");
        ui.separator();

        ui.horizontal(|ui| {
            if ui.button("New").clicked() {
                self.automation_editor = Some(AutomationDraft::new());
            }
            if ui.button("Refresh").clicked() {
                self.refresh_automations();
            }
        });

        // Editor form for a new automation.
        if let Some(draft) = &mut self.automation_editor {
            ui.separator();
            ui.strong("New automation");
            ui.horizontal(|ui| {
                ui.label("Name:");
                ui.add(
                    egui::TextEdit::singleline(&mut draft.name)
                        .hint_text("e.g. Morning summary")
                        .desired_width(160.0),
                );
            });
            ui.horizontal(|ui| {
                ui.label("Prompt:");
                ui.add(
                    egui::TextEdit::multiline(&mut draft.prompt)
                        .hint_text("prompt to send")
                        .desired_rows(2)
                        .desired_width(220.0),
                );
            });
            ui.checkbox(&mut draft.enabled, "Enabled");

            ui.horizontal(|ui| {
                ui.checkbox(&mut draft.use_interval, "Interval:");
                if draft.use_interval {
                    ui.add(
                        egui::DragValue::new(&mut draft.interval_value)
                            .range(1..=lithe_proxy::proxy::delay::MAX_DELAY_VALUE),
                    );
                    egui::ComboBox::from_id_salt("automation_interval_unit")
                        .selected_text(lithe_proxy::proxy::delay::delay_unit_label(
                            draft.interval_unit,
                        ))
                        .show_ui(ui, |ui| {
                            for unit in [
                                lithe_proxy::proxy::delay::DelayUnit::Minutes,
                                lithe_proxy::proxy::delay::DelayUnit::Hours,
                                lithe_proxy::proxy::delay::DelayUnit::Days,
                            ] {
                                ui.selectable_value(
                                    &mut draft.interval_unit,
                                    unit,
                                    lithe_proxy::proxy::delay::delay_unit_label(unit),
                                );
                            }
                        });
                }
            });
            ui.horizontal(|ui| {
                ui.checkbox(&mut draft.use_datetime, "At UTC datetime:");
                if draft.use_datetime {
                    ui.add(
                        egui::TextEdit::singleline(&mut draft.datetime)
                            .hint_text("YYYY-MM-DDTHH:MM[:SS]Z"),
                    );
                }
            });
            ui.checkbox(&mut draft.target_new, "Create a new conversation each run");
            if !draft.target_new {
                ui.horizontal(|ui| {
                    ui.label("Target conversation:");
                    let metas = self.store.list();
                    let ids: Vec<String> = metas.iter().map(|m| m.id.clone()).collect();
                    let current = draft.target_session_id.clone().unwrap_or_default();
                    egui::ComboBox::from_id_salt("automation_target_session")
                        .selected_text(if current.is_empty() {
                            "(oldest)".to_string()
                        } else {
                            current
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut draft.target_session_id, None, "(oldest)");
                            for id in ids {
                                let label = metas
                                    .iter()
                                    .find(|m| m.id == id)
                                    .map(|m| m.title.clone())
                                    .unwrap_or_default();
                                ui.selectable_value(
                                    &mut draft.target_session_id,
                                    Some(id.clone()),
                                    label,
                                );
                            }
                        });
                });
            }
            ui.horizontal(|ui| {
                ui.label("Mode:");
                egui::ComboBox::from_id_salt("automation_mode")
                    .selected_text(match draft.mode {
                        lithe_proxy::proxy::automation::AutomationMode::Chat => "Chat",
                        lithe_proxy::proxy::automation::AutomationMode::Agent => "Agent",
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut draft.mode,
                            lithe_proxy::proxy::automation::AutomationMode::Chat,
                            "Chat",
                        );
                        ui.selectable_value(
                            &mut draft.mode,
                            lithe_proxy::proxy::automation::AutomationMode::Agent,
                            "Agent",
                        );
                    });
            });
            ui.horizontal(|ui| {
                if ui.button("Save").clicked()
                    && let Err(e) = self.save_automation_draft()
                {
                    ui.label(format!("Error: {e}"));
                }
                if ui.button("Cancel").clicked() {
                    self.automation_editor = None;
                }
            });
            ui.separator();
        }

        let mut to_delete: Option<String> = None;
        egui::ScrollArea::vertical().show(ui, |ui| {
            for automation in self.automations.clone() {
                ui.group(|ui| {
                    ui.horizontal(|ui| {
                        let mut enabled = automation.enabled;
                        if ui.checkbox(&mut enabled, "").changed() {
                            if let Some(a) =
                                self.automations.iter_mut().find(|a| a.id == automation.id)
                            {
                                a.enabled = enabled;
                            }
                            self.save_automations_now();
                        }
                        ui.strong(&automation.name);
                        if ui.small_button("Delete").clicked() {
                            to_delete = Some(automation.id.clone());
                        }
                    });
                    let schedule = match (automation.interval_secs, automation.times.is_empty()) {
                        (Some(secs), _) => {
                            format!(
                                "every {}",
                                lithe_proxy::proxy::delay::format_interval_secs(secs)
                            )
                        },
                        (None, false) => {
                            let t = automation.times[0];
                            format!(
                                "at {} UTC ({} more)",
                                lithe_proxy::proxy::scheduler::format_utc(t),
                                automation.times.len()
                            )
                        },
                        (None, true) => "no schedule".to_string(),
                    };
                    ui.weak(format!(
                        "{schedule} · {}",
                        match automation.mode {
                            lithe_proxy::proxy::automation::AutomationMode::Chat => "chat",
                            lithe_proxy::proxy::automation::AutomationMode::Agent => {
                                "agent"
                            },
                        }
                    ));
                    ui.label(&automation.prompt);
                    if !automation.enabled {
                        ui.weak("(disabled)");
                    }
                });
                ui.add_space(4.0);
            }
            if self.automations.is_empty() && self.automation_editor.is_none() {
                ui.weak("No automations yet — create one with New.");
            }
        });
        if let Some(id) = to_delete {
            self.delete_automation(&id);
        }
    }

    /// Persist the toolbar-scoped UI toggles (mode, tool calls, reasoning show,
    /// per-run effort) into the session's `ui_state.json`.
    fn persist_ui_state(&self) {
        let mode_name = if self.mode == Mode::Agent {
            "agent"
        } else {
            "chat"
        };
        let state = ui_state::UiState {
            mode:                          Some(mode_name.to_string()),
            show_tool_calls:               Some(self.show_tool_calls),
            show_reasoning:                Some(self.show_reasoning),
            reasoning_effort:              self.reasoning_effort.clone(),
            include_scratchpad_in_context: Some(self.include_scratchpad_in_context),
        };
        let path = ui_state::ui_state_path(std::path::Path::new(&self.session_dir));
        log_io_error("save_ui_state", ui_state::save_ui_state(&path, &state));
    }

    /// Left side panel for the per-session scratchpad notes (69.3).
    fn scratchpad_panel(&mut self, ui: &mut egui::Ui) {
        ui.heading("Scratchpad");
        ui.separator();
        if ui
            .checkbox(&mut self.include_scratchpad_in_context, "Feed to agent")
            .on_hover_text("Include these notes as system context in agent runs")
            .changed()
        {
            self.persist_ui_state();
        }
        ui.separator();
        egui::ScrollArea::vertical().show(ui, |ui| {
            let resp = ui.add(
                egui::TextEdit::multiline(&mut self.scratchpad)
                    .desired_width(f32::INFINITY)
                    .desired_rows(10)
                    .hint_text("Plans / notes…"),
            );
            if resp.changed() {
                self.scratchpad_dirty = true;
            }
        });
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        // Top toolbar. Items wrap onto additional rows when the window is too
        // narrow to fit them on one line, so every control (including Stop)
        // stays reachable without widening the window. Panel-visibility
        // selectors come first so they wrap last.
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut self.panel_visibility.sessions, "Sessions");
            ui.checkbox(&mut self.panel_visibility.workspace, "Workspace");
            ui.checkbox(&mut self.panel_visibility.skills, "Skills");
            ui.checkbox(&mut self.panel_visibility.automations, "Automations");
            ui.checkbox(&mut self.panel_visibility.scratchpad, "Scratchpad");
            ui.separator();
            ui.heading("Lithe UI");
            ui.separator();
            ui.label("Model:");
            egui::ComboBox::from_id_salt("model_picker")
                .selected_text(&self.model)
                .show_ui(ui, |ui| {
                    for m in &self.models {
                        ui.selectable_value(&mut self.model, m.clone(), m);
                    }
                });
            ui.separator();
            ui.label("Mode:");
            let mode_before = self.mode;
            egui::ComboBox::from_id_salt("mode_picker")
                .selected_text(match self.mode {
                    Mode::Chat => "Chat",
                    Mode::Agent => "Agent",
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.mode, Mode::Chat, "Chat");
                    ui.selectable_value(&mut self.mode, Mode::Agent, "Agent");
                });
            if self.mode != mode_before {
                self.persist_ui_state();
            }
            ui.separator();
            if ui
                .checkbox(&mut self.show_tool_calls, "Tool calls")
                .on_hover_text("Show tool calls from agent steps and chat-mode streams")
                .changed()
            {
                self.persist_ui_state();
            }
            if ui
                .checkbox(&mut self.show_reasoning, "Reasoning")
                .on_hover_text("Show reasoning/thinking blocks in the conversation")
                .changed()
            {
                self.persist_ui_state();
            }
            // Per-run reasoning-effort selector, shown only when the active
            // deployment supports reasoning effort (mix mode checks all pools).
            let model_arg = if self.model == DEFAULT_MODEL {
                None
            } else {
                Some(self.model.as_str())
            };
            if self.state.0.router().model_supports_reasoning(model_arg) {
                ui.separator();
                ui.label("Effort");
                let mut effort = self
                    .reasoning_effort
                    .clone()
                    .unwrap_or_else(|| "off".to_string());
                let selected = match self.reasoning_effort.as_deref() {
                    None => "Off",
                    Some(e) => e,
                };
                egui::ComboBox::from_id_salt("effort_picker")
                    .selected_text(selected)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut effort, "off".to_string(), "Off");
                        ui.selectable_value(&mut effort, "minimal".to_string(), "Minimal");
                        ui.selectable_value(&mut effort, "low".to_string(), "Low");
                        ui.selectable_value(&mut effort, "medium".to_string(), "Medium");
                        ui.selectable_value(&mut effort, "high".to_string(), "High");
                        ui.selectable_value(&mut effort, "xhigh".to_string(), "Xhigh");
                    });
                let new_effort = (effort != "off").then_some(effort);
                if new_effort != self.reasoning_effort {
                    self.reasoning_effort = new_effort;
                    self.persist_ui_state();
                }
            }
            if self.loading {
                ui.separator();
                if ui.button("Stop").clicked() {
                    self.stop();
                }
            }
            ui.separator();
            ui.checkbox(&mut self.show_agent_events, "Agent events");
        });
        ui.separator();
    }

    fn agent_events_inspector(&mut self, ui: &mut egui::Ui) {
        // Agent events inspector: a condensed summary once a run has finished,
        // the live event rows otherwise, with the raw log behind a toggle.
        let id = ui.make_persistent_id("agent_events_inspector");
        let state =
            egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, true);
        let header_resp = state.show_header(ui, |ui| {
            ui.heading("Agent events");
        });
        header_resp.body(|ui| {
            ui.checkbox(&mut self.agent_timeline_raw, "Raw log");
            ui.separator();
            if self.agent_timeline_raw {
                self.render_agent_events_raw(ui);
            } else if self.agent_events.is_empty() {
                ui.weak("no events yet");
            } else {
                self.render_agent_events_timeline(ui);
            }
        });
        ui.separator();
    }

    /// Raw one-line-per-event dump, kept for debugging. Rendered via
    /// [`Self::render_text_with_references`] so file paths stay clickable.
    fn render_agent_events_raw(&mut self, ui: &mut egui::Ui) {
        let lines: Vec<String> = self
            .agent_events
            .iter()
            .map(|ev| {
                match ev {
                    AgentEvent::ToolCallStarted {
                        name, arguments, ..
                    } => {
                        format!("tool {name} start: {arguments}")
                    },
                    AgentEvent::ToolCallFinished { name, result, .. } => {
                        format!("tool {name} finish: {result}")
                    },
                    AgentEvent::AgentFinished { content } => {
                        format!("agent finished: {content}")
                    },
                    AgentEvent::AgentCapReached { iterations } => {
                        format!("iteration cap reached: {iterations}")
                    },
                    AgentEvent::AgentError { message } => {
                        format!("agent error: {message}")
                    },
                }
            })
            .collect();
        for line in lines {
            let mut open_requested = None;
            self.render_text_with_references(ui, &line, &mut open_requested);
            if let Some(r) = open_requested {
                self.open_file_at(&r);
            }
        }
    }

    /// Timeline view: after a run, a condensed summary with an expandable
    /// detail list; while a run is in progress, the live event rows.
    fn render_agent_events_timeline(&mut self, ui: &mut egui::Ui) {
        let summary = summarize_turn(self.agent_events.iter());
        if summary.outcome.is_some() {
            ui.colored_label(egui::Color32::GRAY, summary_line(&summary));
            let label = if self.agent_timeline_details {
                "Hide details"
            } else {
                "Show details"
            };
            if ui.button(label).clicked() {
                self.agent_timeline_details = !self.agent_timeline_details;
            }
            if self.agent_timeline_details {
                self.render_agent_event_rows(ui);
            }
        } else {
            self.render_agent_event_rows(ui);
        }
    }

    fn render_agent_event_rows(&self, ui: &mut egui::Ui) {
        for event in &self.agent_events {
            let (badge, color, detail) = self.agent_event_row(event);
            ui.horizontal(|ui| {
                ui.colored_label(color, badge);
                ui.label(detail);
            });
        }
    }

    /// One timeline row: a colored kind badge plus a short detail line.
    fn agent_event_row(&self, event: &AgentEvent) -> (&'static str, egui::Color32, String) {
        match event {
            AgentEvent::ToolCallStarted {
                name, arguments, ..
            } => {
                let (badge, color) = tool_badge(name);
                (badge, color, format!("{name} <- {arguments}"))
            },
            AgentEvent::ToolCallFinished { name, result, .. } => {
                let (badge, color) = tool_badge(name);
                (
                    badge,
                    color,
                    format!(
                        "{name} -> {}",
                        truncate_chars(result, TIMELINE_RESULT_SNIPPET_LEN)
                    ),
                )
            },
            AgentEvent::AgentFinished { content } => ("FIN", egui::Color32::GREEN, content.clone()),
            AgentEvent::AgentCapReached { iterations } => {
                (
                    "CAP",
                    egui::Color32::GOLD,
                    format!("iteration cap reached after {iterations} turns"),
                )
            },
            AgentEvent::AgentError { message } => ("ERR", egui::Color32::RED, message.clone()),
        }
    }

    fn conversation_search_bar(&mut self, ui: &mut egui::Ui) {
        // In-conversation search bar.
        ui.horizontal(|ui| {
            ui.label("Search:");
            let resp = ui.add(
                egui::TextEdit::singleline(&mut self.search_query)
                    .hint_text("find in this conversation")
                    .desired_width(180.0),
            );
            if resp.changed() {
                self.recompute_search();
            }
            if ui.checkbox(&mut self.search_regex, "Regex").changed() {
                self.recompute_search();
            }
            if !self.search_results.is_empty() {
                let cur = self.current_match.unwrap_or(0);
                ui.label(format!("{}/{}", cur + 1, self.search_results.len()));
                if ui.small_button("↑").clicked() {
                    self.step_search(-1);
                }
                if ui.small_button("↓").clicked() {
                    self.step_search(1);
                }
            } else if !self.search_query.trim().is_empty() {
                ui.weak("no matches");
            }
            if !self.search_query.trim().is_empty() && ui.small_button("✕").clicked() {
                self.search_query.clear();
                self.clear_search();
            }
        });
    }

    fn message_list(&mut self, ui: &mut egui::Ui) {
        // Message list.
        let mut retry_requested = false;
        let mut tool_retry_requested: Option<String> = None;
        let mut open_requested: Option<FileReference> = None;
        let scroll_target = self.need_scroll_to.take();
        let search_active = !self.search_query.trim().is_empty() && !self.search_results.is_empty();
        tracing::trace!(
            available_width = ui.available_width(),
            clip = ?ui.clip_rect(),
            "message_list layout"
        );
        let scroll_out = egui::ScrollArea::vertical()
            .auto_shrink([false, true])
            .max_height(ui.available_height() - MESSAGE_LIST_BOTTOM_RESERVE)
            .stick_to_bottom(true)
            .show(ui, |ui| {
                tracing::trace!(
                    scroll_available_width = ui.available_width(),
                    scroll_clip = ?ui.clip_rect(),
                    "message_list scroll content layout"
                );
                ui.horizontal(|ui| {
                    if self.visible > self.visible_messages && ui.button("Hide older").clicked() {
                        self.visible = lithe_proxy::proxy::paging::page_collapse(
                            self.visible,
                            self.visible_messages,
                            self.messages.len(),
                        );
                    }
                    if self.messages.len() > self.visible
                        && ui
                            .button(format!(
                                "See older… ({} more)",
                                self.messages.len() - self.visible
                            ))
                            .clicked()
                    {
                        self.visible = lithe_proxy::proxy::paging::page_more(
                            self.visible,
                            self.show_more_increment,
                            self.messages.len(),
                        );
                    }
                    ui.separator();
                    if ui.button("Summarize").clicked() {
                        let msgs = self.conversation_messages();
                        let window_size = self
                            .state
                            .0
                            .config
                            .read()
                            .unwrap()
                            .context_buffer_size_turns;
                        let budget = self
                            .state
                            .0
                            .router()
                            .min_response_context_any()
                            .unwrap_or(DEFAULT_COMPACTOR_BUDGET);
                        let preview = lithe_proxy::proxy::compaction::buffer_preview(
                            &msgs,
                            window_size,
                            budget,
                        );
                        self.summarize_preview = Some((preview, window_size));
                    }
                });
                if let Some((preview, _turns)) = self.summarize_preview {
                    ui.add_space(4.0);
                    ui.group(|ui| {
                        ui.label(format!(
                            "Preview: Head: {} msgs | Summarized: {} msgs | Retained: {} msgs",
                            preview.head, preview.history, preview.tail
                        ));
                        ui.horizontal(|ui| {
                            if preview.history == 0 {
                                ui.weak("nothing to summarize");
                                if ui.button("Close").clicked() {
                                    self.summarize_preview = None;
                                }
                            } else {
                                if ui.button("Apply").clicked() {
                                    self.start_summarize();
                                }
                                if ui.button("Cancel").clicked() {
                                    self.summarize_preview = None;
                                }
                            }
                        });
                    });
                }
                ui.add_space(4.0);
                let start =
                    lithe_proxy::proxy::paging::visible_start(self.visible, self.messages.len());
                // Reasoning-block toggle clicks are collected here and applied
                // after the loop, since the loop borrows `self.messages`.
                let mut thinking_toggles: Vec<(usize, bool)> = Vec::new();
                for (i, msg) in self.messages[start..].iter().enumerate() {
                    let index = start + i;
                    let is_match = search_active && self.search_results.contains(&index);
                    let is_current = self
                        .current_match
                        .map(|c| self.search_results.get(c) == Some(&index))
                        .unwrap_or(false);
                    let group_resp = ui.push_id(index, |ui| {
                        ui.group(|ui| {
                            // Fill the pane so wrapped text tracks the real
                            // available width (side panels open/closed and
                            // resized) instead of the group collapsing to its
                            // content width and wrapping early.
                            ui.set_min_width(ui.available_width());
                            ui.horizontal(|ui| {
                                ui.strong(&msg.role);
                                if ui.small_button("Copy").clicked() {
                                    ui.ctx().copy_text(msg.content.clone());
                                }
                                // Retry regenerates the most recent completed
                                // assistant reply (re-runs its turn).
                                if !self.loading
                                    && msg.role == "assistant"
                                    && index == self.messages.len() - 1
                                    && ui.small_button("Retry").clicked()
                                {
                                    retry_requested = true;
                                }
                            });
                            if self.show_reasoning
                                && let Some(reasoning) = &msg.reasoning
                            {
                                let is_streaming = self.loading
                                    && index == self.messages.len() - 1
                                    && msg.role == "assistant";
                                if let Some(now_open) = render_reasoning_block(
                                    ui,
                                    is_streaming,
                                    self.auto_fold_reasoning,
                                    self.expanded_thinking.contains(&index),
                                    reasoning,
                                ) {
                                    thinking_toggles.push((index, now_open));
                                }
                            }
                            if self.show_tool_calls && !msg.tool_calls.is_empty() {
                                ui.collapsing(format!("Tools ({})", msg.tool_calls.len()), |ui| {
                                    for call in &msg.tool_calls {
                                        let id = call["id"].as_str().unwrap_or("");
                                        let name = call["function"]["name"].as_str().unwrap_or("?");
                                        let arguments =
                                            call["function"]["arguments"].as_str().unwrap_or("");
                                        // Link-aware rendering: file/line paths
                                        // in the
                                        // call (and its result) open the editor
                                        // (69.2).
                                        self.render_text_with_references(
                                            ui,
                                            &format!("{name}({arguments})"),
                                            &mut open_requested,
                                        );
                                        if let Some(result) = call["result"].as_str() {
                                            let snippet =
                                                truncate_chars(result, TOOL_RESULT_SNIPPET_LEN);
                                            let is_error = result.trim_start().starts_with("Error");
                                            ui.horizontal(|ui| {
                                                self.render_text_with_references(
                                                    ui,
                                                    &format!("→ {snippet}"),
                                                    &mut open_requested,
                                                );
                                                // Per-step retry (70.2): resume
                                                // from just before this failed
                                                // tool call.
                                                if is_error
                                                    && !self.loading
                                                    && !id.is_empty()
                                                    && ui.small_button("Retry").clicked()
                                                {
                                                    tool_retry_requested = Some(id.to_string());
                                                }
                                            });
                                        }
                                    }
                                });
                            }
                            if is_match {
                                let ranges = lithe_proxy::proxy::search::match_ranges(
                                    &msg.content,
                                    &self.search_query,
                                    self.search_regex,
                                );
                                render_search_highlighted(ui, &msg.content, &ranges, is_current);
                            } else {
                                // Render content as markdown.
                                for block in markdown::parse(&msg.content) {
                                    match block {
                                        markdown::Block::Paragraph(spans) => {
                                            // Wrap at the full available width
                                            // so the
                                            // paragraph tracks the real pane
                                            // width
                                            // (side panels open/closed and
                                            // resized)
                                            // instead of the layout collapsing
                                            // toward
                                            // content. `with_layout` only
                                            // claims the
                                            // height the text actually uses.
                                            ui.with_layout(
                                                egui::Layout::left_to_right(egui::Align::Min)
                                                    .with_main_wrap(true),
                                                |ui| {
                                                    for span in spans {
                                                        match span {
                                                            markdown::Span::Text(t) => {
                                                                self.render_text_with_references(
                                                                    ui,
                                                                    &t,
                                                                    &mut open_requested,
                                                                );
                                                            },
                                                            markdown::Span::InlineCode(c) => {
                                                                ui.code(c);
                                                            },
                                                            markdown::Span::Bold(b) => {
                                                                ui.strong(b);
                                                            },
                                                        }
                                                    }
                                                },
                                            );
                                        },
                                        markdown::Block::CodeBlock { lang, code } => {
                                            ui.add_space(4.0);
                                            ui.group(|ui| {
                                                ui.horizontal(|ui| {
                                                    let label = if lang.is_empty() {
                                                        "text"
                                                    } else {
                                                        &lang
                                                    };
                                                    ui.weak(format!("lang: {label}"));
                                                    if ui.button("Copy").clicked() {
                                                        ui.ctx().copy_text(code.clone());
                                                    }
                                                });
                                                ui.add(
                                                    egui::TextEdit::multiline(&mut code.as_str())
                                                        .code_editor()
                                                        .desired_width(f32::INFINITY),
                                                );
                                            });
                                            ui.add_space(4.0);
                                        },
                                        markdown::Block::ListItem(item) => {
                                            // Wrap at the pane width like a
                                            // paragraph; a flat `ui.label`
                                            // keeps its natural width and
                                            // widens the scroll content.
                                            ui.allocate_ui_with_layout(
                                                egui::vec2(
                                                    ui.available_width(),
                                                    ui.available_height(),
                                                ),
                                                egui::Layout::left_to_right(egui::Align::Min)
                                                    .with_main_wrap(true),
                                                |ui| {
                                                    ui.label("•");
                                                    self.render_text_with_references(
                                                        ui,
                                                        &item,
                                                        &mut open_requested,
                                                    );
                                                },
                                            );
                                        },
                                    }
                                }
                            }
                        })
                    });
                    if scroll_target == Some(index) {
                        ui.scroll_to_rect(
                            group_resp.inner.response.rect,
                            Some(egui::Align::Center),
                        );
                    }
                    ui.add_space(4.0);
                }
                for (index, now_open) in thinking_toggles {
                    if now_open {
                        self.expanded_thinking.insert(index);
                    } else {
                        self.expanded_thinking.remove(&index);
                    }
                }
                if self.loading {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Thinking / streaming...");
                    });
                }
            });
        tracing::trace!(
            content_width = scroll_out.content_size.x,
            inner_width = scroll_out.inner_rect.width(),
            overflow = scroll_out.content_size.x - scroll_out.inner_rect.width(),
            "message_list scroll geometry"
        );

        if retry_requested {
            self.retry();
        }
        if let Some(call_id) = tool_retry_requested {
            self.retry_tool_step(&call_id);
        }
        if let Some(r) = open_requested {
            self.open_file_at(&r);
        }
    }

    fn agent_run_control(&mut self, ui: &mut egui::Ui) {
        // Agent run control: Continue after iteration cap, Try again after
        // error. Shown only when no run is active.
        if self.loading {
            if !self.queue.is_empty() {
                ui.horizontal(|ui| {
                    ui.label(format!(
                        "⏳ Queued: {} message(s) waiting for current turn to finish",
                        self.queue.len()
                    ));
                });
            }
        } else {
            match self.last_agent_outcome {
                Some(AgentOutcome::Cap) => {
                    ui.horizontal(|ui| {
                        ui.label("Agent hit its iteration cap.");
                        if ui.button("Continue").clicked() {
                            self.continue_agent();
                        }
                    });
                },
                Some(AgentOutcome::Error) => {
                    ui.horizontal(|ui| {
                        ui.label("Agent run errored.");
                        if ui
                            .button("Try again")
                            .on_hover_text("Re-run the whole last turn")
                            .clicked()
                        {
                            self.retry();
                        }
                        if self.last_agent_history.is_some()
                            && ui
                                .button("Resume")
                                .on_hover_text("Continue from the last completed step")
                                .clicked()
                        {
                            self.continue_agent();
                        }
                    });
                },
                None => {},
            }
        }
    }

    /// Live "Running tools" status row, shown outside the scrolling message
    /// list so it is always visible while a tool executes. Rows survive Stop
    /// and are marked interrupted so the user sees what was cut off (61.6).
    fn running_tools_view(&mut self, ui: &mut egui::Ui) {
        if self.pending_tool_calls.is_empty() {
            return;
        }
        ui.add_space(4.0);
        ui.group(|ui| {
            let (title, title_color) = if self.run_stopped {
                ("Stopped tools", egui::Color32::LIGHT_RED)
            } else {
                ("Running tools", egui::Color32::LIGHT_BLUE)
            };
            ui.colored_label(title_color, title);
            for (_call_id, call) in self.pending_tool_calls.iter() {
                let (badge, badge_color) = tool_badge(&call.name);
                ui.horizontal(|ui| {
                    ui.colored_label(badge_color, badge);
                    ui.monospace(format!("{}({})", call.name, call.arguments));
                    if call.interrupted {
                        ui.weak("(stopped)");
                    }
                });
            }
        });
    }

    fn pending_sends_view(&mut self, ui: &mut egui::Ui) {
        // Pending sends (send-later) and user queue overview.
        if !self.pending_list.is_empty() || !self.queue.is_empty() {
            ui.collapsing(
                format!("Pending ({})", self.pending_list.len() + self.queue.len()),
                |ui| {
                    let due = lithe_proxy::proxy::scheduler::now_secs();
                    let mut to_cancel: Option<String> = None;

                    for send in self.pending_list.clone() {
                        ui.horizontal(|ui| {
                            ui.label(lithe_proxy::proxy::scheduler::format_utc(send.due_at_secs));
                            let overdue = send.due_at_secs <= due;
                            ui.label(format!(
                                "{}{}",
                                if overdue { "⚠ " } else { "" },
                                send.message
                            ));
                            if ui.small_button("Cancel").clicked() {
                                to_cancel = Some(send.id.clone());
                            }
                        });
                    }
                    if let Some(id) = to_cancel {
                        self.cancel_pending_send(&id);
                    }

                    // User queue.
                    let mut queue_to_cancel: Option<usize> = None;
                    for (i, prompt) in self.queue.iter().enumerate() {
                        ui.horizontal(|ui| {
                            ui.label("Queued:");
                            ui.label(prompt);
                            if ui.small_button("Cancel").clicked() {
                                queue_to_cancel = Some(i);
                            }
                        });
                    }
                    if let Some(index) = queue_to_cancel {
                        self.queue.remove(index);
                    }
                },
            );
        }
    }

    fn file_editor(&mut self, ui: &mut egui::Ui) {
        // File editor (shown when a file is open).
        if self.open_file.is_some() {
            ui.separator();
            ui.horizontal(|ui| {
                let title = match (&self.open_file, self.open_file_line) {
                    (Some(path), Some(line)) => format!("{path}:{line}"),
                    (Some(path), None) => path.clone(),
                    _ => String::new(),
                };
                ui.strong(title);
                if ui.button("Close").clicked() {
                    self.open_file = None;
                    self.open_file_line = None;
                    self.edited_content.clear();
                }
                if ui.button("Save").clicked() {
                    let root = self.agent_state.lock().unwrap().workspace_root.clone();
                    let write = lithe_proxy::proxy::agent::WriteFileTool::new(root);
                    let path = self.open_file.clone().unwrap_or_default();
                    match write.execute(&json!({"path": path, "content": self.edited_content})) {
                        Ok(_) => {
                            self.messages.push(Message {
                                role:       "system".to_string(),
                                content:    format!("Saved {path}"),
                                reasoning:  None,
                                tool_calls: Vec::new(),
                            });
                            self.mark_messages_changed();
                            self.save_history();
                        },
                        Err(e) => {
                            self.messages.push(Message {
                                role:       "system".to_string(),
                                content:    format!("Save failed: {e}"),
                                reasoning:  None,
                                tool_calls: Vec::new(),
                            });
                            self.mark_messages_changed();
                        },
                    }
                }
            });
            let mut content = std::mem::take(&mut self.edited_content);

            // Jump to a requested line once when a file is opened via a
            // reference (R16). The TextEdit stores its cursor state only after
            // the first render, so the jump applies on the frame after open.
            let editor_id = ui.scope_id().with("file_editor_text");
            let mut just_jumped = false;
            if let Some(line) = self.pending_editor_scroll_line
                && let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), editor_id)
            {
                let byte_idx = line_start_byte_index(&content, line);
                let char_offset = content[..byte_idx.min(content.len())].chars().count();
                state
                    .cursor
                    .set_char_range(Some(egui::text::CCursorRange::one(
                        egui::text::CCursor::new(char_offset),
                    )));
                egui::TextEdit::store_state(ui.ctx(), editor_id, state);
                self.pending_editor_scroll_line = None;
                just_jumped = true;
            }

            // Fill the pane above the input area (the message list is hidden
            // while a file is open, so this is most of the central panel).
            let editor_max_height =
                (ui.available_height() - FILE_EDITOR_BOTTOM_RESERVE).max(FILE_EDITOR_HEIGHT);
            let selection = egui::ScrollArea::vertical()
                .id_salt("file_editor_scroll")
                .max_height(editor_max_height)
                .show(ui, |ui| {
                    // Size the editor to fill the scroll viewport so a file is
                    // readable across the pane rather than a few lines.
                    let row_height = ui.text_style_height(&egui::TextStyle::Monospace);
                    let desired_rows =
                        ((editor_max_height - 8.0) / row_height).floor().max(8.0) as usize;
                    let output = egui::TextEdit::multiline(&mut content)
                        .id(editor_id)
                        .code_editor()
                        .desired_rows(desired_rows)
                        .desired_width(f32::INFINITY)
                        .show(ui);
                    if just_jumped && let Some(cursor) = output.cursor_range {
                        let row_height = ui.text_style_height(&egui::TextStyle::Monospace);
                        let rect = egui::text_selection::text_cursor_state::cursor_rect(
                            &output.galley,
                            &cursor.primary,
                            row_height,
                        )
                        .translate(output.galley_pos.to_vec2());
                        ui.scroll_to_rect(rect, None);
                    }
                    // The current selection for the "+ Selection" context
                    // button (70.1): `None` when the editor
                    // reports no cursor range
                    // yet, `Some(None)` when the cursor is a caret, and
                    // `Some(Some(_))` for a real selection.
                    output.cursor_range.map(|range| {
                        let (a, b) = (range.primary.index, range.secondary.index);
                        if a == b {
                            None
                        } else {
                            let lo: usize = a.min(b).into();
                            let hi: usize = a.max(b).into();
                            Some(content.chars().skip(lo).take(hi - lo).collect())
                        }
                    })
                })
                .inner;
            self.edited_content = content;
            // Carry the previous selection across frames: replace it only when
            // the editor reports a real (non-collapsed) selection, clear it
            // when the selection collapses to a caret, and leave it untouched
            // while the editor has no cursor state (e.g. while the user is
            // interacting with the toolbar and context buttons).
            if let Some(sel) = selection {
                self.editor_selection = sel;
            }
            ui.separator();
        }
    }

    fn input_area(&mut self, ui: &mut egui::Ui) {
        // Input area.
        ui.separator();
        let input_id = ui.scope_id().with("chat_input");
        let input_focused = ui.memory(|m| m.focused() == Some(input_id));

        // Intercept plain Enter before the MultiEdit sees it. Shift+Enter
        // passes through to the editor, which inserts a newline.
        let mut submit_after = false;
        if input_focused
            && ui.input(|i| i.key_pressed(egui::Key::Enter))
            && !ui.input(|i| i.modifiers.shift)
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter))
        {
            submit_after = true;
        }

        // Agent-mode context buttons (70.1): inject explicit path/selection
        // context into the draft prompt. Shown only in agent mode.
        if self.mode == Mode::Agent {
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(
                        self.file_context_snippet().is_some(),
                        egui::Button::new("+ File"),
                    )
                    .on_hover_text("Append the open file's path to the prompt")
                    .clicked()
                    && let Some(s) = self.file_context_snippet()
                {
                    self.append_context(s);
                }
                if ui
                    .button("+ Directory")
                    .on_hover_text("Append the directory of the open file (or the workspace root)")
                    .clicked()
                {
                    self.append_context(self.directory_context_snippet());
                }
                if ui
                    .add_enabled(
                        self.selection_context_snippet().is_some(),
                        egui::Button::new("+ Selection"),
                    )
                    .on_hover_text("Append the current editor selection")
                    .clicked()
                    && let Some(s) = self.selection_context_snippet()
                {
                    self.append_context(s);
                }
            });
        }

        // The editor spans its own row so the action buttons below are never
        // pushed past the window's right edge at narrow widths. It auto-grows
        // with the draft up to a row cap; beyond that the outer scroll area
        // takes over and sticks to the bottom, so the newest lines and the
        // caret stay visible (a bare multiline `TextEdit` clips overflow
        // without scrolling).
        let input_rows = draft_visual_rows(&self.input);
        let row_height = ui.text_style_height(&egui::TextStyle::Body);
        let max_input_height = CHAT_INPUT_MAX_ROWS as f32 * row_height + 6.0;
        let input_scroll = egui::ScrollArea::vertical()
            .id_salt("chat_input_scroll")
            .max_height(max_input_height)
            .auto_shrink([false, true])
            .stick_to_bottom(true)
            .show(ui, |ui| {
                ui.add(
                    egui::TextEdit::multiline(&mut self.input)
                        .id(input_id)
                        .hint_text("Type a message… (Enter send, Shift+Enter newline)")
                        .desired_rows(input_rows)
                        .desired_width(f32::INFINITY),
                );
            });
        tracing::trace!(
            content_width = input_scroll.content_size.x,
            inner_width = input_scroll.inner_rect.width(),
            overflow = input_scroll.content_size.x - input_scroll.inner_rect.width(),
            "chat_input scroll geometry"
        );
        if submit_after {
            self.submit();
        }
        ui.horizontal(|ui| {
            if ui.button("Send").clicked() {
                self.submit();
            }
            if !self.input.trim().is_empty() {
                let est = self.pending_turn_token_estimate();
                ui.weak(format!("≈ {est} tokens"));
            }
            if ui.button("Send later…").clicked() {
                self.show_schedule_form = !self.show_schedule_form;
            }
        });
    }

    fn send_later_form(&mut self, ui: &mut egui::Ui) {
        // Send-later schedule form.
        if self.show_schedule_form {
            ui.horizontal(|ui| {
                ui.label("Delay:");
                ui.add(
                    egui::DragValue::new(&mut self.send_later_delay)
                        .range(1..=lithe_proxy::proxy::delay::MAX_DELAY_VALUE),
                );
                egui::ComboBox::from_id_salt("send_later_unit")
                    .selected_text(lithe_proxy::proxy::delay::delay_unit_label(
                        self.send_later_unit,
                    ))
                    .show_ui(ui, |ui| {
                        for unit in [
                            lithe_proxy::proxy::delay::DelayUnit::Minutes,
                            lithe_proxy::proxy::delay::DelayUnit::Hours,
                            lithe_proxy::proxy::delay::DelayUnit::Days,
                        ] {
                            ui.selectable_value(
                                &mut self.send_later_unit,
                                unit,
                                lithe_proxy::proxy::delay::delay_unit_label(unit),
                            );
                        }
                    });
                ui.label("or absolute UTC:");
                ui.add(
                    egui::TextEdit::singleline(&mut self.send_later_datetime)
                        .hint_text("YYYY-MM-DDTHH:MM[:SS]Z"),
                );
                if ui.button("Schedule").clicked() {
                    let status = self.schedule_send_later();
                    ui.horizontal(|ui| {
                        ui.label(status);
                    });
                }
            });
            if !self.send_later_datetime.is_empty()
                && lithe_proxy::proxy::scheduler::parse_utc_datetime(&self.send_later_datetime)
                    .is_none()
            {
                ui.weak("datetime ignored: expected YYYY-MM-DDTHH:MM[:SS]Z");
            }
        }
    }

    fn status_footer(&mut self, ui: &mut egui::Ui) {
        // Status footer: live proxy snapshot (model, tokens, headroom).
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            let snapshot = self
                .state
                .0
                .router()
                .status_snapshot(std::time::Instant::now());
            let total_requests: u64 = snapshot.deployments.iter().map(|d| d.requests_served).sum();
            let total_tokens: u64 = snapshot.deployments.iter().map(|d| d.tokens_served).sum();
            ui.label(format!(
                "Model: {} | requests: {} | tokens: {} | deployments: {}",
                self.model,
                total_requests,
                total_tokens,
                snapshot.deployments.len()
            ));
            ui.separator();
            // Context-window usage indicator (token estimate cached across
            // frames).
            let tokens = self.conversation_tokens();
            let model_id = if self.model == DEFAULT_MODEL {
                "any"
            } else {
                &self.model
            };
            let window = if model_id == "any" {
                self.state.0.router().min_response_context_any()
            } else {
                self.state.0.router().context_window_for_model(model_id)
            };

            if let Some(max_tokens) = window {
                let frac = (tokens as f32) / (max_tokens as f32);
                let color = if frac > 0.8 {
                    egui::Color32::LIGHT_RED
                } else {
                    egui::Color32::LIGHT_GREEN
                };
                ui.add(
                    egui::ProgressBar::new(frac.min(1.0))
                        .desired_width(100.0)
                        .fill(color)
                        .text(format!("{}/{} ({:.0}%)", tokens, max_tokens, frac * 100.0)),
                );
            } else {
                ui.label(format!("Tokens: {}", tokens));
            }
            ui.separator();
            match self.last_served.as_deref() {
                Some(key) => {
                    ui.label(format!("last turn served by: {key}"));
                },
                None => {
                    ui.label("last turn: not routed yet");
                },
            }
            ui.separator();
            // Headroom: first window of the most-recently-updated limited
            // deployment.
            let mut limited = snapshot
                .deployments
                .iter()
                .filter(|d| !d.unlimited)
                .collect::<Vec<_>>();
            limited.sort_by_key(|d| std::cmp::Reverse(d.requests_served));
            if let Some(d) = limited.first() {
                let windows: Vec<String> = d
                    .windows
                    .iter()
                    .map(|w| format!("{} {}/{}", w.kind, w.used, w.max))
                    .collect();
                ui.label(format!("limiter ({}): {}", d.model, windows.join(", ")));
            } else {
                ui.label("limiter: unlimited");
            }
            if !self.reload_status.is_empty() {
                ui.separator();
                ui.weak(&self.reload_status);
            }
            if !self.summarize_status.is_empty() {
                ui.separator();
                if self.summarize_status.starts_with("summarize failed") {
                    ui.colored_label(egui::Color32::LIGHT_RED, &self.summarize_status);
                } else {
                    ui.weak(&self.summarize_status);
                }
            }
        });
    }
}

/// Log a failed persistence write instead of silently ignoring it.
fn log_io_error(action: &str, result: std::io::Result<()>) {
    if let Err(e) = result {
        tracing::warn!(action, error = %e, "persist failed");
    }
}

fn load_history(path: &PathBuf) -> Vec<Message> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// Render `content` with matched ranges highlighted. `is_current` uses a
/// stronger background for the active match.
fn render_search_highlighted(
    ui: &mut egui::Ui,
    content: &str,
    ranges: &[(usize, usize)],
    is_current: bool,
) {
    let bg = if is_current {
        SEARCH_CURRENT_BACKGROUND
    } else {
        SEARCH_MATCH_BACKGROUND
    };
    ui.horizontal_wrapped(|ui| {
        let mut cursor = 0;
        for &(s, e) in ranges {
            if s > cursor {
                ui.label(&content[cursor..s]);
            }
            if e > s {
                ui.label(egui::RichText::new(&content[s..e]).background_color(bg));
            }
            cursor = e;
        }
        if cursor < content.len() {
            ui.label(&content[cursor..]);
        }
    });
}

/// Render one message's Thinking block. While the trailing assistant message is
/// still streaming the block stays open so deltas are visible live; completed
/// messages fold to a summary line unless the user expanded them (or folding is
/// disabled). Returns `Some(now_open)` when this block's toggle was clicked
/// this frame, so the caller can mirror the new open state in its own expansion
/// tracking after the render pass (avoids mutating shared state mid-borrow).
fn render_reasoning_block(
    ui: &mut egui::Ui,
    is_streaming: bool,
    auto_fold: bool,
    user_expanded: bool,
    reasoning: &str,
) -> Option<bool> {
    let default_open = !auto_fold;
    let open = is_streaming || user_expanded || default_open;
    let id = ui.make_persistent_id("thinking");
    let mut state = egui::collapsing_header::CollapsingState::load_with_default_open(
        ui.ctx(),
        id,
        default_open,
    );
    state.set_open(open);

    let header = if is_streaming {
        "Thinking…".to_string()
    } else {
        format!("Thinking · {}", reasoning_summary(reasoning))
    };
    let header_resp = state.show_header(ui, |ui| {
        ui.strong(header);
    });
    let (toggle_resp, _, _body) = header_resp.body(|ui| {
        ui.label(reasoning);
    });
    toggle_resp.clicked().then_some(!open)
}

impl LitheApp {
    /// Render the full application UI. Extracted from `eframe::App::ui`
    /// so an `egui_kittest` harness drives the exact real code path.
    fn ui_body(&mut self, ui: &mut egui::Ui) {
        // Poll output channel non-blockingly.
        if self.poll_output_events() {
            self.finish_turn();
        }

        self.drain_background();

        egui::Panel::top("toolbar").show(ui, |ui| {
            self.toolbar(ui);
        });

        egui::Panel::bottom("status_footer").show(ui, |ui| {
            self.status_footer(ui);
        });

        // Budget the side-panel widths so the central pane keeps a usable
        // minimum width: left panels share whatever remains after the central
        // minimum and any right-side panel, capped per panel. Without this,
        // several open panels can consume the whole window and crush the
        // conversation/input area into a sliver that clips its controls.
        let visible_left = [
            panels::Panel::Sessions,
            panels::Panel::Workspace,
            panels::Panel::Skills,
            panels::Panel::Automations,
            panels::Panel::Scratchpad,
        ]
        .iter()
        .filter(|p| self.panel_visibility.is_visible(**p))
        .count();
        let reserved_right = if self.show_agent_events {
            AGENT_TIMELINE_DEFAULT_WIDTH
        } else {
            0.0
        };
        let left_budget = (ui.available_width() - MIN_CENTRAL_WIDTH - reserved_right).max(0.0);
        let per_panel_max = if visible_left > 0 {
            (left_budget / visible_left as f32).min(SIDE_PANEL_MAX_WIDTH)
        } else {
            SIDE_PANEL_MAX_WIDTH
        };

        if self.panel_visibility.is_visible(panels::Panel::Sessions) {
            egui::Panel::left("sessions_panel")
                .default_size(per_panel_max.min(DEFAULT_SIDE_PANEL_WIDTH))
                .max_size(per_panel_max)
                .show(ui, |ui| {
                    self.sessions_panel(ui);
                });
        }

        if self.panel_visibility.is_visible(panels::Panel::Workspace) {
            egui::Panel::left("workspace_panel")
                .default_size(per_panel_max.min(DEFAULT_SIDE_PANEL_WIDTH))
                .max_size(per_panel_max)
                .show(ui, |ui| {
                    self.workspace_panel(ui);
                });
        }

        if self.panel_visibility.is_visible(panels::Panel::Skills) {
            egui::Panel::left("skills_panel")
                .default_size(per_panel_max.min(DEFAULT_SIDE_PANEL_WIDTH))
                .max_size(per_panel_max)
                .show(ui, |ui| {
                    self.skills_panel(ui);
                });
        }

        if self.panel_visibility.is_visible(panels::Panel::Automations) {
            egui::Panel::left("automations_panel")
                .default_size(per_panel_max.min(DEFAULT_SIDE_PANEL_WIDTH))
                .max_size(per_panel_max)
                .show(ui, |ui| {
                    self.automations_panel(ui);
                });
        }

        if self.panel_visibility.is_visible(panels::Panel::Scratchpad) {
            egui::Panel::left("scratchpad_panel")
                .default_size(per_panel_max.min(DEFAULT_SIDE_PANEL_WIDTH))
                .max_size(per_panel_max)
                .show(ui, |ui| {
                    self.scratchpad_panel(ui);
                });
        }

        if self.show_agent_events {
            egui::Panel::right("agent_timeline_panel")
                .default_size(AGENT_TIMELINE_DEFAULT_WIDTH)
                .show(ui, |ui| {
                    self.agent_events_inspector(ui);
                });
        }

        egui::CentralPanel::default().show(ui, |ui| {
            // A file open in the editor replaces the conversation pane so it
            // gets the full central height above the input; the message list
            // and run controls come back when it is closed.
            if self.open_file.is_none() {
                self.conversation_search_bar(ui);
                self.message_list(ui);
                self.agent_run_control(ui);
                self.running_tools_view(ui);
                self.pending_sends_view(ui);
            }
            self.file_editor(ui);
            self.input_area(ui);
            self.send_later_form(ui);
        });
    }
}

impl eframe::App for LitheApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) { self.ui_body(ui); }

    /// Flush the scratchpad and conversation before closing.
    fn on_exit(&mut self) { self.save_history(); }
}

#[cfg(test)]
mod tests {
    include!("../../tests/unit/ui.rs");
    include!("../../tests/unit/ui_smoke.rs");
}
