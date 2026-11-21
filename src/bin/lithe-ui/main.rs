pub(crate) use {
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
mod agent;
mod conversation;
mod editor;
mod input;
mod layout;
mod panels;
mod scheduler;
mod setup;
mod types;
mod util;

pub(crate) use {types::*, util::*};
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

impl eframe::App for LitheApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) { self.ui_body(ui); }

    /// Flush the scratchpad and conversation before closing.
    fn on_exit(&mut self) { self.save_history(); }
}

#[cfg(test)]
mod tests {
    include!("../../../tests/unit/ui/harness.rs");
    include!("../../../tests/unit/ui/util.rs");
    include!("../../../tests/unit/ui/conversation.rs");
    include!("../../../tests/unit/ui/agent.rs");
    include!("../../../tests/unit/ui/panels.rs");
    include!("../../../tests/unit/ui_smoke/harness.rs");
    include!("../../../tests/unit/ui_smoke/agent.rs");
    include!("../../../tests/unit/ui_smoke/conversation.rs");
    include!("../../../tests/unit/ui_smoke/editor.rs");
    include!("../../../tests/unit/ui_smoke/input.rs");
    include!("../../../tests/unit/ui_smoke/panels.rs");
}
