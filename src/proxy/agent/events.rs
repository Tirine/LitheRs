//! Structured events emitted by the agent loop, consumed by UI inspectors.

use serde_json::Value;

/// An event emitted during an agent run.
#[derive(Debug, Clone, PartialEq)]
pub enum AgentEvent {
    /// A tool call was requested by the model.
    ToolCallStarted {
        call_id:   String,
        name:      String,
        arguments: Value,
    },
    /// A tool call finished with a result (or an error string).
    ToolCallFinished {
        call_id: String,
        name:    String,
        result:  String,
    },
    /// The agent produced a final text answer.
    AgentFinished { content: String },
    /// The agent hit the iteration cap.
    AgentCapReached { iterations: usize },
    /// The agent run errored out.
    AgentError { message: String },
}
