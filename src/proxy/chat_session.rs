use {
    crate::proxy::{AppState, ChatOutcome, complete_chat},
    serde_json::Value,
    std::sync::Arc,
    tokio::sync::mpsc,
};

pub struct ChatSession {
    state:      Arc<AppState>,
    tx:         mpsc::UnboundedSender<Vec<u8>>,
    pub output: mpsc::UnboundedReceiver<Vec<u8>>,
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

    pub async fn send(&mut self, body: Value) {
        match complete_chat(&self.state, body).await {
            ChatOutcome::Json(value) => {
                let _ = self.tx.send(serde_json::to_vec(&value).unwrap());
            },
            ChatOutcome::Sse(mut rx) => {
                while let Some(chunk) = rx.recv().await {
                    let _ = self.tx.send(chunk);
                }
            },
        }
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
        // Unknown model => Json error outcome; assert it surfaces via the
        // output channel, proving the bridging works.
        session.send(body).await;
        let chunk = session.output.recv().await.expect("expected output chunk");
        let value: Value = serde_json::from_slice(&chunk).unwrap();
        assert!(value.get("error").is_some(), "got {value}");
    }
}
