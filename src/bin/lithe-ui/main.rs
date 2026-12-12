pub(crate) use {
    eframe::egui,
    lithe_rs::{
        bootstrap,
        config::Config,
        proxy::{
            agent::{
                AgentDefinition,
                AgentEvent,
                AgentState,
                AgentStore,
                FieldKind,
                FormField,
                FormModel,
                ListDirTool,
                ReadFileTool,
                RunCommandTool,
                SearchTool,
                Skill,
                Tool,
                ToolKind,
                WorkingFile,
                WriteFileTool,
                git_status::{FileDiff, FileStatus, GitStatus, StatusKind, display_kind},
                summarize_turn,
                summary_line,
            },
            chat_session::{AgentRunOptions, ChatSession},
            markdown,
            session_store::{SessionMessage, SessionMeta, SessionSettings, SessionStore},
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
mod agents;
mod conversation;
mod editor;
mod input;
mod layout;
mod panels;
mod scheduler;
mod session_settings;
mod session_tools;
mod setup;
mod types;
mod util;

pub(crate) use {
    types::{
        AgentDraft,
        AgentOutcome,
        AutomationDraft,
        Message,
        MessageRenderCache,
        Mode,
        PendingToolCall,
        SkillOverrideDraft,
        SummarizeOutcome,
    },
    util::{
        AGENT_TIMELINE_DEFAULT_WIDTH,
        AUTOMATION_NAME_WIDTH,
        AUTOMATION_PROMPT_WIDTH,
        BACKGROUND_TICKER_INTERVAL_SECS,
        CHAT_INPUT_MAX_ROWS,
        CONTEXT_USAGE_BAR_WIDTH,
        CONTEXT_USAGE_WARN_FRAC,
        DATETIME_FORMAT_HINT,
        DEFAULT_AUTOMATION_INTERVAL_VALUE,
        DEFAULT_MODEL,
        DEFAULT_SEND_LATER_DELAY,
        DEFAULT_SIDE_PANEL_WIDTH,
        DEFAULT_VIEWPORT_SIZE,
        FILE_EDITOR_BOTTOM_RESERVE,
        FILE_EDITOR_HEIGHT,
        FileReference,
        GIT_MODIFIED_COLOR,
        GIT_STAGED_COLOR,
        GIT_UNTRACKED_COLOR,
        GLOBAL_SEARCH_WIDTH,
        MAX_GLOBAL_SEARCH_HITS,
        MESSAGE_LIST_BOTTOM_RESERVE,
        MIN_CENTRAL_WIDTH,
        MIN_PANEL_SIZE,
        PROSE_MAX_WIDTH,
        REFERENCE_CACHE_MAX,
        SEARCH_BAR_WIDTH,
        SEARCH_CURRENT_BACKGROUND,
        SEARCH_MATCH_BACKGROUND,
        SELECTION_CONTEXT_MAX_LEN,
        SELF_WRITE_SUPPRESS_WINDOW,
        SESSION_PREVIEW_CACHE_MAX,
        SESSION_PREVIEW_LEN,
        SESSION_RENAME_WIDTH,
        SIDE_PANEL_MAX_WIDTH,
        SKILL_OVERRIDE_MAX_TOKENS_WIDTH,
        SKILL_OVERRIDE_MODEL_WIDTH,
        SKILL_OVERRIDE_TEMP_WIDTH,
        TIMELINE_EVENTS,
        TIMELINE_RESULT_SNIPPET_LEN,
        TOOL_RESULT_SNIPPET_LEN,
        TOOL_TEST_NUMBER_WIDTH,
        TOOL_TEST_TEXT_WIDTH,
        TREE_DIR_CACHE_MAX,
        UI_LISTS_REFRESH_INTERVAL_SECS,
        WATCHER_DEBOUNCE,
        autofill_datetime_separators,
        build_tool_step,
        chat_input_hint,
        draft_visual_rows,
        find_file_references,
        line_start_byte_index,
        load_history,
        log_io_error,
        panel_max_width,
        reasoning_summary,
        tool_badge,
        tool_kind_badge,
        truncate_chars,
        truncated_history_for_retry,
    },
};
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
        viewport: egui::ViewportBuilder::default().with_inner_size(DEFAULT_VIEWPORT_SIZE),
        ..Default::default()
    };
    eframe::run_native(
        "Lithe UI",
        options,
        Box::new(move |cc| {
            install_fonts(
                &cc.egui_ctx,
                &config.extra_fonts,
                config.font_dir.as_deref(),
            );
            Ok(Box::new(LitheApp::new(
                boot,
                runtime,
                &config,
                config_path.clone(),
            )))
        }),
    )
}

/// Candidate system font files, in load order, covering the scripts we want
/// to render. Each file is appended as a fallback to the proportional and
/// monospace families, so glyphs missing from the previous font fall through
/// to the next. Missing files are simply skipped (egui defaults remain).
/// Used when no `font_dir` is configured (73.3 L7).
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

fn install_fonts(ctx: &egui::Context, extra: &[String], font_dir: Option<&str>) {
    let mut fonts = egui::FontDefinitions::default();
    let mut installed = 0usize;

    // Configured fonts go first in the fallback chain, so a user's preferred
    // font wins over the candidates for the glyphs it covers.
    installed += install_fonts_from(
        &mut fonts,
        extra.iter().map(std::path::Path::new),
        "extra-font",
        true,
    );
    installed += install_fonts_from(
        &mut fonts,
        fallback_font_candidates(font_dir)
            .iter()
            .map(|p| p.as_path()),
        "font-dir-fallback",
        false,
    );
    tracing::info!(installed, "installed fallback fonts for non-Latin scripts");
    ctx.set_fonts(fonts);
}

/// Fallback font candidates: files under the configured `font_dir` when set
/// (recursive scan, sorted for determinism), else the built-in list. Falls
/// back to the built-in list when `font_dir` yields no font files.
fn fallback_font_candidates(font_dir: Option<&str>) -> Vec<std::path::PathBuf> {
    if let Some(dir) = font_dir {
        let files = collect_font_files(std::path::Path::new(dir));
        if !files.is_empty() {
            return files;
        }
        tracing::warn!(
            ?dir,
            "font_dir contains no font files; using built-in candidates"
        );
    }
    FONT_CANDIDATES
        .iter()
        .map(std::path::PathBuf::from)
        .collect()
}

/// Font file extensions scanned under a configured `font_dir`.
const FONT_EXTENSIONS: &[&str] = &["ttf", "otf", "ttc", "woff2"];

/// Collect font files under `dir`, recursively, sorted by path so the
/// fallback order is deterministic across runs (73.3 L7).
fn collect_font_files(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if FONT_EXTENSIONS.iter().any(|ext| {
                path.extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case(ext))
            }) {
                out.push(path);
            }
        }
    }
    out.sort();
    out
}

/// Register `paths` as fallback fonts under `prefix`-named entries, returning
/// how many loaded. Missing files are skipped; when `warn_missing` is set a
/// warning is logged (L4).
fn install_fonts_from<'a>(
    fonts: &mut egui::FontDefinitions,
    paths: impl Iterator<Item = &'a std::path::Path>,
    prefix: &str,
    warn_missing: bool,
) -> usize {
    let mut installed = 0usize;
    for (i, path) in paths.enumerate() {
        let Ok(bytes) = std::fs::read(path) else {
            if warn_missing {
                tracing::warn!(?path, "extra font missing; skipping");
            }
            continue;
        };
        let name = format!("{prefix}-{i}");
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
    installed
}

/// Open-file editor state: the open file, its content and target line, the
/// live selection, expanded tree dirs, and the directory-listing memo cache
/// (M19).
#[derive(Default)]
struct EditorState {
    open_file:           Option<String>,
    /// Workspace-relative path highlighted in the tree (last opened).
    highlight_path:      Option<String>,
    edited_content:      String,
    /// Line to jump to after opening a file via a reference (66.1).
    open_file_line:      Option<usize>,
    /// One-shot line jump request for the file editor (consumed on the next
    /// frame the editor renders; R16).
    pending_scroll_line: Option<usize>,
    /// Current text selection in the open file editor (for the "+ Selection"
    /// context button), refreshed each frame while a file is open.
    selection:           Option<String>,
    expanded_dirs:       HashSet<String>,
    /// Memoized workspace-tree directory listings, keyed by relative path and
    /// gated by directory mtime, so the tree does not re-read every frame
    /// (M8).
    tree_dir_cache: HashMap<
        String,
        (
            std::time::SystemTime,
            std::sync::Arc<Vec<lithe_rs::proxy::agent::TreeEntry>>,
        ),
    >,
}

/// In-conversation and global (cross-session) search state (M19).
#[derive(Default)]
struct SearchState {
    query:          String,
    regex:          bool,
    results:
        lithe_rs::utils::vec::HybridVec<usize, { lithe_rs::utils::budgets::ui::SEARCH_RESULTS }>,
    current_match:  Option<usize>,
    need_scroll_to: Option<usize>,
    global_query:   String,
    global_regex:   bool,
    global_hits:    Vec<lithe_rs::proxy::search::GlobalHit>,
}

/// Manual tool-test form state: selected tool, its form model, and per-field
/// input buffers (M19).
#[derive(Default)]
struct ToolTestState {
    tool:             Option<String>,
    model:            Option<FormModel>,
    model_loaded_for: Option<String>,
    texts:            HashMap<String, String>,
    bools:            HashMap<String, bool>,
    result:           String,
}

/// Send-later scheduling and the cached pending-send list (M19).
struct PendingState {
    due:                 VecDeque<lithe_rs::proxy::scheduler::PendingSend>,
    rx: Option<tokio::sync::mpsc::UnboundedReceiver<lithe_rs::proxy::scheduler::PendingSend>>,
    send_later_delay:    u64,
    send_later_unit:     lithe_rs::proxy::delay::DelayUnit,
    send_later_datetime: String,
    show_schedule_form:  bool,
    list:                Vec<lithe_rs::proxy::scheduler::PendingSend>,
    last_refresh:        std::time::Instant,
}

/// Automation list/editor and due-run state (M19).
#[derive(Default)]
struct AutomationState {
    fire:   VecDeque<lithe_rs::proxy::automation::AutomationRun>,
    rx: Option<tokio::sync::mpsc::UnboundedReceiver<lithe_rs::proxy::automation::AutomationRun>>,
    list:   Vec<lithe_rs::proxy::automation::Automation>,
    editor: Option<AutomationDraft>,
}

/// Agent-event inspector state: the ring buffer, derived caches, display
/// toggles, and the last run's outcome/history (M19).
#[derive(Default)]
struct TimelineState {
    events:            lithe_rs::utils::ring_buffer::RingBuffer<AgentEvent, TIMELINE_EVENTS>,
    rx:                Option<tokio::sync::mpsc::UnboundedReceiver<AgentEvent>>,
    show:              bool,
    raw:               bool,
    details:           bool,
    outcome:           Option<AgentOutcome>,
    history:           Option<Vec<serde_json::Value>>,
    /// Snapshot of the working set, recomputed only when events are appended
    /// (M12).
    working_set_cache: Option<Arc<Vec<WorkingFile>>>,
    /// Pre-rendered timeline rows (badge label/color + detail), recomputed
    /// only when events are appended (M12).
    event_rows_cache:  Option<Arc<Vec<TimelineRow>>>,
}

/// One pre-rendered timeline row: badge label, badge color, detail text.
type TimelineRow = (&'static str, egui::Color32, String);

/// Workspace git-scan state: the last scan's status/diffs and the interval
/// bookkeeping (M19).
struct WorkspaceState {
    /// Immutable workspace root (agents set it once at startup); cached here so
    /// the panel borrows it instead of cloning per frame (M11).
    root:               PathBuf,
    git_status:         lithe_rs::proxy::agent::git_status::GitStatus,
    /// Shared snapshot of the last git-status entries map; cloned per frame by
    /// Arc bump instead of a deep clone (M11).
    git_entries:        Arc<HashMap<PathBuf, FileStatus>>,
    diffs:              Vec<lithe_rs::proxy::agent::git_status::FileDiff>,
    /// Earliest time the next workspace scan may start (L18).
    next_scan_at:       std::time::Instant,
    /// Whether the workspace panel was visible last frame, so opening it
    /// triggers an immediate scan (same work as the refresh button).
    was_visible:        bool,
    rx:                 Option<tokio::sync::mpsc::UnboundedReceiver<(GitStatus, Vec<FileDiff>)>>,
    /// File-watcher handle keeping the watch alive (76.1).
    watcher:            Option<notify::RecommendedWatcher>,
    /// File-watcher events drained per frame and debounced (76.1).
    watcher_rx:         Option<std::sync::mpsc::Receiver<notify::Event>>,
    /// Debounce state for the watcher (76.1); see [`WatcherDebounce`].
    watcher_debounce:   WatcherDebounce,
    /// When the app last wrote a file itself (self-save notification
    /// suppression; 76.2).
    last_self_write_at: Option<std::time::Instant>,
}

/// Coalesces a burst of file-watcher events into one workspace scan (76.1):
/// a scan fires only after the stream has been quiet for `WATCHER_DEBOUNCE`.
/// This makes a single change trigger exactly one scan, while a continuous
/// stream (for example a build writing into `target/`) stays quiet until it
/// stops.
#[derive(Default)]
pub(crate) struct WatcherDebounce {
    /// When the most recent relevant event arrived; `None` when no burst is
    /// pending.
    last_event_at: Option<std::time::Instant>,
}

impl WatcherDebounce {
    /// Record a relevant watcher event, extending the quiet window.
    fn note_event(&mut self) { self.last_event_at = Some(std::time::Instant::now()); }

    /// Whether the burst has been quiet long enough to scan. Consumes the
    /// pending burst; call at most once per frame.
    fn fire_if_quiet(&mut self) -> bool {
        let Some(at) = self.last_event_at else {
            return false;
        };
        if at.elapsed() < WATCHER_DEBOUNCE {
            return false;
        }
        self.last_event_at = None;
        true
    }
}

/// Cached workspace ignore rules used to reject `.git` and gitignored paths
/// before they enter the UI event channel (76.1).
pub(crate) struct WorkspaceIgnore {
    root:     PathBuf,
    matchers: Vec<(PathBuf, ignore::gitignore::Gitignore)>,
}

impl WorkspaceIgnore {
    #[cfg(test)]
    pub(crate) fn empty() -> Self {
        Self {
            root:     PathBuf::new(),
            matchers: Vec::new(),
        }
    }

    pub(crate) fn new(root: &std::path::Path) -> Self {
        let mut walk = ignore::WalkBuilder::new(root);
        walk.hidden(false)
            .parents(false)
            .git_global(false)
            .git_exclude(false)
            .git_ignore(true);

        let mut matchers = Vec::new();
        for entry in walk.build().flatten() {
            let path = entry.path();
            if path.file_name().is_some_and(|name| name == ".gitignore")
                && let Some(directory) = path.parent()
            {
                let mut builder = ignore::gitignore::GitignoreBuilder::new(directory);
                if let Some(error) = builder.add(path) {
                    tracing::warn!(
                        %error,
                        path = %path.display(),
                        "workspace ignore file load failed"
                    );
                }
                match builder.build() {
                    Ok(matcher) => matchers.push((directory.to_path_buf(), matcher)),
                    Err(error) => {
                        tracing::warn!(
                            %error,
                            path = %path.display(),
                            "workspace ignore rules invalid"
                        )
                    },
                }
            }
        }
        matchers.sort_by_key(|(directory, _)| directory.components().count());
        Self {
            root: root.to_path_buf(),
            matchers,
        }
    }

    pub(crate) fn is_ignored(&self, path: &std::path::Path) -> bool {
        if path
            .components()
            .any(|component| component.as_os_str() == ".git")
        {
            return true;
        }
        if path.strip_prefix(&self.root).is_err() {
            return false;
        }

        let mut ignored = false;
        for (directory, matcher) in &self.matchers {
            let Ok(relative_to_matcher) = path.strip_prefix(directory) else {
                continue;
            };
            match matcher.matched_path_or_any_parents(relative_to_matcher, false) {
                ignore::Match::Ignore(_) => ignored = true,
                ignore::Match::Whitelist(_) => ignored = false,
                ignore::Match::None => {},
            }
        }
        ignored
    }
}

pub(crate) fn watcher_event_relevant(ev: &notify::Event, ignore: &WorkspaceIgnore) -> bool {
    ev.paths.iter().any(|path| !ignore.is_ignored(path))
}

impl Default for PendingState {
    fn default() -> Self {
        Self {
            due:                 VecDeque::new(),
            rx:                  None,
            send_later_delay:    DEFAULT_SEND_LATER_DELAY,
            send_later_unit:     lithe_rs::proxy::delay::DelayUnit::Minutes,
            send_later_datetime: String::new(),
            show_schedule_form:  false,
            list:                Vec::new(),
            last_refresh:        std::time::Instant::now(),
        }
    }
}

impl Default for WorkspaceState {
    fn default() -> Self {
        Self {
            root:               PathBuf::new(),
            git_status:         lithe_rs::proxy::agent::git_status::GitStatus::default(),
            git_entries:        Arc::new(HashMap::new()),
            diffs:              Vec::new(),
            next_scan_at:       std::time::Instant::now(),
            was_visible:        false,
            rx:                 None,
            watcher:            None,
            watcher_rx:         None,
            watcher_debounce:   WatcherDebounce::default(),
            last_self_write_at: None,
        }
    }
}

struct LitheApp {
    state:                         lithe_rs::proxy::SharedState,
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
    /// Session owning the current run's loading indicator; `None` when no
    /// run is active. The spinner shows only while viewing this session.
    active_run_session:            Option<String>,
    queue: lithe_rs::utils::deque::HybridDeque<
        lithe_rs::utils::string::HybridString<
            { lithe_rs::utils::budgets::ui::QUEUE_MESSAGE_INLINE_BYTES },
        >,
        { lithe_rs::utils::budgets::ui::PENDING_QUEUE },
    >,
    visible:                       usize,
    active_abort:                  Option<tokio::task::AbortHandle>,
    active_cancel:                 Option<tokio_util::sync::CancellationToken>,
    /// Sender for steering messages into the running agent loop (Alt+Enter);
    /// `None` when no agent run is active.
    active_steer_tx:               Option<tokio::sync::mpsc::UnboundedSender<String>>,
    run_stopped:                   bool,
    mode:                          Mode,
    agent_state:                   Arc<Mutex<AgentState>>,
    skills:                        Vec<Arc<dyn Skill>>,
    /// Memoized file-reference scans keyed by a hash of (text, workspace root),
    /// so per-frame rendering does not re-run the regex and `is_file` stat for
    /// unchanged messages (R18). `RefCell` keeps the cache mutable without
    /// forcing `&mut self` on the render path (which runs inside loops that
    /// borrow `self.messages`).
    reference_cache:               RefCell<HashMap<u64, Arc<Vec<FileReference>>>>,
    /// Memoized per-message render inputs (markdown blocks, search ranges) so
    /// unchanged messages are not re-derived every frame (M3).
    message_render_cache:          RefCell<MessageRenderCache>,
    max_agent_iterations:          usize,
    visible_messages:              usize,
    show_more_increment:           usize,
    /// Session store and current session ID.
    store:                         SessionStore,
    current_session_id:            Option<String>,
    /// Number of newest sessions currently listed; "Show more" raises it by
    /// `session_list_page_size` (M18).
    session_list_visible_count:    usize,
    /// Bounded cache of session last-message previews keyed by session id,
    /// validated against the meta's MRU index so it never serves stale text
    /// (74.5.3).
    session_preview_cache:         HashMap<String, (u64, String)>,
    session_list_page_size:        usize,
    session_dir:                   String,
    renaming_session:              bool,
    rename_buffer:                 String,
    /// Deployment key that served the most recent completed turn (if any).
    last_served:                   Option<String>,
    config_path:                   PathBuf,
    /// Result of the most recent UI-triggered config reload.
    reload_status:                 String,
    /// Which left side panels are shown (session-scoped).
    panel_visibility:              lithe_rs::proxy::panels::PanelVisibility,
    /// Preview of a manual compaction: (plan, window_size_turns).
    summarize_preview:             Option<(lithe_rs::proxy::compaction::BufferPreview, usize)>,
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
    /// Per-skill override editor drafts (keyed by skill name).
    skill_override_drafts:         HashMap<String, SkillOverrideDraft>,
    /// Status message from the last skill-override save.
    skill_override_status:         String,
    /// Whether tool calls are rendered inside the conversation (persisted
    /// across restarts; falls back to the config default).
    show_tool_calls:               bool,
    /// Whether an OS notification is raised when a workspace scan finds file
    /// changes (persisted toggle, default off; 76.2).
    notify_os_on_change:           bool,
    /// Whether reasoning/thinking blocks are rendered inside the conversation
    /// (persisted across restarts; falls back to the config default).
    show_reasoning:                bool,
    /// When true, completed messages open with their Thinking block collapsed
    /// to a summary line; while streaming the block stays open (config).
    auto_fold_reasoning:           bool,
    /// Per-run reasoning effort override for the active deployment (`none`/
    /// `minimal`/`low`/`medium`/`high`/`xhigh`); `None` = off (let the
    /// proxy's config apply). `none` explicitly disables thinking. Persisted
    /// across restarts.
    reasoning_effort:              Option<String>,
    /// Message indices whose Thinking block the user has expanded (completed
    /// messages); streaming messages are always expanded regardless.
    expanded_thinking:             HashSet<usize>,
    /// (message index, tool-call index) pairs whose tool result the user has
    /// expanded to its full length; the rest render truncated as a snippet.
    expanded_tool_results:         HashSet<(usize, usize)>,
    /// Tool calls started during an agent run but not yet finished, keyed by
    /// call id -> `PendingToolCall`, so a Finished event can pair with its
    /// Started event to render a complete tool step. Inline up to the budgeted
    /// capacity, spilling to the heap beyond it.
    pending_tool_calls: lithe_rs::utils::map::HybridMap<
        String,
        PendingToolCall,
        { lithe_rs::utils::budgets::ui::PENDING_TOOL_CALLS },
    >,
    /// Open-file editor state (tree expansion, jump, selection).
    editor:                        EditorState,
    /// In-conversation + global search state.
    search:                        SearchState,
    /// Manual tool-test form state.
    tool_test:                     ToolTestState,
    /// Send-later scheduling and pending-send list state.
    pending:                       PendingState,
    /// Automation list/editor and due-run state.
    automation:                    AutomationState,
    /// Agent-event inspector state (log, caches, outcome).
    timeline:                      TimelineState,
    /// Workspace git-scan state.
    workspace:                     WorkspaceState,
    /// Board state for workspace/global communication boards.
    board_state:                   panels::BoardPanelState,
    /// Named agent profiles (Phase 79).
    agents:                        Vec<AgentDefinition>,
    /// Id of the agent used for agent-mode runs; `None` = the implicit default.
    selected_agent:                Option<String>,
    /// Per-session tool restriction (Phase 84); `None` = all registered tools.
    session_tools:                 Option<Vec<String>>,
    /// Whether the agent-config window is open.
    agent_config_open:             bool,
    /// Whether the session-tools window is open (Phase 84).
    session_tools_open:            bool,
    /// Draft being edited in the agent-config window.
    agent_draft:                   AgentDraft,
}

impl eframe::App for LitheApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) { self.ui_body(ui); }

    /// Flush the scratchpad and conversation before closing.
    fn on_exit(&mut self) { self.save_history(); }
}

#[cfg(test)]
mod tests {
    include!("../../../tests/unit/ui/harness.rs");
    include!("../../../tests/unit/ui/fonts.rs");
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
    include!("../../../tests/unit/ui_smoke/snapshots.rs");
    include!("../../../tests/unit/ui_smoke/watcher.rs");
}
