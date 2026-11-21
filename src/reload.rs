use {
    crate::{config::Config, proxy::AppState, router::Router},
    std::{fs, path::PathBuf, sync::Arc, time::Duration},
};

/// Poll `path` for changes and hot-swap the active router when a re-parse
/// succeeds. Failed parses keep the previous router serving (and are logged as
/// errors). Rate-limit windows are carried over by deployment key, so a reload
/// does not reset in-progress RPD/TPM budgets. In-flight requests are safe:
/// each request clones the active router Arc once and uses it throughout, so a
/// swap only affects new requests.
pub fn spawn_config_watcher(
    state: Arc<AppState>,
    path: PathBuf,
    interval: Duration,
) -> tokio::task::JoinHandle<()> {
    let initial_mtime = fs::metadata(&path).ok().and_then(|m| m.modified().ok());
    tokio::spawn(async move {
        let mut last_mtime = initial_mtime;
        let mut ticker = tokio::time::interval(interval);
        loop {
            ticker.tick().await;
            let mtime = fs::metadata(&path).ok().and_then(|m| m.modified().ok());
            if mtime == last_mtime {
                continue;
            }
            last_mtime = mtime;
            match Config::load(&path) {
                Ok(new_config) => {
                    let new_router = Router::from_config(&new_config);
                    new_config.warn_config_warnings();
                    let old_router = state.router.read().unwrap().clone();
                    let snaps = old_router.limiter_snapshot();
                    new_router.restore_limiter_snapshots(&snaps);
                    // Swap the full top-level config so timeout/cooldown/admin/
                    // capture/sampling fields take effect without a restart.
                    // `listen_addr` stays startup-only (the socket is already
                    // bound) and `models` is applied via the router swap.
                    *state.config.write().unwrap() = new_config.clone();
                    tracing::info!(
                        models = new_config.models.len(),
                        "config reloaded; swapped active router and config"
                    );
                    *state.router.write().unwrap() = Arc::new(new_router);
                },
                Err(e) => {
                    tracing::error!(error = %e, "config reload rejected; keeping previous config");
                },
            }
        }
    })
}
