use {
    crate::limiter::{Limits, RateLimit},
    serde::Deserialize,
    std::{collections::HashMap, path::Path},
};

#[derive(Debug, Clone, Deserialize)]
pub struct Config {
    /// Optional jitter to add to computed cooldown durations.
    /// When set to a positive value, a random jitter in [0, value] seconds
    /// is added to the calculated cooldown. Default 0 (deterministic).
    #[serde(default)]
    pub retry_jitter_secs:                f64,
    #[serde(default = "default_listen")]
    pub listen_addr:                      String,
    /// Upper bound on how long a request may wait for a model slot.
    #[serde(default = "default_max_wait_secs")]
    pub max_wait_secs:                    u64,
    /// Maximum number of chat completions that may be active at once.
    #[serde(default = "default_max_concurrent_requests")]
    pub max_concurrent_requests:          usize,
    /// When true, blocked requests return 429 immediately instead of waiting.
    #[serde(default)]
    pub non_blocking_429:                 bool,
    /// Timeout for a single upstream HTTP call.
    #[serde(default = "default_upstream_timeout_secs")]
    pub upstream_timeout_secs:            u64,
    /// How long to avoid a deployment after an upstream error (429/404/5xx/
    /// connection failure) before considering it again.
    #[serde(default = "default_upstream_cooldown_secs")]
    pub upstream_cooldown_secs:           u64,
    /// Multiplier applied to the cooldown for each consecutive failure of the
    /// same deployment (30 → 60 → 120 → capped at `max_wait_secs`), reset on
    /// success. Values ≤ 1.0 disable escalation (fixed cooldown).
    #[serde(default = "default_upstream_backoff_factor")]
    pub upstream_backoff_factor:          f64,
    /// How long a deployment that failed a tool request with 400 (relay-
    /// failed) stays excluded from tool-capable steering before it is tried
    /// again.
    #[serde(default = "default_relay_failed_ttl_secs")]
    pub relay_failed_ttl_secs:            u64,
    /// Optional path to a state file where rate-limit windows are persisted on
    /// an interval and restored at startup, so a restart does not reset
    /// limits (e.g. a daily RPD budget). Unset disables persistence.
    #[serde(default)]
    pub limits_state_path:                Option<String>,
    /// How often (seconds) to persist limiter state when `limits_state_path`
    /// is set.
    #[serde(default = "default_limits_persist_interval_secs")]
    pub limits_persist_interval_secs:     u64,
    /// Optional path to a state file where the thought-signature cache is
    /// persisted on an interval and restored at startup, so Gemini tool
    /// echoes are repaired immediately after a restart instead of 400ing
    /// until signatures are re-captured. Unset disables persistence.
    #[serde(default)]
    pub signatures_state_path:            Option<String>,
    /// A `RateLimit` whose `time` (seconds) exceeds this value is "long"
    /// (e.g. RPD/day, monthly). When a deployment is blocked by a long
    /// window, the wait is probe-capped (see `probe_interval_secs`) instead
    /// of sleeping to the projected clear.
    #[serde(default = "default_long_limit_min_secs")]
    pub long_limit_min_secs:              u64,
    /// Cap (seconds) applied to a single wait caused by a long-window block.
    /// The deployment is re-evaluated after each probe interval instead of
    /// trusting a far-future projected clear.
    #[serde(default = "default_probe_interval_secs")]
    pub probe_interval_secs:              u64,
    /// Mix-mode requests whose estimated token count exceeds this value are
    /// compacted before routing, even when they fit every response model's
    /// context window. Unset disables the threshold (compaction then only
    /// triggers when a request exceeds a response model's context cap).
    #[serde(default)]
    pub compaction_threshold_tokens:      Option<u64>,
    /// Grace period (seconds) between the first shutdown signal and aborting
    /// in-flight SSE upstream streams, so a single Ctrl+C drains within a
    /// bounded time. A second signal still forces an immediate exit.
    #[serde(default = "default_shutdown_grace_secs")]
    pub shutdown_grace_secs:              u64,
    /// Optional bearer token required for `/v1/admin/*` endpoints. When unset,
    /// the admin endpoints are disabled (404).
    #[serde(default)]
    pub admin_token:                      Option<String>,
    /// When true, tee the entire upstream SSE stream into memory (bounded by
    /// `capture_stream_cap_bytes`) for debugging; when false, only the capped
    /// tail is kept for usage/signature recovery.
    #[serde(default)]
    pub capture_full_stream:              bool,
    /// Cap (bytes) on the full-stream capture buffer when
    /// `capture_full_stream` is on; further bytes are dropped and the capture
    /// is flagged truncated.
    #[serde(default = "default_capture_stream_cap_bytes")]
    pub capture_stream_cap_bytes:         usize,
    /// Optional: sample every Nth request for detailed logging. 0 disables.
    #[serde(default)]
    pub sample_every_n:                   u32,
    /// Optional: sample requests with this probability (0.0–1.0). 0.0 disables.
    #[serde(default)]
    pub sample_rate:                      f64,
    /// Shared provider quotas. Models whose `quota_group` names one of these
    /// keys draw from the same windows across deployments, so e.g. several
    /// models behind one provider API key collectively respect the
    /// provider's real budget.
    #[serde(default)]
    pub quota_groups:                     HashMap<String, Limits>,
    /// Extra font files (absolute or relative paths) for the `lithe-ui`
    /// chat window. They are loaded as fallback fonts after the built-in
    /// system Noto fonts, so non-Latin scripts (CJK, Arabic, Cyrillic, …)
    /// render with glyphs instead of placeholder boxes. Missing files are
    /// skipped.
    #[serde(default)]
    pub extra_fonts:                      Vec<String>,
    /// Directory the `lithe-ui` chat window scans (recursively) for font
    /// files to use as fallback candidates instead of the built-in system
    /// Noto paths. Unset uses the built-in candidates. Ignored when the
    /// directory holds no font files.
    #[serde(default)]
    pub font_dir:                         Option<String>,
    /// Maximum agent-loop iterations per user turn in `lithe-ui` agent mode.
    /// A turn ends when the model stops requesting tool calls or this cap is
    /// reached. Default 10.
    #[serde(default = "default_max_agent_iterations")]
    pub max_agent_iterations:             usize,
    /// How many conversation messages are visible in `lithe-ui` before the
    /// "Show more" button is clicked. Default 30.
    #[serde(default = "default_visible_messages")]
    pub visible_messages:                 usize,
    /// How many additional messages each "Show more" click reveals. Default 30.
    #[serde(default = "default_show_more_increment")]
    pub show_more_increment:              usize,
    /// How many sessions are listed in the `lithe-ui` switcher before the
    /// "Show more" button is clicked. Default 10.
    #[serde(default = "default_session_list_page_size")]
    pub session_list_page_size:           usize,
    /// Path to the UI session history file.
    #[serde(default = "default_history_file")]
    pub history_file:                     String,
    /// Directory for UI sessions.
    #[serde(default = "default_session_dir")]
    pub session_dir:                      String,
    /// Per-skill request overrides applied by the agent loop while the named
    /// skill is active, keyed by skill name.
    #[serde(default)]
    pub skill_overrides:                  HashMap<String, SkillOverride>,
    /// Optional allowlist for the agent's `run_command` tool. When `None`,
    /// the tool is unrestricted (current behavior; the agent can run
    /// arbitrary shell). When `Some(prefixes)`, a command is only executed if
    /// its first token matches one of the listed prefixes; an empty list
    /// denies every command.
    #[serde(default)]
    pub allowed_run_commands:             Option<Vec<String>>,
    /// Default timeout (seconds) for the agent's `run_command` tool when a
    /// request does not provide `timeout_secs`. Separate from
    /// `upstream_timeout_secs` (proxy-to-provider). Default 30.
    #[serde(default = "default_run_command_timeout_secs")]
    pub run_command_timeout_secs:         u64,
    /// Interval in seconds (fractional allowed, e.g. 0.1) to automatically
    /// refresh the workspace tree. Default 10.0; each scan runs `git status` +
    /// `git diff HEAD`, so the cost grows with repo size and change volume.
    /// The file watcher (Phase 76) is the primary trigger; this poll is the
    /// fallback for watchers that cannot fire.
    #[serde(default = "default_workspace_refresh_interval")]
    pub workspace_refresh_interval_secs:  f32,
    /// Whether `lithe-ui` renders tool calls inside the conversation rather
    /// than only in the agent-events inspector. Default off; can be toggled
    /// at runtime from the toolbar (the toggle is persisted across restarts).
    #[serde(default = "default_show_tool_calls_in_conversation")]
    pub show_tool_calls_in_conversation:  bool,
    /// Whether `lithe-ui` renders reasoning/thinking blocks inside the
    /// conversation. Default on; can be toggled at runtime from the toolbar
    /// (the toggle is persisted across restarts).
    #[serde(default = "default_show_reasoning_in_conversation")]
    pub show_reasoning_in_conversation:   bool,
    /// When true (default), completed assistant messages collapse their
    /// Thinking block to a compact summary line; expanding reveals the full
    /// content. While a turn is streaming the block is always expanded.
    #[serde(default = "default_auto_fold_reasoning")]
    pub auto_fold_reasoning:              bool,
    /// Optional size (in conversation turns) of the sliding-window context
    /// buffer. When set, only the system prompt + this many recent turns + a
    /// running summary are sent. 0 disables (forward full history).
    #[serde(default)]
    pub context_buffer_size_turns:        usize,
    /// Rough heuristic: each message character counts as ~1/4 token.
    /// Used by `estimate_tokens` and `estimate_conversation_tokens` to convert
    /// raw character counts into token estimates. The output reserve
    /// (`max_tokens`) contribution is capped at 4096 tokens (via
    /// `reserve.min(4096)`) to prevent overestimation on requests with very
    /// large output budgets.
    ///
    /// See also: [`estimate_tokens`], [`estimate_conversation_tokens`].
    /// Optional OTLP endpoint for OpenTelemetry tracing/metrics. The proxy
    /// exports over HTTP/OTLP (default port 4318), e.g.
    /// "http://localhost:4318". This flag is read once at startup and is NOT
    /// hot-reloaded: changing it requires a restart.
    pub otel_exporter_otlp_endpoint:      Option<String>,
    /// When true, strip a client-supplied `reasoning: "none"` field from
    /// upstream requests. Some clients (e.g. Zed) send an explicit "none"
    /// reasoning effort that upstreams may reject with a 400. Default false.
    #[serde(default = "default_remove_none_reasoning")]
    pub remove_none_reasoning:            bool,
    /// Instruction prompt used when compacting oversized conversations.
    /// Defaults to [`SUMMARIZE_INSTRUCTION`].
    #[serde(default = "default_compaction_summarize_instruction")]
    pub compaction_summarize_instruction: String,
    /// Placeholder text that replaces an elided tool result in a summarization
    /// chunk. Defaults to [`TOOL_ELISION_PLACEHOLDER`].
    #[serde(default = "default_tool_elision_placeholder")]
    pub tool_elision_placeholder:         String,
    /// When true, tool result payloads are sent to compactors as user text
    /// (flattened) instead of being elided to [`tool_elision_placeholder`].
    /// Opt-in: payloads can be large and downstream compactors must accept
    /// them. Default false.
    #[serde(default)]
    pub compact_tool_payloads:            bool,
    /// When true (default), rewrite a streaming `finish_reason: "stop"` into
    /// `"tool_calls"` when the stream carried tool calls, so clients wait for
    /// the tool-call payload instead of treating the turn as finished.
    #[serde(default = "default_enabled")]
    pub normalize_finish_reason:          bool,
    /// When true (default), an upstream content-filter refusal returns 400 to
    /// the client immediately instead of entering the retry/cooldown path.
    #[serde(default = "default_enabled")]
    pub treat_content_filter_as_terminal: bool,
    /// When true (default), steer tool-carrying requests away from deployments
    /// that cannot repair echoed function calls (missing thought signature, no
    /// fallback) and re-inject stored thought signatures on relayed calls.
    #[serde(default = "default_enabled")]
    pub enable_tool_steering:             bool,
    /// When true (default), prepend active-skill instructions as a `[Skills]`
    /// system message at the start of each agent run.
    #[serde(default = "default_enabled")]
    pub inject_active_skill_instructions: bool,
    /// When true (default), strictly validate optional request fields
    /// (`stream`, `tools`, `temperature`, …) and reject malformed ones with
    /// 400. When false, only required fields (`model`, `messages`, roles) are
    /// enforced; unknown/invalid optional fields are ignored.
    #[serde(default = "default_enabled")]
    pub strict_request_validation:        bool,
    /// Endpoint list. Each endpoint serves one or more upstream models.
    pub models:                           Vec<ModelConfig>,
    /// Keys not recognized by serde, captured so we can log them (never fatal).
    #[serde(flatten)]
    pub extra:                            HashMap<String, serde_json::Value>,
}

fn default_workspace_refresh_interval() -> f32 { 10.0 }

fn default_run_command_timeout_secs() -> u64 { 30 }

fn default_show_tool_calls_in_conversation() -> bool { false }

fn default_show_reasoning_in_conversation() -> bool { true }

fn default_auto_fold_reasoning() -> bool { true }

fn default_remove_none_reasoning() -> bool { false }

/// Per-skill overrides applied to agent-loop request bodies while the skill
/// is active. Any field set here supersedes the loop's defaults for that
/// request. `max_tokens` caps the *per-request* output token count; it does
/// not grant extra budget against the proxy's TPM limiter, which still
/// governs aggregate usage across requests.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, serde::Serialize)]
pub struct SkillOverride {
    /// Override the model used for this skill's requests.
    #[serde(default)]
    pub model:       Option<String>,
    /// Override the sampling temperature (0.0–2.0).
    #[serde(default)]
    pub temperature: Option<f64>,
    /// Override the per-request max output tokens.
    #[serde(default)]
    pub max_tokens:  Option<u64>,
}

/// One upstream endpoint (provider) and the models it serves.
#[derive(Debug, Clone, Deserialize)]
pub struct ModelConfig {
    /// Endpoint label, e.g. the provider name. Used for identification only.
    pub id:                String,
    /// OpenAI-compatible upstream base URL, e.g. http://127.0.0.1:18081/v1.
    pub base_url:          String,
    #[serde(default)]
    pub api_key:           Option<String>,
    /// Reasoning effort levels this provider's models accept, offered by the
    /// UI's per-run effort selector. A model's own `reasoning_efforts` list
    /// overrides this; unset uses the built-in default.
    #[serde(default)]
    pub reasoning_efforts: Option<Vec<String>>,
    /// Models served by this endpoint.
    pub upstream_models:   Vec<UpstreamModel>,
    /// Keys not recognized by serde, captured so we can log them (never fatal).
    #[serde(flatten)]
    pub extra:             HashMap<String, serde_json::Value>,
}

/// A single model served by an endpoint. Entries sharing an `id` across
/// endpoints form a routing pool.
#[derive(Debug, Clone, Deserialize)]
pub struct UpstreamModel {
    /// Client-facing model id. Multiple upstream entries may share it.
    pub id:                         String,
    /// Optional: shared quota group name.
    #[serde(default)]
    pub quota_group:                Option<String>,
    /// Model name sent upstream; defaults to `id`.
    #[serde(default)]
    pub upstream_model:             Option<String>,
    /// Whether this model reliably supports OpenAI-style tool calling without
    /// provider-specific extras (e.g. Gemini's `thought_signature`). Requests
    /// that carry tools are routed away from models with this set to `false`.
    #[serde(default)]
    pub tool_calling:               Option<bool>,
    /// Whether to request thinking/CoT tokens from the upstream model.
    #[serde(default)]
    pub request_thinking:           Option<bool>,
    /// Model context capacity in tokens, separate from `token_limits` (which
    /// remain sliding-window provider quotas). Used to reject requests whose
    /// estimated input plus output reserve would exceed the model's context
    /// window.
    #[serde(default)]
    pub context_window_tokens:      Option<u64>,
    /// When true, this model is used only for history compaction (Phase 39)
    /// and is excluded from normal response routing and tool-capability
    /// fallback.
    #[serde(default)]
    pub compaction_only:            bool,
    /// Convenience: requests per minute (period 60.0s).
    #[serde(default)]
    pub rpm_limit:                  Option<u32>,
    /// Convenience: tokens per minute (period 60.0s).
    #[serde(default)]
    pub tpm_limit:                  Option<u64>,
    /// Convenience: requests per day (period 86400.0s).
    #[serde(default)]
    pub rpd_limit:                  Option<u32>,
    /// Convenience: tokens per day (period 86400.0s).
    #[serde(default)]
    pub tpd_limit:                  Option<u64>,
    /// Arbitrary request limits, each with `value` and `time` (seconds).
    #[serde(default)]
    pub request_limits:             Vec<RateLimit>,
    /// Arbitrary token limits, each with `value` and `time` (seconds).
    #[serde(default)]
    pub token_limits:               Vec<RateLimit>,
    /// Sleep between calls to this model, as a fraction of its tightest
    /// request-limit period (e.g. rpm 10 → period 6s; ratio 0.5 → sleep 3s
    /// per call). Spaces requests out to load-balance across backends. Unset
    /// or 0 disables.
    #[serde(default)]
    pub spacing_ratio:              Option<f64>,
    /// Fixed sleep (seconds) between calls to this model, independent of any
    /// rate limit. Unlike `spacing_ratio` it applies even when the model has
    /// no RPM/TPM limits. When both are set, the larger of the two is used.
    /// Unset or 0 disables.
    #[serde(default)]
    pub sleep_between_calls_secs:   Option<f64>,
    /// Per-model reasoning effort injected into the upstream body when the
    /// client request does not set one. Sent as the OpenAI-standard
    /// `reasoning_effort` field (Gemini's OpenAI-compat endpoint maps it to
    /// its `thinking_level`). Values: `none` | `minimal` | `low` | `medium`
    /// | `high` | `xhigh` (`xhigh` only on gemini-4-hydrogen). `none`
    /// explicitly disables thinking. If the upstream rejects a request
    /// carrying the injected value (400/422), the proxy retries once without
    /// it.
    #[serde(default)]
    pub reasoning_effort:           Option<String>,
    /// Reasoning effort levels this model accepts, offered by the UI's
    /// per-run effort selector. Overrides the provider-level
    /// `reasoning_efforts` list; unset falls back to provider, then default.
    #[serde(default)]
    pub reasoning_efforts:          Option<Vec<String>>,
    /// Whether to inject Gemini `thought_signature` extensions into echoed
    /// function calls for this model. Defaults to true for backward
    /// compatibility; set false for providers that reject the extension.
    #[serde(default = "default_true")]
    pub inject_thought_signatures:  bool,
    /// Fallback `thought_signature` injected into echoed function calls that
    /// have no stored signature, so Gemini never rejects them with a 400.
    /// Unset uses a built-in skip-validation signature; "" disables the
    /// fallback (old behavior: steer away from Gemini instead).
    #[serde(default)]
    pub fallback_thought_signature: Option<String>,
    /// Keys not recognized by serde, captured so we can log them (never fatal).
    #[serde(flatten)]
    pub extra:                      HashMap<String, serde_json::Value>,
}

fn default_true() -> bool { true }

/// Built-in fallback signature. Google documents this value as accepted to
/// skip thought-signature validation for calls that carry no real signature
/// (e.g. client-mangled ids or transferred traces).
pub const BUILTIN_FALLBACK_SIGNATURE: &str = "skip_thought_signature_validator";

/// Reasoning effort levels offered by default when neither the provider nor
/// the model configures `reasoning_efforts`.
pub const DEFAULT_REASONING_EFFORTS: [&str; 6] =
    ["none", "minimal", "low", "medium", "high", "xhigh"];

/// Validate one `reasoning_efforts` list: every entry must be a known effort
/// level, unique, and the list non-empty (absent means "fall back"; empty is
/// ambiguous). `subject` names the owning provider/model for error messages.
fn validate_reasoning_effort_list(list: &[String], subject: &str) -> anyhow::Result<()> {
    if list.is_empty() {
        anyhow::bail!("{subject} reasoning_efforts must not be empty");
    }
    for (i, effort) in list.iter().enumerate() {
        if !DEFAULT_REASONING_EFFORTS.contains(&effort.as_str()) {
            anyhow::bail!(
                "{subject} reasoning_efforts entry '{effort}' is not a known effort level"
            );
        }
        if list[..i].contains(effort) {
            anyhow::bail!("{subject} reasoning_efforts lists '{effort}' more than once");
        }
    }
    Ok(())
}

/// Instruction prepended to each summarization request.
pub const SUMMARIZE_INSTRUCTION: &str = "Summarize the conversation above concisely, retaining \
                                         names, facts, decisions, and unresolved questions. \
                                         Output only the summary.";

/// Placeholder content replacing an elided tool result in a summarization
/// chunk.
pub const TOOL_ELISION_PLACEHOLDER: &str = "[tool result omitted]";

fn default_enabled() -> bool { true }

fn default_compaction_summarize_instruction() -> String { SUMMARIZE_INSTRUCTION.to_string() }
fn default_tool_elision_placeholder() -> String { TOOL_ELISION_PLACEHOLDER.to_string() }

fn default_listen() -> String { "127.0.0.1:8080".to_string() }

fn default_max_wait_secs() -> u64 { 300 }

fn default_max_concurrent_requests() -> usize { 1 }

fn default_upstream_timeout_secs() -> u64 { 120 }

fn default_upstream_cooldown_secs() -> u64 { 30 }

fn default_upstream_backoff_factor() -> f64 { 2.0 }

fn default_relay_failed_ttl_secs() -> u64 { 300 }

fn default_limits_persist_interval_secs() -> u64 { 5 }

fn default_long_limit_min_secs() -> u64 { 600 }

fn default_probe_interval_secs() -> u64 { 300 }

fn default_shutdown_grace_secs() -> u64 { 5 }

/// Default cap for the full-stream capture buffer (8 MiB).
pub const DEFAULT_CAPTURE_STREAM_CAP_BYTES: usize = 1 << 23;

fn default_max_agent_iterations() -> usize { 10 }

fn default_visible_messages() -> usize { 30 }

fn default_show_more_increment() -> usize { 30 }

fn default_session_list_page_size() -> usize { 10 }

fn default_history_file() -> String { ".lithe_ui_history.json".to_string() }
fn default_session_dir() -> String { ".lithe_sessions".to_string() }

fn default_capture_stream_cap_bytes() -> usize { DEFAULT_CAPTURE_STREAM_CAP_BYTES }

impl ModelConfig {
    /// Combined list of models served by this endpoint.
    pub fn upstream_models(&self) -> &[UpstreamModel] { &self.upstream_models }
}

impl UpstreamModel {
    pub fn upstream_model_name(&self) -> &str { self.upstream_model.as_deref().unwrap_or(&self.id) }

    /// Whether this model can serve tool-calling requests directly.
    pub fn supports_tools(&self) -> bool { self.tool_calling.unwrap_or(true) }

    /// The effective fallback signature for this model: unset -> built-in
    /// skip-validation value; "" -> disabled (None); otherwise the custom
    /// value.
    pub fn effective_fallback_thought_signature(&self) -> Option<&str> {
        match self.fallback_thought_signature.as_deref() {
            Some("") => None,
            s => s.or(Some(BUILTIN_FALLBACK_SIGNATURE)),
        }
    }

    /// Collect all configured limits (convenience + arbitrary) into a `Limits`.
    /// A limit with value `0` means "disabled" and is dropped.
    pub fn limits(&self) -> Limits {
        let mut requests = self.request_limits.clone();
        if let Some(value) = self.rpm_limit {
            requests.push(RateLimit {
                value: value as u64,
                time:  60.0,
            });
        }
        if let Some(value) = self.rpd_limit {
            requests.push(RateLimit {
                value: value as u64,
                time:  86400.0,
            });
        }

        let mut tokens = self.token_limits.clone();
        if let Some(value) = self.tpm_limit {
            tokens.push(RateLimit { value, time: 60.0 });
        }
        if let Some(value) = self.tpd_limit {
            tokens.push(RateLimit {
                value,
                time: 86400.0,
            });
        }

        requests.retain(|limit| limit.value != 0);
        tokens.retain(|limit| limit.value != 0);
        Limits { requests, tokens }
    }
}

impl Config {
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let text = std::fs::read_to_string(path)?;
        // laxjson accepts `//` and `/* ... */` comments and trailing commas
        // (JSONC), so hand-written configs can annotate values.
        let config: Config = laxjson::from_str(&text)?;
        config.log_unknown_keys();
        config.validate()?;
        Ok(config)
    }

    /// Log config keys serde did not recognize (typos, renamed fields) at INFO
    /// level so they are visible but never fatal.
    fn log_unknown_keys(&self) {
        for key in self.extra.keys() {
            tracing::info!(path = "<root>", key = %key, "unknown config key ignored");
        }
        for (i, endpoint) in self.models.iter().enumerate() {
            for key in endpoint.extra.keys() {
                tracing::info!(
                    path = format!("models[{i}]"),
                    key = %key,
                    "unknown config key ignored"
                );
            }
            for (j, model) in endpoint.upstream_models.iter().enumerate() {
                for key in model.extra.keys() {
                    tracing::info!(
                        path = format!("models[{i}].upstream_models[{j}]"),
                        key = %key,
                        "unknown config key ignored"
                    );
                }
            }
        }
    }

    pub fn validate(&self) -> anyhow::Result<()> {
        if self.models.is_empty() {
            anyhow::bail!("config must declare at least one model");
        }
        if self.max_concurrent_requests == 0
            || self.max_concurrent_requests > tokio::sync::Semaphore::MAX_PERMITS
        {
            anyhow::bail!(
                "max_concurrent_requests must be between 1 and {}",
                tokio::sync::Semaphore::MAX_PERMITS
            );
        }
        if self.relay_failed_ttl_secs == 0 {
            anyhow::bail!("relay_failed_ttl_secs must be positive");
        }
        if self.limits_persist_interval_secs == 0 {
            anyhow::bail!("limits_persist_interval_secs must be positive");
        }
        if self.workspace_refresh_interval_secs.partial_cmp(&0.0)
            != Some(std::cmp::Ordering::Greater)
        {
            anyhow::bail!("workspace_refresh_interval_secs must be positive");
        }
        if self.run_command_timeout_secs == 0 {
            anyhow::bail!("run_command_timeout_secs must be positive");
        }
        if !self.retry_jitter_secs.is_finite() || self.retry_jitter_secs < 0.0 {
            anyhow::bail!("retry_jitter_secs must be finite and non-negative");
        }
        for endpoint in &self.models {
            if endpoint.id.trim().is_empty() {
                anyhow::bail!("endpoint id must not be empty");
            }
            if endpoint.base_url.trim().is_empty() {
                anyhow::bail!("endpoint '{}' has an empty base_url", endpoint.id);
            }
            if endpoint.upstream_models.is_empty() {
                anyhow::bail!("endpoint '{}' has no upstream_models", endpoint.id);
            }
            for model in &endpoint.upstream_models {
                if model.id.trim().is_empty() {
                    anyhow::bail!("endpoint '{}' has an empty model id", endpoint.id);
                }
                if let Some(window) = model.context_window_tokens
                    && window == 0
                {
                    anyhow::bail!(
                        "model '{}' (endpoint '{}') context_window_tokens must be positive",
                        model.id,
                        endpoint.id
                    );
                }
                if let Some(group) = &model.quota_group
                    && !self.quota_groups.contains_key(group)
                {
                    anyhow::bail!(
                        "model '{}' (endpoint '{}') references undefined quota_group '{}'",
                        model.id,
                        endpoint.id,
                        group
                    );
                }
                let limits = model.limits();
                for limit in limits.requests.iter().chain(&limits.tokens) {
                    if limit.value == 0 {
                        anyhow::bail!(
                            "model '{}' (endpoint '{}') limit value must be positive",
                            model.id,
                            endpoint.id
                        );
                    }
                    if !limit.time.is_finite() || limit.time <= 0.0 {
                        anyhow::bail!(
                            "model '{}' (endpoint '{}') limit time must be positive",
                            model.id,
                            endpoint.id
                        );
                    }
                }
                if let Some(ratio) = model.spacing_ratio
                    && (!ratio.is_finite() || ratio < 0.0)
                {
                    anyhow::bail!(
                        "model '{}' (endpoint '{}') spacing_ratio must be finite and non-negative",
                        model.id,
                        endpoint.id
                    );
                }
                if let Some(sleep) = model.sleep_between_calls_secs
                    && (!sleep.is_finite() || sleep < 0.0)
                {
                    anyhow::bail!(
                        "model '{}' (endpoint '{}') sleep_between_calls_secs must be finite and \
                         non-negative",
                        model.id,
                        endpoint.id
                    );
                }
                if let Some(effort) = &model.reasoning_effort
                    && !matches!(
                        effort.as_str(),
                        "none" | "minimal" | "low" | "medium" | "high" | "xhigh"
                    )
                {
                    anyhow::bail!(
                        "model '{}' (endpoint '{}') reasoning_effort must be 'none', 'minimal', \
                         'low', 'medium', 'high', or 'xhigh'",
                        model.id,
                        endpoint.id
                    );
                }
                if let Some(list) = &model.reasoning_efforts {
                    validate_reasoning_effort_list(
                        list,
                        &format!("model '{}' (endpoint '{}')", model.id, endpoint.id),
                    )?;
                }
            }
            if let Some(list) = &endpoint.reasoning_efforts {
                validate_reasoning_effort_list(list, &format!("provider '{}'", endpoint.id))?;
            }
        }
        for (name, limits) in &self.quota_groups {
            if name.trim().is_empty() {
                anyhow::bail!("quota_group name must not be empty");
            }
            for limit in limits.requests.iter().chain(&limits.tokens) {
                if limit.value == 0 {
                    anyhow::bail!("quota_group '{}' limit value must be positive", name);
                }
                if !limit.time.is_finite() || limit.time <= 0.0 {
                    anyhow::bail!("quota_group '{}' limit time must be positive", name);
                }
            }
        }
        Ok(())
    }

    /// Whether any upstream model across all endpoints is a compaction-only
    /// deployment. The proxy uses these to summarize oversized histories; the
    /// context-buffering feature silently no-ops without one.
    pub fn has_compactor(&self) -> bool {
        self.models.iter().any(|endpoint| {
            endpoint
                .upstream_models
                .iter()
                .any(|model| model.compaction_only)
        })
    }

    /// Emit warnings for settings that are not hard validation errors but
    /// silently disable features. Call once logging is live (startup and after
    /// a successful hot-reload).
    pub fn warn_config_warnings(&self) {
        if self.context_buffer_size_turns > 0 && !self.has_compactor() {
            tracing::warn!(
                turns = self.context_buffer_size_turns,
                "context_buffer_size_turns is set but no compactor model is configured; context \
                 buffering stays disabled until a model with compaction_only=true is added"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    include!("../tests/unit/config.rs");
}
