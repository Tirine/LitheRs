//! Automation definitions and due-time math for scheduled/interval runs.
//! egui-free so the scheduling logic is unit-testable without a UI.

use {
    serde::{Deserialize, Serialize},
    std::path::Path,
};

/// File name of the automation store inside the session directory.
pub const AUTOMATIONS_FILE: &str = "automations.json";

/// Chat vs agent mode an automation runs in.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum AutomationMode {
    Chat,
    Agent,
}

/// A scheduled automation.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Automation {
    pub id:                String,
    pub name:              String,
    pub enabled:           bool,
    /// Fire every `interval_secs` seconds; `None` disables interval firing.
    pub interval_secs:     Option<u64>,
    /// Absolute UTC fire times (epoch seconds). Consumed once fired.
    pub times:             Vec<u64>,
    /// When the interval last fired (epoch seconds); `None` = never fired.
    pub last_fired_at:     Option<u64>,
    /// Fixed target conversation; `None` uses `target_new`.
    pub target_session_id: Option<String>,
    /// Create a new conversation per run when no fixed target is set.
    pub target_new:        bool,
    /// Prefer the least-recently-used conversation when no fixed target is
    /// set (`false` = most recent). Ignored when `target_new` is true.
    #[serde(default)]
    pub target_oldest:     bool,
    /// The prompt to send when the automation fires.
    pub prompt:            String,
    /// Chat vs agent mode for the run.
    pub mode:              AutomationMode,
}

/// A concrete run instruction produced when an automation is due.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AutomationRun {
    pub automation_id:     String,
    pub prompt:            String,
    pub mode:              AutomationMode,
    pub target_session_id: Option<String>,
    pub target_new:        bool,
    #[serde(default)]
    pub target_oldest:     bool,
}

/// Full path of the automation store inside `session_dir`.
pub fn automations_path(session_dir: &Path) -> std::path::PathBuf {
    session_dir.join(AUTOMATIONS_FILE)
}

/// Load automations, tolerating a missing or corrupt file.
pub fn load_automations(path: &Path) -> Vec<Automation> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// Persist `automations` to `path`.
pub fn save_automations(path: &Path, automations: &[Automation]) -> std::io::Result<()> {
    std::fs::write(path, serde_json::to_vec_pretty(automations)?)
}

/// Advance all automations to `now_secs`, mutating their persistent state
/// (interval last-fired stamp, consumed absolute times) and returning the
/// runs that became due. Disabled automations are skipped untouched.
pub fn advance(automations: &mut [Automation], now_secs: u64) -> Vec<AutomationRun> {
    let mut due = Vec::new();
    for automation in automations.iter_mut() {
        if !automation.enabled {
            continue;
        }

        // Interval firing.
        let interval_due = match automation.interval_secs {
            Some(interval) if interval > 0 => {
                let due = match automation.last_fired_at {
                    None => true,
                    Some(last) => now_secs.saturating_sub(last) >= interval,
                };
                if due {
                    automation.last_fired_at = Some(now_secs);
                }
                due
            },
            _ => false,
        };

        // Absolute-time firing: consume every time already reached.
        let mut time_due = false;
        if !automation.times.is_empty() {
            let before = automation.times.len();
            automation.times.retain(|t| *t > now_secs);
            time_due = automation.times.len() < before;
        }

        if interval_due || time_due {
            due.push(AutomationRun {
                automation_id:     automation.id.clone(),
                prompt:            automation.prompt.clone(),
                mode:              automation.mode,
                target_session_id: automation.target_session_id.clone(),
                target_new:        automation.target_new,
                target_oldest:     automation.target_oldest,
            });
        }
    }
    due
}

/// Outcome of resolving an automation's target conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetResolution {
    /// Reuse this existing session.
    Existing(String),
    /// Create a fresh session.
    New,
}

/// Resolve which conversation an automation run should target. When no fixed
/// session is set and no new conversation is requested, the target is the
/// most recent (`target_oldest = false`) or least recent (`true`) session in
/// MRU order.
pub fn resolve_target(
    existing_ids: &[String],
    target_session_id: &Option<String>,
    target_new: bool,
    target_oldest: bool,
) -> TargetResolution {
    match target_session_id {
        Some(id) if existing_ids.iter().any(|e| e == id) => TargetResolution::Existing(id.clone()),
        Some(_) => TargetResolution::New,
        None if target_new => TargetResolution::New,
        None => {
            let pick = if target_oldest {
                existing_ids.last()
            } else {
                existing_ids.first()
            };
            match pick {
                Some(first) => TargetResolution::Existing(first.clone()),
                None => TargetResolution::New,
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Automation,
        AutomationMode,
        TargetResolution,
        advance,
        automations_path,
        load_automations,
        resolve_target,
        save_automations,
    };

    fn automation(id: &str) -> Automation {
        Automation {
            id:                id.to_string(),
            name:              "test".to_string(),
            enabled:           true,
            interval_secs:     None,
            times:             Vec::new(),
            last_fired_at:     None,
            target_session_id: None,
            target_new:        false,
            target_oldest:     false,
            prompt:            "hello".to_string(),
            mode:              AutomationMode::Chat,
        }
    }

    #[test]
    fn save_load_round_trip() {
        let dir = std::env::temp_dir().join("lithe-auto-1");
        std::fs::create_dir_all(&dir).unwrap();
        let path = automations_path(&dir);
        let list = vec![automation("a")];
        save_automations(&path, &list).unwrap();
        assert_eq!(load_automations(&path), list);
    }

    #[test]
    fn missing_file_loads_empty() {
        let dir = std::env::temp_dir().join("lithe-auto-2");
        let path = automations_path(&dir);
        assert!(load_automations(&path).is_empty());
    }

    #[test]
    fn interval_fires_on_first_advance_then_every_interval() {
        let mut list = vec![automation("a")];
        list[0].interval_secs = Some(10);

        let runs = advance(&mut list, 100);
        assert_eq!(runs.len(), 1);
        assert_eq!(list[0].last_fired_at, Some(100));

        // Nothing yet at 109 (only 9s elapsed).
        assert!(advance(&mut list, 109).is_empty());
        // Due again at 110.
        let runs = advance(&mut list, 110);
        assert_eq!(runs.len(), 1);
        assert_eq!(list[0].last_fired_at, Some(110));
    }

    #[test]
    fn absolute_times_fire_once_and_are_consumed() {
        let mut list = vec![automation("a")];
        list[0].times = vec![200, 300];

        let runs = advance(&mut list, 250);
        assert_eq!(runs.len(), 1);
        assert_eq!(list[0].times, vec![300]);

        // 300 already consumed; nothing new at 250 again.
        assert!(advance(&mut list, 250).is_empty());

        let runs = advance(&mut list, 300);
        assert_eq!(runs.len(), 1);
        assert!(list[0].times.is_empty());
    }

    #[test]
    fn disabled_automations_never_fire_and_state_is_untouched() {
        let mut list = vec![automation("a")];
        list[0].enabled = false;
        list[0].interval_secs = Some(1);
        list[0].times = vec![1];
        assert!(advance(&mut list, 100).is_empty());
        assert_eq!(list[0].last_fired_at, None);
        assert_eq!(list[0].times, vec![1]);
    }

    #[test]
    fn no_schedule_never_fires() {
        let mut list = vec![automation("a")];
        assert!(advance(&mut list, 100).is_empty());
        assert_eq!(list[0].last_fired_at, None);
    }

    #[test]
    fn resolve_target_prefers_existing_and_falls_back_to_new() {
        // `existing` is in MRU order: newest first, oldest last.
        let existing = vec!["s1".to_string(), "s2".to_string()];
        assert_eq!(
            resolve_target(&existing, &Some("s1".to_string()), false, false),
            TargetResolution::Existing("s1".to_string())
        );
        // Named target no longer exists → new.
        assert_eq!(
            resolve_target(&existing, &Some("gone".to_string()), false, false),
            TargetResolution::New
        );
        // No target + create-new → new.
        assert_eq!(
            resolve_target(&existing, &None, true, false),
            TargetResolution::New
        );
        // No target + no create-new → most recent.
        assert_eq!(
            resolve_target(&existing, &None, false, false),
            TargetResolution::Existing("s1".to_string())
        );
        // No target + no create-new + oldest → least recent.
        assert_eq!(
            resolve_target(&existing, &None, false, true),
            TargetResolution::Existing("s2".to_string())
        );
        // No target, no create-new, no sessions → new.
        assert_eq!(
            resolve_target(&[], &None, false, false),
            TargetResolution::New
        );
    }
}
