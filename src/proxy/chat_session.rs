use {
    crate::proxy::{
        AppState,
        ChatOutcome,
        agent::{AgentLoop, AgentRunError, AgentState},
        complete_chat,
    },
    serde_json::Value,
    std::sync::Arc,
    tokio::sync::mpsc,
};

pub struct ChatSession {
    state:      Arc<AppState>,
    tx:         mpsc::UnboundedSender<Vec<u8>>,
    pub output: mpsc::UnboundedReceiver<Vec<u8>>,
}

/// Optional knobs for spawning an agent run.
#[derive(Debug, Default)]
pub struct AgentRunOptions {
    /// Channel for structured events (tool calls, finish, cap, error).
    pub events:           Option<tokio::sync::mpsc::UnboundedSender<super::agent::AgentEvent>>,
    /// Channel for steering messages: user prompts injected mid-run are
    /// appended to the conversation before the next iteration's request.
    pub steer:            Option<tokio::sync::mpsc::UnboundedReceiver<String>>,
    /// Per-run reasoning-effort override; `None` lets the proxy's per-model
    /// config injection apply.
    pub reasoning_effort: Option<String>,
    /// Per-run cancellation token; cancelling it stops blocking tools (e.g.
    /// `run_command`) promptly. `None` spawns a fresh, uncancelled token.
    pub cancel:           Option<tokio_util::sync::CancellationToken>,
    /// Identity used for advisory file claims (Phase 78). `None` = the
    /// default implicit agent identity.
    pub agent_id:         Option<String>,
    /// Per-run board identity (unique per session); board posts, targeted
    /// messages, and waits use it. `None` = fall back to the agent id.
    pub session_id:       Option<String>,
    /// Board store used to surface unread targeted messages after each tool
    /// round. `None` disables the notification.
    pub board_store:      Option<crate::persist::BoardStore>,
}

impl ChatSession {
    pub fn new(state: Arc<AppState>) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        Self {
            state,
            tx,
            output: rx,
        }
    }

    /// Forward a `ChatOutcome` onto the output channel: JSON bodies are sent
    /// as one message, SSE streams chunk-by-chunk until the stream closes or
    /// the receiver drops.
    async fn pump(tx: &mpsc::UnboundedSender<Vec<u8>>, outcome: ChatOutcome) {
        match outcome {
            ChatOutcome::Json(value) => {
                let _ = tx.send(serde_json::to_vec(&value).unwrap());
            },
            ChatOutcome::Sse(mut rx) => {
                while let Some(chunk) = rx.recv().await {
                    if tx.send(chunk).is_err() {
                        break;
                    }
                }
            },
        }
    }

    pub async fn send(&self, body: Value) {
        let outcome = complete_chat(&self.state, body).await;
        Self::pump(&self.tx, outcome).await;
    }

    /// Spawn `send` on the given runtime and return the abort handle so the
    /// UI can Stop an in-flight completion. The caller keeps polling `output`.
    pub fn send_on(&self, rt: &tokio::runtime::Handle, body: Value) -> tokio::task::AbortHandle {
        let state = self.state.clone();
        let tx = self.tx.clone();
        rt.spawn(async move {
            let outcome = complete_chat(&state, body).await;
            ChatSession::pump(&tx, outcome).await;
        })
        .abort_handle()
    }

    /// Spawn an agent loop on the given runtime. The loop runs the
    /// Observe-Think-Act cycle over `messages`, executing tools from
    /// `agent_state`; the final answer is sent as a JSON completion on
    /// `output`. The returned abort handle lets the UI Stop the loop.
    pub fn run_agent_on(
        &self,
        rt: &tokio::runtime::Handle,
        agent_state: Arc<AgentState>,
        messages: Vec<Value>,
        model: String,
        max_iterations: usize,
    ) -> tokio::task::AbortHandle {
        self.run_agent_on_with_events(
            rt,
            agent_state,
            messages,
            model,
            max_iterations,
            AgentRunOptions::default(),
        )
    }

    /// Like [`run_agent_on`](Self::run_agent_on) but attaches an event channel
    /// so structured agent events (tool calls, finish, cap, error) can be
    /// observed by a UI inspector, and carries a per-run reasoning-effort
    /// override (`None` lets the proxy's per-model config apply).
    pub fn run_agent_on_with_events(
        &self,
        rt: &tokio::runtime::Handle,
        agent_state: Arc<AgentState>,
        messages: Vec<Value>,
        model: String,
        max_iterations: usize,
        options: AgentRunOptions,
    ) -> tokio::task::AbortHandle {
        let state = self.state.clone();
        let tx = self.tx.clone();
        let cancel = options.cancel.clone().unwrap_or_default();
        rt.spawn(async move {
            let mut messages = messages;
            let mut agent = AgentLoop::new(state, agent_state, model, max_iterations);
            agent = agent.with_reasoning_effort(options.reasoning_effort);
            if let Some(agent_id) = options.agent_id {
                agent = agent.with_agent_id(agent_id);
            }
            if let Some(session_id) = options.session_id {
                agent = agent.with_session_id(session_id);
            }
            if let Some(events) = options.events {
                agent = agent.with_events(events);
            }
            if let Some(steer) = options.steer {
                agent = agent.with_steer(steer);
            }
            if let Some(board_store) = options.board_store {
                agent = agent.with_board_store(board_store);
            }
            let outcome = match agent.run(&mut messages, Some(cancel)).await {
                Ok(answer) => {
                    serde_json::json!({
                        "choices": [{
                            "message": {"role": "assistant", "content": answer}
                        }],
                        "_lithe_agent": {
                            "outcome": "ok",
                            "iterations": max_iterations,
                            "messages": messages,
                        }
                    })
                },
                Err(err) => {
                    let (outcome, text) = match err {
                        AgentRunError::CapReached { iterations } => {
                            (
                                "cap",
                                format!(
                                    "Agent stopped: reached maximum iterations cap ({iterations})"
                                ),
                            )
                        },
                        AgentRunError::Other(msg) => ("error", msg),
                    };
                    serde_json::json!({
                        "error": {"message": text},
                        "_lithe_agent": {
                            "outcome": outcome,
                            "iterations": max_iterations,
                            "messages": messages,
                        }
                    })
                },
            };
            ChatSession::pump(&tx, ChatOutcome::Json(outcome)).await;
        })
        .abort_handle()
    }

    /// Resume an agent run from a previously preserved message history (e.g.
    /// after [`AgentRunError::CapReached`]) with a fresh iteration budget.
    /// The history is the `messages` array reported in the previous run's
    /// `_lithe_agent` meta field, which already includes the assistant and
    /// tool-result messages produced so far.
    pub fn continue_agent_on_with_events(
        &self,
        rt: &tokio::runtime::Handle,
        agent_state: Arc<AgentState>,
        messages: Vec<Value>,
        model: String,
        max_iterations: usize,
        options: AgentRunOptions,
    ) -> tokio::task::AbortHandle {
        self.run_agent_on_with_events(rt, agent_state, messages, model, max_iterations, options)
    }
}

#[cfg(test)]
mod tests {
    use {
        super::*,
        crate::{
            config::Config,
            proxy::{DeduplicatedRequests, InflightSseRegistry},
            router::Router,
            sigcache::SignatureCache,
        },
        serde_json::json,
        std::sync::{Mutex, RwLock},
        tokio::sync::Semaphore,
    };

    fn test_state() -> Arc<AppState> {
        let config: Config = serde_json::from_value(json!({"models": []})).unwrap();
        let router = Arc::new(Router::from_config(&config));
        Arc::new(AppState {
            router:                Arc::new(RwLock::new(router)),
            http:                  reqwest::Client::new(),
            config:                RwLock::new(config),
            signatures:            Arc::new(Mutex::new(SignatureCache::new())),
            active_requests:       Arc::new(Semaphore::new(4)),
            deduplicated_requests: Arc::new(DeduplicatedRequests::default()),
            inflight_sse:          Arc::new(InflightSseRegistry::default()),
        })
    }

    #[tokio::test]
    async fn chat_session_forwards_json_outcome() {
        let state = test_state();
        let mut session = ChatSession::new(state);
        let body = json!({"model": "m", "messages": [{"role": "user", "content": "hi"}]});
        session.send(body).await;
        let chunk = session.output.recv().await.expect("expected output chunk");
        let value: Value = serde_json::from_slice(&chunk).unwrap();
        assert!(value.get("error").is_some(), "got {value}");
    }

    #[tokio::test]
    async fn chat_session_send_on_delivers_to_output() {
        let state = test_state();
        let mut session = ChatSession::new(state);
        let body = json!({"model": "m", "messages": [{"role": "user", "content": "hi"}]});
        let rt = tokio::runtime::Handle::current();
        session.send_on(&rt, body);
        let chunk = tokio::time::timeout(std::time::Duration::from_secs(5), session.output.recv())
            .await
            .expect("timeout waiting for output")
            .expect("expected output chunk");
        let value: Value = serde_json::from_slice(&chunk).unwrap();
        assert!(value.get("error").is_some(), "got {value}");
    }
}
