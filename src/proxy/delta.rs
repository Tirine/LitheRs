//! Parsing of chat-completion response chunks (stream deltas and non-stream
//! messages) into separate content and reasoning buffers. egui-free so the
//! parsing logic is unit-testable without a UI.

use serde_json::Value;

/// Accumulated assistant output from one turn: regular content and separate
/// reasoning/thinking (e.g. `reasoning_content`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AssistantDeltas {
    pub content:    String,
    pub reasoning:  String,
    pub tool_calls: Vec<Value>,
}

/// Apply one chunk (`data:` payload or a full JSON body) to `acc`.
///
/// Returns `true` when the chunk is terminal (a non-stream message or an
/// error), signalling the caller to end the turn.
pub fn apply_response_chunk(acc: &mut AssistantDeltas, val: &Value) -> bool {
    if let Some(err) = val["error"]["message"].as_str() {
        acc.content.push_str(&format!("\nError: {err}"));
        return true;
    }

    if let Some(summary) = val["reasoning_summary"].as_str() {
        tracing::debug!(summary = %summary, "accumulating reasoning summary");
        acc.reasoning.push_str(summary);
    }

    let choice = val["choices"].get(0);
    if let Some(delta) = choice.and_then(|ch| ch.get("delta")) {
        if let Some(reasoning) = delta["reasoning_content"].as_str() {
            tracing::debug!(reasoning = %reasoning, "accumulating reasoning delta");
            acc.reasoning.push_str(reasoning);
        }
        if let Some(content) = delta["content"].as_str() {
            acc.content.push_str(content);
        }
        if let Some(tool_calls) = delta["tool_calls"].as_array() {
            acc.tool_calls.extend(tool_calls.iter().cloned());
        }
        false
    } else if let Some(message) = choice.and_then(|ch| ch.get("message")) {
        if let Some(reasoning) = message["reasoning_content"].as_str() {
            tracing::debug!(reasoning = %reasoning, "accumulating reasoning message");
            acc.reasoning.push_str(reasoning);
        }
        if let Some(content) = message["content"].as_str() {
            acc.content.push_str(content);
        }
        if let Some(tool_calls) = message["tool_calls"].as_array() {
            acc.tool_calls.extend(tool_calls.iter().cloned());
        }
        // A non-stream message is the complete response.
        true
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use {super::*, serde_json::json};

    #[test]
    fn stream_delta_accumulates_content_and_reasoning() {
        let mut acc = AssistantDeltas::default();
        assert!(!apply_response_chunk(
            &mut acc,
            &json!({
                "choices": [{
                    "delta": {"reasoning_content": "Let me think", "content": null}
                }]
            })
        ));
        assert!(!apply_response_chunk(
            &mut acc,
            &json!({"choices": [{"delta": {"content": "Hello"}}]})
        ));
        assert_eq!(acc.content, "Hello");
        assert_eq!(acc.reasoning, "Let me think");
    }

    #[test]
    fn non_stream_message_is_terminal() {
        let mut acc = AssistantDeltas::default();
        let terminal = apply_response_chunk(
            &mut acc,
            &json!({
                "choices": [{
                    "message": {
                        "role": "assistant",
                        "content": "Full answer",
                        "reasoning_content": "Full reasoning"
                    }
                }]
            }),
        );
        assert!(terminal);
        assert_eq!(acc.content, "Full answer");
        assert_eq!(acc.reasoning, "Full reasoning");
    }

    #[test]
    fn non_stream_message_captures_tool_calls() {
        let mut acc = AssistantDeltas::default();
        let terminal = apply_response_chunk(
            &mut acc,
            &json!({
                "choices": [{
                    "message": {
                        "role": "assistant",
                        "content": null,
                        "tool_calls": [{
                            "id": "call_1",
                            "type": "function",
                            "function": {
                                "name": "read_file",
                                "arguments": "{\"path\": \"src/main.rs\"}"
                            }
                        }]
                    }
                }]
            }),
        );
        assert!(terminal);
        assert_eq!(acc.tool_calls.len(), 1);
        assert_eq!(acc.tool_calls[0]["function"]["name"], "read_file");
        assert_eq!(
            acc.tool_calls[0]["function"]["arguments"],
            "{\"path\": \"src/main.rs\"}"
        );
    }

    #[test]
    fn stream_delta_captures_tool_calls() {
        let mut acc = AssistantDeltas::default();
        assert!(!apply_response_chunk(
            &mut acc,
            &json!({
                "choices": [{
                    "delta": {
                        "tool_calls": [{
                            "id": "call_2",
                            "type": "function",
                            "function": {
                                "name": "write_file",
                                "arguments": "{\"path\": \"a.txt\"}"
                            }
                        }]
                    }
                }]
            })
        ));
        assert_eq!(acc.tool_calls.len(), 1);
        assert_eq!(acc.tool_calls[0]["function"]["name"], "write_file");
    }

    #[test]
    fn reasoning_summary_is_accumulated() {
        let mut acc = AssistantDeltas::default();
        assert!(apply_response_chunk(
            &mut acc,
            &json!({
                "reasoning_summary": "Summary of the reasoning",
                "choices": [{
                    "message": {
                        "role": "assistant",
                        "content": "Answer"
                    }
                }]
            })
        ));
        assert!(acc.reasoning.contains("Summary of the reasoning"));
    }

    #[test]
    fn error_chunk_is_terminal_and_appended() {
        let mut acc = AssistantDeltas::default();
        let terminal = apply_response_chunk(&mut acc, &json!({"error": {"message": "boom"}}));
        assert!(terminal);
        assert!(acc.content.contains("boom"));
    }

    #[test]
    fn unknown_shape_is_ignored() {
        let mut acc = AssistantDeltas::default();
        assert!(!apply_response_chunk(&mut acc, &json!({"unrelated": 1})));
        assert_eq!(acc, AssistantDeltas::default());
    }
}
