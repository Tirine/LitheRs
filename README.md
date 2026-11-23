# LitheRs — Rust LLM proxy

A small OpenAI-compatible proxy that routes chat-completion requests across a pool
of upstream model deployments with per-model rate limiting. It is a
LiteLLM replacement focused on one job: keep requests flowing to whichever
backend has headroom, and wait cleanly when everything is throttled.

## Features

- **Endpoint model pools** — each `models[]` entry is an upstream endpoint
  (`base_url`, `api_key`) serving a list of `upstream_models`. Multiple models
  sharing the same client-facing `id` (same or different endpoints) form a
  routing pool; the proxy treats them as interchangeable backends for that model.
- **Configurable per-period rate limits** — each deployment declares request and
  token limits as `{value, time}` pairs; e.g. RPM = 60.0s, RPD = 86400.0s.
  Convenience fields `rpm_limit`/`tpm_limit` (60s) and `rpd_limit`/`tpd_limit`
  (24h) are provided.
- **Load-based cycling** — among deployments with capacity, the least-loaded one
  wins; ties are broken round-robin. Among deployments whose token limits can
  all hold the request, the smallest token-limit deployment is preferred, so
  small requests use small-TPM backends and large-TPM headroom is preserved for
  requests that need it; deployments with no token limit rank after all
  token-limited ones.
- **Mix mode (`model: "mix"`)** — select the advertised `mix` model or send
  `"model": "mix"` (the legacy `"any"` alias and omitted `model` also work).
  The proxy picks the best available model across _all_ backends for every
  call, cycling by rate-limit usage. Unlimited models are fallbacks; when
  everything is throttled the proxy sleeps until the next slot clears.
- **Tool-aware routing** — models can be flagged `"tool_calling": false`
  (e.g. Gemini, which requires a `thought_signature` on echoed function calls).
  Gemini still serves tool requests (so models keep cycling), and the proxy
  relays the `thought_signature` captured from each response back into the
  matching echo. Only when an echoed call has no stored/inline signature — so
  the relay cannot repair the request — is the call steered to a tool-capable
  backend (mercury-3, local).
- **Unlimited fallback tier** — deployments with no limits are used only when
  every limited deployment is at capacity.
- **Dynamic sleep** — if no deployment is available, the request is held and the
  proxy sleeps until the earliest limit clears, then retries. Bounded by
  `max_wait_secs`; on timeout it returns 429. With `non_blocking_429: true`,
  it returns 429 immediately with a `Retry-After` header instead of holding.
- **Streaming (SSE)** — `stream: true` is passed through chunk-by-chunk; usage is
  recovered from the final SSE chunk.
- **Single active chat request** — chat completions are serialized through one
  process-wide slot. Later requests wait until the previous response body ends
  or its client disconnects; each distinct queued request makes its own
  upstream call.
- **Duplicate request reuse** — concurrent requests with the same JSON body
  share one upstream call. One successful response is kept for 30 seconds so
  short client retry loops can reuse it. SSE still streams to the first caller;
  duplicates receive a replay after completion. Replay capture is capped at
  8 MiB; oversized, interrupted, and unsuccessful responses are not reused.
- **Admin dashboard** — a built-in page at `/v1/admin/` displays protected
  deployment, rate-window, cooldown, request/token, and signature-cache status.
  Set `admin_token` to enable the page and enter that token when prompted; the
  browser keeps it for the current tab session and sends it only to admin APIs.

## Endpoints

| Method | Path                   | Purpose                                                                                   |
| ------ | ---------------------- | ----------------------------------------------------------------------------------------- |
| GET    | `/healthz`             | liveness                                                                                  |
| GET    | `/openapi.json`        | OpenAPI 3.1 spec of this API surface                                                      |
| GET    | `/v1/models`           | list configured model ids                                                                 |
| GET    | `/v1/admin/status`     | per-deployment limit/cooldown/usage report (requires `admin_token`)                       |
| GET    | `/v1/admin/signatures` | thought-signature cache size + masked recent keys (requires `admin_token`)                |
| GET    | `/v1/admin/`           | built-in status dashboard (enabled when `admin_token` is set)                             |
| GET    | `/metrics`             | Prometheus text metrics (process counters + per-deployment usage; requires `admin_token`) |
| POST   | `/v1/chat/completions` | chat completions, streaming or not                                                        |

## Configuration

Copy `config.example.json` to `config.json`. Each entry in `models` is an
endpoint (`id` label, `base_url`, `api_key`) that serves a list of
`upstream_models`. Models sharing an `id` — across endpoints or within one —
form a routing pool.

Config files are parsed as JSONC: `//` and `/* ... */` comments and trailing
commas are allowed. A limit with value `0` is treated as disabled (no window).

The config file is hot-reloaded: it is re-polled every ~2s (by mtime), and on
a successful re-parse the active router **and** the top-level config are
swapped atomically — added/removed models and changed limits, spacing,
fallback signatures, tool-calling flags, timeouts, cooldowns, `admin_token`,
capture settings, and sampling fields apply without restarting. Rate-limit
windows are carried over by deployment key, so a reload does not reset
in-progress RPD/TPM budgets. A failed parse logs an error and keeps the
previous config serving. In-flight requests keep the router they started with.
Startup-only fields still require a restart: `listen_addr` (the socket is
already bound), `max_concurrent_requests` (the request semaphore is sized at
startup), `upstream_timeout_secs` (baked into the HTTP client), `models`
(handled by the router swap), and the persistence paths/intervals
(`limits_state_path`, `signatures_state_path`, `limits_persist_interval_secs`).

```json
{
  "listen_addr": "127.0.0.1:8080",
  "max_wait_secs": 300,
  "max_concurrent_requests": 1,
  "upstream_timeout_secs": 120,
  "relay_failed_ttl_secs": 300,
  "models": [
    {
      "id": "inceptionlabs",
      "base_url": "https://api.inceptionlabs.ai/v1",
      "api_key": "sk-example",
      "upstream_models": [
        {
          "id": "mercury-3",
          "upstream_model": "mercury-3",
          "rpm_limit": 60,
          "tpm_limit": 100000,
          "rpd_limit": 5000,
          "tpd_limit": 10000000
        }
      ]
    },
    {
      "id": "local-gemma",
      "base_url": "http://127.0.0.1:18081/v1",
      "api_key": "",
      "upstream_models": [
        {
          "id": "diffusiongemma",
          "request_limits": [
            { "value": 10, "time": 60.0 },
            { "value": 500, "time": 86400.0 }
          ],
          "token_limits": [{ "value": 100000, "time": 60.0 }]
        }
      ]
    }
  ]
}
```

Per-model rate limits are `{value, time}` pairs: `value` is the maximum over a
`time` period in seconds. Convenience fields:

- `rpm_limit` / `tpm_limit`: requests/tokens per 60.0s (per-minute).
- `rpd_limit` / `tpd_limit`: requests/tokens per 86400.0s (per-day).
- `request_limits` / `token_limits`: arbitrary per-period limits.

Omit a field or set it to `null` for unlimited. All limits can be combined, e.g.
an RPM + RPD pair; a model is blocked while any limit is at capacity.

### Context windows & compaction

Each `upstream_model` may declare a `context_window_tokens` cap and a
`compaction_only` flag:

- `context_window_tokens`: deployment is only selected when the estimated
  request (prompt chars/4 plus an output reserve) fits the cap. With no cap,
  the deployment is treated as unbounded.
- `compaction_only`: a "compactor" deployment that never serves client
  requests directly. It is hidden from `/v1/models` and from normal selection.

When a mix-mode request (`model: "mix"` / `"any"` / omitted) exceeds the
top-level `compaction_threshold_tokens` (counting conversation tokens,
excluding system/developer) when set — or fits no response deployment at all,
which is the only trigger when no threshold is configured — the proxy compacts
before forwarding: it preserves system/developer messages and recent
complete turns (including tool-call/result exchanges verbatim), summarizes the
older history in bounded chunks with a `compaction_only` deployment, merges
multiple chunk summaries when needed, and rebuilds the request.

Summarization chunks are sanitized before they reach a compactor: assistant
`tool_calls` declarations and nonstandard extra fields are stripped, content
arrays are flattened to their text parts, and `tool` role results (which are
often large — command output, file contents) are elided into a short
placeholder (`[tool result omitted]`). Compactors only ever
see prose and are never asked to execute tools. This sanitization applies to
chunked history only; the preserved head and tail keep real tool exchanges
verbatim for the response model. Because the client re-declares its `tools`
array on every request, that array is forwarded unchanged and is not part of
compaction. If the rebuilt request still exceeds every response model's budget,
the proxy routes the original request normally instead. Explicit model
requests (`model` names a specific pool) are never rewritten onto another
model: they route normally and block when nothing fits. Compaction calls are
charged against the compactor's request/token limits; token-fit checks are
estimates. When compaction fails (e.g. the compactor's quota is exhausted),
the proxy falls back to routing the original request through the normal mix
selection.

### Shared provider quotas

Models that hit the same upstream provider (e.g. several Gemini models behind
one API key) can be grouped so they collectively draw from one budget:

```json
{
  "quota_groups": {
    "gemini": {
      "requests": [{ "value": 100, "time": 60.0 }],
      "tokens": [{ "value": 1000000, "time": 60.0 }]
    }
  },
  "models": [
    {
      "id": "gemini-ep",
      "base_url": "https://api.example.com/v1",
      "upstream_models": [
        { "id": "gemini-3.6-flash", "quota_group": "gemini" },
        { "id": "gemini-3.5-flash-lite", "quota_group": "gemini" }
      ]
    }
  ]
}
```

- `quota_groups`: map of group name to `{requests, tokens}` limits (same
  `{value, time}` shape as per-model limits).
- `quota_group` (per model): names the group the model draws from. A model
  referencing an undefined group is a config error.
- A deployment is available only when both its private limiter and its group
  limiter have headroom; the reported retry time is the later of the two
  clears. Concurrent selections across models in one group serialize on the
  group lock, so they cannot collectively overshoot the shared budget.
- An unlimited deployment (no private limits) inside a limited group is still
  bounded by the group. If a model is not in a group, its private limits apply
  as before.
- Group windows persist and survive hot-reload by stable group name, exactly
  like per-deployment windows.

Other fields:

- `upstream_model`: model name sent upstream; defaults to the model `id`.
- `tool_calling`: set to `false` for models that need provider-specific extras
  for tool calls (Gemini); defaults to `true`.
- `spacing_ratio`: sleep between calls to this model, as a fraction of its
  tightest request-limit period. E.g. `rpm_limit: 10` means one request per 6s;
  a ratio of `0.5` sleeps 3s per call. This spaces requests out, load-balancing
  across backends. During upstream fallback retries for one client request, the
  proxy waits only the additional time needed to meet the largest spacing seen
  so far. Unset or `0` disables.
- `sleep_between_calls_secs`: a fixed sleep (seconds) between calls to this
  model, independent of any rate limit. Unlike `spacing_ratio` it applies even
  when the model has no RPM/TPM limits (e.g. pacing mercury without adding a
  limit). When both are set, the larger of the two is used. Unset or `0`
  disables.
- `reasoning_effort`: per-model reasoning effort injected into the upstream
  request when the client does not set one: `minimal` | `low` | `medium` |
  `high` | `xhigh` (`xhigh` only on gemini-4-hydrogen). It is sent as the
  OpenAI-standard `reasoning_effort` field, which Gemini's OpenAI-compat
  endpoint maps to its native `thinking_level`. If the client already sends
  `reasoning_effort`, `thinkingConfig`, or `internal_reasoning`, the client's
  value wins and nothing is injected. If the upstream rejects a request
  carrying the injected value (400/422), the proxy retries the same deployment
  once without it.
- `reasoning_efforts`: optional list of effort levels the UI's per-run effort
  selector offers for a model. A model-level list overrides the provider-level
  list; if neither is set, all levels are offered (`none`, `minimal`, `low`,
  `medium`, `high`, `xhigh`). Entries must be known levels, unique, and
  non-empty.
- `request_thinking`: when true, request thinking/CoT tokens from the upstream
  model. If no `reasoning_effort` is configured, a default `medium` effort is
  injected so the backend includes its thinking tokens; the client's own
  thinking parameter always wins. Reasoning deltas (`reasoning` /
  `reasoning_content`) pass through the SSE relay byte-for-byte.
- `fallback_thought_signature`: an optional `thought_signature` injected into
  echoed function calls that have no stored signature, so Gemini does not
  reject them with a 400. Unset uses Google's documented skip-validation value
  (`skip_thought_signature_validator`); set to `""` to disable the fallback
  (requests with unrepairable echoes are then steered away from Gemini).
- `api_key` (endpoint level): bearer token sent to the upstream when set.

Top-level settings:

- `max_concurrent_requests` (default 1): maximum number of chat-completion
  requests active at once. Increase it to allow parallel upstream calls; exact
  duplicate requests still share one upstream call. Must be positive and is
  startup-only, so restart the proxy after changing it.
- `non_blocking_429` (default false): when true, if every model is at its rate
  limits the proxy returns 429 immediately with a `Retry-After` header (time
  until the earliest clear, capped at `max_wait_secs`; long-window blocks are
  capped at `probe_interval_secs`) instead of holding the request. Good for
  batch clients that prefer to retry on their own schedule.
- `upstream_cooldown_secs` (default 30): base time to avoid a deployment after an
  upstream error (429/404/5xx/connection failure). The actual cooldown grows
  with each consecutive failure of the same deployment (see
  `upstream_backoff_factor`) and is capped at `max_wait_secs`.
- `upstream_backoff_factor` (default 2.0): multiplier applied to the cooldown
  for each consecutive failure of a deployment (30 → 60 → 120 → …, capped at
  `max_wait_secs`), reset on success. `1.0` disables escalation. An
  upstream-stated reset (Phase 27) takes over when it is later.
- `retry_jitter_secs` (default 0.0): optional jitter (seconds) added to computed
  cooldown durations to de-synchronize retries across deployments.
- `relay_failed_ttl_secs` (default 300): how long a deployment that failed a
  tool request with a 400 (unrepairable echo) stays excluded from tool-capable
  steering. When the TTL elapses it is tried again.
- `limits_state_path`: optional path to a state file where rate-limit windows
  are persisted periodically and restored at startup, so a restart does not
  reset limits (e.g. a daily RPD budget). Unset disables persistence.
- `limits_persist_interval_secs` (default 5): how often to persist limiter
  state when `limits_state_path` is set.
- `signatures_state_path`: optional path to a state file where the Gemini
  `thought_signature` cache is persisted periodically and restored at startup,
  so tool-call signature repair survives restarts. Unset disables persistence.
- `long_limit_min_secs` (default 600): a rate-limit window whose period
  exceeds this (seconds) is treated as "long" (e.g. RPD/day or monthly). When
  every deployment is blocked and at least one blocker is a long window, the
  dynamic sleep is probe-capped instead of trusting the far-future projected
  clear: the proxy wakes after `probe_interval_secs`, sends a probe request to
  the earliest-clearing long-blocked deployment, and if the provider accepts
  it, clears the local long window so the model is usable again. A 429 from
  the probe falls through the normal cooldown/reselect path.
- `probe_interval_secs` (default 300): cap (seconds) on a single wait caused
  by a long-window block; the deployment is re-evaluated (probed) after each
  interval.
- `shutdown_grace_secs` (default 5): seconds between the first shutdown signal
  (Ctrl+C/SIGTERM) and aborting in-flight SSE upstream streams, so a single
  Ctrl+C drains within a bounded time instead of waiting for providers to
  finish streaming. A second signal still exits immediately. Startup-only.
- `capture_full_stream` (default false): when true, tee the entire upstream
  SSE stream into memory (bounded by `capture_stream_cap_bytes`) and log it at
  DEBUG as `stream full capture`, for debugging. When false, only the capped
  tail is kept for usage/signature recovery. Hot-reloaded.
- `capture_stream_cap_bytes` (default 8388608 / 8 MiB): cap (bytes) on the
  full-stream capture buffer; further bytes are dropped and the capture is
  logged with `capture_truncated = true`.
- `sample_every_n` (default 0): optional: sample every Nth request for
  detailed logging. 0 disables. Takes precedence over `sample_rate`.
- `sample_rate` (default 0.0): optional: sample requests with this probability
  (0.0–1.0). 0.0 disables.
- `normalize_finish_reason` (default true): normalize Gemini SSE finish_reason
  "stop" to "tool_calls" when the stream carried tool calls (OpenAI semantics).
- `treat_content_filter_as_terminal` (default true): treat upstream
  content-filter refusals as terminal (immediate 400) instead of retrying.
- `enable_tool_steering` (default true): master switch for tool steering,
  relay-failed exclusion, and thought-signature re-injection.
- `strict_request_validation` (default true): when true, unknown/invalid
  optional request fields return 400; when false they are ignored (required
  fields — `model`, `messages`, roles — are always validated).
- `otel_exporter_otlp_endpoint`: optional OTLP endpoint (e.g.
  `http://localhost:4318`) that enables OpenTelemetry tracing of request flows
  (chat-completion handling, model selection, upstream calls, SSE lifecycle).
  Unset disables OTel export. Startup-only. Uses the OTLP/HTTP binary protocol.
  Independent of OTel, `GET /metrics` (Prometheus text) is always available,
  gated by `admin_token`.
- `compaction_summarize_instruction`: custom instruction prompt used by
  compactors when summarizing oversized histories.
- `tool_elision_placeholder`: placeholder text replacing elided tool results
  in summarization chunks.
- `compact_tool_payloads` (default false): when true, tool result payloads
  are sent to compactors as user text (flattened) so the compactor summarizes
  them, instead of being elided to `tool_elision_placeholder`. Opt-in:
  payloads can be large and must be accepted by the downstream compactor.
- `inject_active_skill_instructions` (default true): inject active-skill
  instructions as a `[Skills]` system message in agent mode. Sampling is deterministic (hash of the request
  counter), not random, so it reproduces for the same counter and needs no
  entropy source.
- `admin_token`: optional bearer token protecting `GET /v1/admin/status`,
  `GET /v1/admin/signatures`, and `GET /metrics` (`Authorization: Bearer
<token>`). When unset, the admin and metrics endpoints are disabled (404).
  The status endpoint reports per deployment: current window usage (used/max
  per limit, seconds until clear), cooldown-until, relay-failed status,
  spacing, and cumulative requests/tokens served since start. The signatures
  endpoint reports cache size, capacity, and up to five most-recent keys
  masked (`****…abcd`), never signature contents. `/metrics` serves
  always-on Prometheus text: process counters (chat requests, in-flight
  gauge, upstream responses by status class, 429s, rate-limit blocks,
  compaction triggers, tokens served, upstream TTFB histogram) plus
  per-deployment request/token totals.
- `extra_fonts` (default empty): extra font files (absolute or relative paths)
  loaded by the `lithe-ui` chat window as fallback fonts after the built-in
  system Noto fonts, so non-Latin scripts (CJK, Arabic, Cyrillic, …) render
  with glyphs instead of placeholder boxes. Missing files are skipped. The
  UI itself loads the system Noto fonts automatically; configure this only to
  add fonts not already present on the system.
- `font_dir` (default unset): a directory the `lithe-ui` chat window scans
  (recursively) for font files and uses as fallback candidates instead of the
  built-in system Noto paths. Files are loaded in sorted path order for
  deterministic fallback. Unset uses the built-in candidates; when the
  directory holds no font files, the built-in candidates are used as well.

## Native UI

`lithe-ui` is a minimal, fast, native chat UI that embeds the proxy in-process
(no HTTP hop). It reuses all existing `config.json` settings (rate limits,
cooldowns, compaction, quota groups) and targets Linux.

```bash
cargo run --release --bin lithe-ui -- config.json
```

It supports streaming, model selection (including mix-mode routing), and
file-backed chat history.

### UI self-testing

The UI is exercised without a display by `egui_kittest` harness tests that
run the real `ui_body` (same code path as the running app) against an
in-process mock upstream. They can query widgets, simulate clicks/typing,
and assert geometry, so UI regressions are caught by `cargo test --bin
lithe-ui` (Phase 74.8).

- Unit/harness tests: `tests/unit/ui/` and `tests/unit/ui_smoke/` (included
  into the binary's test module).
- Snapshot baselines: `tests/snapshots/*.png` are machine-specific (fonts).
  When a change legitimately alters rendering, regenerate only the
  deterministic subset and verify it in the same commit:

  ```bash
  UPDATE_SNAPSHOTS=1 cargo test --bin lithe-ui snapshot_
  cargo test --bin lithe-ui
  ```

  Do not run a full-suite regeneration; render order makes it
  non-deterministic.

## Agent mode

A Mode selector (top toolbar) switches between **Chat** and **Agent**. In
Agent mode, a user prompt runs an autonomous tool-calling loop over the same
in-process proxy pipeline: the model calls tools whose results are fed back
until it answers or the iteration cap is reached. The toolset covers file
read/write, command execution, workspace git-status/search, MCP servers, and
skills. Tool paths are anchored to the working directory the UI was launched
from; absolute paths and `..` traversal are rejected. Stop aborts the loop.

The per-turn iteration cap is configurable via `max_agent_iterations`
(default 10); see the config reference above.

## Shutdown

First Ctrl+C (or SIGTERM) stops accepting new requests, drains in-flight
requests, and flushes persisted state. A second Ctrl+C forces an immediate
exit, bypassing anything still blocked.

## Verify

```bash
cargo test
cargo clippy --all-targets
cargo fmt --check
```

Works with any OpenAI-compatible upstream.

## Design notes

- Single optional bearer token for the admin endpoints; the chat proxy itself
  is unauthenticated. No database.
- Token accounting is approximate when an upstream omits `usage`; the estimate is
  conservative and charged to the window after the response completes.
- Each rate limit has its own sliding window; a deployment is available only when
  all of its limits have headroom. The dynamic sleep waits for the worst-case
  (latest) limit to clear.
- The request holds while sleeping; concurrent requests each wait for their own
  earliest slot.
- Out of scope: in-call retries on upstream 5xx. Per-key rate limiting is
  covered by provider quota groups (Phase 37): a deployment's `quota_group`
  shares request/token windows across all deployments in the group.
  Streaming client-disconnect cancellation hooks and the admin/status API are
  implemented (Phases 30 and 24).
