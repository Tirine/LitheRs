use {
    axum::{
        Router as AxumRouter,
        routing::{get, post},
    },
    lithe_rs::{
        bootstrap,
        config,
        persist,
        proxy::{
            AppState,
            admin_dashboard,
            admin_signatures,
            admin_status,
            chat_completions,
            healthz,
            list_models,
            metrics_scrape,
            openapi_json,
        },
    },
    opentelemetry::trace::TracerProvider,
    opentelemetry_otlp::WithExportConfig,
    opentelemetry_sdk::Resource,
    std::{path::PathBuf, sync::Arc, time::Duration},
    tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt},
};

const DEFAULT_CONFIG: &str = "config.json";

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let config_path = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(DEFAULT_CONFIG));
    let config = config::Config::load(&config_path)?;

    let env_filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| "lithe_rs=info,tower_http=warn".into());

    let fmt_layer = tracing_subscriber::fmt::layer();

    let registry = tracing_subscriber::registry()
        .with(env_filter)
        .with(fmt_layer);

    // The OTLP exporter is optional and read once at startup (not
    // hot-reloaded). Providers are kept alive here so we can flush them on
    // graceful shutdown (R12).
    let mut tracer_provider: Option<opentelemetry_sdk::trace::SdkTracerProvider> = None;
    let mut meter_provider: Option<opentelemetry_sdk::metrics::SdkMeterProvider> = None;

    if let Some(endpoint) = &config.otel_exporter_otlp_endpoint {
        let resource = Resource::builder().with_service_name("lithe-proxy").build();

        let span_exporter = opentelemetry_otlp::SpanExporter::builder()
            .with_http()
            .with_endpoint(endpoint)
            .build()?;
        let built_tracer_provider = opentelemetry_sdk::trace::SdkTracerProvider::builder()
            .with_batch_exporter(span_exporter)
            .with_resource(resource.clone())
            .build();
        let tracer = built_tracer_provider.tracer("lithe-proxy");
        let otel_layer = tracing_opentelemetry::layer().with_tracer(tracer);
        tracer_provider = Some(built_tracer_provider);

        let metric_exporter = opentelemetry_otlp::MetricExporter::builder()
            .with_http()
            .with_endpoint(endpoint)
            .build()?;
        let built_meter_provider = opentelemetry_sdk::metrics::SdkMeterProvider::builder()
            .with_periodic_exporter(metric_exporter)
            .with_resource(resource)
            .build();
        opentelemetry::global::set_meter_provider(built_meter_provider.clone());
        meter_provider = Some(built_meter_provider);

        registry.with(otel_layer).init();
    } else {
        registry.init();
    }
    tracing::info!(
        target: "lithe_rs",
        path = %config_path.display(),
        models = config.models.len(),
        listen_addr = %config.listen_addr,
        max_wait_secs = config.max_wait_secs,
        max_concurrent_requests = config.max_concurrent_requests,
        upstream_timeout_secs = config.upstream_timeout_secs,
        upstream_cooldown_secs = config.upstream_cooldown_secs,
        upstream_backoff_factor = config.upstream_backoff_factor,
        retry_jitter_secs = config.retry_jitter_secs,
        compaction_threshold_tokens = ?config.compaction_threshold_tokens,
        "loaded config"
    );

    let boot = bootstrap::build_state(&config)?;
    let state = boot.state.clone();
    let state_arc = state.0.clone();

    // Hot-reload: poll the config file's mtime and swap the active router on a
    // successful re-parse (failed parses keep the old config serving).
    lithe_rs::bootstrap::spawn_reload(state_arc.clone(), config_path);

    let listen_addr = state.0.cfg().listen_addr.clone();
    let listener = tokio::net::TcpListener::bind(&listen_addr).await?;
    tracing::info!(target: "lithe_rs", addr = %listener.local_addr()?, "listening");

    let app = AxumRouter::new()
        .route("/healthz", get(healthz))
        .route("/openapi.json", get(openapi_json))
        .route("/v1/models", get(list_models))
        .route("/v1/admin/", get(admin_dashboard))
        .route("/v1/admin/status", get(admin_status))
        .route("/v1/admin/signatures", get(admin_signatures))
        .route("/metrics", get(metrics_scrape))
        .route("/v1/chat/completions", post(chat_completions))
        .with_state(state);

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal(state_arc.clone()))
        .await?;

    // Final flush on shutdown: stop the periodic writer, then write once more.
    if let Some(handle) = boot.limits_writer {
        handle.abort();
    }
    if let Some(path) = boot.limits_state_path {
        let current_router = state_arc.router.read().unwrap().clone();
        let snap = current_router.limiter_snapshot();
        if let Err(error) = persist::write_state(&path, &snap) {
            tracing::warn!(target: "lithe_rs", %error, "failed to persist final limiter state");
        } else {
            tracing::info!(target: "lithe_rs", path = %path.display(), "persisted final limiter state");
        }
    }
    if let Some(handle) = boot.signature_writer {
        handle.abort();
    }
    if let Some(path) = boot.signatures_state_path {
        let snap = state_arc.signatures.lock().unwrap().snapshot();
        if let Err(error) = persist::write_signatures(&path, &snap) {
            tracing::warn!(target: "lithe_rs", %error, "failed to persist final signature cache");
        } else {
            tracing::info!(target: "lithe_rs", path = %path.display(), "persisted final signature cache");
        }
    }

    // Flush OTel providers so buffered spans/metrics reach the collector before
    // the process exits (R12).
    if let Some(provider) = tracer_provider.take()
        && let Err(error) = provider.shutdown()
    {
        tracing::warn!(target: "lithe_rs", %error, "failed to flush tracer provider");
    }
    if let Some(provider) = meter_provider.take()
        && let Err(error) = provider.shutdown()
    {
        tracing::warn!(target: "lithe_rs", %error, "failed to flush meter provider");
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
    tracing::info!(target: "lithe_rs", "shutdown signal received; draining in-flight requests");

    tokio::spawn(async move {
        wait_for_signal().await;
        tracing::warn!(target: "lithe_rs", "second signal received; forcing immediate exit");
        std::process::exit(130);
    });

    let grace = Duration::from_secs(state.cfg().shutdown_grace_secs.max(1));
    tokio::spawn(async move {
        tokio::time::sleep(grace).await;
        let aborted = state.inflight_sse.abort_all();
        tracing::info!(
            target: "lithe_rs",
            aborted,
            "aborted in-flight SSE upstream streams after grace period"
        );
    });
}
