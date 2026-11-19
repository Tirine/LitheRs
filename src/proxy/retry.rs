//! Retry helper for re-running the last user turn in a conversation.
//!
//! The UI needs to regenerate the assistant reply for the most recent user
//! prompt. This module computes, from a flat message list, the conversation
//! prefix to keep and the prompt to resend, so retry reuses the normal submit
//! path instead of duplicating its logic.

/// Given a list of `(role, content)` messages, return the number of leading
/// messages to keep and the prompt to resend, so the last user turn re-runs.
///
/// The returned prefix length excludes the last user message itself, because
/// the submit path re-adds it. Returns `None` when there is no user message.
pub fn retry_target(messages: &[(String, String)]) -> Option<(usize, String)> {
    let last_user = messages.iter().rposition(|(role, _)| role == "user")?;
    Some((last_user, messages[last_user].1.clone()))
}

#[cfg(test)]
mod tests {
    use super::retry_target;

    fn pair(role: &str, content: &str) -> (String, String) {
        (role.to_string(), content.to_string())
    }

    #[test]
    fn empty_conversation_has_no_retry_target() {
        assert_eq!(retry_target(&[]), None);
    }

    #[test]
    fn only_assistant_messages_have_no_retry_target() {
        let messages = vec![pair("assistant", "hi")];
        assert_eq!(retry_target(&messages), None);
    }

    #[test]
    fn single_user_turn_keeps_nothing_and_resends_prompt() {
        let messages = vec![pair("user", "hello")];
        assert_eq!(retry_target(&messages), Some((0, "hello".to_string())));
    }

    #[test]
    fn user_turn_with_reply_keeps_prefix_before_user_message() {
        let messages = vec![pair("user", "hello"), pair("assistant", "hey there")];
        assert_eq!(retry_target(&messages), Some((0, "hello".to_string())));
    }

    #[test]
    fn multi_turn_targets_the_latest_user_turn() {
        let messages = vec![
            pair("user", "q1"),
            pair("assistant", "a1"),
            pair("user", "q2"),
            pair("assistant", "a2"),
        ];
        assert_eq!(retry_target(&messages), Some((2, "q2".to_string())));
    }

    #[test]
    fn trailing_system_messages_are_dropped_with_the_turn() {
        let messages = vec![
            pair("user", "q1"),
            pair("assistant", "a1"),
            pair("user", "q2"),
            pair("assistant", "a2"),
            pair("system", "saved"),
        ];
        assert_eq!(retry_target(&messages), Some((2, "q2".to_string())));
    }
}
