use {
    axum::{
        Router as AxumRouter,
        routing::{get, post},
    },
    lithe_proxy::{
        config,
        persist,
        proxy::{
            AppState,
            SharedState,
            admin_dashboard,
            admin_signatures,
            admin_status,
            chat_completions,
            healthz,
            list_models,
        },
        reload,
        router,
        sigcache::SignatureCache,
    },
    std::{path::PathBuf, sync::Arc, time::Duration},
};

const DEFAULT_CONFIG: &str = "config.json";

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "lithe_proxy=info,tower_http=warn".into()),
        )
        .init();

    let config_path = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(DEFAULT_CONFIG));
    let config = config::Config::load(&config_path)?;
    tracing::info!(path = %config_path.display(), models = config.models.len(), "loaded config");

    let router = Arc::new(router::Router::from_config(&config));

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
    let mut writer_handle = None;
    let persist_interval = Duration::from_secs(config.limits_persist_interval_secs.max(1));
    if let Some(path) = limits_state_path.clone() {
        writer_handle = Some(persist::spawn_writer(
            router_lock.clone(),
            path,
            persist_interval,
        ));
    }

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
    let mut signature_writer_handle = None;
    if let Some(path) = signatures_state_path.clone() {
        signature_writer_handle = Some(persist::spawn_signature_writer(
            signatures.clone(),
            path,
            persist_interval,
        ));
    }

    let http = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(config.upstream_timeout_secs))
        .build()?;

    let state = SharedState(Arc::new(AppState {
        router: router_lock,
        http,
        signatures: signatures.clone(),
        active_requests: Arc::new(tokio::sync::Semaphore::new(config.max_concurrent_requests)),
        deduplicated_requests: Arc::new(lithe_proxy::proxy::DeduplicatedRequests::default()),
        inflight_sse: Arc::new(lithe_proxy::proxy::InflightSseRegistry::default()),
        config: std::sync::RwLock::new(config.clone()),
    }));
    let state_arc = state.0.clone();

    // Hot-reload: poll the config file's mtime and swap the active router on a
    // successful re-parse (failed parses keep the old config serving).
    reload::spawn_config_watcher(state_arc.clone(), config_path, Duration::from_secs(2));

    let listen_addr = state.0.cfg().listen_addr.clone();
    let listener = tokio::net::TcpListener::bind(&listen_addr).await?;
    tracing::info!(addr = %listener.local_addr()?, "listening");

    let app = AxumRouter::new()
        .route("/healthz", get(healthz))
        .route("/v1/models", get(list_models))
        .route("/v1/admin/", get(admin_dashboard))
        .route("/v1/admin/status", get(admin_status))
        .route("/v1/admin/signatures", get(admin_signatures))
        .route("/v1/chat/completions", post(chat_completions))
        .with_state(state);

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal(state_arc.clone()))
        .await?;

    // Final flush on shutdown: stop the periodic writer, then write once more.
    if let Some(handle) = writer_handle.take() {
        handle.abort();
    }
    if let Some(path) = limits_state_path {
        let current_router = state_arc.router.read().unwrap().clone();
        let snap = current_router.limiter_snapshot();
        if let Err(error) = persist::write_state(&path, &snap) {
            tracing::warn!(%error, "failed to persist final limiter state");
        } else {
            tracing::info!(path = %path.display(), "persisted final limiter state");
        }
    }
    if let Some(handle) = signature_writer_handle.take() {
        handle.abort();
    }
    if let Some(path) = signatures_state_path {
        let snap = signatures.lock().unwrap().snapshot();
        if let Err(error) = persist::write_signatures(&path, &snap) {
            tracing::warn!(%error, "failed to persist final signature cache");
        } else {
            tracing::info!(path = %path.display(), "persisted final signature cache");
        }
    }
    Ok(())
}

/// Wait for Ctrl+C or SIGTERM.
async fn wait_for_signal() {
    let ctrl_c = async {
        tokio::signal::ctrl_c()
            .await
            .expect("failed to install ctrl_c handler");
    };

    #[cfg(unix)]
    let terminate = async {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("failed to install SIGTERM handler")
            .recv()
            .await;
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}

/// First signal starts graceful shutdown (stop accepting, drain in-flight,
/// flush state). A second signal while draining forces an immediate exit,
/// bypassing anything that blocks. After a short grace period, in-flight SSE
/// upstream streams are aborted so a single Ctrl+C drains within a bounded
/// time instead of waiting for providers to finish streaming.
async fn shutdown_signal(state: Arc<AppState>) {
    wait_for_signal().await;
    tracing::info!("shutdown signal received; draining in-flight requests");

    tokio::spawn(async move {
        wait_for_signal().await;
        tracing::warn!("second signal received; forcing immediate exit");
        std::process::exit(130);
    });

    let grace = Duration::from_secs(state.cfg().shutdown_grace_secs.max(1));
    tokio::spawn(async move {
        tokio::time::sleep(grace).await;
        let aborted = state.inflight_sse.abort_all();
        tracing::info!(
            aborted,
            "aborted in-flight SSE upstream streams after grace period"
        );
    });
}
