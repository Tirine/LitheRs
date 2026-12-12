use crate::*;

/// Result of bootstrapping the session store: the store, the active session
/// id, its messages, and the initial visible-message count (L27).
pub(crate) struct SessionBootstrap {
    pub(crate) store:              SessionStore,
    pub(crate) current_session_id: Option<String>,
    pub(crate) messages:           Vec<Message>,
    pub(crate) visible:            usize,
}

impl LitheApp {
    pub(crate) fn new(
        boot: bootstrap::Bootstrapped,
        runtime: tokio::runtime::Runtime,
        config: &Config,
        config_path: PathBuf,
    ) -> Self {
        let shared = boot.state.0.clone();
        let mut models = shared.router().chat_model_ids();
        models.insert(0, DEFAULT_MODEL.to_string());

        let SessionBootstrap {
            store,
            current_session_id,
            messages,
            visible,
        } = Self::bootstrap_session_store(
            &PathBuf::from(&config.history_file),
            &config.session_dir,
            config.visible_messages,
        );
        let cfg = shared.config.read().unwrap();
        let allowed_run_commands = cfg.allowed_run_commands.clone();
        let run_command_timeout_secs = cfg.run_command_timeout_secs;
        let configured_overrides = cfg.skill_overrides.clone();
        let default_show_tool_calls = cfg.show_tool_calls_in_conversation;
        let default_show_reasoning = cfg.show_reasoning_in_conversation;
        let auto_fold_reasoning = cfg.auto_fold_reasoning;
        drop(cfg);

        let (agent_state, skills) =
            Self::setup_agent_state(allowed_run_commands, run_command_timeout_secs);
        let workspace_root = agent_state.workspace_root.clone();
        let skill_override_drafts = Self::build_skill_drafts(&skills, &configured_overrides);

        // Restore persisted UI state: Chat/Agent mode, the tool-call toggle,
        // and reasoning display preferences (defaults for absent fields).
        let ui_state = ui_state::load_ui_state(&ui_state::ui_state_path(std::path::Path::new(
            &config.session_dir,
        )));
        let mode = match ui_state.mode.as_deref() {
            Some("agent") => Mode::Agent,
            _ => Mode::Chat,
        };
        let show_tool_calls = ui_state.show_tool_calls.unwrap_or(default_show_tool_calls);
        let show_reasoning = ui_state.show_reasoning.unwrap_or(default_show_reasoning);
        let reasoning_effort = ui_state.reasoning_effort.clone();
        let include_scratchpad_in_context = ui_state.include_scratchpad_in_context.unwrap_or(false);
        let notify_os_on_change = ui_state.notify_os_on_change.unwrap_or(false);
        let initial_scratchpad = current_session_id
            .as_ref()
            .map(|id| store.load_scratchpad(id))
            .unwrap_or_default();

        let agents = AgentStore::new(PathBuf::from(&config.session_dir))
            .load()
            .unwrap_or_default();

        let mut app = Self {
            state: boot.state.clone(),
            session: ChatSession::new(shared),
            runtime,
            messages,
            models,
            model: DEFAULT_MODEL.to_string(),
            input: String::new(),
            loading: false,
            active_run_session: None,
            queue: lithe_rs::utils::deque::HybridDeque::new(),
            visible,
            active_abort: None,
            active_cancel: None,
            active_steer_tx: None,
            run_stopped: false,
            mode,
            agent_state: Arc::new(Mutex::new(agent_state)),
            skills,
            reference_cache: RefCell::new(HashMap::new()),
            message_render_cache: RefCell::new(MessageRenderCache::default()),
            messages_version: 0,
            cached_token_estimate: 0,
            cached_token_estimate_version: u64::MAX,
            max_agent_iterations: config.max_agent_iterations,
            visible_messages: config.visible_messages,
            show_more_increment: config.show_more_increment,
            store,
            current_session_id,
            session_list_visible_count: config.session_list_page_size,
            session_list_page_size: config.session_list_page_size,
            session_preview_cache: HashMap::new(),
            session_dir: config.session_dir.clone(),
            renaming_session: false,
            rename_buffer: String::new(),
            last_served: None,
            config_path,
            reload_status: String::new(),
            panel_visibility: lithe_rs::proxy::panels::PanelVisibility::default(),
            summarize_preview: None,
            summarize_rx: None,
            summarize_status: String::new(),
            scratchpad: initial_scratchpad,
            scratchpad_dirty: false,
            include_scratchpad_in_context,
            skill_override_drafts,
            skill_override_status: String::new(),
            show_tool_calls,
            notify_os_on_change,
            show_reasoning,
            auto_fold_reasoning,
            reasoning_effort,
            expanded_thinking: HashSet::new(),
            expanded_tool_results: HashSet::new(),
            pending_tool_calls: lithe_rs::utils::map::HybridMap::new(),
            editor: EditorState::default(),
            search: SearchState::default(),
            tool_test: ToolTestState::default(),
            pending: PendingState {
                send_later_delay: DEFAULT_SEND_LATER_DELAY,
                send_later_unit: lithe_rs::proxy::delay::DelayUnit::Minutes,
                last_refresh: std::time::Instant::now(),
                ..Default::default()
            },
            automation: AutomationState::default(),
            timeline: TimelineState::default(),
            workspace: WorkspaceState {
                root: workspace_root,
                next_scan_at: std::time::Instant::now(),
                ..Default::default()
            },
            board_state: panels::BoardPanelState::default(),
            agents,
            selected_agent: None,
            session_tools: None,
            agent_config_open: false,
            session_tools_open: false,
            agent_draft: AgentDraft::new(),
        };

        app.spawn_background_tickers();

        // Restore the boot session's own settings snapshot (mode, model,
        // effort, agent, skills) on top of the global defaults.
        if let Some(id) = &app.current_session_id
            && let Some(settings) = app.store.load_settings(id)
        {
            app.apply_session_settings(settings);
        }
        app
    }

    /// Seed per-skill override editor drafts from config, covering both loaded
    /// skills and any configured overrides for unloaded skills (M16).
    fn build_skill_drafts(
        skills: &[Arc<dyn Skill>],
        configured_overrides: &HashMap<String, lithe_rs::config::SkillOverride>,
    ) -> HashMap<String, SkillOverrideDraft> {
        let mut drafts = HashMap::new();
        for skill in skills {
            let name = skill.name().to_string();
            let draft = configured_overrides
                .get(&name)
                .map(SkillOverrideDraft::from_override)
                .unwrap_or_default();
            drafts.insert(name, draft);
        }
        for (name, spec) in configured_overrides {
            drafts
                .entry(name.clone())
                .or_insert_with(|| SkillOverrideDraft::from_override(spec));
        }
        drafts
    }

    /// Load the session store, restoring from the legacy single history file
    /// on first run. Returns the store, the active session id, its messages,
    /// and the initial number of visible messages.
    pub(crate) fn bootstrap_session_store(
        history_path: &PathBuf,
        session_dir: &str,
        visible_messages: usize,
    ) -> SessionBootstrap {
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
        SessionBootstrap {
            store,
            current_session_id,
            messages,
            visible,
        }
    }

    /// Register the built-in tools and load skills from `skills/`.
    pub(crate) fn setup_agent_state(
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
            workspace_root.clone(),
            allowed_run_commands,
            run_command_timeout_secs,
        )));

        let board_store = lithe_rs::persist::BoardStore::new(workspace_root.clone());
        agent_state.register(Arc::new(
            lithe_rs::proxy::agent::native_tools::BoardTool::new(board_store),
        ));

        // Phase 78: advisory file claiming.
        let claim_store = lithe_rs::proxy::agent::ClaimStore::new(workspace_root.clone());
        agent_state.register(Arc::new(
            lithe_rs::proxy::agent::native_tools::FileClaimTool::new(claim_store),
        ));

        // Phase 86: agent-loop-requested context compaction tool.
        agent_state.register(Arc::new(
            lithe_rs::proxy::agent::native_tools::CompactContextTool,
        ));

        let skills = load_skills_from_dir(std::path::Path::new("skills"));
        for skill in &skills {
            agent_state.register_skill(skill.clone());
        }
        (agent_state, skills)
    }

    /// Spawn a 1s background ticker that ships due pending sends and
    /// automations to the UI over unbounded channels.
    pub(crate) fn spawn_background_tickers(&mut self) {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        self.pending.rx = Some(rx);
        let (auto_tx, auto_rx) = tokio::sync::mpsc::unbounded_channel();
        self.automation.rx = Some(auto_rx);
        // File watcher (76.1): primary trigger for workspace scans. This only
        // keeps the watch alive and shuttles events to the UI; bursts are
        // debounced in `drain_watcher_events`.
        use notify::Watcher as _;
        let workspace_ignore = WorkspaceIgnore::new(&self.workspace.root);
        let (watcher_tx, watcher_rx) = std::sync::mpsc::channel();
        match notify::recommended_watcher(move |res: Result<notify::Event, notify::Error>| {
            // Filter ignored paths here so they never enter the per-frame
            // drain; matching uses cached rules, not per-event file reads.
            if let Ok(ev) = res
                && watcher_event_relevant(&ev, &workspace_ignore)
            {
                let _ = watcher_tx.send(ev);
            }
        }) {
            Ok(mut watcher) => {
                let root = self.workspace.root.clone();
                match watcher.watch(&root, notify::RecursiveMode::Recursive) {
                    Ok(()) => {
                        self.workspace.watcher = Some(watcher);
                        self.workspace.watcher_rx = Some(watcher_rx);
                    },
                    Err(e) => tracing::warn!(%e, "file watcher could not watch workspace"),
                }
            },
            Err(e) => tracing::warn!(%e, "file watcher init failed"),
        }
        let session_dir = PathBuf::from(self.session_dir.clone());
        let runtime_handle = self.runtime.handle().clone();
        runtime_handle.spawn(async move {
            let mut ticker = tokio::time::interval(std::time::Duration::from_secs(
                BACKGROUND_TICKER_INTERVAL_SECS,
            ));
            // Disk-backed state is loaded once and refreshed only when the file
            // mtime changes, so the tick does not hit the disk every second
            // (L6). Due evaluation still runs every tick against the cached
            // state.
            let mut pending_cache: Option<(
                std::time::SystemTime,
                Vec<lithe_rs::proxy::scheduler::PendingSend>,
            )> = None;
            let mut automations_cache: Option<(
                std::time::SystemTime,
                Vec<lithe_rs::proxy::automation::Automation>,
            )> = None;
            loop {
                ticker.tick().await;
                let now = lithe_rs::proxy::scheduler::now_secs();

                let pending_path = lithe_rs::proxy::scheduler::pending_path(&session_dir);
                reload_if_mtime_changed(&pending_path, &mut pending_cache, |p| {
                    lithe_rs::proxy::scheduler::load_pending(p)
                });
                if let Some((_, pending)) = &mut pending_cache {
                    let (due, rest) = lithe_rs::proxy::scheduler::partition_due(pending, now);
                    if !due.is_empty() {
                        for item in due {
                            let _ = tx.send(item);
                        }
                        log_io_error(
                            "save_pending",
                            lithe_rs::proxy::scheduler::save_pending(&pending_path, &rest),
                        );
                        *pending = rest;
                    }
                }

                let auto_path = lithe_rs::proxy::automation::automations_path(&session_dir);
                reload_if_mtime_changed(&auto_path, &mut automations_cache, |p| {
                    lithe_rs::proxy::automation::load_automations(p)
                });
                if let Some((_, automations)) = &mut automations_cache {
                    let due_runs = lithe_rs::proxy::automation::advance(automations, now);
                    if !due_runs.is_empty() {
                        for run in due_runs {
                            let _ = auto_tx.send(run);
                        }
                        log_io_error(
                            "save_automations",
                            lithe_rs::proxy::automation::save_automations(&auto_path, automations),
                        );
                    }
                }
            }
        });
    }

    /// Persist the toolbar-scoped UI toggles (mode, tool calls, reasoning show,
    /// per-run effort) into the session's `ui_state.json`.
    pub(crate) fn persist_ui_state(&self) {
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
            notify_os_on_change:           Some(self.notify_os_on_change),
        };
        let path = ui_state::ui_state_path(std::path::Path::new(&self.session_dir));
        log_io_error("save_ui_state", ui_state::save_ui_state(&path, &state));
    }
}

/// Load every skill from `dir`: one subdirectory per skill holding a
/// `SKILL.md`. Unreadable or invalid entries are skipped.
pub(crate) fn load_skills_from_dir(dir: &std::path::Path) -> Vec<Arc<dyn Skill>> {
    let mut skills = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return skills;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let skill_md = path.join("SKILL.md");
        if skill_md.exists()
            && let Ok(skill) = lithe_rs::proxy::agent::load_skill_from_path(&skill_md)
        {
            skills.push(Arc::new(skill) as Arc<dyn Skill>);
        }
    }
    skills
}

/// Reload `cache` from `path` when the file's mtime changed since the cached
/// load (or when nothing is cached yet). Keeps the background ticker off the
/// disk while the files are untouched (L6).
fn reload_if_mtime_changed<T>(
    path: &std::path::Path,
    cache: &mut Option<(std::time::SystemTime, T)>,
    load: impl Fn(&std::path::Path) -> T,
) {
    let Ok(meta) = std::fs::metadata(path) else {
        // File gone (e.g. cleared externally): drop the cached state so no
        // stale due items are served from a deleted file.
        *cache = None;
        return;
    };
    let mtime = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
    let stale = cache.as_ref().map(|(t, _)| *t != mtime).unwrap_or(true);
    if stale {
        *cache = Some((mtime, load(path)));
    }
}
