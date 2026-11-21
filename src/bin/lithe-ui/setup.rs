use crate::*;

impl LitheApp {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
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
    pub(crate) fn bootstrap_session_store(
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
    pub(crate) fn spawn_background_tickers(&mut self) {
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
        };
        let path = ui_state::ui_state_path(std::path::Path::new(&self.session_dir));
        log_io_error("save_ui_state", ui_state::save_ui_state(&path, &state));
    }
}
