use {
    crate::{
        config::Config,
        persist,
        proxy::{AppState, SharedState},
        reload,
        router,
        sigcache::SignatureCache,
    },
    std::{path::PathBuf, sync::Arc, time::Duration},
    tokio::task::JoinHandle,
};

/// Everything a process needs to serve or embed the proxy: the shared app
/// state plus the background writer handles (so graceful shutdown can flush).
pub struct Bootstrapped {
    pub state:                 SharedState,
    pub limits_writer:         Option<JoinHandle<()>>,
    pub signature_writer:      Option<JoinHandle<()>>,
    pub limits_state_path:     Option<PathBuf>,
    pub signatures_state_path: Option<PathBuf>,
}

/// Build the shared app state from a validated config: restore persisted
/// limiter/signature state, spawn periodic writers, and construct the HTTP
/// client. Shared by the `lithe-proxy` server and the `lithe-ui` launcher so
/// both embed the exact same runtime.
pub fn build_state(config: &Config) -> anyhow::Result<Bootstrapped> {
    let router = Arc::new(router::Router::from_config(config));
    config.warn_config_warnings();

    // Restore persisted rate-limit windows so a restart does not reset limits.
    let limits_state_path = config.limits_state_path.clone().map(PathBuf::from);
    if let Some(path) = &limits_state_path {
        let snapshots = persist::load_state(path)?;
        router.restore_limiter_snapshots(&snapshots);
        tracing::info!(
            path = %path.display(),
            restored = snapshots.len(),
            "restored limiter state"
        );
    }

    // The active router lives behind a lock so config hot-reload can swap it
    // atomically; the persist writer and the app share the same lock.
    let router_lock = Arc::new(std::sync::RwLock::new(router));

    // Periodically persist limiter state; aborted at shutdown after a final
    // write.
    let persist_interval = Duration::from_secs(config.limits_persist_interval_secs.max(1));
    let limits_writer = if limits_state_path.is_some() {
        Some(persist::spawn_writer(
            router_lock.clone(),
            limits_state_path.clone().unwrap(),
            persist_interval,
        ))
    } else {
        None
    };

    // Signature cache: restore from disk, then periodically persist.
    let signatures = Arc::new(std::sync::Mutex::new(SignatureCache::new()));
    let signatures_state_path = config.signatures_state_path.clone().map(PathBuf::from);
    if let Some(path) = &signatures_state_path {
        let entries = persist::load_signatures(path)?;
        signatures.lock().unwrap().restore(&entries);
        tracing::info!(
            path = %path.display(),
            restored = entries.len(),
            "restored signature cache"
        );
    }
    let signature_writer = signatures_state_path.as_ref().map(|path| {
        persist::spawn_signature_writer(signatures.clone(), path.clone(), persist_interval)
    });

    let http = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(config.upstream_timeout_secs))
        .build()?;

    let state = SharedState(Arc::new(AppState {
        router: router_lock,
        http,
        signatures: signatures.clone(),
        active_requests: Arc::new(tokio::sync::Semaphore::new(config.max_concurrent_requests)),
        deduplicated_requests: Arc::new(crate::proxy::DeduplicatedRequests::default()),
        inflight_sse: Arc::new(crate::proxy::InflightSseRegistry::default()),
        config: std::sync::RwLock::new(config.clone()),
    }));

    Ok(Bootstrapped {
        state,
        limits_writer,
        signature_writer,
        limits_state_path,
        signatures_state_path,
    })
}

/// Spawn the config hot-reload watcher on the shared state.
pub fn spawn_reload(state: Arc<AppState>, config_path: PathBuf) {
    reload::spawn_config_watcher(state, config_path, Duration::from_secs(2));
}
