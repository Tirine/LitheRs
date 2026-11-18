# NEXT_STEPS — LitheRs (Rust LLM proxy)

Status as of the current session. Check boxes as they are cleared.

**Status:** Phases 1–44 complete. Last full-gate verification: 144 lib tests +
53 integration tests pass; `cargo fmt` and clippy `-D warnings` clean; release
build OK.

**Next up:** Backlog items in Remaining / next ideas (4xx churn, summarize-tools
flag, threshold basis discussion, per-key auth, Prometheus, boot gate).

## Phase 1 — Scaffolding & config
- [x] `cargo init` at repo root; `.gitignore` for `target/`
- [x] Add dependencies (tokio, axum, reqwest, serde, serde_json, futures,
      tokio-stream, tracing, tracing-subscriber, anyhow)
- [x] Config types (serde) + load/validate from JSON (at least one upstream)
- [x] Logging setup + `GET /healthz` skeleton

## Phase 2 — Rate limiter core
- [x] Sliding-window RPM/TPM limiter per model
- [x] Unit tests: window sliding, pruning, capacity checks, blocked-until

## Phase 3 — Selection/cycling
- [x] Model registry + select least-loaded among limited; unlimited fallback tier
- [x] Earliest-reset computation when no capacity
- [x] Unit tests: priority, fallback, tie-break, blocked result

## Phase 4 — Non-streaming forwarding
- [x] `POST /v1/chat/completions` (non-streaming): select, forward, map response,
      charge usage
- [x] Dynamic sleep + retry loop when all models blocked (bounded by
      `max_wait_secs`, then 429)
- [x] Integration tests with an in-process mock upstream
- [x] Live smoke test against mock upstreams (cycling + fallback + dynamic sleep)

## Phase 5 — Streaming (SSE)
- [x] `stream: true` passthrough, chunked forwarding
- [x] Usage recovery from final SSE chunk for TPM accounting
- [x] Error mapping; client-disconnect cancels upstream stream
- [x] Integration test for SSE passthrough

## Phase 6 — Endpoints & hardening
- [x] `GET /v1/models`
- [x] OpenAI-compatible error JSON; graceful shutdown (ctrl-C / SIGTERM)
- [x] README
- [x] `NEXT_STEPS.md` (this file) with checkbox task list
- [x] rustfmt (nightly) clean; clippy clean; full test suite green

## Phase 7 — Configurable per-period rate limits (RPT/TPT)
- [x] Refactor RPM/TPM into generic `{value, time}` rate limits (RPT = requests
      per time, TPT = tokens per time)
- [x] Each limit gets its own sliding window; availability requires all limits to
      have headroom
- [x] Keep `rpm_limit`/`tpm_limit` as 60.0s convenience fields
- [x] Add `rpd_limit`/`tpd_limit` (86400.0s per-day) fields
- [x] Add arbitrary `request_limits`/`token_limits` arrays
- [x] Unit tests for RPD (24h) windows and combined limits (worst-case retry)
- [x] Update config.example.json, README, and integration tests to the new schema
- [x] Restructure `models` to endpoint entries each carrying `upstream_models`
      (per-model id + limits); routing pools form on the inner model id

## Phase 8 — Mix mode (`model: "any"`)
- [x] `Router::select_any`: cycle across all deployments of all models using the
      same least-loaded + round-robin selection, unlimited fallback, and
      blocked/retry logic
- [x] `chat_completions` treats missing or `"any"` model as mix mode
- [x] Unit tests (any-mode cycling, unlimited fallback) and integration tests
      (any-mode cycling across models, fallback)
- [x] Test: limited model preferred for its full allowance, then unlimited until
      the window clears, then limited preferred again
- [x] README documents mix mode; config unchanged (client sends `"any"`)

## Phase 9 — Tool-calling routing & thought_signature relay
- [x] Per-model `tool_calling` flag (default true); Gemini flagged false
- [x] Relay: capture Gemini `thought_signature`s (streaming + non-streaming)
      keyed by tool-call id; re-inject into echoed function calls
- [x] Refined steering: Gemini stays eligible for tool requests; divert to
      tool-capable backends only when an echoed call lacks a stored/inline
      signature (i.e. the relay cannot repair it)
- [x] Unit + integration tests (fresh tool request -> Gemini; echo with stored
      signature -> Gemini + injection; missing signature -> capable backend)
- [x] Signature injected at both tool-call item and `function` level (Gemini's
      OpenAI wrapper field path not fully documented); live re-verification
      pending daily-quota reset (~12h)
- [x] Docs updated; config.json flags Gemini models; removed deprecated
      `gemini-2.5-flash-lite` (404 "no longer available")
- [x] Re-verify live Gemini tool echo once free-tier quota resets — verified in
      Phase 17 (2026-11-13 00:02 live log: 10/10 tool-calling requests 200,
      no signature-related 400s)

## Phase 10 — Failure logging
- [x] Warn logs: upstream connection failure, non-success upstream status
      (streaming and non-streaming, with status + error message), and the
      all-models-blocked wait deadline (429)

## Phase 11 — Observability logs
- [x] Per-request correlation id attached to every log line via a `request`
      tracing span
- [x] Routing decision logs: selected deployment + reason
      (`headroom` / `unlimited_fallback`) and mode (`pool` / `mix`)
- [x] Rate-limit hit detail: per-deployment `used/max over window (clears in
      Ns)` at the moment a limit is hit
- [x] Sleep path: `all models blocked; sleeping` duration, wake + re-select,
      and deadline expiry (429)
- [x] Upstream round-trip: status, TTFB, total latency, body size, tokens, and
      `token_source` (`usage` vs `estimate`) for non-streaming requests
- [x] Stream completion: total latency, tokens, `token_source`, and captured
      thought-signature count
- [x] Tool-capability steering flags (`has_tool_calls`,
      `missing_echo_signatures`) and relay injection/capture counts
- [x] Verified live against a local mock upstream: limited→unlimited fallback
      and sleep→429 paths log correctly

## Phase 12 — Relay-failure exclusion decay
- [x] Currently a relay-failed deployment is excluded from tool-capable steering
      for the process lifetime; make the exclusion decay after a configurable
      `relay_failed_ttl_secs` (default e.g. 300s) so a Gemini that recovers
      is tried again without a restart
- [x] Store the failure timestamp per relay-failed deployment; check lazily on
      selection and treat it as eligible again once the TTL has elapsed
- [x] Add the config field + default; update config.example.json and README
- [x] Unit test: mark failed → excluded → TTL elapses → eligible again
- [x] Integration test: tool-400 marks relay-failed, next request skips it,
      then after TTL it is selected again

## Phase 13 — Per-model thought levels
- [x] Add a per-model `reasoning_effort` config field
      (`upstream_models[*].reasoning_effort`: `minimal` | `low` | `medium` |
      `high` | `xhigh` | unset) with validation
- [x] Inject `reasoning_effort` into the upstream chat-completions body when
      set; leave the body untouched when unset
- [x] Define precedence when the client request already carries a thinking
      parameter vs. the per-model config value
      (client wins: `thinkingConfig` / `reasoning_effort` /
      `internal_reasoning` suppress injection; injected as OpenAI-standard
      `reasoning_effort`; drop-on-failure: a 400/422 from the upstream retries
      once without the injected parameter)
- [x] Live-test each model's reasoning effort once free-tier quota resets:
      verify the parameter is accepted, changes behavior, and causes no `400`
      (2026-11-13 00:02 live log, old shape): the original `thinkingConfig`
      shape was rejected by every Gemini model via the OpenAI-compat endpoint
      with 400 "Unknown name thinkingConfig: Cannot find field" (3.1-lite ×1,
      3.5-lite ×3, 4-hydrogen ×2, 3.8 ×1, 3.6 ×1); drop-on-failure retry
      recovered all. Docs show Gemini's OpenAI-compat endpoint wants
      `reasoning_effort` instead (maps to native thinking_level), so the
      implementation and config were switched to that.
      (2026-11-13 00:08 live log, new shape): **verified** — 35 injections of
      `reasoning_effort` upstream (16× high, 20× medium, seen in the bodies),
      across mercury-3, gemini-4-hydrogen, 3.8, 3.6, 3.5-lite, 3.1-lite.
      Zero `400`s, zero injected-request failures (drop-on-failure never
      triggered), 24/24 completed requests 200; remaining WARNs were quota
      429/503, all recovered.)
- [x] Decide whether the effort control is Gemini-specific or should be sent to
      any backend that accepts it
      (sent to all backends; upstreams that reject it get the drop-on-failure
      retry)

## Phase 14 — Upstream-error fallback
- [x] On upstream `429` / `404` / `5xx` / connection failure (and `400` when
      the request carries tool calls), cooldown the deployment
      (`upstream_cooldown_secs`, default 30) and re-select another deployment
      until success or the wait deadline
- [x] Cooldown state lives in the router; cooled-down deployments are skipped
      by both `select` and `select_any`
- [x] Streaming errors now log the upstream error body (message + size)
- [x] Tests: router cooldown-skip unit test; integration test proving 429 →
      fallback → healthy deployment, plus cooldown persistence across requests
- [x] Verified live with a flaky mock: 429 → cooldown → re-selected unlimited
      → 200; second request skips the cooled-down deployment

## Phase 15 — Sticky relay-failure exclusion
- [x] A `400` on a tool request marks that deployment relay-failed
      (`Router::mark_relay_failed`); it is then excluded from tool-capable
      steering for the process lifetime, so unrepairable echoes stop being
      retried against it (no more 30s oscillation)
- [x] Streaming and non-streaming upstream errors now log the raw first 160
      bytes of the error body (`raw_snippet`) in addition to the parsed message
- [x] Tests: router unit for sticky exclusion; integration test proving a tool
      echo hits the failing deployment once, then always the healthy one
- [x] Verified live with a tool-400 mock: first echo gets 400 → fallback; next
      echoes skip it entirely (`capable=1`)

## Phase 16 — Inter-call spacing (load balancing)
- [x] Add per-model `spacing_ratio` config: sleep between calls as a fraction of
      the model's tightest request-limit period (e.g. rpm 10 → 6s period; ratio
      0.5 → 3s per call); unset/0 disables; validated finite and non-negative
- [x] Compute the spacing at deployment build time (`Deployment::spacing`) from
      request limits only; token-only limits yield no spacing
- [x] `acquire_model` sleeps the spacing after selecting a deployment (pool and
      mix modes), with a debug log
- [x] Tests: router unit for period derivation (single limit, min period wins,
      token-only, None/0); integration test asserting a 200ms spacing is
      observable in the round-trip
- [x] config.example.json + README updated

## Phase 17 — Tool-calling repair (function-name match + fallback signature)
- [x] Research Google's thought-signature contract: Gemini 3/4 requires a
      `thought_signature` on the first functionCall part of each step in the
      current turn; validation walks back to the most recent User text message,
      so echoed tool calls must carry the signature back
- [x] Root cause confirmed from logs: the client rewrites call ids
      (`default_api:bash` vs Gemini's `call_...`), so id-keyed cache lookups
      miss and Gemini 400s on echoes; commonly, unrepairable echoes got steered
      away or retried pointlessly
- [x] Store captured signatures keyed by **function name** (in addition to call
      id) so echoed calls with rewritten ids can still be repaired
- [x] Inject stored signatures by id first, then by function name
- [x] When no stored signature exists, inject a fallback `thought_signature`
      (configurable per model; unset uses Google's documented
      `skip_thought_signature_validator`, `""` disables) so Gemini never 400s
      on missing signatures
- [x] Steering now diverts tool requests away from Gemini only when a deployed
      fallback signature exists AND the echo is missing a stored/inline
      signature (i.e. genuinely unrepairable)
- [x] Unit tests: function-name matching, fallback injection, no-overwrite of
      existing signatures, no-fallback leaves unknown calls untouched
- [x] Integration test: a Gemini-like upstream that 400s without a signature
      accepts an echo after fallback injection
- [x] **Fixes from 2026-11-12 live log analysis (first round):**
      - `call_has_usable_signature` no longer trusts client-supplied inline
        `thought_signature` values (minted by the client's own tool, not
        Gemini) — only signatures the relay itself captured count as usable
      - `inject_thought_signatures` now always overwrites any existing inline
        signature with the stored (id or function-name match) or fallback
        value, instead of skipping calls that already carry a signature
      - This explains the remaining live 400s: requests like `6af6119c-8`
        showed `missing_echo_signatures=true` yet `fallback_injected=0` because
        the client's junk inline signatures were being trusted; Gemini then
        rejected the first such call (e.g. position 5 / position 104)
- [x] **Fixes from 2026-11-12 live log analysis (second round):**
      - A stored-signature replay still 400'd ("missing at position 3 / 104")
        even after the overwrite-always change
      - Added a debug dump of the full upstream tool-request body
        (`upstream tool request body`) so the exact request shape is visible
        on the next debug run
      - **Hypothesis:** the client also expresses tool calls as `content`
        array parts typed `function_call`, which the old code never patched or
        detected (position 3 / 104 counts those parts). Injection and
        `missing_echo_signatures` / `has_tool_calls` now cover both the legacy
        `tool_calls` array and `content` function_call parts
      - Signatures are now written in three places to cover whichever mapping
        the OpenAI-compat gateway reads: `tool_calls[i].thought_signature`,
        `tool_calls[i].function.thought_signature`, and
        `tool_calls[i].extra_content.google.thought_signature` (the nesting
        Gemini itself uses in responses)
- [x] Live re-verification against real Gemini once free-tier quota resets
      (user-run): echo flow, rewritten-id calls, content-part function calls,
      and parallel calls (the second-round changes above should be verified as
      the fix)
      (2026-11-13 00:02 live log, new binary: 10 tool-calling requests with
      missing echo signatures → fallback thought-signatures injected →
      forwarded to live Gemini (4-hydrogen, 3.8, 3.5-lite, 3.1-lite) and
      mercury; 10/10 completed 200 with tool_calls in responses; 0 ERROR; the
      only upstream failures were quota 429s, recovered by cooldown+reselect.
      No signature-related 400s. Verified.)

## Phase 18 — Response logging (full at DEBUG, summary at INFO)
- [x] Non-streaming: INFO `upstream response summary` (status, total_ms, tokens,
      finish_reason, tool_calls); DEBUG `upstream full response` (entire JSON
      body)
- [x] Streaming: INFO `stream response summary` (total_ms, tokens,
      token_source, captured sigs); DEBUG `stream response SSE tail` (captured
      SSE buffer, capped at 256 KiB)
- [x] Level-gating is inherent: INFO lines always show; DEBUG lines only when
      `RUST_LOG` includes `lithe_proxy=debug`

## Phase 19 — Fixed inter-call sleep (per-model)
- [x] Add per-model `sleep_between_calls_secs` config: a constant sleep between
      calls to that model, independent of any rate limit. Unlike
      `spacing_ratio` it applies even when the model has no RPM/TPM limits
      (e.g. mercury-3, where the user wants pacing without adding a limit)
- [x] Validate finite non-negative; unset/0 disables
- [x] Wire into `Deployment` alongside `spacing` (`spacing_ratio`-derived);
      when both are set, apply the larger of the two, otherwise whichever is
      configured
- [x] `acquire_model` sleeps the effective spacing after selection (debug log),
      same as today's `spacing_ratio` path
- [x] Tests: unit for derivation/precedence (fixed only, ratio only, both);
      integration test asserting a 200ms fixed sleep is observable on an
      unlimited deployment with no limits
- [x] config.example.json + README updated

## Phase 20 — Rate-limit state persistence across restarts
- [x] Today a restart resets all sliding windows, so the proxy can exceed an
      upstream limit immediately after restart. Persist per-deployment window
      state (start + tokens/requests consumed) on a short interval
- [x] On start, restore windows whose start is still inside the window period
      (discard stale ones)
- [x] Test: write window, simulate restart, verify the limiter still blocks
      until the original clear time

Notes on the implementation:
- Events now carry epoch-millis timestamps internally (the public limiter API
  still speaks `Instant`); a single process clock frame anchors conversions, so
  windows persist exactly across restarts regardless of uptime — including
  daily RPD windows.
- `limits_state_path` (optional) enables persistence; `limits_persist_interval_secs`
  (default 5) controls write cadence. Final state is flushed on graceful shutdown.
- Persisted snapshots are restored at startup before serving; stale events
  (older than the window) are discarded by the limiter's restore logic.

## Phase 21 — Thought-signature cache persistence
- [x] Currently signatures live only in memory, so a restart loses them and
      Gemini tool echoes 400 until re-captured. Persist the cache (e.g. append
      to `signature_cache.json` after capture, load at startup, bounded
      4096-entry LRU instead of clear-all)
- [x] Upsert on capture; never write fallback/dummy values
- [x] Combined with Phase 12 (relay-failure decay): a restart should not
      resurrect a permanently relay-failed deployment
- [x] Test: capture → state file written; new process loads it and repairs an
      echo without a live Gemini call

Notes on the implementation:
- New `src/sigcache.rs`: bounded LRU `SignatureCache` (default 4096 entries),
  `Deref`/`DerefMut` to the underlying map so read call sites stayed
  unchanged; re-inserting a key refreshes recency; the oldest entry is evicted
  at capacity.
- `src/persist.rs` gained `write_signatures`/`load_signatures`/`spawn_signature_writer`
  (atomic temp-file + rename, same shape as limiter persistence).
- `src/main.rs` restores the cache from `signatures_state_path` (if set) at
  startup, spawns a periodic writer on the same interval as limiter state, and
  flushes on graceful shutdown. Config field: `signatures_state_path`.
- Unit tests cover eviction-at-capacity, recency refresh, and snapshot/restore
  roundtrip (including the capacity bound on restore); an integration test
  roundtrips a cache through disk.

## Phase 22 — OpenAI-compat request validation
- [x] Validate inbound `/v1/chat/completions` bodies before proxying: `model`
      string, `messages` array non-empty, per-message `role` allowed, `stream`
      bool, `tools` array shapes
- [x] Return OpenAI-style `400` with a `code`/`message`/`type` payload instead
      of forwarding malformed bodies to an upstream
- [x] Tests for each rejected shape; existing happy-path tests unchanged

Notes on the implementation:
- `validate_chat_request` in `src/proxy/validate.rs` runs before routing. It checks:
  `model` non-empty string; `messages` non-empty array with allowed roles
  (`system`/`user`/`assistant`/`tool`/`developer`) and string/array/null
  content; `stream` boolean; `tools` array of `function` objects with a
  non-empty `function.name`; `tool_choice` (`auto`/`none`/`required` or a
  function object); numeric types for `max_tokens`, `max_completion_tokens`,
  `n`, `seed`, `temperature`, `top_p`, penalties; `stop` string/array; and
  `response_format`/`stream_options` objects. Values are otherwise forwarded
  unaltered.
- Invalid bodies return `400` with an OpenAI-style
  `error.message/type=invalid_request_error/param/code` payload (previously
  malformed bodies were forwarded upstream).
- Tests: unit coverage for accepted + rejected shapes (validation unit tests),
  plus an integration test asserting `400` + `invalid_request_error` and that
  valid bodies still route.

## Phase 23 — Hot-reload config (no restart)
- [x] Watch the config file by mtime (poll every 2s; no new crate) and
      re-parse on change
- [x] `Router::from_config` rebuilds pools/limiters from the new config
      (add/remove deployments, update limits, spacing, fallback signature,
      tool_calling, reasoning effort); rate-limit windows are carried over by
      deployment key (`limiter_snapshot` → `restore_limiter_snapshots`)
- [x] The active router lives behind `Arc<RwLock<Arc<Router>>>` and is swapped
      atomically; each request clones the router Arc once at start, so
      in-flight requests are never dropped. The limiter persist writer reads
      the current router each tick
- [x] Reload result logged (`models=N`); a failed parse logs an error and the
      previous router keeps serving
- [x] Integration test `hot_reload_adds_model_and_rejects_invalid_config`
      (new model appears without restart; invalid edit keeps old config
      serving); verified live: rewrote config at runtime, `/v1/models` gained
      the new model, invalid JSON kept the previous set

### Completed (Phase 23 verification)
- 67 lib tests + 24 integration tests pass; `cargo fmt` + clippy clean;
  release build OK
- Live smoke: started release binary on a temp config, rewrote the file to add
  a model → `config reloaded; swapped active router models=3` and the model
  appeared; broke the file → `config reload rejected; keeping previous config`
  and models unchanged. README documents the reload behavior
- Note: at this point top-level settings (`max_wait_secs`, cooldowns) were
  startup-only; only the model router was hot-swappable. Phase 33 later made
  them hot-reloaded (see its Completed block).

## Phase 24 — Admin/status endpoint
- [x] `GET /v1/admin/status`: per-deployment current window usage
      (used/max per limit, seconds until clear), cooldown-until, relay-failed
      status, spacing config, latest request count / tokens
- [x] `GET /v1/admin/signatures`: thought-signature cache size + recent
      captures (debug aid; no signature contents or masked)
- [x] Require an admin token (config `admin_token`), return 401 without it
- [x] Tests: status reflects a recorded request + limit usage; 401 without
      token

### Completed (Phase 24 verification)
- New config field `admin_token` (`Option<String>`); when unset the admin
  endpoints return 404 (disabled). Auth checks `Authorization: Bearer <token>`
- `Deployment` gains cumulative `requests_served` / `tokens_served` atomic
  counters (bumped in `select`/`select_any`/`record_tokens`)
- Limiter exposes `WindowStatus` (pub) + `window_summary`; Deployment wrapper
  `window_summary`; Router accessors `deployments`, `cooldown_until`,
  `relay_failed_until` (TTL-aware)
- Status payload per deployment: key, model, upstream, base_url, unlimited,
  tool_calling, spacing_secs, reasoning_effort, requests/tokens_served,
  limits_requests/limits_tokens, cooldown_until_secs, relay_failed_until_secs,
  windows[] (kind/used/max/period_secs/clears_in_secs)
- Signatures payload: size, capacity, up to 5 most-recent masked keys
  (`****…abcd`)
- 67 lib tests + 27 integration tests pass (3 new admin tests); clippy
  `-D warnings` clean; release build OK

## Phase 25 — Exponential backoff for repeated upstream failures
- [x] Track consecutive failures per deployment (`router::failures`) and scale
      the cooldown by `upstream_backoff_factor` (default 2.0, configurable;
      ≤ 1.0 disables escalation), capped at `max_wait_secs`; `record_success`
      resets on a successful response. First failure stays at the configured
      base
- [x] When every deployment is in cooldown, `select`/`select_any` block until
      the earliest cooldown end (`earliest_cooldown_end`) instead of a fixed
      1s backoff, so escalating cooldowns actually space retries
- [x] Upstream-stated reset (Phase 27) still composes: the larger of the
      escalated base and the parsed reset wins, never exceeding the cap
- [x] Unit tests: `backoff_escalates_caps_and_resets_on_success`,
      `earliest_cooldown_end_uses_min_across_pool`; integration test
      `exponential_backoff_spaces_retries_and_recovers` (flaky 429 upstream:
      attempts land at ~0s/1s/3s, then success)

### Completed (Phase 25 verification)
- 67 lib tests + 23 integration tests pass; `cargo fmt` and clippy clean;
  release build OK
- `config.example.json` / `config.json` / `README.md` document
  `upstream_cooldown_secs` + `upstream_backoff_factor`

## Phase 26 — Optional full-stream capture (beyond the capped tail)
- [x] Add a per-model or global `capture_full_stream: bool` config that tees
      the entire upstream SSE into memory (or to a file) for debugging; when
      off, keep the current capped tail
- [x] Guard memory: abort capture if the stream exceeds a configurable cap
      (default e.g. 8 MiB)
- [x] Test: with capture on, the full text is available to the response logs;
      with it off, only the tail

### Completed (Phase 26 verification)
- Global `capture_full_stream: bool` + `capture_stream_cap_bytes: usize`
  (default 8 MiB) config fields; at the time startup-only (not hot-reloaded;
  Phase 33 later made them hot-reloaded)
- `push_capped_tail` / `push_full_capture` buffer helpers (bounded, truncation
  flag); `stream_response` tees full stream when enabled and logs
  `stream full capture` at DEBUG (capture_len / capture_truncated / capture)
- 70 lib tests (incl. 2 new capture helper tests) + 27 integration tests pass;
  `cargo fmt` and clippy (-D warnings) clean; release build OK
- `config.example.json` / `README.md` document the two new fields

## Phase 27 — Honor upstream rate-limit durations (parse "how long the limit lasts" and act on it)
- [x] Parse the upstream's stated limit duration from 429/503 responses:
      the `Retry-After` header (integer/fractional seconds or HTTP-date) and
      provider reset fields (`x-ratelimit-reset`, `ratelimit-reset`,
      `x-ratelimit-reset-seconds` epoch headers; `retry_after`/`reset`/
      `retryAfter` numeric body fields). Gemini's free-tier quota prose (no
      structured field) is not parsed
- [x] Use the parsed duration as that deployment's cooldown instead of the
      fixed `upstream_cooldown_secs`: floor at the configured base, cap at
      `max_wait_secs`; the warn log emits `source = retry-after | header-reset
      | body-reset | fallback`
- [x] Fall back to `upstream_cooldown_secs` when nothing parseable is present.
      Composing with Phase 25 exponential backoff is pending Phase 25 (use the
      larger of the two, never exceeding the cap)
- [x] Unit tests: `limit_reset_time_*` (integer/fractional seconds, HTTP-date,
      epoch header, body field, malformed → `None`) and `cooldown_until_*`
      (floor/cap). A 90s end-to-end re-selection wait is impractical; the wait
      math is covered at unit level (integration timing is racy on the
      max_wait window)

## Phase 28 — Probe-cap long-window blocks (re-check every N minutes instead of trusting a far-future clear)
- [x] Add configurable fields: `long_limit_min_secs` (default 600: a
      `RateLimit` with `time` above this is "long"; e.g. RPD/day, monthly) and
      `probe_interval_secs` (default 300): the cap applied to a single wait
      caused by a long-window block
- [x] Limiter: `scan`/`availability` report whether the blocking window is a
      long-period one (`Availability::BlockedUntil { retry_at, long }`); added
      `clear_long_windows(threshold)` to drop events of windows with period >
      threshold
- [x] Router: `select`/`select_any` propagate the long flag in
      `RouteError::Blocked { retry_at, probe }`; short-window blocks keep exact
      earliest-clear behavior
- [x] Proxy `acquire_model`: when `probe` is set, cap `sleep_for` at
      `probe_interval_secs` (still respecting the `max_wait_secs` deadline) and
      re-evaluate after each sleep; after a capped wait it sends a probe to the
      earliest-clearing long-blocked deployment (`router::probe_candidate`). A
      successful probe clears the long window (`Deployment::clear_long_limits`);
      a 429 falls through the normal cooldown/reselect path
- [x] Unit tests: `block_reports_long_flag_for_windows_above_threshold`,
      `clear_long_windows_drops_only_long_windows`, and router
      `blocked_reports_probe_when_long_window_blocks`
- [x] Integration test `long_limit_block_is_probe_capped_and_recovers_on_success`:
      fill a 86400s window, assert the wait is probe-capped (≤ probe interval),
      the probe succeeds, and an immediate follow-up request no longer blocks

### Completed (Phase 27 + 28 verification)
- 65 lib tests + 22 integration tests pass; `cargo fmt` and
  `cargo clippy --all-targets -- -D warnings` clean; release build OK
- Smoke-run the release binary against the live `config.json` (JSONC): config
  loaded, listening, graceful SIGINT shutdown — new `long_limit_min_secs` /
  `probe_interval_secs` fields parse fine. `config.example.json` / `README.md`
  updated

## Phase 29 — Optional non-blocking 429 + Retry-After mode
- [x] Add optional config `non_blocking_429: bool` (default false). When
      false, current behavior unchanged: blocked requests wait (dynamically
      slept) until the earliest projected clear or `max_wait_secs`
- [x] When true, `acquire_model`'s `RouteError::Blocked { retry_at, .. }`
      arm returns 429 immediately instead of sleeping, with
      `Retry-After: <seconds>` = `retry_at - now` (capped at
      `max_wait_secs`); probe-capped long-window blocks return the probe
      interval. A deployment available now still proceeds normally
- [x] Also emit `Retry-After` on the existing deadline-expiry 429 path
      (currently sets no header)
- [x] Document key `non_blocking_429` in `config.example.json` / `README.md`
- [x] Unit tests: `error_response_with_retry` header set/ceiled/absent;
      `blocked_sleep` short window unchanged, probe-capped long window,
      non-probe cap, past retry_at → zero
- [x] Integration test: fill all limits, assert immediate 429 with header,
      no wait

### Completed (Phase 29 verification)
- 71 lib tests (incl. 5 new unit tests) + 28 integration tests pass; `cargo
  fmt` and clippy (-D warnings) clean; release build OK
- `config.example.json` / `README.md` document `non_blocking_429` (top-level
  settings + Dynamic sleep bullet) with `Retry-After` semantics

## Phase 30 — SSE client-disconnect cancellation (prompt upstream abort)
- [x] Detect client-gone in `stream_response` and drop the upstream
      `bytes_stream` future immediately (not at scope end), closing the
      upstream connection promptly. The forwarder selects on a watch that the
      SSE body stream flips on drop, so cancellation works even while the
      upstream is idle between chunks; `tx.send` failure is the fallback.
- [x] Run the upstream request as its own forwarder task tracked by an abort
      handle (`InflightSseRegistry`); client-gone is signalled through the
      watch so the provider sees a closed connection even while local
      parse/log work runs.
- [x] Graceful shutdown: when the shutdown signal arrives, in-flight SSE
      upstream forwarders are aborted after `shutdown_grace_secs`
      (default 5), so a single Ctrl+C drains within a bounded time instead of
      relying on the second-signal force exit.
- [x] Test: `client_disconnect_closes_upstream_stream_promptly` integration
      test verifies a client drop mid-stream closes the upstream connection
      promptly (mock observes server-side body drop). Unit tests cover the
      registry (register/unregister/abort) and the grace-period abort of an
      idle forwarder. Shutdown wiring itself is exercised manually (signal →
      grace → abort), not via an in-process signal test.

### Completed (Phase 30)
- Rewrote the `stream_response` forwarder loop with `tokio::select!` on the
  client-gone watch and the upstream stream; dropped stream closed on either
  the watch firing or a failed `tx.send` (idle-upstream case covered).
- Added `InflightSseRegistry` (register/unregister/abort_all) on `AppState`;
  each SSE forwarder registers its abort handle and unregisters on completion.
- Added top-level `shutdown_grace_secs` config (default 5); `shutdown_signal`
  now aborts in-flight SSE forwarders after the grace period, second signal
  still force-exits.
- Verification: fmt clean, clippy -D warnings clean, 80 lib + 29 integration
  tests pass, release build OK.

## Phase 31 — Request/response sampling hook
- [x] Add optional config `sample_every_n: u32` (default 0 = off) or
      `sample_rate: f64`; deterministic counter-based sampling (no entropy)
- [x] When a request is sampled, log a truncated transcript (reuse
      `push_capped_tail`, e.g. 4–8 KiB) plus a hash of the full request body
      and response, at DEBUG; non-sampled requests keep normal summaries
- [x] Document in `config.example.json` / `README.md`
- [x] Unit tests: counter modulo sampling; sampled vs non-sampled log shape;
      hash present; cap/truncation honored

### Completed — Phase 31 (request/response sampling hook)
- Deterministic, entropy-free sampling: `should_sample` uses
  `sample_every_n` (counter modulo, takes precedence) or a `DefaultHasher`
  draw over the request counter compared to `sample_rate`; no `rand`
  dependency introduced
- Sampled requests log a truncated transcript via `push_capped_tail`
  (`SAMPLE_TRANSCRIPT_CAP` = 8 KiB) plus an FNV-free `DefaultHasher` digest of
  the full request body and canonical response payload at DEBUG; non-sampled
  requests keep normal summaries
- Streaming responses prefer the full `capture_full_stream` capture when
  enabled, else the capped SSE tail; the `sampled` flag threads through
  `chat_completions` → `send_once` → `stream_response`
- Fixed a latent bug in `push_capped_tail`: a single chunk ≥ cap hitting an
  empty buffer previously panicked on `drain(0..drop)`; it now keeps the
  newest cap bytes
- Tests: `should_sample_counter_modulo_is_exact`,
  `should_sample_rate_is_bounded_deterministic_and_deferred_to_every_n`,
  `hash_bytes_is_stable_and_sensitive`,
  `sample_transcript_caps_and_flags_truncation`,
  `capped_tail_keeps_only_newest_bytes`
- Gates: fmt clean; clippy `-D warnings` clean; 84 lib + 29 integration
  tests pass; release build OK

## Phase 32 — Admin dashboard (minimal static HTML behind admin_token)
- [x] Serve a single static HTML page (embedded in the binary) at
      `GET /v1/admin/` behind `admin_token`, fetching `/v1/admin/status` +
      `/v1/admin/signatures` via fetch and rendering deployments, window
      usage, cooldowns, counters
- [x] No new data plumbing; document route in README

### Completed — Phase 32 (admin dashboard)
`admin.html` is embedded via `include_str!` and served by `admin_dashboard` at
`/v1/admin/` (404 when `admin_token` is unset); the page fetches
`/v1/admin/status` and `/v1/admin/signatures` with the user-entered token.
README endpoint table documents the route.

## Phase 33 — Hot-reload extended to top-level config fields
- [x] On reload, swap the full `state.config` (currently only the active
      router is swapped; `listen_addr`, timeouts, cooldowns, `admin_token`,
      capture_* stay startup-only)
- [x] Keep `listen_addr` startup-only (socket already bound) and decide which
      fields are safe to hot-swap (timeouts, cooldowns, `admin_token`,
      capture_*); document the split
- [x] Test: change `max_wait_secs`/`admin_token`/capture fields via reload and
      assert new behavior without restart

### Completed — Phase 33 (hot-reload of top-level config)
`AppState.config` moved behind an `RwLock<Config>` with a `cfg()` snapshot
accessor; `reload::spawn_config_watcher` now writes the re-parsed config into
it on success (alongside the router swap). Per-request reads
(`max_wait_secs`, `non_blocking_429`, `probe_interval_secs`,
`upstream_cooldown_secs`, `upstream_backoff_factor`, `long_limit_min_secs`,
`admin_token`, `capture_*`, `sample_*`) now see the reloaded values.
Startup-only (documented in README): `listen_addr`,
`max_concurrent_requests`, `upstream_timeout_secs`, `models` (via router
swap), `limits_state_path`/`signatures_state_path`/`limits_persist_interval_secs`.
Tests: `hot_reload_swaps_admin_token`, `hot_reload_applies_max_wait_secs`,
`hot_reload_toggles_non_blocking_429` (all TDD-red first), plus the existing
`hot_reload_adds_model_and_rejects_invalid_config`.

## Phase 34 — Optional retry jitter flag
- [x] Add optional config `retry_jitter_secs: f64` (default 0 = deterministic
      backoff unchanged); when set, add bounded jitter in [0, value] to the
      computed cooldown
- [x] Document in `config.example.json` / `README.md`; unit tests for jitter
      bounds and deterministic default

## Phase 35 — Thinking/reasoning content forwarding
- [x] Verify the proxy forwards reasoning deltas unchanged (it already passes
      the SSE stream through byte-for-byte; add a test that pins a
      `reasoning_content` / `reasoning` delta surviving the relay)
- [x] Integration test: a mock upstream sends a stream containing
      `reasoning_content` (and/or `reasoning` delta) alongside normal content;
      assert the client receives both fields intact, in order, and that
      `token_usage`/signature recovery still work
- [x] Per-model config `request_thinking: bool` (default false): when set,
      add the provider-specific parameter that makes the backend include its
      thinking/CoT tokens in the response (OpenAI o-series delta `reasoning`,
      DeepSeek `reasoning_content` — included by default, Gemini
      `thinking_level` via existing `reasoning_effort`)
- [x] Diagnose with Phase 26 capture: a full-stream capture should show
      whether thinking tokens arrive at all before blaming the client UI
- [x] Document the client-side requirement: the UI must render the model's
      reasoning field (e.g. `delta.reasoning` / `reasoning_content`);
      proxy-side this is pass-through + param support
- [x] Live-test per backend once free-tier quota permits; note which models
      expose thinking and under which params

### Completed — Phase 35 (thinking/reasoning content forwarding)
`Deployment::request_thinking` added to `UpstreamModel`/`Deployment`; when true
and no `reasoning_effort` is configured, `apply_effort_level` injects a default
`medium` effort so the backend includes thinking tokens. The client's own
thinking parameter always wins. `streaming_reasoning_delta_passes_through`
integration test pins a `reasoning` delta surviving the SSE relay byte-for-byte.
Documented `request_thinking` in README.md.

## Phase 36 — Prefer low token-limit models when the request fits
- [x] In `select()` (pool) and `select_any()` (mix), once a deployment is
      available (request fits every window), order candidates so the smallest
      token-limit deployment that can still hold the estimated tokens is tried
      first — small requests use small-TPM backends, preserving large-TPM
      headroom for requests that actually need it
- [x] Tie-break order: token-limit ascending (smallest first) → `load_score`
      → round-robin; unlimited deployments stay fallback-only, and a request
      that exceeds a model's TPM is naturally excluded by availability
- [x] Unit tests: small request picks the small-TPM member of a mixed pool
      (pool + mix); a large request picks the large-TPM member; when the
      small member is exhausted, selection spills to the next fit; unlimited
      fallback unchanged
- [x] Document the behavior in `README.md`; note it changes *which* model
      serves a small request, not the limits themselves

### Completed — Phase 36 (prefer low token-limit models)
`Deployment::min_token_limit()` returns the smallest token-window value, or
`u64::MAX` when a deployment has no token limit. `pick_least_loaded` now sorts
candidates by `min_token_limit` ascending, then `load_score`; the round-robin
tie group is those with equal token limit and load score. A request that
exceeds a model's TPM is naturally excluded by availability, and unlimited
deployments remain fallback-only. Tests: `pool_prefers_smaller_token_limit_when_request_fits`,
`mix_prefers_smaller_token_limit_when_request_fits`,
`equal_token_limits_still_cycle_by_load_and_round_robin`; updated
`tpm_limits_contribute_to_selection` to pin the new preference semantics.

## Phase 37 — Shared provider quotas and duplicate-request coalescing
- [x] Define a provider quota group that can be shared by several deployments
      (for example, all Mistral models using one API key); support shared
      request and token windows alongside each deployment's private windows
- [x] Make shared-window admission and reservation atomic with deployment
      admission so concurrent requests cannot collectively overshoot a
      provider RPM/TPM quota while selecting different models
- [x] Include shared windows in dynamic-sleep calculations, admin status, and
      persisted limiter state; preserve the group across config reloads by a
      stable group id
- [x] Decide precedence when a provider quota and a deployment quota clear at
      different times, then add unit tests for combined RPM/TPM limits,
      concurrent reservations, fallback selection, reload, and persistence
- [x] Document the configuration shape and the distinction between provider
      quotas shared across models and limits private to one deployment
- [x] Add an exact-request fingerprint for safe duplicate detection, with a
      bounded in-flight registry and configurable entry/response size limits
- [x] For identical non-streaming requests arriving while one upstream call is
      in flight, coalesce them onto the same result so client retry bursts do
      not consume provider quota repeatedly; every waiter still receives its
      own response
- [x] Define behavior for streaming, tool calls, auth-sensitive requests, and
      requests whose bodies differ only in transient fields; default to no
      coalescing when replaying could be unsafe
- [x] Decide whether completed-result caching belongs in a separate opt-in
      phase; start with in-flight coalescing only, then add tests proving six
      identical retries produce one upstream request and six client responses
- [x] Add request-id and coalescing metrics/log fields so duplicate bursts can
      be diagnosed without logging full request bodies

## Phase 38 — Context-window metadata and compaction-only models
- [x] Add `context_window_tokens` as model context capacity, separate from
      `token_limits`, which remain sliding-window provider quotas
- [x] Add `compaction_only` so a small-context model can summarize history but
      is excluded from normal response routing and tool-capability fallback
- [x] Use context-window capacity and the requested output reserve when
      checking whether a request fits; keep the existing token-limit check for
      TPM/RPT accounting
- [x] Report context-window and compaction-only settings in admin status; do
      not advertise compaction-only model IDs as normal chat choices
- [x] Test that context capacity and TPM quotas are independent, and that a
      compaction-only deployment never serves a normal chat completion
- [x] Document both settings and update `config.example.json`

## Phase 39 — Compact oversized chat histories with small models
- [x] Leave requests that fit the smallest response context cap unchanged;
      trigger compaction for mix-mode requests only when the estimated input
      plus output reserve exceeds the smallest cap across all response models
- [x] Select only configured `compaction_only` deployments (across all pools)
      for compaction; send bounded chunks of older history and combine chunk
      summaries when the history exceeds one compactor request's context window
- [x] Preserve system/developer instructions and recent complete turns; keep
      recent tool-call/result exchanges structurally valid and do not let the
      compactor invoke tools
- [x] Rebuild the final chat request from preserved instructions, the
      compacted-history summary, and recent messages; verify it fits at least
      one response model's context budget before forwarding
- [x] Explicit model requests are never rewritten onto another model: they
      route normally and block when nothing fits; if compaction still exceeds
      every response budget, return a clear OpenAI-style error
- [x] Charge every compaction call to that deployment's request/token limits;
      log compaction model, chunk count, estimated sizes, and final size without
      logging prompt contents
- [x] Test unchanged in-budget requests, multi-chunk compaction, preserved
      instructions and tool history, quota accounting, and clear failure paths
- [x] Document that summaries can omit details and that token-fit checks use
      estimates; verify with a small-context model and inspect routing logs
- **Done (2026-11-17):** Implemented `Router::needs_compaction_mix` /
      `select_compactor_any` / `has_compactor_any` / `fits_any_mix_response`
      / `min_response_context_any`, used `src/proxy/compaction.rs` (chunk
      planner, tail/head preservation, summarize/merge calls), and wiring in
      `chat_completions` (mix mode only; explicit model requests never
      compact). 115 lib tests + 43 integration tests pass (incl. mix-mode
      compaction flow and explicit-model-no-compaction); fmt/clippy clean;
      release build ok.
- [x] When compaction fails (compactor upstream error, quota/429, or the
      rebuilt request still exceeds every response context), fall back to the
      original request and route it exactly like a regular request instead of
      returning the compactor's error to the client
- [x] Cool a compactor down after an upstream failure (honoring a parsed
      rate-limit reset) so later mix requests skip it, mirroring how regular
      deployments are cooled; `select_compactor_any` then reports blocked
      until the cooldown ends and the request falls back to normal routing
- **Done (2026-11-17, follow-up):** Compaction failures no longer fail the
      client request: `chat_completions` logs a warning and forwards the
      original body through normal mix routing (new integration test
      `compaction_flow_mix_quota_failure_falls_back_to_regular_routing`
      covers a 429 quota compactor followed by a cooled-down skip). 115 lib
      tests + 44 integration tests pass; fmt/clippy clean; release build ok.

## Review follow-ups (2026-11-12 code review verdict)
- [x] Secrets: `config.json` and `output.log` gitignored; `config.example.json`
      has placeholders; stray `examples_cfgcheck.rs` removed
- [x] Unknown config keys: `Config`/`ModelConfig`/`UpstreamModel` flatten unknown
      keys into `extra` and log them at INFO with their path at load; never
      fatal (a typo like `rpm-limit` is now visible instead of silent)
- [x] SSE tail buffer raised from 256 KiB to 8 MiB (`BUF_CAP`, `src/proxy/sse.rs`) so
      `usage`/`thought_signature` chunks earlier in long streams are retained
- [x] The review's proposal to filter `select()` by `tool_calling` was
      **rejected** (recorded): pools are keyed by model id, so a named
      incapable model has no capable sibling in its pool; filtering would
      block explicit addressing. Steering already happens in `select_any`
      (`only_capable`) + `mark_relay_failed`.

## Architectural review follow-ups (2026-11-12, second review)
- [x] `SlidingWindow::prune` clock-edge fix: when a limit period exceeds uptime
      (e.g. RPD right after boot), `checked_sub` is None and prune now keeps all
      events instead of cutting at a fresh `now` (which could silently drop the
      window). New unit test `prune_keeps_events_when_period_exceeds_uptime`.
- [x] `Deployment` now precomputes `key` (`base_url::upstream_model`) at build
      time; `deployment_key()` per-lookup String allocations removed from
      `select`/`select_any`/`cooldown`/`mark_relay_failed`.
- [x] `spacing_duration` guards the product for finiteness + positivity before
      `Duration::from_secs_f64` (never panics on NaN/∞/negative), and drops
      non-finite ratios up front.
- [x] Lock consolidation (one `Mutex<RouterState>` for cursors/cooldowns/
      relay_failed, or `parking_lot`): deferred by measured decision —
      contention is negligible at this deployment scale; combining locks would
      serialize currently-parallel reads with no measurable win. Revisit only
      if profiling shows lock contention (YAGNI).

## Phase 40 — Compaction threshold & compactor chunk-budget selection
- [x] Add top-level `compaction_threshold_tokens` (optional): mix-mode requests
      whose estimated token count exceeds it are compacted even when they fit
      every response model's context window. This is what makes the
      compactor-only models handle long conversations instead of sending them
      whole to a large-context model (e.g. Gemini 240k).
- [x] `needs_compaction_mix` now fires on the configured threshold (conversation
      tokens) OR when no response deployment can fit the request (safety net);
      small response-cap fallback models no longer force compaction by
      themselves (still never for explicit model requests).
- [x] Compactor availability/reserve is now judged on the per-chunk budget
      (`context_window_tokens` − 512 reserve, floor 256), not the full request
      estimate — a 100k-token conversation no longer makes every 6–15k-budget
      compactor look TPM-blocked.
- [x] Constants `DEFAULT_COMPACTOR_BUDGET` / `COMPACTOR_OUTPUT_RESERVE` moved to
      `router.rs`; `Deployment::compaction_budget()` shared by selection and
      the compaction planner.
- [x] Preserved-tail budget is now capped at `TAIL_BUDGET_CAP` (8192 tokens)
      regardless of the response model's window: with 240k Gemini windows the
      quarter-window tail used to swallow the whole history, so the compactor
      was selected but never actually asked to summarize (no chunks formed).
- [x] The compaction threshold now applies to the **conversation** tokens
      (all messages except the system/developer head), not the full request
      estimate. A huge instruction block alone no longer triggers compaction;
      the head is always preserved verbatim and never summarized (new
      `estimate_conversation_tokens`).
- [x] `compact_history` now logs `compaction skipped: conversation fits the
      preserved tail` with `head_tokens`/`history_tokens`/`tail_tokens`/
      `tail_budget` so a skipped compaction is explainable in the log.
- [x] `chat_completions` logs a DEBUG `mix compaction decision` line with
      `estimated_tokens`, `conversation_tokens`, `threshold`, and
      `compaction_eligible` so why a request did or did not qualify for
      compaction is visible in the log.
- [x] Tests: unit `needs_compaction_mix_threshold`,
      `select_compactor_any_uses_chunk_budget_for_availability`,
      `plan_caps_tail_when_response_window_is_large`,
      `estimate_conversation_tokens_excludes_system_and_developer`; integration
      `compaction_flow_mix_threshold_triggers_before_context_cap` and
      `compaction_flow_mix_large_cap_still_summarizes`.
- [x] config-test.json sets `compaction_threshold_tokens: 16000`; config.example.json
      + README document the field.
- [x] Verified: `cargo fmt`, clippy `-D warnings`, `cargo test`
      (119 lib + 46 integration tests), release build.

## Phase 41 — Compactor cascade (rotate through models smallest-first)
- [x] Replace single-compactor selection with `Router::compactor_candidates`:
      all `compaction_only` deployments sorted by chunk budget ascending
      (ties by id), excluding cooled-down ones; `compactor_available_chunk`
      exposes the per-chunk availability check to the runner.
- [x] `compact_history` now rotates through candidates: each chunk targets the
      next candidate in order; a failed chunk is put back and retried on the
      following candidates; if no candidate can take it, compaction fails and
      the original request is forwarded normally (fallback preserved).
- [x] Chunk sizing is per-model (`compaction_budget()` = window − 512), so
      small-context models (allam 6k, groq 7k, gemma 15k) are used first and
      genuinely participate.
- [x] `plan_compaction` no longer pre-chunks: it separates head/history/tail;
      `cut_first_chunk` cuts one chunk at a time from the history.
- [x] Final merge re-selects the smallest candidate whose budget fits the
      combined summaries (else the largest).
- [x] Unit tests updated/added: `compactor_candidates_sorted_by_budget`,
      `compactor_candidates_keeps_limited_compactors`,
      `compactor_candidates_returns_unknown_when_no_compactor`,
      `cut_first_chunk_respects_budget_and_message_boundaries`,
      `cut_first_chunk_keeps_oversized_message_alone`,
      `cut_first_chunk_returns_none_on_empty_history`; all existing planner
      tests re-expressed over `plan.history`.
- [x] Verified: `cargo fmt`, clippy `-D warnings`, `cargo test`
      (122 lib + 46 integration tests), release build.
- [x] Compactor chunk sanitization: `sanitize_chunk_messages` strips assistant
      `tool_calls`/nonstandard fields and elides `tool` role results into a
      placeholder before summarizing, so Groq/Gemini no longer reject chunks
      (`Tool choice is none…`, `function_response.name` empty). Unit
      `sanitize_strips_tool_calls_and_elides_tool_messages` + integration
      `compaction_sanitizes_tool_messages_before_summarizing` added; 123 lib +
      47 integration.
- [x] Preserved tail no longer starts with an orphaned `tool` message:
      `collect_tail` keeps the matching assistant `tool_calls` message even
      when it pushes past the tail budget (pending-id tracking), and only
      breaks at a clean boundary. Fixes the `function_response.name` empty
      400 that made every Gemini backend reject the compacted body and forced
      fallback to mercury. Verified live: 4/4 compactions succeed, chunks
      9→12, no `compaction failed`. Unit `plan_breaks_tail_at_tool_boundary`
      added; 124 lib + 47 integration.
- [ ] Still open: 4xx requests should not churn through every deployment
      (re-select only on 408/429/5xx); optional flag to summarize tool payloads
      instead of eliding them; threshold basis discussion (conversation vs
      full estimate including tools).

## Phase 42 — Minimal native UI for AI coding (egui, in-process)

Goal: a minimal, fast, native chat UI for driving the LitheRs proxy. The UI
runs the proxy code in-process (no HTTP hop), reuses all existing config
(rate limits, cooldowns, compaction, quota groups), targets Linux first, and
is lightweight. **No HTML/CSS/JS.**

### 42.0 — Pre-task: clean up the earlier HTML-based WIP
- [x] 42.0.1 Deleted `chat_ui.html` / `src/proxy/chat_ui.rs`; reverted
      the `/chat/` route + `chat_ui` import in `src/main.rs` and the module
      decl/export in `src/proxy/mod.rs`; removed the broken
      `chat_ui_serves_html` integration test; `cargo test` green again

### 42.1 — Extract `complete_chat` core
- [x] 42.1.1 Refactor `chat_completions` into `complete_chat(state, body)`
      returning `Json | Sse`; the axum handler becomes a thin adapter
- [x] 42.1.2 Behavior preserved; existing suite stays green

### 42.2 — Unit tests for extraction parity
- [x] 42.2.1 JSON outcome identical to the HTTP path
- [x] 42.2.2 SSE deltas incl. reasoning deltas match the HTTP path

### 42.3 — Add shared `build_state` bootstrap
- [x] 42.3.1 Extract from `main.rs` into the lib (state restore + persist
      writers)
- [x] 42.3.2 Used by both `lithe-proxy` and `lithe-ui`

### 42.4 — `lithe-ui` launcher binary (eframe)
- [x] 42.4.1 Config load + validate; `build_state`; tokio wiring
- [x] 42.4.2 egui app embedding the proxy in-process

### 42.5 — egui-free `ChatSession` module
- [x] 42.5.1 Conversation, queue, streaming via channel, stop
- [x] 42.5.2 Unit tests (no egui types)

### 42.6 — egui views over `ChatSession`
- [x] 42.6.1 Message list, input, model picker (default mix), streaming
      append, Stop
- [x] 42.6.2 File-backed history with "See older…"; shortcuts (Enter /
      Shift+Enter / Alt+Enter queue)

### 42.7 — Verification
- [x] 42.7.1 `complete_chat` vs mock upstream (stream + non-stream)
- [x] 42.7.2 `build_state` parity test; manual GUI smoke on Linux

### 42.8 — Docs & deps
- [x] 42.8.1 README (run, deps, in-process note)
- [x] 42.8.2 Cargo.toml bin target + eframe dependency

### 42.9 — Full gates
- [x] 42.9.1 fmt, clippy `-D warnings`, `cargo test`, release build

### 42.10 — UTF-8/Unicode support (full glyph coverage)
- [x] 42.10.1 Load a font with broad Unicode support (CJK, Cyrillic, Arabic, etc.) in `egui`
- [x] 42.10.2 Verify rendering of diverse non-Latin characters in chat UI

Out of scope for now: rich markdown rendering, syntax highlighting, image
pasting, multi-session management, remote/HTTPS serving, Windows/macOS polish,
per-key auth.

## Review follow-ups (2026-11-17 code review verdict)
- [x] Stale `now` in `compact_history`: refreshed at the top of each chunk
      loop so availability/cooldown checks judge against the current instant,
      not the pre-loop capture.
- [x] Merge step picks the smallest *available* candidate (falling back to any
      available, then the largest) instead of blindly choosing by budget, so
      a rate-limited merge compactor no longer fails the whole compaction.
- [x] Retry jitter clamped to `max_wait_secs` (`until.min(now + cap)`) so a
      cooldown never exceeds the documented cap; unit
      `retry_jitter_never_exceeds_cap`.
- [x] `retry_jitter_secs` validated finite and non-negative in
      `Config::validate`; unit `validate_rejects_negative_retry_jitter`.
- [x] `collect_tail` tool-branch duplication collapsed into one path.
- [x] Sanitizer flattens assistant `content` arrays to their text parts
      (mirrors `estimate_conversation_tokens`) instead of dropping them to
      `""`; unit `sanitize_flattens_array_part_content_and_drops_empty`.
- [x] Duplicate doc comment on `estimate_conversation_tokens` removed.
- [x] Deferred (YAGNI): O(n²) `history.remove(0)` in `cut_first_chunk` —
      chunk sizes are bounded and nothing profiles hot; revisit if histories
      grow.
- [x] Verified: `cargo fmt`, clippy `-D warnings`, `cargo test` (144 lib +
      53 integration), release build.

## Remaining / next ideas
- [x] Move the Python adapter files out of this repo — done: no adapter `.py`
      remains under the repo root; README reference removed
- [ ] Per-API-key rate limiting or auth layer
- [ ] Prometheus metrics endpoint (`/metrics`): counters for requests, tokens,
      upstream errors, 429s, per-deployment latency histograms — backlog

### Guidelines review additions (2026-11-13)
- [ ] Boot-level gate test: start the real release binary (not a test-built
      axum app) and assert routes (`/healthz`, `/v1/models`, `/v1/admin/*`,
      chat) plus hot-reload work — closes the route-table duplication between
      `main.rs` and `tests/integration/main.rs`
- [x] Config parity test: `example_config_file_loads_and_validates` loads
      `config.example.json` through laxjson + `Config::validate` (lib test), so
      the documented example stays a valid contract for user configs
- [ ] Phase commit hygiene: each completed phase gets its own atomic commit
      (root commit `07bad68` exists; keep phases as separate commits)

## Phase 43 — Agent Engine (Tool-calling & File Editing)
Goal: Add autonomous agent capabilities to `lithe-ui` using the existing proxy.
- [x] 43.1 — Define `Tool` trait and `AgentState`
    - [x] 43.1.1 Define `Tool` trait (name, description, parameters schema, `execute` function)
    - [x] 43.1.2 Define `AgentState` (holds tool registry, current file context, conversation history)
    - [x] 43.1.3 Serialize tool registry to the OpenAI-compatible `tools` array and parse `tool_calls` from the outcome
    - [x] 43.1.4 Unit tests for tool registration and lookup
- [x] 43.2 — Implement `read_file` and `write_file` tools
    - [x] 43.2.1 Anchor paths to the workspace root; reject absolute paths and `..` escapes
    - [x] 43.2.2 Implement `read_file` tool (path validation, safe read)
    - [x] 43.2.3 Implement `write_file` tool (path validation, atomic write)
    - [x] 43.2.4 Unit tests for tool execution (success/failure cases, path traversal protection)
- [x] 43.3 — Implement agent loop
    - [x] 43.3.1 Implement `AgentLoop` struct (manages the Observe-Think-Act-Observe cycle)
    - [x] 43.3.2 Implement `Think` step (call `complete_chat` with tool definitions)
    - [x] 43.3.3 Implement `Act` step (parse tool call, execute tool, return result)
    - [x] 43.3.4 Enforce a per-turn max-iteration cap and honor the Stop button to abort the loop
    - [x] 43.3.5 Unit tests for the loop logic (mock LLM responses)
- [x] 43.4 — Add "Agent" mode toggle to `lithe-ui`
    - [x] 43.4.1 Add `AgentMode` enum to `LitheApp`
    - [x] 43.4.2 Add UI toggle in `lithe-ui` (e.g., checkbox or button)
    - [x] 43.4.3 Run `AgentLoop` on the tokio runtime; reuse `ChatSession` history (no parallel copy); Stop cancels
    - [x] 43.4.4 Integrate `AgentLoop` into `LitheApp` when in Agent mode
- [x] 43.5 — Verification
    - [x] 43.5.1 Integration test: Agent reads a file, modifies it, and writes it back
    - [x] 43.5.2 Manual verification in `lithe-ui`
- [x] 43.6 — Fix Enter/Shift+Enter behavior in chat input
    - [x] 43.6.1 Enter sends; Shift+Enter inserts a newline; Alt+Enter queues

## Phase 44 — Code Review Follow-ups (2026-11-18)
- [x] 44.1 — Clean up orphaned doc comment in `src/proxy/mod.rs`
- [x] 44.2 — Remove magic `"gpt-4"` literal in `src/proxy/tools.rs`
- [x] 44.3 — Unify token estimation (extract `message_chars` helper)
- [x] 44.4 — Fix `waited_probe` in `src/proxy/reserve.rs`
- [x] 44.5 — Fix duplicated doc line in `src/limiter.rs`
- [x] 44.6 — Make agent iteration cap configurable via `Config`
- [x] 44.7 — Extract `pump` helper in `ChatSession`
- [x] 44.8 — Document Agent mode + `read_file`/`write_file` tools in README (Native UI section)
- [x] 44.9 — Gate DEBUG `sse_tail` full-body dump behind `sampled` (debug log flood)


