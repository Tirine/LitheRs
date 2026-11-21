use crate::*;

impl LitheApp {
    pub(crate) fn fire_pending_send(&mut self, send: lithe_proxy::proxy::scheduler::PendingSend) {
        if let Some(target_id) = send.session_id {
            self.switch_session(&target_id);
        }
        self.run_turn(send.message);
    }

    pub(crate) fn drain_queue(&mut self) {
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
    pub(crate) fn schedule_send_later(&mut self) -> String {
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
    pub(crate) fn refresh_pending_list(&mut self) {
        let path =
            lithe_proxy::proxy::scheduler::pending_path(std::path::Path::new(&self.session_dir));
        self.pending_list = lithe_proxy::proxy::scheduler::load_pending(&path);
    }

    /// Cancel a pending send by id and persist.
    pub(crate) fn cancel_pending_send(&mut self, id: &str) {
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
    pub(crate) fn refresh_automations(&mut self) {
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
    pub(crate) fn save_automations_now(&mut self) {
        let path = lithe_proxy::proxy::automation::automations_path(std::path::Path::new(
            &self.session_dir,
        ));
        log_io_error(
            "save_automations",
            lithe_proxy::proxy::automation::save_automations(&path, &self.automations),
        );
    }

    /// Delete an automation by id and persist.
    pub(crate) fn delete_automation(&mut self, id: &str) {
        self.automations.retain(|a| a.id != id);
        self.save_automations_now();
    }

    /// Build an `Automation` from the editor draft and persist it.
    pub(crate) fn save_automation_draft(&mut self) -> Result<(), String> {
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
    pub(crate) fn fire_automation(&mut self, run: lithe_proxy::proxy::automation::AutomationRun) {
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
    pub(crate) fn trigger_reload(&mut self) -> String {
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
    pub(crate) fn save_skill_overrides(&mut self) -> String {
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
}
