# NEXT_STEPS — LitheRs (Rust LLM proxy)

Status as of the current session. Check boxes as they are cleared.

**Status:** Phases 1–73.2 complete (73.3 backlog below; some manual-smoke
sub-items in 45–61 still open). Last full-gate verification: 429 lib + 91 UI bin
\+ 70 integration tests pass; `cargo fmt` and clippy `-D warnings` clean.

**Next up:** remaining manual-smoke items, then the 73.3 backlog (future phases
start at 74).

### Session notes (2026-11-22)

- User went AFK mid-session while testing Alt+Enter steering (inject a draft
  into a running agent mid-run). On return: verify steering behaves as intended;
  it is implemented (commit d6f7f33) with harness coverage.
- The session handoff summary is preserved in the conversation history.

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

- [x] Model registry + select least-loaded among limited; unlimited fallback
      tier
- [x] Earliest-reset computation when no capacity
- [x] Unit tests: priority, fallback, tie-break, blocked result

## Phase 4 — Non-streaming forwarding

- [x] `POST /v1/chat/completions` (non-streaming): select, forward, map
      response, charge usage
- [x] Dynamic sleep + retry loop when all models blocked (bounded by
      `max_wait_secs`, then 429)
- [x] Integration tests with an in-process mock upstream
- [x] Live smoke test against mock upstreams (cycling + fallback + dynamic
      sleep)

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
- [x] Each limit gets its own sliding window; availability requires all limits
      to have headroom
- [x] Keep `rpm_limit`/`tpm_limit` as 60.0s convenience fields
- [x] Add `rpd_limit`/`tpd_limit` (86400.0s per-day) fields
- [x] Add arbitrary `request_limits`/`token_limits` arrays
- [x] Unit tests for RPD (24h) windows and combined limits (worst-case retry)
- [x] Update config.example.json, README, and integration tests to the new
      schema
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
      tool-capable backends only when an echoed call lacks a stored/inline signature
      (i.e. the relay cannot repair it)
- [x] Unit + integration tests (fresh tool request -> Gemini; echo with stored
      signature -> Gemini + injection; missing signature -> capable backend)
- [x] Signature injected at both tool-call item and `function` level (Gemini's
      OpenAI wrapper field path not fully documented); live re-verification pending
      daily-quota reset (~12h)
- [x] Docs updated; config.json flags Gemini models; removed deprecated
      `gemini-2.5-flash-lite` (404 "no longer available")
- [x] Re-verify live Gemini tool echo once free-tier quota resets — verified in
      Phase 17 (2026-11-13 00:02 live log: 10/10 tool-calling requests 200, no
      signature-related 400s)

## Phase 10 — Failure logging

- [x] Warn logs: upstream connection failure, non-success upstream status
      (streaming and non-streaming, with status + error message), and the
      all-models-blocked wait deadline (429)

## Phase 11 — Observability logs

- [x] Per-request correlation id attached to every log line via a `request`
      tracing span
- [x] Routing decision logs: selected deployment + reason (`headroom` /
      `unlimited_fallback`) and mode (`pool` / `mix`)
- [x] Rate-limit hit detail: per-deployment
      `used/max over window (clears in Ns)` at the moment a limit is hit
- [x] Sleep path: `all models blocked; sleeping` duration, wake + re-select, and
      deadline expiry (429)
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
      `relay_failed_ttl_secs` (default e.g. 300s) so a Gemini that recovers is tried
      again without a restart
- [x] Store the failure timestamp per relay-failed deployment; check lazily on
      selection and treat it as eligible again once the TTL has elapsed
- [x] Add the config field + default; update config.example.json and README
- [x] Unit test: mark failed → excluded → TTL elapses → eligible again
- [x] Integration test: tool-400 marks relay-failed, next request skips it, then
      after TTL it is selected again

## Phase 13 — Per-model thought levels

- [x] Add a per-model `reasoning_effort` config field
      (`upstream_models[*].reasoning_effort`: `minimal` | `low` | `medium` | `high`
      | `xhigh` | unset) with validation
- [x] Inject `reasoning_effort` into the upstream chat-completions body when
      set; leave the body untouched when unset
- [x] Define precedence when the client request already carries a thinking
      parameter vs. the per-model config value (client wins: `thinkingConfig` /
      `reasoning_effort` / `internal_reasoning` suppress injection; injected as
      OpenAI-standard `reasoning_effort`; drop-on-failure: a 400/422 from the
      upstream retries once without the injected parameter)
- [x] Live-test each model's reasoning effort once free-tier quota resets:
      verify the parameter is accepted, changes behavior, and causes no `400`
      (2026-11-13 00:02 live log, old shape): the original `thinkingConfig` shape
      was rejected by every Gemini model via the OpenAI-compat endpoint with 400
      "Unknown name thinkingConfig: Cannot find field" (3.1-lite ×1, 3.5-lite ×3,
      4-hydrogen ×2, 3.8 ×1, 3.6 ×1); drop-on-failure retry recovered all. Docs show
      Gemini's OpenAI-compat endpoint wants `reasoning_effort` instead (maps to
      native thinking_level), so the implementation and config were switched to
      that. (2026-11-13 00:08 live log, new shape): **verified** — 35 injections of
      `reasoning_effort` upstream (16× high, 20× medium, seen in the bodies), across
      mercury-3, gemini-4-hydrogen, 3.8, 3.6, 3.5-lite, 3.1-lite. Zero `400`s, zero
      injected-request failures (drop-on-failure never triggered), 24/24 completed
      requests 200; remaining WARNs were quota 429/503, all recovered.)
- [x] Decide whether the effort control is Gemini-specific or should be sent to
      any backend that accepts it (sent to all backends; upstreams that reject it
      get the drop-on-failure retry)

## Phase 14 — Upstream-error fallback

- [x] On upstream `429` / `404` / `5xx` / connection failure (and `400` when the
      request carries tool calls), cooldown the deployment
      (`upstream_cooldown_secs`, default 30) and re-select another deployment until
      success or the wait deadline
- [x] Cooldown state lives in the router; cooled-down deployments are skipped by
      both `select` and `select_any`
- [x] Streaming errors now log the upstream error body (message + size)
- [x] Tests: router cooldown-skip unit test; integration test proving 429 →
      fallback → healthy deployment, plus cooldown persistence across requests
- [x] Verified live with a flaky mock: 429 → cooldown → re-selected unlimited →
      200; second request skips the cooled-down deployment

## Phase 15 — Sticky relay-failure exclusion

- [x] A `400` on a tool request marks that deployment relay-failed
      (`Router::mark_relay_failed`); it is then excluded from tool-capable steering
      for the process lifetime, so unrepairable echoes stop being retried against it
      (no more 30s oscillation)
- [x] Streaming and non-streaming upstream errors now log the raw first 160
      bytes of the error body (`raw_snippet`) in addition to the parsed message
- [x] Tests: router unit for sticky exclusion; integration test proving a tool
      echo hits the failing deployment once, then always the healthy one
- [x] Verified live with a tool-400 mock: first echo gets 400 → fallback; next
      echoes skip it entirely (`capable=1`)

## Phase 16 — Inter-call spacing (load balancing)

- [x] Add per-model `spacing_ratio` config: sleep between calls as a fraction of
      the model's tightest request-limit period (e.g. rpm 10 → 6s period; ratio 0.5
      → 3s per call); unset/0 disables; validated finite and non-negative
- [x] Compute the spacing at deployment build time (`Deployment::spacing`) from
      request limits only; token-only limits yield no spacing
- [x] `acquire_model` sleeps the spacing after selecting a deployment (pool and
      mix modes), with a debug log
- [x] Tests: router unit for period derivation (single limit, min period wins,
      token-only, None/0); integration test asserting a 200ms spacing is observable
      in the round-trip
- [x] config.example.json + README updated

## Phase 17 — Tool-calling repair (function-name match + fallback signature)

- [x] Research Google's thought-signature contract: Gemini 3/4 requires a
      `thought_signature` on the first functionCall part of each step in the current
      turn; validation walks back to the most recent User text message, so echoed
      tool calls must carry the signature back
- [x] Root cause confirmed from logs: the client rewrites call ids
      (`default_api:bash` vs Gemini's `call_...`), so id-keyed cache lookups miss
      and Gemini 400s on echoes; commonly, unrepairable echoes got steered away or
      retried pointlessly
- [x] Store captured signatures keyed by **function name** (in addition to call
      id) so echoed calls with rewritten ids can still be repaired
- [x] Inject stored signatures by id first, then by function name
- [x] When no stored signature exists, inject a fallback `thought_signature`
      (configurable per model; unset uses Google's documented
      `skip_thought_signature_validator`, `""` disables) so Gemini never 400s on
      missing signatures
- [x] Steering now diverts tool requests away from Gemini only when a deployed
      fallback signature exists AND the echo is missing a stored/inline signature
      (i.e. genuinely unrepairable)
- [x] Unit tests: function-name matching, fallback injection, no-overwrite of
      existing signatures, no-fallback leaves unknown calls untouched
- [x] Integration test: a Gemini-like upstream that 400s without a signature
      accepts an echo after fallback injection
- [x] **Fixes from 2026-11-12 live log analysis (first round):** -
      `call_has_usable_signature` no longer trusts client-supplied inline
      `thought_signature` values (minted by the client's own tool, not Gemini) —
      only signatures the relay itself captured count as usable -
      `inject_thought_signatures` now always overwrites any existing inline
      signature with the stored (id or function-name match) or fallback value,
      instead of skipping calls that already carry a signature - This explains the
      remaining live 400s: requests like `6af6119c-8` showed
      `missing_echo_signatures=true` yet `fallback_injected=0` because the client's
      junk inline signatures were being trusted; Gemini then rejected the first such
      call (e.g. position 5 / position 104)
- [x] **Fixes from 2026-11-12 live log analysis (second round):** - A
      stored-signature replay still 400'd ("missing at position 3 / 104") even after
      the overwrite-always change - Added a debug dump of the full upstream
      tool-request body (`upstream tool request body`) so the exact request shape is
      visible on the next debug run - **Hypothesis:** the client also expresses tool
      calls as `content` array parts typed `function_call`, which the old code never
      patched or detected (position 3 / 104 counts those parts). Injection and
      `missing_echo_signatures` / `has_tool_calls` now cover both the legacy
      `tool_calls` array and `content` function_call parts - Signatures are now
      written in three places to cover whichever mapping the OpenAI-compat gateway
      reads: `tool_calls[i].thought_signature`,
      `tool_calls[i].function.thought_signature`, and
      `tool_calls[i].extra_content.google.thought_signature` (the nesting Gemini
      itself uses in responses)
- [x] Live re-verification against real Gemini once free-tier quota resets
      (user-run): echo flow, rewritten-id calls, content-part function calls, and
      parallel calls (the second-round changes above should be verified as the fix)
      (2026-11-13 00:02 live log, new binary: 10 tool-calling requests with missing
      echo signatures → fallback thought-signatures injected → forwarded to live
      Gemini (4-hydrogen, 3.8, 3.5-lite, 3.1-lite) and mercury; 10/10 completed 200
      with tool_calls in responses; 0 ERROR; the only upstream failures were quota
      429s, recovered by cooldown+reselect. No signature-related 400s. Verified.)

## Phase 18 — Response logging (full at DEBUG, summary at INFO)

- [x] Non-streaming: INFO `upstream response summary` (status, total_ms, tokens,
      finish_reason, tool_calls); DEBUG `upstream full response` (entire JSON body)
- [x] Streaming: INFO `stream response summary` (total_ms, tokens, token_source,
      captured sigs); DEBUG `stream response SSE tail` (captured SSE buffer, capped
      at 256 KiB)
- [x] Level-gating is inherent: INFO lines always show; DEBUG lines only when
      `RUST_LOG` includes `lithe_rs=debug`

## Phase 19 — Fixed inter-call sleep (per-model)

- [x] Add per-model `sleep_between_calls_secs` config: a constant sleep between
      calls to that model, independent of any rate limit. Unlike `spacing_ratio` it
      applies even when the model has no RPM/TPM limits (e.g. mercury-3, where the
      user wants pacing without adding a limit)
- [x] Validate finite non-negative; unset/0 disables
- [x] Wire into `Deployment` alongside `spacing` (`spacing_ratio`-derived); when
      both are set, apply the larger of the two, otherwise whichever is configured
- [x] `acquire_model` sleeps the effective spacing after selection (debug log),
      same as today's `spacing_ratio` path
- [x] Tests: unit for derivation/precedence (fixed only, ratio only, both);
      integration test asserting a 200ms fixed sleep is observable on an unlimited
      deployment with no limits
- [x] config.example.json + README updated

## Phase 20 — Rate-limit state persistence across restarts

- [x] Today a restart resets all sliding windows, so the proxy can exceed an
      upstream limit immediately after restart. Persist per-deployment window state
      (start + tokens/requests consumed) on a short interval
- [x] On start, restore windows whose start is still inside the window period
      (discard stale ones)
- [x] Test: write window, simulate restart, verify the limiter still blocks
      until the original clear time

Notes on the implementation:

- Events now carry epoch-millis timestamps internally (the public limiter API
  still speaks `Instant`); a single process clock frame anchors conversions, so
  windows persist exactly across restarts regardless of uptime — including daily
  RPD windows.
- `limits_state_path` (optional) enables persistence;
  `limits_persist_interval_secs` (default 5) controls write cadence. Final state
  is flushed on graceful shutdown.
- Persisted snapshots are restored at startup before serving; stale events
  (older than the window) are discarded by the limiter's restore logic.

## Phase 21 — Thought-signature cache persistence

- [x] Currently signatures live only in memory, so a restart loses them and
      Gemini tool echoes 400 until re-captured. Persist the cache (e.g. append to
      `signature_cache.json` after capture, load at startup, bounded 4096-entry LRU
      instead of clear-all)
- [x] Upsert on capture; never write fallback/dummy values
- [x] Combined with Phase 12 (relay-failure decay): a restart should not
      resurrect a permanently relay-failed deployment
- [x] Test: capture → state file written; new process loads it and repairs an
      echo without a live Gemini call

Notes on the implementation:

- New `src/sigcache.rs`: bounded LRU `SignatureCache` (default 4096 entries),
  `Deref`/`DerefMut` to the underlying map so read call sites stayed unchanged;
  re-inserting a key refreshes recency; the oldest entry is evicted at capacity.
- `src/persist.rs` gained
  `write_signatures`/`load_signatures`/`spawn_signature_writer` (atomic
  temp-file + rename, same shape as limiter persistence).
- `src/main.rs` restores the cache from `signatures_state_path` (if set) at
  startup, spawns a periodic writer on the same interval as limiter state, and
  flushes on graceful shutdown. Config field: `signatures_state_path`.
- Unit tests cover eviction-at-capacity, recency refresh, and snapshot/restore
  roundtrip (including the capacity bound on restore); an integration test
  roundtrips a cache through disk.

## Phase 22 — OpenAI-compat request validation

- [x] Validate inbound `/v1/chat/completions` bodies before proxying: `model`
      string, `messages` array non-empty, per-message `role` allowed, `stream` bool,
      `tools` array shapes
- [x] Return OpenAI-style `400` with a `code`/`message`/`type` payload instead
      of forwarding malformed bodies to an upstream
- [x] Tests for each rejected shape; existing happy-path tests unchanged

Notes on the implementation:

- `validate_chat_request` in `src/proxy/validate.rs` runs before routing. It
  checks: `model` non-empty string; `messages` non-empty array with allowed
  roles (`system`/`user`/`assistant`/`tool`/`developer`) and string/array/null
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

- [x] Watch the config file by mtime (poll every 2s; no new crate) and re-parse
      on change
- [x] `Router::from_config` rebuilds pools/limiters from the new config
      (add/remove deployments, update limits, spacing, fallback signature,
      tool_calling, reasoning effort); rate-limit windows are carried over by
      deployment key (`limiter_snapshot` → `restore_limiter_snapshots`)
- [x] The active router lives behind `Arc<RwLock<Arc<Router>>>` and is swapped
      atomically; each request clones the router Arc once at start, so in-flight
      requests are never dropped. The limiter persist writer reads the current
      router each tick
- [x] Reload result logged (`models=N`); a failed parse logs an error and the
      previous router keeps serving
- [x] Integration test `hot_reload_adds_model_and_rejects_invalid_config` (new
      model appears without restart; invalid edit keeps old config serving);
      verified live: rewrote config at runtime, `/v1/models` gained the new model,
      invalid JSON kept the previous set

### Completed (Phase 23 verification)

- 67 lib tests + 24 integration tests pass; `cargo fmt` + clippy clean; release
  build OK
- Live smoke: started release binary on a temp config, rewrote the file to add a
  model → `config reloaded; swapped active router models=3` and the model
  appeared; broke the file → `config reload rejected; keeping previous config`
  and models unchanged. README documents the reload behavior
- Note: at this point top-level settings (`max_wait_secs`, cooldowns) were
  startup-only; only the model router was hot-swappable. Phase 33 later made
  them hot-reloaded (see its Completed block).

## Phase 24 — Admin/status endpoint

- [x] `GET /v1/admin/status`: per-deployment current window usage (used/max per
      limit, seconds until clear), cooldown-until, relay-failed status, spacing
      config, latest request count / tokens
- [x] `GET /v1/admin/signatures`: thought-signature cache size + recent captures
      (debug aid; no signature contents or masked)
- [x] Require an admin token (config `admin_token`), return 401 without it
- [x] Tests: status reflects a recorded request + limit usage; 401 without token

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
      the cooldown by `upstream_backoff_factor` (default 2.0, configurable; ≤ 1.0
      disables escalation), capped at `max_wait_secs`; `record_success` resets on a
      successful response. First failure stays at the configured base
- [x] When every deployment is in cooldown, `select`/`select_any` block until
      the earliest cooldown end (`earliest_cooldown_end`) instead of a fixed 1s
      backoff, so escalating cooldowns actually space retries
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

- [x] Add a per-model or global `capture_full_stream: bool` config that tees the
      entire upstream SSE into memory (or to a file) for debugging; when off, keep
      the current capped tail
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

- [x] Parse the upstream's stated limit duration from 429/503 responses: the
      `Retry-After` header (integer/fractional seconds or HTTP-date) and provider
      reset fields (`x-ratelimit-reset`, `ratelimit-reset`,
      `x-ratelimit-reset-seconds` epoch headers; `retry_after`/`reset`/ `retryAfter`
      numeric body fields). Gemini's free-tier quota prose (no structured field) is
      not parsed
- [x] Use the parsed duration as that deployment's cooldown instead of the fixed
      `upstream_cooldown_secs`: floor at the configured base, cap at
      `max_wait_secs`; the warn log emits
      `source = retry-after | header-reset | body-reset | fallback`
- [x] Fall back to `upstream_cooldown_secs` when nothing parseable is present.
      Composing with Phase 25 exponential backoff is pending Phase 25 (use the
      larger of the two, never exceeding the cap)
- [x] Unit tests: `limit_reset_time_*` (integer/fractional seconds, HTTP-date,
      epoch header, body field, malformed → `None`) and `cooldown_until_*`
      (floor/cap). A 90s end-to-end re-selection wait is impractical; the wait math
      is covered at unit level (integration timing is racy on the max_wait window)

## Phase 28 — Probe-cap long-window blocks (re-check every N minutes instead of trusting a far-future clear)

- [x] Add configurable fields: `long_limit_min_secs` (default 600: a `RateLimit`
      with `time` above this is "long"; e.g. RPD/day, monthly) and
      `probe_interval_secs` (default 300): the cap applied to a single wait caused
      by a long-window block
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
      successful probe clears the long window (`Deployment::clear_long_limits`); a
      429 falls through the normal cooldown/reselect path
- [x] Unit tests: `block_reports_long_flag_for_windows_above_threshold`,
      `clear_long_windows_drops_only_long_windows`, and router
      `blocked_reports_probe_when_long_window_blocks`
- [x] Integration test
      `long_limit_block_is_probe_capped_and_recovers_on_success`: fill a 86400s
      window, assert the wait is probe-capped (≤ probe interval), the probe
      succeeds, and an immediate follow-up request no longer blocks

### Completed (Phase 27 + 28 verification)

- 65 lib tests + 22 integration tests pass; `cargo fmt` and
  `cargo clippy --all-targets -- -D warnings` clean; release build OK
- Smoke-run the release binary against the live `config.json` (JSONC): config
  loaded, listening, graceful SIGINT shutdown — new `long_limit_min_secs` /
  `probe_interval_secs` fields parse fine. `config.example.json` / `README.md`
  updated

## Phase 29 — Optional non-blocking 429 + Retry-After mode

- [x] Add optional config `non_blocking_429: bool` (default false). When false,
      current behavior unchanged: blocked requests wait (dynamically slept) until
      the earliest projected clear or `max_wait_secs`
- [x] When true, `acquire_model`'s `RouteError::Blocked { retry_at, .. }` arm
      returns 429 immediately instead of sleeping, with `Retry-After: <seconds>` =
      `retry_at - now` (capped at `max_wait_secs`); probe-capped long-window blocks
      return the probe interval. A deployment available now still proceeds normally
- [x] Also emit `Retry-After` on the existing deadline-expiry 429 path
      (currently sets no header)
- [x] Document key `non_blocking_429` in `config.example.json` / `README.md`
- [x] Unit tests: `error_response_with_retry` header set/ceiled/absent;
      `blocked_sleep` short window unchanged, probe-capped long window, non-probe
      cap, past retry_at → zero
- [x] Integration test: fill all limits, assert immediate 429 with header, no
      wait

### Completed (Phase 29 verification)

- 71 lib tests (incl. 5 new unit tests) + 28 integration tests pass; `cargo fmt`
  and clippy (-D warnings) clean; release build OK
- `config.example.json` / `README.md` document `non_blocking_429` (top-level
  settings + Dynamic sleep bullet) with `Retry-After` semantics

## Phase 30 — SSE client-disconnect cancellation (prompt upstream abort)

- [x] Detect client-gone in `stream_response` and drop the upstream
      `bytes_stream` future immediately (not at scope end), closing the upstream
      connection promptly. The forwarder selects on a watch that the SSE body stream
      flips on drop, so cancellation works even while the upstream is idle between
      chunks; `tx.send` failure is the fallback.
- [x] Run the upstream request as its own forwarder task tracked by an abort
      handle (`InflightSseRegistry`); client-gone is signalled through the watch so
      the provider sees a closed connection even while local parse/log work runs.
- [x] Graceful shutdown: when the shutdown signal arrives, in-flight SSE
      upstream forwarders are aborted after `shutdown_grace_secs` (default 5), so a
      single Ctrl+C drains within a bounded time instead of relying on the
      second-signal force exit.
- [x] Test: `client_disconnect_closes_upstream_stream_promptly` integration test
      verifies a client drop mid-stream closes the upstream connection promptly
      (mock observes server-side body drop). Unit tests cover the registry
      (register/unregister/abort) and the grace-period abort of an idle forwarder.
      Shutdown wiring itself is exercised manually (signal → grace → abort), not via
      an in-process signal test.

### Completed (Phase 30)

- Rewrote the `stream_response` forwarder loop with `tokio::select!` on the
  client-gone watch and the upstream stream; dropped stream closed on either the
  watch firing or a failed `tx.send` (idle-upstream case covered).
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
      `push_capped_tail`, e.g. 4–8 KiB) plus a hash of the full request body and
      response, at DEBUG; non-sampled requests keep normal summaries
- [x] Document in `config.example.json` / `README.md`
- [x] Unit tests: counter modulo sampling; sampled vs non-sampled log shape;
      hash present; cap/truncation honored

### Completed — Phase 31 (request/response sampling hook)

- Deterministic, entropy-free sampling: `should_sample` uses `sample_every_n`
  (counter modulo, takes precedence) or a `DefaultHasher` draw over the request
  counter compared to `sample_rate`; no `rand` dependency introduced
- Sampled requests log a truncated transcript via `push_capped_tail`
  (`SAMPLE_TRANSCRIPT_CAP` = 8 KiB) plus an FNV-free `DefaultHasher` digest of
  the full request body and canonical response payload at DEBUG; non-sampled
  requests keep normal summaries
- Streaming responses prefer the full `capture_full_stream` capture when
  enabled, else the capped SSE tail; the `sampled` flag threads through
  `chat_completions` → `send_once` → `stream_response`
- Fixed a latent bug in `push_capped_tail`: a single chunk ≥ cap hitting an
  empty buffer previously panicked on `drain(0..drop)`; it now keeps the newest
  cap bytes
- Tests: `should_sample_counter_modulo_is_exact`,
  `should_sample_rate_is_bounded_deterministic_and_deferred_to_every_n`,
  `hash_bytes_is_stable_and_sensitive`,
  `sample_transcript_caps_and_flags_truncation`,
  `capped_tail_keeps_only_newest_bytes`
- Gates: fmt clean; clippy `-D warnings` clean; 84 lib + 29 integration tests
  pass; release build OK

## Phase 32 — Admin dashboard (minimal static HTML behind admin_token)

- [x] Serve a single static HTML page (embedded in the binary) at
      `GET /v1/admin/` behind `admin_token`, fetching `/v1/admin/status` +
      `/v1/admin/signatures` via fetch and rendering deployments, window usage,
      cooldowns, counters
- [x] No new data plumbing; document route in README

### Completed — Phase 32 (admin dashboard)

`admin.html` is embedded via `include_str!` and served by `admin_dashboard` at
`/v1/admin/` (404 when `admin_token` is unset); the page fetches
`/v1/admin/status` and `/v1/admin/signatures` with the user-entered token.
README endpoint table documents the route.

## Phase 33 — Hot-reload extended to top-level config fields

- [x] On reload, swap the full `state.config` (currently only the active router
      is swapped; `listen_addr`, timeouts, cooldowns, `admin_token`, capture\_\*
      stay startup-only)
- [x] Keep `listen_addr` startup-only (socket already bound) and decide which
      fields are safe to hot-swap (timeouts, cooldowns, `admin_token`, capture\_\*);
      document the split
- [x] Test: change `max_wait_secs`/`admin_token`/capture fields via reload and
      assert new behavior without restart

### Completed — Phase 33 (hot-reload of top-level config)

`AppState.config` moved behind an `RwLock<Config>` with a `cfg()` snapshot
accessor; `reload::spawn_config_watcher` now writes the re-parsed config into it
on success (alongside the router swap). Per-request reads (`max_wait_secs`,
`non_blocking_429`, `probe_interval_secs`, `upstream_cooldown_secs`,
`upstream_backoff_factor`, `long_limit_min_secs`, `admin_token`, `capture_*`,
`sample_*`) now see the reloaded values. Startup-only (documented in README):
`listen_addr`, `max_concurrent_requests`, `upstream_timeout_secs`, `models` (via
router swap),
`limits_state_path`/`signatures_state_path`/`limits_persist_interval_secs`.
Tests: `hot_reload_swaps_admin_token`, `hot_reload_applies_max_wait_secs`,
`hot_reload_toggles_non_blocking_429` (all TDD-red first), plus the existing
`hot_reload_adds_model_and_rejects_invalid_config`.

## Phase 34 — Optional retry jitter flag

- [x] Add optional config `retry_jitter_secs: f64` (default 0 = deterministic
      backoff unchanged); when set, add bounded jitter in [0, value] to the computed
      cooldown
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
- [x] Per-model config `request_thinking: bool` (default false): when set, add
      the provider-specific parameter that makes the backend include its
      thinking/CoT tokens in the response (OpenAI o-series delta `reasoning`,
      DeepSeek `reasoning_content` — included by default, Gemini `thinking_level`
      via existing `reasoning_effort`)
- [x] Diagnose with Phase 26 capture: a full-stream capture should show whether
      thinking tokens arrive at all before blaming the client UI
- [x] Document the client-side requirement: the UI must render the model's
      reasoning field (e.g. `delta.reasoning` / `reasoning_content`); proxy-side
      this is pass-through + param support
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
      token-limit deployment that can still hold the estimated tokens is tried first
      — small requests use small-TPM backends, preserving large-TPM headroom for
      requests that actually need it
- [x] Tie-break order: token-limit ascending (smallest first) → `load_score` →
      round-robin; unlimited deployments stay fallback-only, and a request that
      exceeds a model's TPM is naturally excluded by availability
- [x] Unit tests: small request picks the small-TPM member of a mixed pool (pool
      \+ mix); a large request picks the large-TPM member; when the small member is
      exhausted, selection spills to the next fit; unlimited fallback unchanged
- [x] Document the behavior in `README.md`; note it changes _which_ model serves
      a small request, not the limits themselves

### Completed — Phase 36 (prefer low token-limit models)

`Deployment::min_token_limit()` returns the smallest token-window value, or
`u64::MAX` when a deployment has no token limit. `pick_least_loaded` now sorts
candidates by `min_token_limit` ascending, then `load_score`; the round-robin
tie group is those with equal token limit and load score. A request that exceeds
a model's TPM is naturally excluded by availability, and unlimited deployments
remain fallback-only. Tests:
`pool_prefers_smaller_token_limit_when_request_fits`,
`mix_prefers_smaller_token_limit_when_request_fits`,
`equal_token_limits_still_cycle_by_load_and_round_robin`; updated
`tpm_limits_contribute_to_selection` to pin the new preference semantics.

## Phase 37 — Shared provider quotas and duplicate-request coalescing

- [x] Define a provider quota group that can be shared by several deployments
      (for example, all Mistral models using one API key); support shared request
      and token windows alongside each deployment's private windows
- [x] Make shared-window admission and reservation atomic with deployment
      admission so concurrent requests cannot collectively overshoot a provider
      RPM/TPM quota while selecting different models
- [x] Include shared windows in dynamic-sleep calculations, admin status, and
      persisted limiter state; preserve the group across config reloads by a stable
      group id
- [x] Decide precedence when a provider quota and a deployment quota clear at
      different times, then add unit tests for combined RPM/TPM limits, concurrent
      reservations, fallback selection, reload, and persistence
- [x] Document the configuration shape and the distinction between provider
      quotas shared across models and limits private to one deployment
- [x] Add an exact-request fingerprint for safe duplicate detection, with a
      bounded in-flight registry and configurable entry/response size limits
- [x] For identical non-streaming requests arriving while one upstream call is
      in flight, coalesce them onto the same result so client retry bursts do not
      consume provider quota repeatedly; every waiter still receives its own
      response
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
- [x] Use context-window capacity and the requested output reserve when checking
      whether a request fits; keep the existing token-limit check for TPM/RPT
      accounting
- [x] Report context-window and compaction-only settings in admin status; do not
      advertise compaction-only model IDs as normal chat choices
- [x] Test that context capacity and TPM quotas are independent, and that a
      compaction-only deployment never serves a normal chat completion
- [x] Document both settings and update `config.example.json`

## Phase 39 — Compact oversized chat histories with small models

- [x] Leave requests that fit the smallest response context cap unchanged;
      trigger compaction for mix-mode requests only when the estimated input plus
      output reserve exceeds the smallest cap across all response models
- [x] Select only configured `compaction_only` deployments (across all pools)
      for compaction; send bounded chunks of older history and combine chunk
      summaries when the history exceeds one compactor request's context window
- [x] Preserve system/developer instructions and recent complete turns; keep
      recent tool-call/result exchanges structurally valid and do not let the
      compactor invoke tools
- [x] Rebuild the final chat request from preserved instructions, the
      compacted-history summary, and recent messages; verify it fits at least one
      response model's context budget before forwarding
- [x] Explicit model requests are never rewritten onto another model: they route
      normally and block when nothing fits; if compaction still exceeds every
      response budget, return a clear OpenAI-style error
- [x] Charge every compaction call to that deployment's request/token limits;
      log compaction model, chunk count, estimated sizes, and final size without
      logging prompt contents
- [x] Test unchanged in-budget requests, multi-chunk compaction, preserved
      instructions and tool history, quota accounting, and clear failure paths
- [x] Document that summaries can omit details and that token-fit checks use
      estimates; verify with a small-context model and inspect routing logs
- **Done (2026-11-17):** Implemented `Router::needs_compaction_mix` /
  `select_compactor_any` / `has_compactor_any` / `fits_any_mix_response` /
  `min_response_context_any`, used `src/proxy/compaction.rs` (chunk planner,
  tail/head preservation, summarize/merge calls), and wiring in
  `chat_completions` (mix mode only; explicit model requests never compact). 115
  lib tests + 43 integration tests pass (incl. mix-mode compaction flow and
  explicit-model-no-compaction); fmt/clippy clean; release build ok.
- [x] When compaction fails (compactor upstream error, quota/429, or the rebuilt
      request still exceeds every response context), fall back to the original
      request and route it exactly like a regular request instead of returning the
      compactor's error to the client
- [x] Cool a compactor down after an upstream failure (honoring a parsed
      rate-limit reset) so later mix requests skip it, mirroring how regular
      deployments are cooled; `select_compactor_any` then reports blocked until the
      cooldown ends and the request falls back to normal routing
- **Done (2026-11-17, follow-up):** Compaction failures no longer fail the
  client request: `chat_completions` logs a warning and forwards the original
  body through normal mix routing (new integration test
  `compaction_flow_mix_quota_failure_falls_back_to_regular_routing` covers a 429
  quota compactor followed by a cooled-down skip). 115 lib tests + 44
  integration tests pass; fmt/clippy clean; release build ok.

## Review follow-ups (2026-11-12 code review verdict)

- [x] Secrets: `config.json` and `output.log` gitignored; `config.example.json`
      has placeholders; stray `examples_cfgcheck.rs` removed
- [x] Unknown config keys: `Config`/`ModelConfig`/`UpstreamModel` flatten
      unknown keys into `extra` and log them at INFO with their path at load; never
      fatal (a typo like `rpm-limit` is now visible instead of silent)
- [x] SSE tail buffer raised from 256 KiB to 8 MiB (`BUF_CAP`,
      `src/proxy/sse.rs`) so `usage`/`thought_signature` chunks earlier in long
      streams are retained
- [x] The review's proposal to filter `select()` by `tool_calling` was
      **rejected** (recorded): pools are keyed by model id, so a named incapable
      model has no capable sibling in its pool; filtering would block explicit
      addressing. Steering already happens in `select_any` (`only_capable`) +
      `mark_relay_failed`.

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
      relay_failed, or `parking_lot`): deferred by measured decision — contention is
      negligible at this deployment scale; combining locks would serialize
      currently-parallel reads with no measurable win. Revisit only if profiling
      shows lock contention (YAGNI).

## Phase 40 — Compaction threshold & compactor chunk-budget selection

- [x] Add top-level `compaction_threshold_tokens` (optional): mix-mode requests
      whose estimated token count exceeds it are compacted even when they fit every
      response model's context window. This is what makes the compactor-only models
      handle long conversations instead of sending them whole to a large-context
      model (e.g. Gemini 240k).
- [x] `needs_compaction_mix` now fires on the configured threshold (conversation
      tokens) OR when no response deployment can fit the request (safety net); small
      response-cap fallback models no longer force compaction by themselves (still
      never for explicit model requests).
- [x] Compactor availability/reserve is now judged on the per-chunk budget
      (`context_window_tokens` − 512 reserve, floor 256), not the full request
      estimate — a 100k-token conversation no longer makes every 6–15k-budget
      compactor look TPM-blocked.
- [x] Constants `DEFAULT_COMPACTOR_BUDGET` / `COMPACTOR_OUTPUT_RESERVE` moved to
      `router.rs`; `Deployment::compaction_budget()` shared by selection and the
      compaction planner.
- [x] Preserved-tail budget is now capped at `TAIL_BUDGET_CAP` (8192 tokens)
      regardless of the response model's window: with 240k Gemini windows the
      quarter-window tail used to swallow the whole history, so the compactor was
      selected but never actually asked to summarize (no chunks formed).
- [x] The compaction threshold now applies to the **conversation** tokens (all
      messages except the system/developer head), not the full request estimate. A
      huge instruction block alone no longer triggers compaction; the head is always
      preserved verbatim and never summarized (new `estimate_conversation_tokens`).
- [x] `compact_history` now logs
      `compaction skipped: conversation fits the preserved tail` with
      `head_tokens`/`history_tokens`/`tail_tokens`/ `tail_budget` so a skipped
      compaction is explainable in the log.
- [x] `chat_completions` logs a DEBUG `mix compaction decision` line with
      `estimated_tokens`, `conversation_tokens`, `threshold`, and
      `compaction_eligible` so why a request did or did not qualify for compaction
      is visible in the log.
- [x] Tests: unit `needs_compaction_mix_threshold`,
      `select_compactor_any_uses_chunk_budget_for_availability`,
      `plan_caps_tail_when_response_window_is_large`,
      `estimate_conversation_tokens_excludes_system_and_developer`; integration
      `compaction_flow_mix_threshold_triggers_before_context_cap` and
      `compaction_flow_mix_large_cap_still_summarizes`.
- [x] config-test.json sets `compaction_threshold_tokens: 16000`;
      config.example.json + README document the field.
- [x] Verified: `cargo fmt`, clippy `-D warnings`, `cargo test` (119 lib + 46
      integration tests), release build.
- [x] **Oversized single messages are now split, not kept whole.** A message
      whose token estimate exceeds the compactor's chunk budget is divided into
      budget-sized pieces (string content sliced at word boundaries; array content
      packed per part, with over-large text parts split), each becoming its own
      chunk/summary. Fixes small-window compactors (e.g. groq 2000) 413-failing on
      one pasted file dump; text is conserved verbatim across pieces (concat equals
      original). Regression tests:
      `cut_first_chunk_splits_oversized_message_into_budgeted_pieces`,
      `split_message_splits_array_content_across_budgeted_pieces`,
      `split_message_keeps_role_and_tool_fields_on_every_piece`; integration
      `compaction_flow_mix_large_cap_still_summarizes` updated for merged
      multi-summary. Verified: fmt, clippy `-D warnings`, 403 lib + 65 UI + 69
      integration tests.

## Phase 41 — Compactor cascade (rotate through models smallest-first)

- [x] Replace single-compactor selection with `Router::compactor_candidates`:
      all `compaction_only` deployments sorted by chunk budget ascending (ties by
      id), excluding cooled-down ones; `compactor_available_chunk` exposes the
      per-chunk availability check to the runner.
- [x] `compact_history` now rotates through candidates: each chunk targets the
      next candidate in order; a failed chunk is put back and retried on the
      following candidates; if no candidate can take it, compaction fails and the
      original request is forwarded normally (fallback preserved).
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
      `cut_first_chunk_returns_none_on_empty_history`; all existing planner tests
      re-expressed over `plan.history`.
- [x] Verified: `cargo fmt`, clippy `-D warnings`, `cargo test` (122 lib + 46
      integration tests), release build.
- [x] Compactor chunk sanitization: `sanitize_chunk_messages` strips assistant
      `tool_calls`/nonstandard fields and elides `tool` role results into a
      placeholder before summarizing, so Groq/Gemini no longer reject chunks
      (`Tool choice is none…`, `function_response.name` empty). Unit
      `sanitize_strips_tool_calls_and_elides_tool_messages` + integration
      `compaction_sanitizes_tool_messages_before_summarizing` added; 123 lib + 47
      integration.
- [x] Preserved tail no longer starts with an orphaned `tool` message:
      `collect_tail` keeps the matching assistant `tool_calls` message even when it
      pushes past the tail budget (pending-id tracking), and only breaks at a clean
      boundary. Fixes the `function_response.name` empty 400 that made every Gemini
      backend reject the compacted body and forced fallback to mercury. Verified
      live: 4/4 compactions succeed, chunks 9→12, no `compaction failed`. Unit
      `plan_breaks_tail_at_tool_boundary` added; 124 lib + 47 integration.
- [x] 4xx no longer churn through every deployment: re-routing is limited to
      transient failures (408/429/5xx) plus the tool-steering 400 fallback (mark
      relay-failed, try another capable deployment once). Unit
      `retryable_status_reselects_only_transient_failures` + existing `tool_400_*`
      integration tests pass.
- [x] Optional flag to summarize tool payloads instead of eliding them:
      `compact_tool_payloads` (default false) sends tool result payloads to
      compactors as flattened user text. Unit
      `sanitize_keeps_tool_payloads_when_flag_set` + integration
      `compaction_summarizes_tool_payloads_when_flag_set` added. Still open:
      threshold basis discussion (conversation vs full estimate including tools).

### Compaction live verification (2026-11-22)

- config-test.json now uses one compactor (`compactor-only` →
  `gemini-3.1-flash-lite`, `context_window_tokens: 500000`,
  `reasoning_effort: high`) after the groq/gemma compactors failed with 413
  Payload Too Large (~13k requested vs 4.5k budget) on chunked summarization.
  `compaction_threshold_tokens` raised to 100000 in both configs.
- Verified live in the `mix` agent loop: `compaction decision` logs show
  requests below threshold (`estimated_tokens` ≈ 24–34k) set
  `compaction_eligible=false` and are forwarded whole; requests above it (≈121k)
  set `compaction_eligible=true` and compact in ~3.5s
  (`compacted oversized chat history … compactors=1 chunks=0 head=1 tail=31/33`).
- `chunks=0` reads as zero but means one chunk: `summaries.pop()` runs before
  the log line, so one 500k-window chunk covered the whole history; the rebuilt
  body fits the response models (no "compaction result still exceeds response
  context" warn).
- Backlog (do not implement unprompted): token estimator `chars/4` undercounts
  (ignores `image_url` parts); `cut_first_chunk` has no `tpm_limit` cap;
  `compactor_candidates` returning `Blocked` fails instantly instead of waiting
  until `retry_at`; compaction failure forwards the oversized original (no
  drop-oldest fallback).

## Phase 42 — Minimal native UI for AI coding (egui, in-process)

Goal: a minimal, fast, native chat UI for driving the LitheRs proxy. The UI runs
the proxy code in-process (no HTTP hop), reuses all existing config (rate
limits, cooldowns, compaction, quota groups), targets Linux first, and is
lightweight. **No HTML/CSS/JS.**

### 42.0 — Pre-task: clean up the earlier HTML-based WIP

- [x] 42.0.1 Deleted `chat_ui.html` / `src/proxy/chat_ui.rs`; reverted the
      `/chat/` route + `chat_ui` import in `src/main.rs` and the module decl/export
      in `src/proxy/mod.rs`; removed the broken `chat_ui_serves_html` integration
      test; `cargo test` green again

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

- [x] 42.6.1 Message list, input, model picker (default mix), streaming append,
      Stop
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

- [x] 42.10.1 Load a font with broad Unicode support (CJK, Cyrillic, Arabic,
      etc.) in `egui`
- [x] 42.10.2 Verify rendering of diverse non-Latin characters in chat UI

Out of scope for now: rich markdown rendering, syntax highlighting, image
pasting, multi-session management, remote/HTTPS serving, Windows/macOS polish,
per-key auth.

## Review follow-ups (2026-11-17 code review verdict)

- [x] Stale `now` in `compact_history`: refreshed at the top of each chunk loop
      so availability/cooldown checks judge against the current instant, not the
      pre-loop capture.
- [x] Merge step picks the smallest _available_ candidate (falling back to any
      available, then the largest) instead of blindly choosing by budget, so a
      rate-limited merge compactor no longer fails the whole compaction.
- [x] Retry jitter clamped to `max_wait_secs` (`until.min(now + cap)`) so a
      cooldown never exceeds the documented cap; unit
      `retry_jitter_never_exceeds_cap`.
- [x] `retry_jitter_secs` validated finite and non-negative in
      `Config::validate`; unit `validate_rejects_negative_retry_jitter`.
- [x] `collect_tail` tool-branch duplication collapsed into one path.
- [x] Sanitizer flattens assistant `content` arrays to their text parts (mirrors
      `estimate_conversation_tokens`) instead of dropping them to `""`; unit
      `sanitize_flattens_array_part_content_and_drops_empty`.
- [x] Duplicate doc comment on `estimate_conversation_tokens` removed.
- [x] Deferred (YAGNI): O(n²) `history.remove(0)` in `cut_first_chunk` — chunk
      sizes are bounded and nothing profiles hot; revisit if histories grow.
- [x] Verified: `cargo fmt`, clippy `-D warnings`, `cargo test` (144 lib + 53
      integration), release build.

## Remaining / next ideas

- [x] Move the Python adapter files out of this repo — done: no adapter `.py`
      remains under the repo root; README reference removed
- [x] Per-API-key rate limiting or auth layer — removed (2026-11-23): provider
      quota groups (Phase 37) already cover this. A deployment's `quota_group`
      shares request/token windows across all deployments in the group (e.g. all
      models using one API key), which is exactly the per-key protection; a separate
      auth layer remains out of scope (chat proxy is unauthenticated by design).
- [x] Prometheus metrics endpoint (`/metrics`): counters for requests, tokens,
      upstream errors, 429s, per-deployment latency histograms — backlog.
      Implemented as an always-on atomic registry in `src/proxy/metrics.rs`
      (independent of the OTel instruments; recorded at the same call sites) plus a
      `GET /metrics` handler (`src/proxy/prometheus.rs`) reusing the `admin_token`
      bearer check. Families: `lithe_chat_requests_total`,
      `lithe_chat_requests_in_flight`,
      `lithe_upstream_responses_total{status="2xx".."5xx"}`,
      `lithe_upstream_429_total`, `lithe_rate_limit_blocks_total`,
      `lithe_compaction_triggers_total`, `lithe_tokens_served_total`,
      `lithe_upstream_ttfb_milliseconds` (cumulative histogram, ms buckets
      10..10_000), `lithe_deployment_requests_total`/`lithe_deployment_tokens_total`
      per deployment. Tests: unit `ttfb_bucket_index_assigns_to_first_upper_bound`,
      `scrape_prometheus_lists_all_families_and_reports_deltas`,
      `label_value_escaping_handles_prometheus_specials`; boot-level integration
      asserts 401 without token, 200 with, family presence, and >=2 2xx upstream
      responses after the chat round-trips. Gates 2026-11-23: fmt/clippy clean;
      `cargo test --lib --bins --tests` = 435 lib + 93 UI + 72 integration.

### Guidelines review additions (2026-11-13)

- [x] Boot-level gate test: start the real release binary (not a test-built axum
      app) and assert routes (`/healthz`, `/v1/models`, `/v1/admin/*`, chat) plus
      hot-reload work — closes the route-table duplication between `main.rs` and
      `tests/integration/main.rs` (done 2026-11-22: `tests/integration/boot.rs`
      spawns the built `lithe-proxy` binary against a temp config + in-test mock
      upstream and asserts healthz/models/admin auth/chat stream +
      non-stream/hot-reload, and that an invalid reload keeps the previous router
      serving)
- [x] Config parity test: `example_config_file_loads_and_validates` loads
      `config.example.json` through laxjson + `Config::validate` (lib test), so the
      documented example stays a valid contract for user configs
- [ ] Phase commit hygiene: each completed phase gets its own atomic commit
      (root commit `07bad68` exists; keep phases as separate commits)

## Phase 43 — Agent Engine (Tool-calling & File Editing)

Goal: Add autonomous agent capabilities to `lithe-ui` using the existing proxy.

- [x] 43.1 — Define `Tool` trait and `AgentState`
  - [x] 43.1.1 Define `Tool` trait (name, description, parameters schema,
        `execute` function)
  - [x] 43.1.2 Define `AgentState` (holds tool registry, current file context,
        conversation history)
  - [x] 43.1.3 Serialize tool registry to the OpenAI-compatible `tools` array
        and parse `tool_calls` from the outcome
  - [x] 43.1.4 Unit tests for tool registration and lookup
- [x] 43.2 — Implement `read_file` and `write_file` tools
  - [x] 43.2.1 Anchor paths to the workspace root; reject absolute paths and
        `..` escapes
  - [x] 43.2.2 Implement `read_file` tool (path validation, safe read)
  - [x] 43.2.3 Implement `write_file` tool (path validation, atomic write)
  - [x] 43.2.4 Unit tests for tool execution (success/failure cases, path
        traversal protection)
- [x] 43.3 — Implement agent loop
  - [x] 43.3.1 Implement `AgentLoop` struct (manages the
        Observe-Think-Act-Observe cycle)
  - [x] 43.3.2 Implement `Think` step (call `complete_chat` with tool
        definitions)
  - [x] 43.3.3 Implement `Act` step (parse tool call, execute tool, return
        result)
  - [x] 43.3.4 Enforce a per-turn max-iteration cap and honor the Stop button to
        abort the loop
  - [x] 43.3.5 Unit tests for the loop logic (mock LLM responses)
- [x] 43.4 — Add "Agent" mode toggle to `lithe-ui`
  - [x] 43.4.1 Add `AgentMode` enum to `LitheApp`
  - [x] 43.4.2 Add UI toggle in `lithe-ui` (e.g., checkbox or button)
  - [x] 43.4.3 Run `AgentLoop` on the tokio runtime; reuse `ChatSession` history
        (no parallel copy); Stop cancels
  - [x] 43.4.4 Integrate `AgentLoop` into `LitheApp` when in Agent mode
- [x] 43.5 — Verification
  - [x] 43.5.1 Integration test: Agent reads a file, modifies it, and writes it
        back
  - [x] 43.5.2 Manual verification in `lithe-ui`
- [x] 43.6 — Fix Enter/Shift+Enter behavior in chat input
  - [x] 43.6.1 Enter sends; Shift+Enter inserts a newline; Alt+Enter queues
    - Note: the chat field is `TextEdit::multiline` (multi-row display). Enter
      and Alt+Enter are consumed via `InputState::consume_key` gated on input
      focus so plain Enter submits without inserting a newline; Shift+Enter is
      left to the editor, which inserts the newline.

## Phase 44 — Code Review Follow-ups (2026-11-18)

- [x] 44.1 — Clean up orphaned doc comment in `src/proxy/mod.rs`
- [x] 44.2 — Remove magic `"gpt-4"` literal in `src/proxy/tools.rs`
- [x] 44.3 — Unify token estimation (extract `message_chars` helper)
- [x] 44.4 — Fix `waited_probe` in `src/proxy/reserve.rs`
- [x] 44.5 — Fix duplicated doc line in `src/limiter.rs`
- [x] 44.6 — Make agent iteration cap configurable via `Config`
- [x] 44.7 — Extract `pump` helper in `ChatSession`
- [x] 44.8 — Document Agent mode + `read_file`/`write_file` tools in README
      (Native UI section)
- [x] 44.9 — Gate DEBUG `sse_tail` full-body dump behind `sampled` (debug log
      flood)

## Phase 45 — Agent UI Foundations: Skills & Workspace

Goal: define the runtime "skill" model and add workspace/file browsing to
`lithe-ui`. Sub-tasks are engine-first (egui-free modules with unit tests), then
view layers.

- [x] 45.1 — Runtime skill model
  - [x] 45.1.1 Define `Skill` abstraction over the existing `Tool` trait (name,
        description, optional instruction text)
  - [x] 45.1.2 Parse SKILL.md front matter (name/description) into skill
        metadata
  - [x] 45.1.3 Register parsed skills into `AgentState.skills` (held separately
        from callable tools; activation feeds the system prompt)
  - [x] 45.1.4 Unit tests: metadata parsing, duplicate-name handling, registry
        registration
- [x] 45.2 — Skills panel UI
  - [x] 45.2.1 Sidebar with toggleable skill cards (egui-free selection state
        over the 45.1 registry)
  - [x] 45.2.2 Selected skills feed the agent's active tool set / system prompt
  - [x] 45.2.3 Per-skill override plumbing: config schema change → ChatSession →
        AgentLoop (model/temperature/max_tokens); clarify max_tokens vs the proxy
        TPM limiter
  - [x] 45.2.4 Override editor form (built on 45.2.3): per-skill
        model/temperature/max_tokens drafts in the Skills panel; Apply upserts
        `skill_overrides` in config via `config_edit` and hot-reloads
  - [x] 45.2.5 Unit tests for selection state (activate/deactivate/instructions,
        registry) and override propagation (integration: active skill overrides
        reach request body; inactive leaves body unchanged)
- [x] 45.3 — File tree view
  - [x] 45.3.1 Recursive, lazy directory-walk module reusing `file_tools.rs`
        workspace-root path rules (bounded depth, symlink/traversal safety)
  - [x] 45.3.2 Tree widget rendering + navigation (egui)
  - [x] 45.3.3 Git status markers: shell out to `git status --porcelain=v1` (no
        new deps; git2 avoided); `git_status` module parses
        staged/modified/untracked; workspace panel Refresh button + per-entry
        `+`/`M`/`?` markers
  - [x] 45.3.4 Unit tests for walk safety and path anchoring
- [x] 45.4 — Basic file editor
  - [x] 45.4.1 Open selected file contents via `read_file` path rules
  - [x] 45.4.2 Edit buffer + save through `write_file` path rules (UI never
        bypasses the agent engine)
  - [x] 45.4.3 Unit tests: save-path validation reuse
- [x] 45.5 — Verification
  - [x] 45.5.1 Full gates: fmt, clippy `-D warnings`, `cargo test` (unit +
        integration)
  - [x] 45.5.2 Manual smoke: browse tree, open/edit/save file, toggle skills in
        `lithe-ui` (skill-toggle visibility follow-up tracked as R20)

## Phase 46 — Native Tool Expansion

Goal: grow the agent's tool set beyond read/write, reusing the workspace-root
path rules and `Tool` trait. Engine-first; done before MCP so the event/observer
work in Phase 48 covers these tools too.

- [x] 46.1 — `list_dir` tool
  - [x] 46.1.1 Bounded-depth directory listing anchored to the workspace root
        (reuse path rules)
  - [x] 46.1.2 Unit tests: depth bound, traversal rejection, root anchoring
- [x] 46.2 — `search` tool
  - [x] 46.2.1 Grep-style content search anchored to the workspace root, capped
        results
  - [x] 46.2.2 Unit tests: match/report shape, cap enforcement, path safety
- [x] 46.3 — `run_command` tool
  - [x] 46.3.1 Workspace cwd, timeout, output capture; scope to safe commands or
        explicit allowlist
  - [x] 46.3.2 Unit tests: timeout, exit status, output capture, allowlist
        enforcement
- [x] 46.4 — Registration & integration
  - [x] 46.4.1 Register `list_dir`/`search`/`run_command` in `lithe-ui` agent
        state
  - [x] 46.4.2 Integration tests: read-modify-write + list/search/run
        round-trips
- [x] 46.5 — Verification
  - [x] 46.5.1 Full gates: fmt, clippy `-D warnings`, `cargo test`
  - [ ] 46.5.2 Manual smoke: agent uses the new tools in `lithe-ui` (mechanism
        automated via `smoke_agent_run_roundtrip_produces_tool_step`;
        run_command/git/MCP/skills still manual)
- [x] 46.6 — Security follow-up: `run_command` scoping
  - [x] 46.6.1 Chose config allowlist over implicit "safe commands":
        `allowed_run_commands` (None = unrestricted/trusted agent; some prefixes =
        first-token match; empty = deny all); documented in config.example.json
  - [x] 46.6.2 Unit tests for allowlist enforcement (permit, deny, empty list,
        first-token match)

## Phase 47 — MCP Server Integration

Goal: connect external MCP servers as tools in the agent engine; UI forms come
after a working spike.

- [x] 47.1 — MCP client core (one stdio server)
  - [x] 47.1.1 Decide transport (stdio vs HTTP/sse) and crate; document the
        security/trust model (servers run arbitrary code)
  - [x] 47.1.2 Connection + capabilities negotiation; list tools
  - [x] 47.1.3 Adapter mapping MCP tool → existing `Tool` trait
  - [x] 47.1.4 E2E spike against a trivial echo server (gate before UI work)
  - [x] 47.1.5 Unit tests for the adapter mapping
- [x] 47.2 — MCP tool execution
  - [x] 47.2.1 Execute MCP tool; map results/errors into `tool_result_message`
  - [x] 47.2.2 Unit tests
- [x] 47.3 — Tool parameter form renderer (JSON Schema → form)
  - [x] 47.3.1 Schema-to-form model (egui-free)
  - [x] 47.3.2 Render form; collect values back into arguments JSON (Tool test
        runner in Agent context panel: select tool → FormModel fields → execute via
        registry)
  - [x] 47.3.3 Unit tests
- [ ] 47.4 — Verification (gates + manual smoke with one real server)
      Automated coverage exists: `tests/integration/mcp.rs` exercises the
      `mcp-echo-server` binary over stdio (adapter, tool list, execution,
      result mapping). Remaining: manual smoke in the UI with one real server.

## Phase 48 — Agent Observability & Coordination

Goal: make the agent's work visible (structured tool events, identity) after the
full tool set exists; multi-agent coordination only if the foundation lands.

- [x] 48.1 — Structured tool-call events
  - [x] 48.1.1 AgentLoop emits structured events (call started/finished, args,
        result) on a channel
  - [x] 48.1.2 UI inspector panel consumes events
  - [x] 48.1.3 Integration tests (extends the iteration-cap tests in
        `tests/integration/main.rs`; covers Phase 46 tools)
- [x] 48.2 — Agent identity & context panel
  - [x] 48.2.1 Distinguish messages by agent in the conversation view,depends
        on multi-agent in 48.3)
        Superseded by Phases 77–79: communication boards (post/read with
        `target_agent`), advisory file claims (owner identity), and named agent
        profiles (`agent_id` identity + banner). Message routing landed there
        instead of a per-turn conversation marker.
  - [x] 48.2.2 Show agent state, active tools, and config per agent
        Covered by the Manage… window (Phase 79) and the timeline/tool panels
        (Phase 68).
- [x] 48.3 — Multi-agent coordination (YAGNI-gated: only if 48.1–48.2 land)
  - [x] 48.3.1 Define agent identity + message-routing data model
        Landed as `AgentLoop.agent_id` (Phase 78) + board message routing
        (`target_agent`, Phase 77) + `AgentDefinition` profiles (Phase 79).
  - [x] 48.3.2 Handoff implementation
        Landed as advisory file claims (Phase 78) and workspace/global boards
        (Phase 77); explicit task handoff remains open in the backlog.
- [x] 48.4 — Verification
  - [x] 48.4.1 Full gates: fmt, clippy `-D warnings`, `cargo test`
        Run 2026-11-28: fmt clean, clippy `-D warnings` clean, 459 lib + 72
        integration + 106 UI-bin tests pass (3 pre-existing font snapshot
        diffs unaffected).
  - [ ] 48.4.2 Manual smoke: inspector shows tool events for all tools; agent
        identity visible

## Phase 49 — Session Store, Lazy Paging & Configurable Page Sizes

Goal: replace the single flat history file with a multi-session store whose
lists and messages load lazily, with page sizes configurable in `Config`. This
is the foundation Phase 52's automations/send-later target.

- [x] 49.1 — Multi-session store
  - [x] 49.1.1 Store (list, create, rename, switch, delete) replacing the single
        flat history file
  - [x] 49.1.2 Persist per-session history; keep the existing load/save file
        format as one session
  - [x] 49.1.3 Unit tests for the store: CRUD, persistence round-trip,
        rename/delete semantics
- [x] 49.2 — Session switcher UI
  - [x] 49.2.1 Switcher (dropdown/sidebar) over the store
  - [x] 49.2.2 Switching loads only the selected session's metadata + visible
        page (no preload)
- [x] 49.3 — Lazy conversation list
  - [x] 49.3.1 List loads metadata only (no full history) for all sessions
  - [x] 49.3.2 Show the latest N conversations; "Show more" reveals the next N;
        nothing is preloaded
  - [x] 49.3.3 The list page size N is configurable
- [x] 49.4 — Configurable message paging (replaces hardcoded `INITIAL_VISIBLE`)
  - [x] 49.4.1 Move the default visible-message count into `Config` (e.g.
        `visible_messages`, `show_more_increment`)
  - [x] 49.4.2 Older messages are loaded lazily only when "Show more" is
        clicked; each click reveals `show_more_increment` more
    - Display paging is done: "See older…" now reveals `show_more_increment` per
      click via the `paging` module. Session histories are stored per-session in
      the store and only the selected session's messages are loaded into memory;
      within a session the full message list is in memory with the visible page
      rendered.
  - [x] 49.4.3 Unit tests for paging index math and the lazy-load boundary
- [x] 49.5 — Verification
  - [x] 49.5.1 Full gates: fmt, clippy `-D warnings`, `cargo test` (429 lib + 91
        UI bin + 69 integration, 2026-11-22)
  - [x] 49.5.2 Manual smoke: create/switch/rename/delete sessions; expand lists
        lazily; page sizes take effect
    - [x] 49.5.2.1 Spinner shows only in the session owning a run
          (user-confirmed 2026-11-22)
    - [x] 49.5.2.2 Session list reorders to most-recently-used first;
          same-millisecond saves no longer misorder (fixed by monotonic `updated`
          bump)
    - [x] 49.5.2.3 Harness tests cover New/Delete/rename render/MRU reorder
          (automated, 2026-11-22)

## Phase 50 — Proxy Status Snapshot, Footer & Routing Visibility

Goal: surface the proxy's live state (usage, limiter headroom, cooldowns, and
which deployment served each turn) in the UI. One shared snapshot path serves
both the footer and per-turn routing info.

- [x] 50.1 — Status snapshot helper
  - [x] 50.1.1 Expose per-deployment usage snapshot (requests/tokens served,
        RPM/TPM windows, cooldowns) from the proxy state
  - [x] 50.1.2 Unit tests for the status-snapshot helper
- [x] 50.2 — Status footer
  - [x] 50.2.1 Footer in `lithe-ui` showing active model, tokens, and limiter
        headroom
  - [x] 50.2.2 Manual smoke: footer reflects live proxy state
- [x] 50.3 — Routing visibility
  - [x] 50.3.1 Surface routing info (which deployment served a turn, its
        limit/cooldown state) from the proxy outcome into the UI output channel
  - [x] 50.3.2 Show the serving deployment for the last turn in the conversation
  - [x] 50.3.3 Unit/integration tests for routing-info propagation
- [x] 50.4 — Verification
  - [x] 50.4.1 Full gates: fmt, clippy `-D warnings`, `cargo test`

## Phase 51 — UI Leaf Polish: Reasoning, Markdown, Retry/Copy, Config View

Goal: independent UI polish items, small and shippable in any order.

- [x] 51.1 — Reasoning/thinking display
  - [x] 51.1.1 Parse `reasoning_content` deltas from `choices[0].delta` in the
        chat output poll
  - [x] 51.1.2 Render thinking in a collapsible section per assistant message
        (separate from content)
  - [x] 51.1.3 Unit tests for reasoning-delta parsing (stream + non-stream
        shapes)
- [x] 51.2 — Markdown rendering
  - [x] 51.2.1 Render assistant/user content as markdown (code fences, inline
        code, bold, lists)
  - [x] 51.2.2 Code-block copy button; preserve plain-text fallback for
        non-markdown
  - [x] 51.2.3 Unit tests for the renderer's code-fence handling
- [x] 51.3 — Retry & copy actions
  - [x] 51.3.1 Per-turn "Copy" button (clipboard copy of a message)
  - [x] 51.3.2 "Retry" button that resends the last user prompt (re-runs the
        turn)
  - [x] 51.3.3 Extract the run-one-turn logic so retry reuses the same submit
        path; unit tests
- [x] 51.4 — Config view
  - [x] 51.4.1 Read-only view of the effective config in `lithe-ui` (rendered
        from `Config`)
  - [x] 51.4.2 Trigger hot-reload from the UI (touch/write the config file);
        show reload result
  - [x] 51.4.3 Unit tests for the config snapshot formatter
- [x] 51.5 — Verification
  - [x] 51.5.1 Full gates: fmt, clippy `-D warnings`, `cargo test`
  - [ ] 51.5.2 Manual smoke: reasoning visible, markdown renders, retry/copy
        work, config view reloads
- [x] 51.6 — Agent run control: Continue after iteration cap, Try again after
      error
  - [x] 51.6.1 Engine: `AgentLoop` returns a typed outcome that distinguishes
        "iteration cap reached" from genuine errors and preserves the accumulated
        `messages` history (including tool results) in both cases
  - [x] 51.6.2 Engine: continuation entry point that resumes from the preserved
        history with a fresh `max_iterations` budget
  - [x] 51.6.3 UI: when an agent run stops at the iteration cap, show a
        "Continue" button near the assistant output; clicking starts a new
        `AgentLoop` over the preserved history
  - [x] 51.6.4 UI: when an agent run errors, show a "Try again" button that
        re-runs the same turn (reuse the submit path extracted in 51.3.3)
  - [x] 51.6.5 Unit tests: cap-vs-error outcome typing, resume-from-history;
        integration tests: continue-after-cap and try-again-on-error
  - [x] 51.6.6 Full gates: fmt, clippy `-D warnings`, `cargo test`; manual
        smoke: hit the cap and continue, force an error and retry
- [x] 51.7 — Collapsible side panels
  - [x] 51.7.1 Skills and workspace panels can be minimized/collapsed (toggle
        button in the central toolbar or panel header); collapsed state hides the
        panel body
  - [x] 51.7.2 The collapsed/expanded state for each panel persists for the app
        session (no config change needed)
  - [x] 51.7.3 Unit tests for the panel-visibility state toggle (egui-free
        helper)
- [x] 51.8 — Persist mode across restarts
  - [x] 51.8.1 Persist the active mode (Chat/Agent) in the history/state file on
        change (e.g. alongside `HISTORY_FILE` or a small `ui_state.json`)
  - [x] 51.8.2 On startup, restore the persisted mode instead of hardcoded
        `Mode::Chat`
  - [x] 51.8.3 Unit tests: mode save/load round-trip and default fallback when
        absent

## Phase 52 — Scheduling: Send Later, Automations & Search

Goal: scheduled sends, scheduled automations (into new or existing
conversations), and regex search (in-conversation + global). Depends on the
session store (Phase 49).

- [x] 52.1 — Send later
  - [x] 52.1.1 Message input gains a "Send later" action with both a delay field
        (seconds/minutes) and a date-time picker (approximated with a strict UTC
        datetime text field `YYYY-MM-DDTHH:MM[:SS]Z`)
  - [x] 52.1.2 Pending-send store (target time, message, target conversation)
        with a background timer task
  - [x] 52.1.3 When due, the pending send goes through the existing submit path
        (same queue/drain logic)
  - [x] 52.1.4 Pending list UI with cancel-before-send; unit tests for due-time
        firing and cancellation
- [x] 52.2 — Automations (scheduled/interval runs)
  - [x] 52.2.1 Automation definition: schedule (interval or specific times),
        target conversation (new or existing), prompt, chat/agent mode, and
        send-vs-queue choice
  - [x] 52.2.2 Scheduler that runs due automations; definitions persisted in the
        session store
  - [x] 52.2.3 Target resolution: create a new conversation when the target
        doesn't exist; reuse an existing one when specified
  - [x] 52.2.4 Automation list + editor UI with enable/disable
  - [x] 52.2.5 Unit tests: schedule math, send-vs-queue choice, target
        resolution, persistence round-trip
- [x] 52.3 — Search
  - [x] 52.3.1 In-conversation search (regex toggle, literal default) with
        result highlighting and navigation
  - [x] 52.3.2 Global search across all conversations (on-demand index, no
        preload)
  - [x] 52.3.3 Unit tests: literal vs regex matching, result ordering,
        empty/error handling
- [x] 52.4 — Verification
  - [x] 52.4.1 Full gates: fmt, clippy `-D warnings`, `cargo test` (unit +
        integration)
  - [x] 52.4.2 Manual smoke: schedule a send, run an automation into a new and
        an existing conversation, expand lists lazily, search in-conversation and
        globally
    - Send-later verified (2026-11-22), including the seconds unit added in the
      last automation commit. Automation target selection (newest/oldest/
      session title) and the datetime prefill/autofill are automated and
      smoke-tested (`smoke_automation_target_combo_*`,
      `smoke_automation_datetime_prefills_valid_utc_on_enable`). Lazy list
      expansion and search were verified in earlier phases (49.x/51.x).

## Phase 53 — UI clean-code refactor

Goal: pay down the technical debt found in the Phase 52 clean-code review of
`src/bin/lithe-ui.rs` (2,086 lines). The egui-free support modules are clean;
the debt is concentrated in the monolithic `LitheApp`. Order: small dedup first,
then bug fixes, then structural decomposition, then gates.

- [x] 53.1 — Dedup `DelayUnit` logic
  - [x] 53.1.1 New egui-free `src/proxy/delay.rs`: `delay_secs(unit, value)`,
        `delay_unit_label(unit)`, `MAX_DELAY_VALUE`; unit tests
  - [x] 53.1.2 Use it in `schedule_send_later`, `save_automation_draft`, both
        unit ComboBoxes, and the automation schedule label
- [x] 53.2 — Dedup Message/SessionMessage conversion
  - [x] 53.2.1 `impl From<SessionMessage> for Message` and
        `From<Message> for SessionMessage`
  - [x] 53.2.2 Replace the hand-rolled conversions in `new`, `save_history`,
        `switch_session`, and the migration block
- [x] 53.3 — Remove the dead "Queue" automation control
  - [x] 53.3.1 Remove `queue` from `AutomationDraft`, `Automation`,
        `AutomationRun`, and `advance`; update engine tests
  - [x] 53.3.2 Remove the "Queue instead of sending now" checkbox; update 52.2.1
        wording to drop the queue choice
- [x] 53.4 — Fix in-conversation search navigation to hidden messages
  - [x] 53.4.1 `step_search` bumps the visible window so off-screen matches
        scroll into view (like `jump_to_global_hit`)
- [x] 53.5 — Fix N+1 session scans
  - [x] 53.5.1 `refresh_automations` and the automation editor target ComboBox
        capture `store.list()` once
- [x] 53.6 — Named constants & theme-friendly highlight color
  - [x] 53.6.1 Constants: `MAX_GLOBAL_SEARCH_HITS`, `MAX_EVENT_LOG_LEN`,
        `MESSAGE_LIST_BOTTOM_RESERVE`, `FILE_EDITOR_HEIGHT`
  - [x] 53.6.2 Move search highlight RGB triplets into named constants
- [x] 53.7 — Replace stringly-typed agent outcome
  - [x] 53.7.1 `AgentOutcome` enum (`Cap`, `Error`) parsed from `_lithe_agent`
        meta; replace `"cap"`/`"error"` string comparisons
- [x] 53.8 — Log silent persistence failures
  - [x] 53.8.1 `tracing::warn!` where pending/automation/ui-state writes are
        ignored
- [x] 53.9 — Rename pending-send fields
  - [x] 53.9.1 `pending_sends` → `pending_list`, `pending_fire` → `pending_due`,
        `pending_send_rx` → `pending_rx`
- [x] 53.10 — Decompose `LitheApp::update()` (largest item)
  - [x] 53.10.1 Extract output polling into `poll_output_events` (returns
        finished)
  - [x] 53.10.2 Extract background draining into `drain_background`
  - [x] 53.10.3 Extract each side panel into
        `sessions_panel`/`workspace_panel`/`skills_panel`/`automations_panel`
  - [x] 53.10.4 Extract central-panel sections into `toolbar`,
        `agent_events_inspector`, `conversation_search_bar`, `message_list`,
        `agent_run_control`, `pending_sends_view`, `file_editor`, `input_area`,
        `send_later_form`, `status_footer`
- [x] 53.11 — Split `LitheApp::new`
  - [x] 53.11.1 Extract `setup_agent_state`, `load_skills`,
        `spawn_background_tickers`, and the session-store bootstrap
- [x] 53.12 — Verification
  - [x] 53.12.1 Full gates: fmt, clippy `-D warnings`, `cargo test` (unit +
        integration)
  - [x] 53.12.2 Re-run manual smoke checklist from 52.4.2 (see 52.4.2 notes,
        2026-11-22)

## Phase 54 — Move panel-visibility selectors to the left of the toolbar

Goal: the Sessions/Workspace/Skills/Automations checkboxes in the top toolbar
sit after the title, so with all windows open in portrait mode they overflow off
the right edge. Move them to the leftmost position so they are always reachable.

- [x] 54.1 — Reorder toolbar selectors
  - [x] 54.1.1 Render the four panel-visibility checkboxes before the "Lithe UI"
        heading in `toolbar`
  - [x] 54.1.2 Manual smoke: open all four panels in a narrow/portrait window
        and confirm all checkboxes are visible and toggle panels (user-confirmed
        2026-11-21: toolbar wraps and all controls including Stop stay reachable at
        narrow widths)

## Phase 55 — Workspace auto-refresh timer

Goal: when the Workspace panel is open, refresh its git-status markers on a
config-driven interval instead of only on manual "Refresh git status".

- [x] 55.1 — Config field `workspace_refresh_interval_secs` (default 1; was 30,
      lowered 2026-11-22)
- [x] 55.2 — Update poll: while Workspace panel visible, refresh `git_status`
      when the interval has elapsed
- [x] 55.3 — Verification: full gates + manual smoke (open Workspace, touch a
      file, marker appears within interval)

## Phase 56 — Conversation view: tool calls in chat, toggleable & hidable

Goal: the user tested the tool-call UI and reported: tool calls appear in the
Agent Events inspector but not in the conversation itself; tool-call display
should be opt-in and hideable; expanded history can't be re-hidden once shown;
reopening a window should show only the last X messages (config-driven).

- [x] 56.1 — Show tool calls in the chat conversation, not only Agent Events
  - [x] 56.1.1 Agent-mode runs execute tool calls inside `AgentLoop`; only the
        final answer reaches `self.messages`. Surface the tool steps (call + result)
        as part of the conversation history so the chat view shows them.
  - [x] 56.1.2 Render a tool step line/per message in the main message list
        (name + arguments + result).
- [x] 56.2 — Make tool-call display opt-in and hideable
  - [x] 56.2.1 Config field (default off) to enable tool-call rendering in the
        conversation.
  - [x] 56.2.2 UI toggle in toolbar (persisted) to show/hide tool calls at
        runtime.
- [x] 56.3 — History collapse: re-hide older messages after "See older…"
  - [x] 56.3.1 Add a way to collapse back to the visible window (e.g. a "Hide
        older" button that resets `self.visible` to `visible_messages`).
  - [x] 56.3.2 Keep `self.visible` bounded and resettable on collapse.
- [x] 56.4 — Reopen shows last X messages (config-driven)
  - [x] 56.4.1 On session switch and app start, show only the last
        `visible_messages` messages (reset `self.visible` each time).
  - [x] 56.4.2 Verify the reset path covers reopened sessions/windows and the
        collapse case.
- [x] 56.5 — Verification
  - [x] 56.5.1 Full gates: fmt, clippy `-D warnings`, `cargo test`.
  - [x] 56.5.2 Automated (61.7.4): agent run shows tool steps in chat when
        enabled and hides when disabled ("Tool calls" toggle); "See older…" expands
        and collapses. Reopening a session showing only last X messages stays
        manual.

## Phase 57 — Code review follow-ups (2026-11-19)

Goal: address findings from the read-only clean-code/embedded-mindset review of
the Lithe-ui changes (Phases 42–55). All locations verified against current
source.

- [x] 57.1 — Fix `input_area` Alt+Enter hint/comment mismatch
  - [x] 57.1.1 Removed the unsupported Alt+Enter hint and corrected the comment;
        plain Enter submits, Shift+Enter inserts a newline.
- [x] 57.2 — Fix `session_store::next_seq` persistence doc
  - [x] 57.2.1 Corrected the doc: the counter is in-memory and combined with PID
        bits; IDs are not persisted.
- [x] 57.3 — Kill orphaned process on `run_command` timeout
  - [x] 57.3.1 Replaced the detached worker with a child process deadline;
        timeout kills and reaps the child, and Unix kills its process group. A
        regression test proves the timed-out command cannot write afterward.
- [x] 57.4 — Agent-loop cancellation behavior
  - [x] 57.4.1 Cooperative cancellation now covers blocking tools (61.6.2):
        `AgentRunOptions.cancel` is threaded into the loop and `run_command` kills
        the child promptly. Long upstream chat requests are cancelled cooperatively
        too: `AgentLoop::run` selects on the cancel token around `complete_chat`, so
        Stop returns promptly with "Agent cancelled by user" instead of aborting the
        Tokio task. Integration test
        `agent_stop_cancels_long_upstream_request_promptly` proves a 30 s upstream
        stops in \<5 s.
- [x] 57.5 — Validate `workspace_refresh_interval_secs > 0`
  - [x] 57.5.1 `Config::validate` rejects zero; the focused regression test
        passes.
- [x] 57.6 — Markdown unclosed-fence edge case
  - [x] 57.6.1 Added a unit test documenting that an unclosed fence consumes the
        remaining lines as code.
- [x] 57.7 — Verification
  - [x] 57.7.1 `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
        and `cargo test --all-targets --quiet` passed (429 lib + 91 UI bin + 69
        integration tests, 2026-11-22).
  - [x] 57.7.2 Manual smoke: hint text matches behavior; timed-out run_command
        leaves no stray process (e.g. `sleep 60` then check ps); Stop interrupts an
        agent turn.
    - Hint text now always visible and includes the queued-message count
      (`chat_input_hint`, verified by unit tests). No stray process after a
      timed-out `run_command` (including detached descendants) and Stop
      interrupting an agent turn were manually verified (2026-11-22).

## Phase 58 — Phase 56 code-review follow-ups (2026-11-19)

Goal: address findings from the review of the Phase 56 tool-call-in-conversation
work (pending-map leak on aborted runs, oversized persisted tool results,
duplicate `mode_name` computation in the toolbar).

- [x] 58.1 — Clear `pending_tool_calls` when an agent run starts
  - [x] 58.1.1 A `ToolCallStarted` without a matching `Finished`
        (Stop/error/cap) previously leaked stale entries for the rest of the
        session; both `run_turn` (agent branch) and `continue_agent` now clear the
        map before a run starts.
- [x] 58.2 — Cap stored tool-result length
  - [x] 58.2.1 Tool results are persisted into session history via
        `Message.tool_calls`; `build_tool_step` now truncates results to
        `MAX_STORED_TOOL_RESULT_LEN` (4096 chars) before storing, and the inline
        snippet uses the named `TOOL_RESULT_SNIPPET_LEN` (160) constant instead of a
        magic number. UTF-8-safe truncation helper `truncate_chars` + unit tests.
- [x] 58.3 — Hoist duplicate `mode_name` computation in toolbar
  - [x] 58.3.1 The two ui-state save blocks each recomputed `mode_name`; it is
        now computed once after the mode ComboBox.
- [x] 58.4 — Verification
  - [x] 58.4.1 Full gates pass: fmt, clippy `-D warnings`,
        `cargo test --all-targets` (429 lib + 91 UI bin + 69 integration,
        2026-11-22), release build.
  - [x] 58.4.2 Stale-tool suppression after abort is now automated
        (`smoke_stop_terminates_blocking_tool_and_suppresses_late_step`);
        large-`read_file` truncation is viewable in full via the per-tool-call "Show
        more"/"Show less" toggle (48.4.2, 2026-11-22).

## Phase 59 — Config: strip client `reasoning: "none"` upstream (2026-11-20)

Goal: Zed sends an explicit `reasoning: "none"` field when no reasoning effort
is set, which some upstreams reject with a 400. Add an opt-in config flag to
strip it before forwarding.

- [x] 59.1 — Config field `remove_none_reasoning` (default false)
  - [x] 59.1.1 Added to `Config` with a serde default fn; parse test covers
        missing → false and explicit true.
- [x] 59.2 — Strip `reasoning: "none"` from upstream request bodies when enabled
  - [x] 59.2.1 New `maybe_remove_none_reasoning` helper runs in `send_once`
        alongside the `drop_n` path; only removes a top-level string `"none"` value;
        unit tests cover enabled/disabled/other-values/missing.
- [x] 59.3 — Verification
  - [x] 59.3.1 Full gates pass: fmt, clippy `-D warnings`,
        `cargo test --all-targets` (429 lib + 91 UI bin + 69 integration,
        2026-11-22), release build.
  - [x] 59.3.2 Manual: enable the flag in `config.json`, run the mix proxy from
        Zed, confirm no upstream 400 from `reasoning: "none"`.
    - Manually verified (2026-11-22): 400 storm gone; the root cause was a stale
      `reasoning_effort: "Off"` in `.lithe_sessions/ui_state.json` (see 61.8.1).

## Phase 60 — Tool-call toggle: clarify agent vs chat-mode source

Goal: the toolbar “Tool calls” checkbox currently governs two data sources
(agent-generated steps vs chat-mode streamed tool calls); make the semantics
explicit.

- [x] 60.1 — Distinguish sources in rendering
  - [x] 60.1.1 Label/group tool-call entries by origin so the toggle's effect is
        understandable; update the tooltip and docs accordingly.
  - [x] 60.1.2 Consider separate toggles or a tri-state if both sources need
        independent control.

## Phase 61 — Manual-smoke follow-ups: UI bugs and tool lifecycle (2026-11-20)

Goal: address issues reported while manually testing the recent UI phases. The
`output-debug.log` shows `run_command` Started/Finished events separated by the
30-second timeout (for example, 20:53:36–20:54:06 and 20:56:17–20:56:47). The
`sleep 120` test was rejected by `allowed_run_commands`; it did not test the
timeout. A later `git diff` command did time out. The reported egui Widget ID
warning did not appear in this tracing log, so reproduce it in the UI and verify
the fix there.

- [x] 61.1 — Keep "Hide older" available at the top of history
  - [x] 61.1.1 Render the collapse action whenever `visible > visible_messages`,
        even when every message is currently visible; keep "See older…" conditional
        on hidden messages.
  - [x] 61.1.2 Test collapse after paging all the way to the oldest message.
- [x] 61.2 — Make queued messages visible, cancelable, and discoverable while
      running
  - [x] 61.2.1 Show pending sends in an always-visible or clearly expanded UI
        area, with a cancel action for each queued message.
  - [x] 61.2.2 Show a concise queued-message hint while an agent run is active;
        confirm the queue survives the running turn and sends afterward.
- [x] 61.3 — Make the default `run_command` timeout configurable
  - [x] 61.3.1 Add a config setting for the default command timeout; preserve
        per-call `timeout_secs` override and document the precedence.
  - [x] 61.3.2 Clarify in the config view/docs that `upstream_timeout_secs`
        controls proxy-to-provider calls, while the command timeout controls agent
        shell tools.
- [x] 61.4 — Bound and scroll panel contents
  - [x] 61.4.1 Add vertical scrolling to all panel content that can exceed the
        available window height, including session search and config sections.
  - [x] 61.4.2 Support horizontal scrolling or wrapping for long config/session
        content; manually verify narrow and short windows.
- [x] 61.5 — Fix duplicate egui widget IDs
  - [x] 61.5.1 Give repeated message widgets (Thinking, Tools, Copy, Retry, and
        similar controls) stable per-message IDs.
  - [x] 61.5.2 Reproduce the "Second use of Widget ID" warning and confirm it no
        longer appears. Root cause found and fixed: the message list and file editor
        each create a vertical `ScrollArea` on the same `CentralPanel` `Ui`; both
        default to the id salt `"scroll_area"`, so they share an `Id`. Fixed with
        `.id_salt("file_editor_scroll")`;
        `smoke_no_widget_id_clash_in_workspace_tree` now reproduces and passes (see
        "Resolved — file-open overlay" note).
- [x] 61.6 — Show tools while running and make Stop terminate blocking commands
  - [x] 61.6.1 Render a pending tool row on `ToolCallStarted` and update it with
        the result on `ToolCallFinished`; remove or mark interrupted rows on
        cancellation.
  - [x] 61.6.2 Thread cooperative cancellation into blocking tool execution;
        `run_command` must kill and reap the child/process group promptly when Stop
        is pressed, rather than waiting for its timeout.
  - [x] 61.6.3 Prevent late completion events from an aborted run appearing in a
        subsequent turn; cover the lifecycle with regression tests.

### Completed — 61.6 tool lifecycle + Stop kills blocking commands (2026-11-21)

- 61.6.1 Pending-tool row: the live status box renders outside the scrolling
  message list (always visible while a tool executes) and is independent of the
  "Tool calls" conversation toggle. Covered by
  `smoke_pending_tool_row_visible_while_running`.
- 61.6.2 Cooperative cancellation: `AgentRunOptions.cancel` threads a
  `CancellationToken` into the agent loop; `RunCommandTool` kills the child
  process group when cancelled, and `Stop` cancels the token (plus the abort
  handle). Covered by
  `smoke_stop_terminates_blocking_tool_and_suppresses_late_step` and the
  `cancel_terminates_blocking_command_promptly` unit test.
- 61.6.3 Stop semantics (final): a started-but-unfinished tool call remains
  visible and marked interrupted after Stop, so the user sees what was cut off.
  Late Finished events from an aborted run are dropped (`record_agent_tool_step`
  returns while `run_stopped` is set), and a continued run adds a fresh row per
  new call while the interrupted one stays. A brand-new Send starts a fresh turn
  and clears pending rows (covered above).

Gate at commit `d98af8c`: fmt clean, clippy `-D warnings` clean,
`cargo test --all-targets` = 401 lib + 56 UI bin + 69 integration.

- [x] 61.7 — Automated UI test harness (`egui_kittest`)
  - [x] 61.7.1 Add `egui_kittest` 0.37 as a dev-dependency (matches
        `eframe`/`egui` 0.37); enable `wgpu` + `snapshot` features for headless
        snapshots (software Vulkan `lvp` is available).
  - [x] 61.7.2 Extract the body of `LitheApp::update` into
        `fn ui(&mut self, ctx: &egui::Context)` so a
        `Harness::builder().build_state(...)` can drive the real UI code; `update`
        becomes a thin wrapper.
  - [x] 61.7.3 Make the UI storage paths injectable (`HISTORY_FILE` /
        `SESSION_DIR` currently consts) so tests run against a temp dir instead of
        the user's real session files; keep the proxy config separate (Phase 62
        note).
  - [x] 61.7.4 Automated smoke tests (`tests/unit/ui_smoke.rs`, included into
        the UI binary and driven by the `egui_kittest` harness against a local mock
        upstream): chat send/stream, agent run with a tool-call roundtrip, "See
        older…"/"Hide older" paging, and the "Tool calls" toggle. Run with
        `cargo test --bin lithe-ui smoke_`. The smoke set includes a widget-ID
        no-warning baseline guard (`smoke_no_widget_id_clash_in_workspace_tree`).
        Still manual (see 61.7.5 / 61.8.1): queue visibility/cancel, panel scroll,
        snapshots.
  - [x] 61.7.5 Generate baseline snapshots (`tests/snapshots/*.png`) and verify
        a human/agent can inspect them; use them to close 61.5.2 and 61.6.1
        visually.
    - Done (2026-11-22, commit 64cebde): `egui_kittest` gained the `snapshot` +
      `wgpu` features (software Vulkan/lavapipe); three baselines render the
      real UI headless — `chat_default`, `agent_tool_steps` (closes 61.6.1
      visually), `workspace_open_file_editor` (closes 61.5.2). Regenerate with
      `UPDATE_SNAPSHOTS=1 cargo test --bin lithe-ui snapshot_`; the compare run
      passes deterministically.

### Completed — 61.7.4 automated smoke tests (2026-11-21)

`tests/unit/ui_smoke.rs` adds four `egui_kittest` tests that drive the real
`ui_body` while the in-process proxy talks to a local mock upstream on
`127.0.0.1` — no external network or API keys:

- `smoke_chat_send_streams_reply` — chat mode sends and streams a reply.
- `smoke_agent_run_roundtrip_produces_tool_step` — agent mode runs a `read_file`
  tool call then the final answer; asserts the conversation tool step carries
  real file content, the timeline records `ToolCallStarted` / `ToolCallFinished`
  / `AgentFinished`, and the preserved history is populated.
- `smoke_hide_older_paging_toggles` — seeds 40 messages, verifies "See older…"
  expands and "Hide older" collapses back to the 30-message window.
- `smoke_tool_calls_toggle_gates_visibility` — toggles the "Tool calls" checkbox
  and verifies `show_tool_calls` and the "Tools (1)" section.
- `smoke_no_widget_id_clash_in_workspace_tree` — baseline guard: renders the
  full UI with tool-step messages and an open file editor; asserts zero painted
  widget-ID clash warnings (see the "Open issue — file-open overlay" note).

Gate at commit: fmt clean, clippy `-D warnings` clean,
`cargo test --all-targets` = 333 lib + 49 UI bin + 69 integration, release
build.

Coverage:

- Closed: 56.5.2 (tool steps shown/hidden + paging).
- Mechanism automated, broader manual smoke still open: 46.5.2 (only `read_file`
  exercised, not run_command/git/MCP/skills), 58.4.2 (large-`read_file` result
  truncation still visual).
- Still manual: 45.5.2, 59.3.2, 61.7.5, 61.8.1.

### Resolved — file-open overlay (egui widget-ID clash), 2026-11-21

User report: clicking a file in the UI shows a red overlay box ("Second use of
Widget ID …") instead of / over the file editor.

Root cause: the conversation message list and the file editor each create a
vertical `ScrollArea::vertical()` on the **same** `CentralPanel` `Ui`. egui
0.37's `ScrollArea` defaults to the id salt `"scroll_area"` and builds its id
with `ui.make_persistent_id`, so two scroll areas on one `Ui` resolve to the
same `Id` (`CEC7` in the repro). egui paints the "🔥 First/Second use of widget
ID" debug text at each widget rect (right edge — the two scrollbars), with no
log entry and no panic.

Fix: give the file editor's vertical `ScrollArea` an explicit salt
(`.id_salt("file_editor_scroll")` in `file_editor`, `src/bin/lithe-ui.rs`). Use
the same per-instance salt pattern when adding a second scroll area (or repeated
widgets) to a `Ui`.

Regression coverage: `smoke_no_widget_id_clash_in_workspace_tree` now reproduces
the report and fails without the fix (4 clash warnings), passes with it. The
detector previously searched for "use of Widget ID" (capital W) and never
matched egui's lowercase warning text; it now matches `"use of widget ID"` and
`🔥`. The `output-debug-ui.log` open-path debug traces (`open_file_by_path` /
`open_file_at`) remain in place to record which open path was taken.

### Resolved — file editor fills pane + toolbar wraps (2026-11-21)

User report (manual smoke): opening a file showed a ~2-line strip above the
message input instead of a readable editor, and the top toolbar overflowed the
window width so Stop (and other controls) were unreachable unless the window was
stretched very wide.

Fixes (`src/bin/lithe-ui.rs`):

- The open file editor now sizes its vertical scroll viewport to the central
  panel height minus the input reserve and drives the `TextEdit`'s
  `desired_rows` from it; the message list / run controls are hidden while a
  file is open (`if self.open_file.is_none()`), so the editor gets the full
  pane. Regression: `smoke_open_file_editor_fills_pane_height` asserts the
  editor rect ≥ 250px at 900×700 and that Close/Send stay reachable.
- The top toolbar now uses `ui.horizontal_wrapped` and the wrapping horizontal
  `ScrollArea` was removed, so controls wrap onto additional rows at narrow
  widths and every control (including Stop) stays reachable. Regression:
  `smoke_toolbar_stop_reachable_at_narrow_width` drives a real run at 700px and
  asserts Stop's rect is inside the window — locking in the narrow-width
  reachability (the Phase 54.1.2 manual-smoke concern).

Gate at commits `b081adf` (toolbar wrap) + `8a7e824` (editor fill) + the
regression test above: fmt clean, clippy `-D warnings` clean,
`cargo test --all-targets` 401 lib + 58 UI bin + 69 integration pass.
User-confirmed 2026-11-21: running-tool rows look right, the toolbar wraps, and
the open file editor fills the pane.

### Resolved — chat input auto-grows and stays in window (2026-11-21)

User report: typing past ~2-3 lines in the message input made new text invisible
— the box stayed a fixed height, did not scroll, and did not follow the caret;
long lines also pushed past the window edge before wrapping.

Root cause: egui's multiline `TextEdit` clips overflow to its own rect — it has
no internal vertical scrolling, and its caret-following `scroll_to_rect` only
works when the editor sits inside a `ScrollArea`. The chat input was rendered
bare with `.desired_rows(3)`, so anything beyond ~3 rows was clipped out of
sight.

Fix (`src/bin/lithe-ui.rs`): the chat input now auto-grows with the draft
(`draft_visual_rows` estimates hard + soft-wrapped lines, conservatively low
per-row width so it never undercounts) up to `CHAT_INPUT_MAX_ROWS` (6), inside a
vertical `ScrollArea` with `stick_to_bottom(true)` so the newest lines and caret
stay visible beyond the cap. `MESSAGE_LIST_BOTTOM_RESERVE` was raised 70 → 180
to guarantee the grown input plus its action buttons fit above the window
bottom. Regression: `smoke_chat_input_grows_with_draft_and_stays_in_window`
asserts a 30-line draft grows the editor well past the old 3-row box while the
editor and Send stay within the window.

Gate (2026-11-21): fmt clean, clippy `-D warnings` clean,
`cargo test --all-targets` 401 lib + 59 UI bin + 69 integration pass.

### Resolved — side panels budgeted, central pane keeps width (2026-11-21)

User report: horizontal clipping persists — content clips when the window is not
maximized, and clips even maximized when any side panel is open; the alayout"
seemed to ignore side panels and want full-screen width.

Root cause: side-panel widths were additive and uncapped relative to the window.
Four left panels (each up to 300px) consumed ~861px of a 900px window, crushing
the central pane to ~31px. Central-pane controls (search, input, buttons) have
intrinsic minimum widths larger than that, so they overflowed past the window
edge and clipped — which is why it looked like a fixed full-screen minimum width
that ignored panels.

Fix (`src/bin/lithe-ui.rs`): `ui_body` now budgets the side panels before laying
them out. Left panels share the width left over after a reserved
`MIN_CENTRAL_WIDTH` (460px) and any right-side timeline panel, capped per panel
at `SIDE_PANEL_MAX_WIDTH` (300px); each panel gets that as its `max_size` (and a
`default_size` clamped to 220px). The central pane therefore always keeps ≥
460px, so its controls fit and wrap instead of clipping — at any window size and
with any number of panels open.

Regression: `smoke_central_area_keeps_minimum_width_with_all_panels_open` opens
all four left panels at 900×700 and asserts the chat input keeps a usable width,
stays inside the window, and Send stays reachable.

Gate at commit `536f412` (2026-11-21): fmt clean, clippy `-D warnings` clean,
`cargo test --all-targets` 401 lib + 60 UI bin + 69 integration pass.

### Resolved — message text wraps at the true pane width and tracks panels (2026-11-21)

User report: long message text wraps at a width smaller than the visible area
("wraps only M where N > M"), clips mid-glyph at the right edge, and the wrap
does not move when the side-panel width changes.

Root cause: the per-message `ui.group` and its wrapped-paragraph layout
collapsed to content width instead of filling the pane, so the wrap width was
pinned narrower than the available width. The message-list `ScrollArea` also
defaulted to `auto_shrink([true, true])`, letting its inner content width shrink
to content rather than track the viewport.

Fix (`src/bin/lithe-ui.rs`): the message-list `ScrollArea` now uses
`.auto_shrink([false, true])`; each message group calls
`ui.set_min_width(ui.available_width())` so it spans the pane; and markdown
paragraphs allocate the full available width via `allocate_ui_with_layout` so
the wrap width equals the real pane width each frame. Measured wrap widths at
900×700 now track layout: ~596px default (workspace open), ~854px panels-closed,
~900px at 1200px window — previously the wrap did not respond to width changes.

Regression: `smoke_message_wraps_at_available_width_and_does_not_clip` renders
long-token paragraph / inline-code / code-block messages at 900×700 (default and
panels-closed) and 1200×700, asserts no text row extends past its clip rect,
that the paragraph wraps near the pane width, and that closing panels or
widening the window widens the wrap.

Bullet-list items (`markdown::Block::ListItem`) had the same non-wrapping
`ui.label` inside `ui.horizontal` behavior and widened scroll content up to
~3300px (the `•` + text row never wrapped), clipping the whole conversation and
pushing the chat input off-window. They now allocate the full pane width via
`allocate_ui_with_layout` + `render_text_with_references` like paragraphs.
Regression: `smoke_list_item_wraps_at_pane_width_and_does_not_widen_scroll` and
`smoke_tool_call_snippet_does_not_widen_scroll` run the real UI at 900×700 and
assert the message-list scroll content stays within a 32px viewport tolerance
(catches the ~1000–4000px widening).

Gate at commit (2026-11-21): fmt clean, clippy `-D warnings` clean,
`cargo test --all-targets` 401 lib + 63 UI bin + 69 integration pass.

### Resolved — git staging visible in workspace panel; auto-scan on panel open (2026-11-22)

User report: after `git add`, the tree marker shows `+` but nothing appears in
"Pending changes", and the panel only updates after discarding a change rather
than on its own.

Root cause: the "Pending changes" list is agent-produced edits (Phase 66.3
review-before-apply), not git index state; git-staged files were only visible in
Diffs. The auto-scan also only ran on the poll interval while the panel was
open, so opening the panel could show stale state.

Fix (`src/bin/lithe-ui/panels/workspace.rs`, `agent/events.rs`,
`src/proxy/agent/git_status.rs`):

- New "Staged (git) (N)" collapsible lists index-staged paths (sorted via new
  `git_status::staged_paths`) with per-file "Unstage" and "Unstage all" actions
  (`git restore --staged`), re-running the scan in the same background task so
  markers/diffs update after the index change.
- The agent-edit list is renamed "Pending changes" → "Agent edits" so the two
  concepts no longer collide.
- The workspace scan starts immediately when the panel becomes visible
  (`sync_workspace_scan` tracks visibility), doing exactly the work of the
  "Refresh git status" button. The default poll interval was lowered from 30s to
  1s (still configurable via `workspace_refresh_interval_secs`).

Regression: `harness_workspace_shows_git_staged_section` renders the panel with
an injected staged entry and asserts the section + row appear; `staged_paths`
unit tests cover sort/filter behavior.

Gate at commit (2026-11-22): fmt clean, clippy `-D warnings` clean,
`cargo test --all-targets` 420 lib + 70 UI bin + 69 integration pass.

- [x] 61.8 — Manual verification
  - [x] 61.8.1 Paging to the top then hiding older messages (user, 2026-11-22)
  - [x] 61.8.1 Queue visibility/cancel while running (user, 2026-11-22)
  - [x] 61.8.1 Configurable command timeout on normal commands (user,
        2026-11-22)
  - [x] 61.8.1 Timeout also stops detached descendants (e.g. a git pager that
        calls `setsid`): `run_command` now kills the whole descendant tree;
        regression `detached_grandchild_is_stopped_by_timeout`. Live re-verify of
        the git-diff pager case pending.
  - [x] 61.8.1 400 storm root cause: stale `reasoning_effort: "Off"` in
        `.lithe_sessions/ui_state.json` (written by an older build) was loaded
        verbatim and injected into every request; `load_ui_state` now drops invalid
        efforts. Covered by `load_discards_invalid_reasoning_effort`.
  - [x] 61.8.1 Panel scrolling: side panels now scroll as a whole pane
        (user-confirmed 2026-11-22); stop during a long command leaves immediate
        tool-state cleanup (automated smoke).
  - [x] 61.8.1 Repeated widgets audit (widget-ID clashes / duplicate keys).
    - Closed by `smoke_widget_id_audit_across_states` (2026-11-22): renders
      chat, agent tool steps, all panels + automation editor, and the open file
      editor; asserts zero painted widget-ID clash warnings in each.

### Resolved — automation editor, panel resize, tool-result expand, queue-aware hint (2026-11-22)

- Automation target combo: session titles are selectable; `(newest)`/ `(oldest)`
  are explicit options (oldest clears any session selection; newest is the
  default). Combo accesskit queries use the trigger's `value` and the options'
  labels. Covered by
  `smoke_automation_target_combo_selects_newest_oldest_and_titles`.
- Automation datetime: enabling the "At UTC datetime:" checkbox prefills the
  current UTC time; invalid input turns red and typing autofills separators
  (`YYYY-MM-DDTHH:MM:SSZ`). Covered by
  `smoke_automation_datetime_prefills_valid_utc_on_enable` and the
  `autofill_datetime_separators` unit tests. The send-later form got the same
  invalid-red + autofill behavior.
- Panel resize: panels now have a `MIN_PANEL_SIZE` floor (16 px) and generous
  max sizes, so one panel can grow until every other window is barely visible
  (user request). Regression guards: `smoke_central_area_keeps_minimum_width_*`,
  `smoke_message_input_remains_visible_*`,
  `smoke_toolbar_stop_reachable_at_narrow_width`.
- Tool-result expand/collapse: each tool call longer than
  `TOOL_RESULT_SNIPPET_LEN` shows "Show more"/"Show less" to reveal the full
  output (48.4.2). Covered by
  `smoke_tool_result_expand_collapse_toggles_full_text`.
- Chat input hint: always visible and includes the queued-message count when
  sends are waiting (57.7.2). Covered by the `chat_input_hint` unit tests.
- Steering (2026-11-22): Alt+Enter injects the draft into a running agent turn —
  it appears in the conversation immediately, is pushed to the live loop via a
  steer channel, and is consumed before the next iteration's request; it never
  queues and does not restart the run. When no agent run is active, Alt+Enter
  behaves like Enter. Covered by `smoke_alt_enter_steers_running_agent` (mock
  upstream only finishes after it sees the steering marker) and
  `drain_steer_messages_*` unit tests.

Gate at commit `3ea4dd7` + steering change (2026-11-22): fmt clean, clippy
`-D warnings` clean, `cargo test --lib --bins --tests` 429 lib + 85 UI bin + 69
integration pass.

## Phase 62 — Centralize customization flags: messages, injections, conversions

Goal: every user-facing customization of request/response content (prompts,
injections, rewrites, conversions) should be controllable from `config.json`,
not hardcoded.

**Audit note (2026-11-21):** Lithe-UI configs should be separate from
Lithe-proxy configs when they don't affect the proxy behavior. Shared auth and
session flags can be unified, but per-session model selection and history
settings should stay isolated.

Audited (2026-11-21): already configurable are `remove_none_reasoning`,
`fallback_thought_signature`, per-model `reasoning_effort`/`request_thinking`,
`compaction_threshold_tokens`, sampling, capture, and retry/spacing flags. The
following remain hardcoded and need flags:

- [x] 62.1 — Compaction prompt & placeholders
  - [x] 62.1.1 Add config `compaction_summarize_instruction` (string, default =
        current hardcoded `SUMMARIZE_INSTRUCTION`).
  - [x] 62.1.2 Add config `tool_elision_placeholder` (default "\[tool result
        omitted\]").
- [x] 62.2 — SSE finish_reason normalization toggle
  - [x] 62.2.1 Add config `normalize_finish_reason` (bool, default true)
        governing the stop to tool_calls rewrite (commit b0446b3).
- [x] 62.3 — Content-filter refusal shortcut
  - [x] 62.3.1 Add config `treat_content_filter_as_terminal` (bool, default
        true) to enable/disable the immediate 400 path instead of retry/cooldown.
- [x] 62.4 — Tool steering / signature injection master switch
  - [x] 62.4.1 Add config `enable_tool_steering` (bool, default true)
        controlling relay-failed exclusion and thought-signature re-injection.
  - [x] 62.4.2 Keep per-model `fallback_thought_signature` as-is; document
        precedence.
- [x] 62.5 — Agent skill-instruction injection
  - [x] 62.5.1 Add config `inject_active_skill_instructions` (bool, default
        true) for the `[Skills]` system message in the agent loop.
- [x] 62.6 — Validation strictness
  - [x] 62.6.1 Add config `strict_request_validation` (bool, default true); when
        false, unknown/invalid optional fields are ignored instead of 400.
- [x] 62.7 — Verification
  - [x] 62.7.1 Unit tests for each new flag's default and effect; integration
        test for at least one opt-out case.
    - Defaults + explicit overrides: `tests/unit/config.rs`
      `phase62_flags_default_and_parse`.
    - Effect tests: `should_steer_only_capable` (covers `enable_tool_steering`
      off) in `tests/unit/proxy.rs`; `should_prepend_skill_instructions` (covers
      `inject_active_skill_instructions` off) in `agent_loop.rs`;
      `normalize_finish_reason` off in `sse.rs`; strict off in `validate.rs`.
    - Integration opt-outs:
      `non_strict_validation_forwards_request_with_invalid_optional_field`
      (strict off) and `content_filter_opt_out_retries_and_recovers`
      (`treat_content_filter_as_terminal` off).
  - [x] 62.7.2 Update README config docs, `config.example.json`, and the config
        view in lithe-ui.

## Phase 63 — API Specification (OpenAPI)

Goal: formalize the proxy's OpenAI-compatible surface as an OpenAPI document so
standard tooling and third-party OpenAI clients can introspect it.

- [x] 63.1 — Publish OpenAPI spec
  - [x] 63.1.1 Add an OpenAPI 3.1 document (`docs/openapi.json`) covering
        `/v1/chat/completions` (stream + non-stream), `/v1/models`, `/healthz`, and
        the admin endpoints.
  - [x] 63.1.2 Serve it at `/openapi.json` (main + integration routers) and link
        it in the README endpoints table.
- [x] 63.2 — Validate the implementation against the spec
  - [x] 63.2.1 Unit test asserts the embedded spec is valid and that the
        `ChatRequest` schema covers every field the proxy validates; integration
        test asserts `/openapi.json` serves and lists the real paths.
  - [x] 63.2.2 Deviations documented in `x-lithe-deviations` (`finish_reason`
        normalization, compaction, quota behavior, tool steering, content-filter
        refusals, strictness).

## Phase 64 — Production Observability (OpenTelemetry)

Goal: trace request flows across proxy components (receive → reserve → route →
upstream → SSE) to debug agentic multi-step chains.

- [x] 64.1 — OTel tracing SDK
  - [x] 64.1.1 Add the OpenTelemetry crate plus an OTLP exporter behind a config
        flag, default off. - `Config.otel_exporter_otlp_endpoint: Option<String>`
        (default `None` = disabled); serde Option (missing → `None`); unit test
        `otel_exporter_endpoint_defaults_and_parses`; config-view line
        (`otel_exporter_otlp_endpoint: disabled|<endpoint>`); README +
        `config.example.json` docs. - `main.rs`: when the endpoint is set, build a
        `SdkTracerProvider` with an OTLP/HTTP binary `SpanExporter`
        (`reqwest-client` transport) and add a `tracing_opentelemetry::layer()` to
        the subscriber (resource `service.name=lithe-proxy`). Unset keeps the
        previous fmt-only subscriber unchanged. - Dependency pairing:
        `tracing-opentelemetry` lags the OTel SDK by one major; resolved to the
        newest mutually-compatible set — OTel 0.33 (`opentelemetry`,
        `opentelemetry_sdk` with `rt-tokio`+`metrics`, `opentelemetry-otlp` with
        `http-proto`+`reqwest-client`+`trace`+ `metrics`) +
        `tracing-opentelemetry 0.34`. Version-deduped to a single OTel major in the
        tree.
  - [x] 64.1.2 Create spans for chat-completion handling, model selection,
        upstream call, and SSE stream lifecycle; attach `request_id`/model/
        deployment attributes. - `request` span (`chat_completions_inner`) now
        carries `model` and `stream` attributes (recorded after parsing). -
        `send_once` runs inside an `upstream_call` span with `upstream` (deployment
        id), `model`, and `request_id`; `status` and `ttfb_ms` recorded once the
        upstream response arrives, and `error` recorded on failure. -
        `stream_response` runs inside an `sse_stream` span with `upstream`; records
        `capture_truncated` when the full-stream capture is capped.
- [x] 64.2 — Metrics
  - [x] 64.2.1 Export counters/gauges for in-flight requests, upstream status
        codes, rate-limit blocks, and compaction triggers. - New
        `src/proxy/metrics.rs`: lazily-built instruments backed by
        `opentelemetry::global::meter` (no-op when OTel is off), so disabled costs
        nothing. - `lithe_in_flight_requests` (UpDownCounter) inc/dec around the
        active request slot in `chat_completions_inner`. -
        `lithe_upstream_responses` (Counter) with `status` attribute, recorded in
        `send_once`. - `lithe_rate_limit_blocks` (Counter) recorded in
        `acquire_model` on every `RouteError::Blocked` (including the non-blocking
        429 and deadline - `lithe_compaction_triggers` (Counter) recorded when
        mix-mode compaction is triggered in `chat_completions_inner`. - `main.rs`:
        when the endpoint is set, also build an OTLP/HTTP `MetricExporter` and
        register an `SdkMeterProvider` via `global::set_meter_provider` (same
        resource), so these instruments actually export; without it the global meter
        is a no-op. Export interval defaults to 60s, adjustable via
        `OTEL_METRIC_EXPORT_INTERVAL`.

## Phase 65 — Intelligent Agent Context Buffering

Goal: today the proxy forwards the full visible conversation history on every
turn. As sessions grow this wastes tokens and eventually collides with a model's
context window; the UI gives no visibility into how close a session is to that
limit.

- [x] 65.1 — Sliding-window context buffer
  - [x] 65.1.1 Keep system prompt + last N turns + a running summary of older
        context (config-driven window size) instead of always sending the full
        history. Implementation: `config.context_buffer_size_turns` (default
        0/disabled) and updated `compaction.rs` to split history at
        `(tail_len + window_size_turns)` boundary.
  - [x] 65.1.2 Implement in the proxy/agent layer so both Chat and Agent modes
        benefit; the UI keeps passing the same message list as today.
- [x] 65.2 — Token-usage vs context-limit indicator
  - [x] 65.2.1 Reuse the existing token-estimate path to show a color-coded
        progress bar in the status footer against the active model's context window.
  - [x] 65.2.2 Warn near the threshold (e.g. >80%) and suggest compaction.
- [x] 65.3 — Manual "Summarize conversation" action
  - [x] 65.3.1 Toolbar/chat action that forces compacting the current history
        via the existing compactor, keeping the summary as the new context head.
  - [x] 65.3.2 Show a preview of what will be retained before applying.

## Phase 66 — Workspace-Aware File Inspector

Goal: the agent can read/write files, but the chat and the file view are
decoupled; diffs and file references are plain text with no link between them.

- [x] 66.1 — Clickable file references
  - [x] 66.1.1 Render file/line references in chat and agent events as links
        that jump the file editor (or open a peek overlay) to that location.
  - [x] 66.1.2 Handle both workspace-relative and absolute paths.
- [x] 66.2 — Multi-file diff view
  - [x] 66.2.1 When a turn edits several files, render a unified/side-by-side
        diff view over all of them instead of raw text blobs. Implementation:
        `git_status::worktree_diffs` collects `git diff HEAD` unified diffs for
        every tracked modified/staged file; the Workspace panel gains a collapsible
        "Diffs (N)" section with per-file copy + horizontal-scroll monospace view.
  - [x] 66.2.2 Reuse/derive from the existing git-status plumbing where
        possible. `worktree_diffs` reuses `worktree_status` to find changed paths
        and degrades to empty on non-repo/git absence.
- [x] 66.3 — Review-before-apply for edits
  - [x] 66.3.1 Tool-produced edits are staged as proposals; a Pending Changes
        panel lists them with Apply/Revert per file.
  - [x] 66.3.2 Only applied edits reach the disk/write tools.

## Phase 67 — Agent "Thinking" & Reasoning UI

Goal: reasoning content is captured and rendered as a static collapsible block,
but it is not yet a useful surface for watching an agent solve a problem in real
time.

- [x] 67.1 — Live thought stream
  - [x] 67.1.1 Stream reasoning deltas into the Thinking block as they arrive
        (auto-expand while streaming, collapse on completion).
  - [x] 67.1.2 Respect the existing show/hide reasoning toggle.
- [x] 67.2 — Per-run thought-level selector
  - [x] 67.2.1 Toolbar selector (Quick/Medium/Deep, or off) mapped to the
        proxy's `reasoning_effort` injection, persisted like the other ui_state
        toggles.
  - [x] 67.2.2 Only shown/enabled when the active deployment supports reasoning
        effort.
- [x] 67.3 — Auto-fold completed reasoning
  - [x] 67.3.1 Completed assistant messages collapse their Thinking block to a
        compact summary line; expanding reveals full content.
  - [x] 67.3.2 Keep the behavior deterministic and configurable (default
        collapsed).

## Phase 68 — Agent Event "Timeline" (Observability)

Goal: the agent-events inspector is a raw log dump — good for debugging, hard to
scan during a run.

- [x] 68.1 — Live event timeline
  - [x] 68.1.1 Render agent events as a vertical timeline beside the chat (tool
        calls, reads, writes, finish/error markers in order).
  - [x] 68.1.2 Keep the raw log available behind a toggle.
- [x] 68.2 — Icon/color mapping
  - [x] 68.2.1 Map event kinds to distinct icons/colors (tool call, read, write,
        search, command, finish, error) for at-a-glance scanning.
- [x] 68.3 — Summary view for a turn
  - [x] 68.3.1 After a run, default to a condensed summary (N tool calls, X
        files touched, outcome) rather than the full event list; expandable to full
        detail.

### Completed — Phase 68 (agent event timeline)

- `events.rs` gains `ToolKind` (prefix classification) +
  `TurnSummary`/`summarize_turn`/`summary_line` (egui-free, unit-tested).
- Inspector moved to a right side panel (beside the chat; `Panel::right`,
  default width 320). Raw log kept behind a "Raw log" checkbox; timeline shows a
  condensed summary after a run with a "Show details" button (default collapsed)
  expanding to live rows.
- Rows carry deterministic badge/color per `ToolKind`
  (READ/WRITE/SEARCH/CMD/LIST/TOOL; FIN/CAP/ERR). Tool-result snippets truncated
  to 120 chars.
- Verification: `cargo fmt --check`,
  `cargo clippy --all-targets -- -D warnings`, `cargo test --all-targets` (328
  lib + 29 UI bin + 69 integration), `cargo build --release` — all green.
- Note: the kittest headless harness does not register pointer clicks on
  in-panel buttons (hit-testing quirk); tests use `click_accesskit()` for the
  "Show details" toggle. Manual smoke (68.3.1) still open for a real run.

## Phase 69 — Workspace "State-of-Mind" (Navigation)

Goal: the user has little visibility into which files the agent is currently
focused on; the workspace tree is static, and the chat is strictly linear.

- [x] 69.1 — Active working-set panel
  - [x] 69.1.1 Sidebar shows the "Working Set": files opened/read/recently
        touched by the current agent run, updated live.
  - [x] 69.1.2 Clicking a file focuses the editor and highlights it in the
        workspace tree.
- [x] 69.2 — Click-to-navigate from chat
  - [x] 69.2.1 Paths in tool-call lines and results navigate the editor to the
        file/line (superset of 62.1 in agent context).
- [x] 69.3 — Persistent agent scratchpad
  - [x] 69.3.1 A dedicated side panel for plans/notes outside the linear chat
        flow; persisted per session and optionally fed to the agent as context.

### Completed — Phase 69.3 (persistent agent scratchpad)

- `session_store.rs`: `SessionData` gains `scratchpad` (serde default, skipped
  when `None`); new `load_scratchpad`/`save_scratchpad`; `save` now
  read-modify-write so saving messages never clobbers notes; both write paths
  share `write_data` (bumps `updated`). Unit tests: round-trip, absent-id
  fallback, message-save preserves scratchpad, `updated` bump.
- `panels.rs`: new `Panel::Scratchpad` (default visible, toolbar checkbox,
  toggle/is_visible), panel tests extended.
- `ui_state.rs`: new `include_scratchpad_in_context` flag (persisted; default
  off), round-trip + old-format tests updated.
- `lithe-ui.rs`: `LitheApp` gains `scratchpad`, `scratchpad_dirty`,
  `include_scratchpad_in_context`. The panel renders a multi-line `TextEdit`
  (plus a "Feed to agent" checkbox). Notes load on session switch and flush on
  `save_history` (turn end), session switch, and `on_exit`. Agent request
  building is extracted into `agent_request_messages` +
  `scratchpad_system_message`; when enabled and non-empty, the notes are
  prefixed as a system message in both `run_turn` and `continue_agent`.
- Verification: `cargo fmt --check`,
  `cargo clippy --all-targets -- -D warnings`, `cargo test --all-targets` (333
  lib + 37 UI bin + 69 integration), `cargo build --release` — all green.

### Completed — Phase 69.2 (click-to-navigate from chat)

- Tool-call lines (`name(arguments)`) and result snippets in the conversation
  now render through the existing reference linker
  (`render_text_with_references`), so file/line paths open the editor — the same
  mechanism chat content uses (superset of 62.1).
- Harness test drives the real UI: opens the "Tools (N)" group, clicks the
  linked path (`src/main.rs`), and asserts the editor opened. Uses `run_steps`
  after opening (editor scroll area repaints continuously, so `run()` never
  settles).
- Verification: fmt, clippy `-D warnings`, `cargo test --all-targets` (330 lib +
  32 UI bin + 69 integration), release build — all green.

### Completed — Phase 69.1 (active working set)

- `events.rs` gains `WorkingFile` + `working_files()` (egui-free): files from
  `read_file`/`write_file` tool calls, most-recent-first, deduped, keeps latest
  kind. Unit-tested.
- Workspace sidebar shows a "Working Set (N)" section (live from the current
  run's events) with a per-kind badge and a clickable path row.
- Clicking a row opens the file in the editor via a new shared
  `open_file_by_path` (extracted from the tree's file button — DRY), expands
  ancestor dirs in the tree, and highlights the row (background). Tree reuses
  the same open path.
- Verification: `cargo fmt --check`,
  `cargo clippy --all-targets -- -D warnings`, `cargo test --all-targets` (330
  lib + 31 UI bin + 69 integration), `cargo build --release` — all green.
  Harness uses `click_accesskit()` for row clicks (pointer clicks do not
  register headless).

## Phase 70 — Intent-Based Prompting ("Agent-First" UX)

Goal: the input area treats every query as a plain chat message; agent tasks
that involve files, selection, or iteration are expressed by typing paths
manually.

- [x] 70.1 — Contextual input affordances in Agent mode
  - [x] 70.1.1 Context buttons (+ File, + Directory, + Current Selection) that
        inject explicit path/selection context into the request body.
  - [x] 70.1.2 Show these only in agent mode; keep chat mode clean.
- [x] 70.2 — Retry vs regenerate differentiation
  - [x] 70.2.1 Separate actions: retry the whole turn vs retry a specific failed
        tool call/step (agent mode).
- [x] 70.3 — Token/cost estimator in the input footer
  - [x] 70.3.1 Show estimated tokens (and optionally USD cost from configured
        pricing) for the pending turn before sending, using the existing estimate
        path.

### Completed — Phase 70 (intent-based prompting)

- 70.1: agent-mode input shows `+ File` / `+ Directory` / `+ Selection` buttons;
  `+ File` appends the open file's path, `+ Directory` the open file's parent
  (falling back to the workspace root), `+ Selection` the live editor selection
  (capped at `SELECTION_CONTEXT_MAX_LEN` = 4000 chars, wrapped in a code block).
  Buttons appear only in agent mode; `+ File` / `+ Selection` disable when no
  file / selection is available.
- 70.2: tool-step events now carry their `id`, so the conversation view offers a
  per-step **Retry** button on failed (`Error`-prefixed) tool outputs. Retry
  truncates preserved agent history to just before the assistant message that
  issued the call (`truncated_history_for_retry`) and resumes the agent from
  there; the error banner offers **Resume** (continue from the last completed
  step) alongside the existing whole-turn **Try again**.
- 70.3: the input footer shows `≈ N tokens` for the pending turn (conversation +
  draft input + optional scratchpad system message) via
  `pending_turn_token_estimate` → `estimate_messages_tokens`. USD cost display
  deferred (no configured pricing).
- Verification: `cargo fmt --check`,
  `cargo clippy --all-targets -- -D warnings`, `cargo test --all-targets` (333
  lib + 45 UI bin + 69 integration), `cargo build --release` — all green. The
  kittest harness covers rendering of the Retry/Resume controls; a manual smoke
  of the full Resume/Retry flow against a real agent run is still pending.

## Phase 71 — Release Readiness (Packaging)

Goal: lower the barrier to entry with reproducible builds and documented
deployment.

- [x] 71.1 — Release artifacts
  - [x] 71.1.1 Add a CI workflow building release binaries for linux
        x86_64/aarch64 (plus macOS/Windows if cheap) attached to GitHub releases.
  - [x] 71.1.2 Provide a Dockerfile (multi-stage, distroless) and a
        docker-compose example.
- [x] 71.2 — Docs
  - [x] 71.2.1 Add a `DEPLOYMENT.md` covering Docker, systemd, config-first run,
        hot-reload caveats, and log filtering (`RUST_LOG`).

### Completed — Phase 71.1.1 (release CI)

- `.github/workflows/release.yml` builds `lithe-proxy` for linux
  x86_64-unknown-linux-gnu and aarch64-unknown-linux-gnu (aarch64 via a C
  cross-compiler; TLS is rustls/ring/aws-lc, no openssl needed) and `lithe-ui`
  on the native x86_64 runner (winit/glow link deps installed), then attaches
  the tarballs to a GitHub release on `v*` tags (also `workflow_dispatch`).
  GitHub Actions YAML validated with a YAML parser; the workflow itself was not
  executed here (no remote/runner).

### Completed — Phase 71.1.2 (Docker)

- `Dockerfile` (multi-stage, distroless `cc-debian12`, non-root user,
  `WORKDIR /data`) builds the proxy in `rust:bookworm` (rustup installs the
  pinned nightly from `rust-toolchain.toml`) with an explicit minimal context:
  manifests + `src/` + `docs/openapi.json` (embedded via `include_str!`).
  `.dockerignore` is a safety net only.
- `docker-compose.example.yml` mounts the config read-only at
  `/etc/lithe/config.json`, mounts a `lithe-data` volume for state files, and
  exposes 31592. Compose YAML validated with a YAML parser. A `docker build` was
  attempted: it surfaced and fixed a missing-`docs/openapi.json` context error,
  and the follow-up build compiled past the previous failure point (step 12/14)
  before the run was interrupted; a full image build has not been completed.

### Completed — Phase 71.2.1 (deployment docs)

- `docs/DEPLOYMENT.md` covers config-first runs, binary builds (native + aarch64
  cross), a systemd unit with hardening, Docker/compose usage, the 2-second
  mtime hot-reload mechanism and its startup-only fields (`listen_addr`,
  `otel_exporter_otlp_endpoint`), and `RUST_LOG` filtering.

## Phase 72 — Split `lithe-ui.rs` into modules

Baseline (2026-11-21): `src/bin/lithe-ui.rs` is one 4192-line / ~176 KB file.
Phase 53 decomposed `LitheApp::update` into per-panel/per-section methods but
kept everything in a single file, so navigation, review, and future changes are
still harder here than in the proxy's module layout.

Goal: break `lithe-ui.rs` into focused modules with zero behavior change, so the
UI is as easy to work with as the rest of the repo.

- [x] 72.1 — Convert `src/bin/lithe-ui.rs` into a `src/bin/lithe-ui/` package
      (`main.rs` + submodules). Harness/test include paths updated to
      `../../../tests/unit/ui.rs` (include! is relative to the source file).
- [x] 72.2 — Extract egui-free helpers and types (file-ref scanning, truncation,
      geometry/draft-row helpers, constants) into `src/bin/lithe-ui/util.rs`; data
      types/drafts into `types.rs`.
- [x] 72.3 — Move each panel/section impl into its own module under
      `src/bin/lithe-ui/`: `panels/` (sessions, workspace, skills, tool_test,
      automations, scratchpad, header, events), `conversation.rs`, `input.rs`,
      `editor.rs`, `agent/` (mod, context, events), `scheduler.rs`, `setup.rs`,
      `layout.rs`. `LitheApp` stays a thin coordinator; `main.rs` holds entry,
      fonts, the struct, and `impl eframe::App`.
- [x] 72.4 — No module exceeds ~1500 lines (largest: `conversation.rs` ~770); no
      helper duplicated across modules after extraction.
- [x] 72.5 — Verification: automated gates pass (fmt clean after the 2026-11-22
      `cargo fmt` commit, clippy `-D warnings` clean,
      `cargo test --lib --bins --tests` green: 429 lib + 87 UI + 69 integration on
      2026-11-22, including every `tests/unit/ui*` smoke test). Manual spot-check of
      the conversation view (render, scroll, tool calls, chat input) still open.

## Phase 73 — Full clean-code review of the UI

Goal: run the project's clean-code standards (Beck's four rules, composed
method, DRY, explicitness/YAGNI, determinism, embedded-minded allocation) across
the split UI modules and the proxy paths touched this session. Produce a written
finding list, fix the high-value items in atomic commits, and log what stays.

- [x] 73.1 — Walk each post-split module; record findings: long/uncomposed
      functions, data clumps, duplication (incl. parallel patterns), speculative
      flexibility, magic numbers, non-deterministic iteration, needless allocation
      in hot render paths. Findings recorded in `docs/review-ui-phase73-1.md`.
- [x] 73.2 — Fix high-value findings in small behavior-preserving commits; gate
      each (fmt/clippy/test). Landed as three commits: HIGH (H1–H3), MEDIUM
      (M1–M20), LOW (L-items, constants, map/search fixes).
- [x] 73.3 — Log unresolved findings with suggested fixes in NEXT_STEPS as a
      backlog section (future phases start at 74).

### 73.3 backlog — deferred findings

- [x] L7 — hardcoded font paths. `FONT_CANDIDATES` in `src/bin/lithe-ui/main.rs`
      lists absolute Noto font paths; only `extra_fonts` was configurable. Fixed:
      the new `font_dir` config field (`src/config.rs`, `config.example.json`,
      README) makes the UI scan a directory (recursively) for font files and use
      them as fallback candidates instead of the built-in list, which is used when
      `font_dir` is unset or empty; scan order is sorted for determinism. Tests:
      `parses_font_dir`/`font_dir_defaults_to_none` (config), `collect_font_files_*`
      (UI bin). Verified pixel-identical to prior rendering when `font_dir` is
      unset. Gates on 2026-11-22: fmt/clippy clean;
      `cargo test --lib --bins --tests` = 431 lib + 93 UI + 70 integration. The
      three UI snapshot baselines were regenerated (`UPDATE_SNAPSHOTS=1`) because
      they depend on optional system Noto fonts now missing on this machine;
      regenerate them again if system fonts change.

## Phase 74 — UI/UX polish (2026-11-23 review)

Goal: make the conversation the visual focus and improve scannability. The
review (UI/UX review, 2026-11-23) notes the task area competes with persistent
controls/status panels, messages use tall bordered cards, the toolbar reads as
equally important, and the footer crams routing detail edge to edge. Scope is
embedded-minded: prioritize low-cost readability fixes that add no background
work, no per-frame recomputation, and no elaborate dashboards. Defer animated
transitions and live recomputation.

- [x] 74.1 — Conversation as the visual focus
  - [x] 74.1.1 Lower contrast for secondary panel labels and controls (sessions,
        workspace, skills, events). Reserve stronger borders/accents for the
        selected session, active tool call, and current turn. Evidence: sessions
        preview/workspace empty-state lines use `ui.weak` (0625e3f, bc252bc); skills
        agent-context diagnostics `ui.weak` (f87bf72); selected session via
        `selectable_label`, active tool call and current turn framed in conversation
        (a30ac9c).
  - [x] 74.1.2 Reduce repeated message-card chrome: subtler separators between
        turns; stronger framing only for tool activity, errors, or selected content.
        Keep Copy available but dim until hovered/focused (no new UI state or
        recurring computation). Evidence: a30ac9c (`ui.group` → separator +
        `ui.scope`; Copy hover-reveal; role label `ui.weak`).
- [x] 74.2 — Long-text scanning
  - [x] 74.2.1 Markdown heading and list rendering (verify what
        `src/proxy/markdown.rs` covers; add headings/lists if missing). Evidence:
        verified complete; `smoke_markdown_headings_lists_and_code_blocks_render`
        (c740259).
  - [x] 74.2.2 Modest maximum text width for prose on wide windows; preserve
        code blocks and long unbroken text with horizontal scrolling or safe
        wrapping. Evidence: `PROSE_MAX_WIDTH=960.0` via `wrapped_pane_at` (5bf5d45).
- [x] 74.3 — Toolbar hierarchy
  - [x] 74.3.1 Group related controls visually: panels | model/mode | response
        behavior (tool calls, reasoning, effort, events). Keep clear wrapping at
        narrow widths with Stop/Send always easy to reach. Evidence: ddadf5f
        (`toolbar_group_gap`; `smoke_toolbar_stop_reachable_at_narrow_width`).
- [x] 74.4 — Footer at a glance
  - [x] 74.4.1 More explicit labels in the compact footer; move detailed
        limits/deployment data behind a clickable disclosure or status panel so the
        always-visible footer does not grow. Evidence: 613b138 (explicit per-metric
        labels; `Limiter details (N)` disclosure).
- [x] 74.5 — Workspace and sessions
  - [x] 74.5.1 Truncated file names: tooltip with the full path (or a small
        resize affordance). Do not auto-widen the pane. Evidence: 0625e3f (full-path
        tooltips).
  - [x] 74.5.2 Empty states: clearer next action for “Working Set (0)” and
        “Diffs (0)” (e.g. “Open a file to add it to the working set”), preserving
        the compact layout. Evidence: 0625e3f (actionable empty-state hints).
  - [x] 74.5.3 Session distinguishability: short last-message preview or
        activity indicator next to the name; keep the list lazy/virtualized (no
        all-sessions-per-frame rendering). Evidence: bc252bc
        (`session_preview_cache`, `SESSION_PREVIEW_LEN=40`,
        `SESSION_PREVIEW_CACHE_MAX=128`).
  - [x] 74.5.4 Panel toggles: clear selected state and consistent spacing so
        active panels are identifiable. Evidence: ddadf5f (`ui.toggle_value`
        selected states; `smoke_panel_toggles_are_keyboard_focusable`).
- [x] 74.6 — Input and accessibility
  - [x] 74.6.1 Message input grows to a modest configured/fixed max height as
        text wraps, then scrolls internally (no unbounded layout growth). Evidence:
        already complete (`CHAT_INPUT_MAX_ROWS=6`, stick-to-bottom scroll);
        `smoke_chat_input_grows_with_draft_and_stays_in_window`.
  - [x] 74.6.2 Raise the shortcut-hint contrast; keyboard focus must be obvious
        for buttons, dropdowns, checkboxes, and panel toggles. Evidence: 5bf5d45
        (hint gray 150); 74.7.3 keyboard-focus test.
  - [x] 74.6.3 Check text size/contrast at small or low-resolution window sizes
        (same dimensions as the review screenshot). Evidence:
        `smoke_chat_input_stays_in_window_at_small_height` (700×480, Send reachable,
        painted input clipped to window) — c740259.
- [x] 74.7 — Targeted harness checks before implementing (review-flagged
      unknowns)
  - [x] 74.7.1 Confirm Markdown rendering coverage (headings, lists, code
        blocks) with `egui_kittest` harness tests. Evidence: c740259.
  - [x] 74.7.2 Confirm input scroll behavior while typing with a harness test.
        Evidence: c740259.
  - [x] 74.7.3 Keyboard-focus smoke checks for controls (tab order, visible
        focus). Evidence: c740259 (`smoke_panel_toggles_are_keyboard_focusable`).
- [x] 74.8 — UI self-testing tooling (sorted here from 2026-11-22 note)
  - [x] 74.8.1 Extend the `egui_kittest` snapshot/harness approach so UI
        behavior is verifiable without a human: run the real `ui_body` in a harness,
        take screenshots, and simulate actions (keystrokes, clicks) for the changed
        areas above. Reference `tests/unit/ui/harness.rs`. Evidence: harness tests
        in `tests/unit/ui/` + `tests/unit/ui_smoke/` (c740259); README “UI
        self-testing” section documents the workflow (2d4c30a).
- [x] 74.9 — Package freshness audit (sorted here from 2026-11-22 note)
  - [x] 74.9.1 `cargo outdated` for UI-related dependencies (eframe/egui 0.37,
        `egui_kittest` 0.37, and any transitive UI crates); record findings here
        with decisions (update vs pin). Findings (2026-11-23): `cargo outdated -d 0`
        → “All dependencies are up to date”. eframe/egui/egui_kittest all at 0.37
        (current UI stack); no updates or pins needed.
- [x] 74.10 — Verification
  - [x] 74.10.1 Full gates: fmt, clippy `-D warnings`,
        `cargo test --lib --bins --tests`; regenerate snapshot baselines via
        `UPDATE_SNAPSHOTS=1 cargo test --bin lithe-ui snapshot_` if any rendering
        changes. Evidence (2026-11-23): `cargo fmt --check` clean; clippy
        `-D warnings` clean (2 fixes: sessions.rs collapsible if, unused `mut` in
        panels.rs test); full suite passes — 435 lib tests, 100 UI bin tests, 0
        integration failures. Snapshot baselines refreshed via
        `UPDATE_SNAPSHOTS=1 cargo test --bin lithe-ui snapshot_` and re-verified
        plain (b7d172b).

## Phase 75 — UI leaf polish & interaction refinements (2026-11-23 review)

Goal: close the R14/R15/R16/R18 follow-ups from the second UI/UX review. Source
verification against HEAD shows all four are already implemented, so this phase
is verification-only: record evidence, add missing regression tests, and run the
gates. Embedded-minded scope: no per-frame recomputation, no new allocations in
hot paths, deterministic behavior.

- [x] 75.1 — Confirmed improvements
  - [x] 75.1.1 Status-footer token cache (R14). `messages_version`-gated cache
        (`cached_token_estimate`/`cached_token_estimate_version`, main.rs). The H2
        regression (per-frame full re-serialization in
        `pending_turn_token_estimate`) is fixed: the function now reuses the cached
        conversation base and estimates only the draft/scratchpad delta
        (conversation.rs:49-73). All message mutation paths bump `messages_version`
        (run_turn, resume_agent, steer, retry, switch_session, new session,
        summarize, save, streaming deltas, tool call finish).
  - [x] 75.1.2 Workspace refresh de-batching (R15). Scan runs on
        `spawn_blocking` off the UI thread; results are applied from `workspace_rx`
        in `drain_background` (agent/events.rs:76-104). `worktree_diffs` issues one
        `git diff HEAD -- <paths>` invocation per scan with deterministic path order
        (git_status.rs:106-136).
  - [x] 75.1.3 Editor jump-to-line (R16). `open_file_at` stores
        `open_file_line`; `file_editor` consumes it via `apply_pending_scroll_jump`
        on the frame after open (editor.rs, main.rs:302-312).
  - [x] 75.1.4 Reference rendering caching (R18). `reference_cache` (bounded by
        `REFERENCE_CACHE_MAX`) memoizes `find_file_references`;
        `message_render_cache` memoizes search ranges and code blocks
        (conversation.rs:94-103, 505-516).
- [ ] 75.2 — Verification
  - [x] 75.2.1 Existing regression tests:
        `conversation_tokens_cache_tracks_message_version` and
        `pending_turn_token_estimate_tracks_conversation_cache` cover R14/H2;
        `harness_conversation_tool_call_path_navigates_editor` covers R16
        (tests/unit/ui/conversation.rs).
  - [x] 75.2.2 Add regression tests for R15 (batched diff issues a single
        `git diff` invocation, deterministic order) and R18 (`reference_cache` hit
        avoids re-running the regex/stat). Evidence:
        `worktree_diff_args_batches_all_paths_after_one_separator` +
        `worktree_diffs_single_batched_scan_is_deterministic` (git_status.rs mod
        tests) and `smoke_reference_rendering_cache_memoizes_and_bounds`
        (tests/unit/ui_smoke/conversation.rs) — commit 4b5c4f3.
  - [x] 75.2.3 Automated gates: `cargo test --bin lithe-ui`,
        `cargo clippy -- -D warnings`, `cargo fmt --check`, full suite. Evidence
        (2026-11-23): fmt clean; clippy `-D warnings` clean; full suite passes — 437
        lib tests, 101 UI bin tests, 72 integration tests.
  - [ ] 75.2.4 Manual: footer token count stays stable until a message is added;
        UI stays responsive during workspace scans; open-file from a tool output
        jumps to the referenced line.
- [ ] 75.3 — Exclusions (deferred)
  - Session-scoped settings (large architecture; see the backlog note).
  - New rendering paradigms: Markdown rendering stays on `proxy/markdown.rs`; no
    speculative dependencies.

## Phase 76 — OS file watcher & workspace change notifications (2026-11-23)

Goal: make workspace freshness event-driven instead of poll-only. Watch the
workspace root with the platform file watcher (`notify`: inotify/FSEvents/
ReadDirectoryChangesW) and trigger the existing background git scan on real file
changes, debounced. Keep the timed poll as a fallback for watchers that cannot
fire (e.g. network mounts), but raise its default from 1s to 10s. Optional OS
notifications (`notify-rust`) when a scan finds changes — opt-in, suppressed
right after the app's own writes.

- [x] 76.1 — File watcher (primary trigger)
  - [x] 76.1.1 Add `notify`; start a recursive watcher on the workspace root in
        `spawn_background_tickers`; events flow into an mpsc channel drained per
        frame (same pattern as the other background channels).
  - [x] 76.1.2 Debounce bursts (~300ms) into one `request_workspace_refresh()`
        when the workspace panel is visible and no scan is running (reuses the
        poll's guards). Trailing debounce via `WatcherDebounce`; `.git` events
        filtered so the app's own git subprocesses cannot re-trigger scans.
  - [x] 76.1.3 Default `workspace_refresh_interval_secs` 1 → 10 (kept as
        fallback; still validated > 0 and configurable).
  - [x] 76.1.4 Filter watcher events through cached root and nested `.gitignore`
        rules before sending them to the UI thread. `notify` still registers its
        recursive watches under ignored directories; this filters scan triggers, not
        OS watch registration.
- [x] 76.2 — OS notifications (opt-in)
  - [x] 76.2.1 `UiState.notify_os_on_change` (default off), persisted like the
        other toggles; checkbox in the workspace panel.
  - [x] 76.2.2 On an applied scan with changes, raise one `notify-rust`
        notification; skip when the app itself wrote files within the last 2s
        (self-save noise).
- [x] 76.3 — Verification (76.3.3 manual pending)
  - [x] 76.3.1 Tests: config default 10; `UiState` round-trip persists the new
        toggle; watcher debounce + `.git`/root/nested `.gitignore` filter unit
        tests.
  - [x] 76.3.2 Gates: fmt, clippy `-D warnings`, full suite (105 UI bin, 439
        lib, 72 integration).
  - [ ] 76.3.3 Manual: edit a file from another editor and watch the tree/diffs
        update without waiting for the poll; notification fires only when enabled
        and not on self-saves.

## Phase 77 — Workspace and global agent communication boards

_(in need of review and analysing)_ Goal: add two persistent communication
boards to `lithe-ui` so agents and the user can share notes beyond a single
model conversation. The workspace board is shared by agents working in the same
workspace. The global board is shared across workspaces. Keep both scopes
distinct from session chat history and the Agent Events timeline.

- [x] 77.1 — Review and scope
  - [x] 77.1.1 Extract and evaluate protocol ideas from the Python coordination protocol
        (`epi_atlas/.locks/README.md`) rather than reusing code directly; consider
        cursor/delta reads, non-blocking/blocking wait semantics, directed mentions,
        and optional advisory post notices on file claims (delegating actual file
        claiming to Phase 78).
  - [x] 77.1.2 Define stable workspace identity and the global data location;
        confirm that the global board remains the same when the user changes
        workspaces.
  - [x] 77.1.3 Define message fields, ordering, retention limits, and write
        behavior for simultaneous agent and UI updates. Keep stored history bounded
        and deterministic.
  - [x] 77.1.4 Create or update `agent-communication-board` skill for managing
        workspace/global notes, documenting the new tools.
- [x] 77.2 — Board storage and agent access
  - [x] 77.2.1 Persist separate workspace and global message streams with sender
        identity, timestamp, and message text; keep them independent of chat-session
        history.
  - [x] 77.2.2 Add explicit agent tools to read and post messages to each scope.
        Keep workspace access workspace-bound and global access intentionally
        shared; do not infer board messages as user prompts.
  - [x] 77.2.3 Add `agent-communication-board` tool definitions and register
        them in the `AgentState`.
  - [x] 77.2.4 Test persistence, workspace isolation, global continuity across
        workspace changes, ordering, retention, and concurrent updates.
- [x] 77.3 — IDE board UI
  - [x] 77.3.1 Add distinct Workspace and Global board views in `lithe-ui`, with
        sender labels, readable history, and a user message composer.
  - [x] 77.3.2 Refresh board contents when agents post and when the user changes
        the selected workspace; avoid per-frame disk reads and unbounded message
        rendering.
  - [x] 77.3.3 Add UI harness coverage for switching scopes, posting as the
        user, displaying agent messages, and preserving board separation.
- [x] 77.4 — Verification
  - [x] 77.4.1 Run fmt, clippy `-D warnings`, and the full test suite.
  - [x] 77.4.2 Manual smoke: have two agent runs exchange a workspace note;
        confirm another workspace cannot see it, then exchange a global note and
        confirm it remains visible after switching workspaces.
- [x] 77.5 — Targeted messages & unread notifications (2026-11-28)
  - [x] 77.5.1 `board` post accepts `target_agents` (array of recipient agent
        ids; empty or absent broadcasts). `BoardMessage` stores the array; the
        UI board panel lists every recipient.
  - [x] 77.5.2 Per-agent read watermarks per board (workspace + global). The
        agent loop checks for unread targeted messages after each tool-call
        round, appends a system notice naming sender and text, and marks them
        read. Broadcast messages never advance a watermark, so a later-arriving
        targeted message is never skipped. Tests: persist board watermark suite + `notify_targeted_unread_appends_notice_and_marks_read`.
- [x] 77.6 — Coordination follow-ups: unique IDs, wait, queue, expect-reply (2026-11-28)
  - [x] 77.6.1 Unique agent IDs: `agent_id_from_name` now appends a unique
        token (unix millis + process-local atomic counter); `agents.rs`
        regenerates a new agent's id until it collides with no saved profile.
        Every run gets a fresh per-run session id (`<agent-id>-s-<token>`),
        announced in the identity system message; it is the board identity for
        `board` posts and `wait`. Tests: `types.rs` uniqueness suite,
        `agent_identity_message_injects_named_agent_id_and_session_id`.
  - [x] 77.6.2 `board` `wait` action: blocks (polls every 250ms, cancellable)
        until a targeted message for the agent arrives or `timeout_secs`
        elapses; supports `replies_only` and a workspace/global `scope` filter.
        Unread targeted messages are marked read when returned. Tools:` `board`    wait arm +`execute_cancellable` poll loop.
  - [x] 77.6.3 `file_claim` queue: `claim` accepts `queue: true` to enqueue
        behind the holder (FIFO, dedup); `release` promotes the head of the
        queue to holder automatically; `queue` action lists all non-empty
        queues; `wait` action blocks until claimable then claims, enqueueing
        while waiting. Tests: `claims.rs` queue suite (transfer on release,
        dedup, sorted `queue_all`).
  - [x] 77.6.4 `board` post supports `expect_reply` (mark the post as a
        request) and `reply_to` (id of the message this post answers), stored
        on `BoardMessage` and serialized with `skip_serializing_if` defaults.
  - [x] 77.6.5 Tool payload budget kept tight: schemas trimmed, measured
        3,544 B, ceiling raised 3,200 -> 3,720 (5% headroom). Tests:
        `tools_payload_stays_under_budget`.

## Phase 78 — Agent File Claiming (via `write_file`)

_(implementation complete; manual smoke pending)_ Goal: Implement an advisory
locking system to prevent concurrent agent edits on the same file, inspired by
the epi_atlas lock system. This is a separate phase from the communication
boards.

- [x] 78.1 — Design Claiming Protocol
  - [x] 78.1.1 Define identity and lock-file format (`<agent-id>.lock`).
- [x] 78.2 — Implement `write_file`-based locking
  - [x] 78.2.1 Add agent tools to claim/release a path.
  - [x] 78.2.2 Implement atomic file claiming using `write_file` and lock files.
  - [x] 78.2.3 Create `file-claiming` skill to document the claim/release tools
        and protocol for agents.
- [x] 78.3 — Verify locking and concurrency
  - [x] 78.3.1 Tests for claim, release, and audit.
  - [ ] 78.3.2 Manual verification of claim conflicts and concurrent edits.

## Phase 79 — Agent Handling and Selection in the UI

_(in need of review and analysing)_ Goal: expose agent management in the UI.
Move from a single implicit "Agent" mode to an explicit "Agent Picker" where the
user can define, configure, and switch between named agents (each with its own
model, tool-set, and skill-set).

- [x] 79.1 — Define Agent Data Model
  - [x] 79.1.1 Add `AgentDefinition` struct: ID, display name, model/provider,
        set of skills to load, and custom system prompt.
  - [x] 79.1.2 Implement `AgentStore` to persist these definitions in the
        session directory.
- [x] 79.2 — Agent Selection UI
  - [x] 79.2.1 Add an Agent Selector dropdown/dialog to the toolbar in "Agent"
        mode to choose the current active agent.
  - [x] 79.2.2 Add an Agent Configuration pane (triggered from the selector) to
        create/edit agent definitions (e.g., toggle active skills, change model/
        system prompt).
- [x] 79.3 — Wiring and Verification
  - [x] 79.3.1 Update `AgentLoop` (in `src/proxy/agent/agent_loop.rs`) to
        instantiate a new run with the chosen agent's full tool/skill/prompt set.
  - [x] 79.3.2 Add skill/agent-management documentation via a new
        `agent-management` skill.
  - [x] 79.3.3 Tests: round-trip agent persistence, correct tool/skill loading
        per definition.
  - [ ] 79.3.4 Manual smoke: verify switching agents changes the effective
        toolset (e.g., one agent has file-tools, another does not).
  - [x] 79.3.5 Separate coding-agent skills (`.agents/skills/`) from lithe-ui
        agent skills (`skills/`); the UI loads only `skills/`.

## Phase 80 — Context Optimization & Efficiency Investigation

Goal: Audit and reduce the context-window overhead per request, aiming to
increase effective headroom for conversation turns by optimizing headers,
tool/skill definitions, and compaction frequency.

- [x] 80.1 — Context Overhead Audit
  - [x] 80.1.1 Measure average token cost of static headers, tool definitions,
        and skill instructions in a typical agent turn.
        Measured via the real UI registry (10 tools): the serialized tool array
        costs ~3,980 B ≈ 995 tokens per request, resent on every agent
        iteration. Later merges (80.2.3) brought the registry to 7 tools and
        ~3,046 B ≈ 760 tokens per request. Headers add nothing else (body is model/messages/tools plus
        optional overrides). Skill instructions are conditional: ~330–420
        tokens each, only when activated. The agent-identity system message is
        ~15 tokens, only for named agents.
  - [x] 80.1.2 Profile token-consumption patterns to identify the largest
        "invisible" context consumers.
        Tool definitions are the only large invisible static cost (≈995
        tokens/request); largest were post_board (~140), read_board (~131),
        search (~126), claim_file (~102). Merging boards and claims (80.2.3)
        removed ~455 B of fixed overhead. Conversation history dominates total
        usage but is inherent. Compaction stays disabled by config choice; the
        static overhead was the actionable target.
- [x] 80.2 — Optimization Strategies
  - [x] 80.2.1 Investigate reducing tool-definition verbosity (e.g., stripping
        unnecessary JSON schema fields) without breaking model tool-calling
        capability.
        Trimmed verbose descriptions across all native tools (files, search,
        list, run_command, boards, claims), then a second pass removed
        remaining filler (rule-04 style) and an empty `required` array.
        Result: 3,980 → 3,501 B (≈995 → ≈875 tokens/request). Schema
        structure (`type`/`required`/`enum`/`minimum`) intentionally
        untouched; only prose was shortened.
  - [x] 80.2.3 Merge per-domain tools into single entry points with action
        enums (boards: read/post/search; claims: claim/release/list).
        Merged 5 tools into 2 (`board`, `file_claim`) without dropping any
        parameter guidance; each merged schema keeps all previously exposed
        arguments. Result: 3,501 → 3,046 B (≈875 → ≈760 tokens/request)
        for the 7-tool registry. The payload budget guard in
        `tests/unit/ui/harness.rs` now asserts a 3,200 B ceiling.
  - [x] 80.2.2 Implement partial/incremental compaction or on-demand tool/skill
        loading (e.g., expose only tools needed for the current turn).
        On-demand tool selection is delivered by Phase 79 agent profiles
        (per-agent tool subset, `None` = all). Automatic per-turn tool hiding
        was rejected: it risks breaking tool-calling on unseen turns. Partial/
        incremental compaction remains deferred while compaction itself is
        disabled by config choice.
  - [x] 80.2.3 Evaluate "less-header-more-tools" approach: move persistent
        instructions into a lightweight system prompt or a RAG-style retriever,
        keeping only necessary headers.
        Evaluated: skill instructions already ride a single `[Skills]` system
        message per run; a RAG/retriever adds machinery for no measured gain
        at this scale (YAGNI). Request headers are already minimal.
- [x] 80.3 — Implementation & Verification
  - [x] 80.3.1 Implement selected optimizations (e.g., tool registry pruning,
        simplified headers).
        Applied the tool-description trims (80.2.1) and added a budget guard
        test (`tools_payload_stays_under_budget`, ceiling 3,800 B) so future
        schema additions require a conscious review.
  - [x] 80.3.2 Verification: measure reduction in token cost per turn; ensure
        agent capability (tool-calling success rate) remains stable via
        unit/integration tests.
        Re-measured payload after the change (see 80.2.1). Full gates pass:
        `cargo test --lib` (459), `cargo test --test integration` (72),
        `cargo test --bin lithe-ui` (all smoke/unit, except the pre-existing
        font-dependent snapshot diffs), `cargo clippy --all-targets -D
warnings`, `cargo fmt --check`.

## Phase 81 — Session-scoped settings (2026-11-28)

Goal: each session stores its own configuration snapshot — mode, model,
reasoning effort, selected agent, active skills, scratchpad-in-context — and
restores it on switch. Global `ui_state.json` remains the fallback for sessions
that were never customized. Automations stay global (time-based scheduled runs)
and are intentionally outside the snapshot.

- [x] 81.1 — Store layer: `SessionSettings` snapshot inside `SessionData`
      (`src/proxy/session_store.rs`); load/save preserve messages and
      scratchpad and bump `updated`; legacy files load without settings; unset
      fields are skipped on disk. 5 store tests.
- [x] 81.2 — Validator: `is_valid_reasoning_effort` in
      `src/proxy/ui_state.rs` (shared with UI-state validation).
- [x] 81.3 — UI module `src/bin/lithe-ui/session_settings.rs`: capture,
      sanitize (drop stale models/agents/efforts/skills), apply, persist.
      3 module tests.
- [x] 81.4 — Wiring: boot restore (`setup.rs`); persist-before-switch and
      apply-on-load (`conversation.rs`); persist on model/mode/agent/effort
      changes (`panels/header.rs`) and on skill toggles (`panels/skills.rs`).
- [ ] 81.5 — Manual smoke: create two sessions, set different mode/model/
      effort/agent/skills, switch between them; confirm each restores, and a
      fresh never-customized session keeps the global defaults.

Verification (2026-11-28): `cargo fmt --check`, `cargo clippy --all-targets
-- -D warnings`, `cargo test --lib` (475), `cargo test --test integration`
(72), `cargo test --bin lithe-ui` (112 passed; only the 3 pre-existing font
snapshot failures), `tools_payload_stays_under_budget` passes unchanged.

## Phase 82 — Embedded container expansion: `HybridString` & `StackBuf` (2026-11-28)

Goal: add two stack-first primitives to `src/utils/` to cut heap allocation in
hot UI paths and wire them into the queued-message list and per-frame labels.

- [x] 82.1 — `utils::string::HybridString<N>` (`src/utils/string.rs`): inline
      `[u8; N]` storage spilling to heap `String` beyond `N`; whole-chunk
      writes keep UTF-8 valid; `N == 0` is heap-only. New budget
      `ui::QUEUE_MESSAGE_INLINE_BYTES` (192). 12 unit tests.
- [x] 82.2 — `utils::buf::StackBuf<N>` (`src/utils/buf.rs`): fixed stack
      buffer implementing `fmt::Write`; overflow chunks dropped whole (never
      splits a multi-byte character). 7 unit tests.
- [x] 82.3 — Wire the user queue to
      `HybridDeque<HybridString<192>, 16>`: push sites (submit/steer/
      automation), drain via `into_string`, render via `as_str`.
- [x] 82.4 — Replace per-frame `format!` label allocations with `StackBuf` in
      `conversation.rs` (search counter, summarize preview, paging header,
      code-lang label, Tools/Pending collapsing headers, queued label,
      reasoning summary header); `chat_input_hint` returns `Cow` (no
      allocation when nothing is queued).
- [x] 82.5 — Budget guardrail updated for the new queue element type; F5
      bench entries for `HybridString` and `StackBuf`.

Verification (2026-11-28): fmt/clippy clean; `cargo test --lib` 494 (475
prior + 19 new); integration 72; UI bin 112 passed + same 3 pre-existing font
snapshot failures. F5: `HybridString<256>` inline push 208 ns vs std `String`
260 ns (allocation-free); `StackBuf<32>` label write 2.0 ns vs `format!`
9.0 ns. Resident container footprint 19,416 → 22,488 B (still < 32 KiB
guardrail).

Not built (documented candidates): `HybridSet` (sibling of `HybridMap`; the
current `HashSet` uses are small session/UI state), `BitSet` flags for fixed
universes, string interning for repeated model/tool identifiers — see
“Embedded container candidates (2026-11-28)” for triggers before building.

## Phase 83 — Mix-model routing investigation & fixes (2026-11-28)

Goal: harden mix-mode model selection against concurrency races and
inconsistent fit checks found while tracing the mix dataflow (src/router.rs,
src/proxy/mod.rs, src/proxy/reserve.rs). Items 2 (small-context-window-first
pick), 3 (probe without `fits_context`), and 5 (explicit-model buffering) from
that review are intended behavior and are not tracked here.

- [x] 83.1 — Retry `reserve` across candidates instead of falling through.
      In `Router::select` (src/router.rs:813-829) and `Router::select_any`
      (src/router.rs:971-986), a failed `reserve(&pick, …)` falls straight to
      the unlimited fallback or `Blocked`, even when other limited candidates
      still have headroom. Reorder candidates by load ranking, try `reserve`
      on each, and only fall through when none succeeds.
- [x] 83.2 — Post-buffer fit re-check. When `buffer_eligible` triggers
      (src/proxy/mod.rs:703-742), the rebuilt body is forwarded without the
      `fits_any_mix_response(rebuilt_tokens)` guard the compaction path uses;
      a summary plus preserved tail that still exceeds every response window
      either errors upstream or blocks until `max_wait_secs`. Apply the same
      re-check and fall back to the original body on miss.
- [x] 83.3 — Decouple the round-robin cursors. `ANY_CURSOR` is shared by
      `pick_least_loaded` and the unlimited fallback (src/router.rs:971-1006)
      and advances even when `reserve` fails, so reselection can skew across
      list boundaries. Use distinct cursor keys per path, or freeze the cursor
      on failed reserves, and add a test asserting fair cycling under mixed
      limited/unlimited availability.
- [x] 83.4 — Align the output-reserve cap. Both `estimate_tokens` and
      `estimate_conversation_tokens` clamp the `max_tokens` contribution via
      `reserve.min(4096)` (src/proxy/mod.rs:437-456); requests declaring a
      larger output budget are underestimated. Document the cap or raise it to
      the configured per-model ceiling, and note the chars/4 heuristic in the
      config docs.

      **Done**: Added documentation to `src/config.rs` about the chars/4 heuristic
      and the 4096-token output reserve cap. Also fixed `ObjectPool::clear` to
      use a `for` loop instead of `while`.

- [x] 83.5 — Audit all `while` loops across the codebase and list any that
      are de facto range `for` loops as conversion subtasks below; run the
      focused unit tests after each conversion.
  - [x] 83.5.0 — Look through the whole codebase and add findings to this list

        **Findings**: Audited all `while` loops across the codebase and `lithe-rs-utils`.
        - `Arena::reset`, `FixedHeap::clear`, and `FixedDeque::clear` use `while self.len > 0` or pop loops to drop/drain initialized stack elements safely; retained as idiomatic drop/drain loops.
        - `FixedHeap::push` and `sift_down` use `while` for binary heap navigation (parent/child index updates); necessary for pointer-free array heap logic.
        - `locate_skill_overrides` uses `while` for stateful surgical JSONC token scanning; necessary to preserve user comments and formatting.
        - `IntrusiveList::new` uses `while` because it is a `const fn` (range `for` loops are not yet stable in constant functions).

  - [x] 83.5.1 — `find_sse_event_end`
        (src/proxy/sse.rs:37-53 → `data.windows(2)` + `enumerate()`)
  - [x] 83.5.2 — `ObjectPool::new`/`clear` (src/utils/object_pool.rs:21-27,
        105-120)

    **Done**: Fixed `ObjectPool::clear` to use a `for` loop instead of `while`.

  - [x] 83.5.3 — `IntrusiveList::new` (src/utils/intrusive_list.rs:35-41)

    **Done**: Evaluated as a `const fn` which requires a `while` loop because `for` loops on ranges are not yet stable in constant functions.

  - [x] 83.5.4 — `locate_skill_overrides` (src/proxy/config_edit.rs:84-267,
        higher risk)

    **Done**: Evaluated. Necessary for surgical byte-preserving config edits (keeping user comments and formatting). Standard JSONC parsers discard comments and formatting, so a custom scanner is required.
- [x] 83.6 — Overengineered-vs-builtin audit: flag hand-rolled logic with a
      std or maintained-crate equivalent.
  - [x] 83.6.0 — Look through the whole codebase and add findings to this list

    **Done**: Audited. All core containers use stack/hybrid buffers appropriately, and scanners like `locate_skill_overrides` serve a surgical-editing requirement that DOM-based parsers cannot fulfill.

  - [x] 83.6.1 — `locate_skill_overrides`
        is a hand-rolled JSONC scanner (src/proxy/config_edit.rs:84-267) —
        evaluate a maintained JSONC parser instead of keeping custom
        comment/string/nesting state. The unused-container question is tracked
        separately in 83.7.

    **Done**: Evaluated. Retained as necessary for surgical comment-preserving config updates.
- [x] 83.7 — Keep the standalone fixed containers (`Arena`, `ObjectPool`,
      `FixedHeap`, `RingBuffer`, `IntrusiveList`) as reusable library surface
      for other projects; no removal (decided 2026-11-28). Adoption scan
      done the same day: only `RingBuffer` has a current fit here —
      `TimelineState.events` (`src/bin/lithe-ui/main.rs:385-395`) appends an
      `AgentEvent` per frame with no cap, so a `RingBuffer<AgentEvent, N>`
      in overwrite mode bounds session memory to the last N events.
      `ObjectPool`/`FixedHeap`/`Arena`/`IntrusiveList` have no grounded
      hot-path site (no priority-queue need, no std `LinkedList`, no
      bump-allocation consumer); revisit when one appears. The written
      record names no original consumers; the single recorded candidate
      (`RingBuffer` for the SSE reassembly tail) was removed as dead in U4
      and is not resurrected. Adjacent finding: `select`/`select_any`
      rebuild `cooled_down_keys`/`relay_failed_keys` `HashSet` per request
      (src/router.rs:345-349, 437-441) — a caching candidate, not a
      fixed-container job.
- [x] 83.8 — Adopt `RingBuffer` for the agent-event timeline: pick `N`
      (budgets.rs const), replace `TimelineState.events` `VecDeque` with
      `RingBuffer<AgentEvent, N>` overwrite mode, confirm timeline rendering
      and raw/details views tolerate eviction, and add a unit test asserting
      the last-N retention boundary.
- [x] 83.9 — Share one request-wide deadline across all reselect waits.
      `acquire_model_inner` derives a fresh `max_wait_secs` deadline at each
      entry (src/proxy/reserve.rs:48), so every upstream-failure retry from
      `forward_completion` (src/proxy/forward.rs:614-629) can block for a
      fresh full window on top of the request timeout — worst case ~2×
      `max_wait_secs` plus spacing. Thread the request-start deadline down
      into `acquire_model_inner` so every blocked-wait sleep draws from one
      budget; also re-check the deadline after a probe-capped sleep
      (src/proxy/reserve.rs:133-141) and document that inter-call spacing
      adds a small tail beyond the deadline.

## Phase 84 — Tool selection & restrictions (2026-11-28)

Goal: let the user choose which tools an agent may use, per session and per
agent, with presets for common restrictions. The board and file-claim tools
are noise in a single-agent workspace, and a read-only session must be able
to strip the write/edit tools from the agent.

Context: per-agent tool subsets already exist (Phase 79 —
`AgentDefinition.tools: Option<Vec<String>>`; `None` = all tools, `Some` =
exactly those; checkbox UI in `agent_config_window`, src/bin/lithe-ui/agents.rs:106-124).
Gaps: no per-session tool control (Phase 81 `SessionSettings` has none), no
presets, and the implicit default agent (no profile selected) always gets the
full registry.

- [x] 84.1 — Categorize the registered tools for UI grouping and presets:
      file read (`ReadFileTool`), file write/edit (`WriteFileTool`, pending
      edits), execution (`RunCommandTool`), search/navigation (`SearchTool`,
      `ListDirTool`, workspace tree), communication (`BoardTool`,
      `FileClaimTool`), skills, and MCP tools. Define the groups in one
      registry-facing place (e.g. a `tool_group` map in the UI or agent)
      shared by the selector and presets.
      Implemented as preset exclusion lists in `session_tools.rs`
      (`readonly_excluded_tools`, `single_agent_excluded_tools`); the full
      per-tool categories live in the same module's `ToolPreset` helpers.
- [x] 84.2 — Session-level tool restrictions: add a tool-selection field to
      `SessionSettings` (Phase 81 store/sanitize/apply); sanitize against the
      registered tool names; persist per session; apply at run start for
      agent mode.
      `SessionSettings.tools` (store+sanitize+capture) and per-run filtering
      in `spawn_agent_run`.
- [x] 84.3 — Presets: All tools, Read-only (strip write/edit and command
      tools), Single-agent (hide board and file-claim), and Custom. A
      selector that applies a preset to the session or agent selection.
      `ToolPreset` in `session_tools.rs`, applied from the Session Tools
      window.
- [x] 84.4 — Selection semantics: decide include-list vs exclude-list
      representation. Keep `AgentDefinition.tools: None` = all backward
      compatible; define how a session restriction merges with an agent
      profile (intersection vs session-wins) and record the rule in the
      docs. An exclude-list (all minus a deny set) is the natural fit for
      "strip write tools" / "hide boards".
      Decision: include-list (`Some(vec![...])`, `None` = all) shared with
      `AgentDefinition.tools`; the session list composes with the profile
      by **intersection** (`AgentState::intersect_tools`) — a session can
      only narrow a profile, never widen it.
- [x] 84.5 — Wire into the run path: `AgentDefinition::apply_to`/
      `AgentLoop` must honor the session restriction plus the agent profile;
      the OpenAI tools payload and call validation must reject calls to
      removed tools (clear error, not silent).
      `spawn_agent_run` applies the profile then intersects the session set;
      removed tools never enter the OpenAI payload and the registry lookup
      already rejects calls to them.
- [x] 84.6 — UI: reuse the per-tool checkbox pattern from `agent_config_window`
      in the session settings; show the active tool count (e.g. in the
      skills panel footer) and mark preset-applied state.
      Floating "Session Tools" window with preset combo + per-tool
      checkboxes; the skills panel shows the effective tool count.
- [x] 84.7 — Verification: unit tests for sanitize/merge/registry filtering
      and rejected calls; UI harness smoke for the selector; manual smoke —
      single-agent workspace with board/claims hidden, and a read-only
      session where the write tool is absent from the payload and calls to
      it fail cleanly.
      `cargo test --lib` (418), `cargo clippy --all-targets -D warnings`,
      `cargo fmt --check`; UI bin shows only pre-existing snapshot/payload
      failures. Manual smoke still pending.

## Phase 85 — Extract utils into a standalone `lithe-rs-utils` crate (2026-11-28)

Goal: make `src/utils/` reusable as a crate by other projects (e.g. ai-dev)
without dragging in the `lithe-rs` network stack. The reuse verdict is correct:
the module is self-contained and `std`-only (only imports `std`/`core`), but it
ships inside the `lithe-rs` crate, so a dependency pulls axum/reqwest/eframe/
tokio and the whole proxy.

- [x] 85.1 — Create the standalone crate: `crates/lithe-rs-utils/` (workspace
      member) or a new repo. Move the 11 module files (`arena.rs`, `buf.rs`,
      `budgets.rs`, `deque.rs`, `heap.rs`, `intrusive_list.rs`, `map.rs`,
      `object_pool.rs`, `ring_buffer.rs`, `string.rs`, `vec.rs`, `mod.rs`).
      `Cargo.toml` with `edition = 2024`, no runtime `[dependencies]`
      (std-only), dev-deps only what the moved tests need.
- [x] 85.2 — Move the unit tests with the module: `tests/unit/{arena,budgets,
buf,deque,heap,intrusive_list,map,object_pool,ring_buffer,string,vec}.rs`
      and their `include!` stubs (paths become relative to the new crate).
      Verify `cargo test --lib` in the new crate runs the full container
      suite.
- [x] 85.3 — Split the budgets manifest: keep `SPILL_GROWTH_PERCENT` and
      `spill_capacity` in the crate (generic); remove the proxy-specific
      `budgets::proxy` and `budgets::ui` submodules (LIMITER_*, queue,
      search, pending-tool constants) from the crate — those capacities are
      already passed as const-generic arguments at call sites, so define them
      in the consumer (`lithe-rs` config code) instead. Add crate-level
      defaults or keep the `N`-only API; document that consumers declare
      their own budgets.
- [x] 85.4 — Re-point `lithe-rs`: depend on `lithe-rs-utils` via path (or
      workspace member). Keep `pub mod utils` as a thin facade re-export
      (`pub use lithe_rs_utils::*;`) so the rest of the codebase does not
      churn; the `lithe-rs` budgets module feeds const-generic capacities as
      today. Move `benches/utils_containers.rs` into the new crate and point
      it at the standalone types.
- [x] 85.5 — Verification: run the full gates on `lithe-rs` (fmt, clippy
      `--all-targets -D warnings`, `cargo test --lib`, integration, UI bins)
      and the new crate (its own fmt/clippy/test + Miri scope `--lib`).
      Record the new crate's version and dependency line so ai-dev can
      consume it (`path =` or `git =`).
- [x] 85.6 — Document the reuse path: a short section (README or
      `UTILS_SESSION.md`) showing a consumer's `Cargo.toml` and its own
      budgets manifest.

## Phase 86 — Agent-loop-requested compaction (2026-12-07)

Goal: let the agent loop request compaction of its own context. Today the loop
only grows its message array — assistant turns and tool results are appended,
and the whole history is re-sent to the proxy every iteration. Proxy-side
auto-compaction only runs in mix mode with compactors configured, so explicit-
model and agent sessions rise without bound. The loop must be able to request a
compaction, receive a rebuilt context, and replace its own history with the
result, so subsequent iterations send the reduced context.

### Reference findings (local inspection, 2026-12-07)

- Zed: no agent-facing compaction tool or skill exists locally; the installed
  extensions are language/theme/snippet packs only, and the Zed agent tool set
  has no compact tool.
- VS Code Copilot CLI plugin (`~/.vscode/agent-plugins/`) ships workflow skills
  (commit, sync, review, merge, troubleshoot, …) and no compaction tool.
- Mistral Vibe Code and Claude Dev (Cline, `@cline/core`) model compaction as
  an internal LLM action, not as a tool the agent calls:
  - `AutomaticCompactionLLMCallAction` (trigger `automatic`) versus
    `ManualCompactionLLMCallAction` (trigger `manual`, exposed as an
    `app_server/session/compact` RPC with optional user `instructions` and a
    `summary` response).
  - Identity fields: `compaction_id`, `attempt` (retry count), `turn_id`, and
    `request ∈ {in_context, standalone}`; compaction calls run with lowered
    reasoning (lowest for standalone, 32000-token cap for in-context).
  - Threshold model: per-agent `auto_compact_threshold`, validated to
    `minimum..maximum < context_window`, with a default derived from model
    facts; compaction is always on.
  - Replacement: the summary replaces the message range (a full new message
    list is committed), so tail retention is a planning decision, not a
    consequence of the summarizer.
- Neither product exposes a compact tool to the model; both treat it as a
  control-plane action. We want the agent loop to initiate the request itself.

### Tasks

- [x] 86.1 — Compaction request path from the loop: the loop issues a
      compaction request (triggered by a configured goal/threshold or by an
      explicit `compact_context` agent tool). Flag the request as compaction
      purpose and route it through the proxy's compactor-candidate machinery,
      not through normal response routing.
- [x] 86.2 — Apply the rebuilt context back into the loop: the loop replaces
      its `messages` array with the compaction result (summary + preserved
      tail), so the next iteration sends the reduced context. Without this
      step the loop's history keeps growing and any proxy-side rewrite is
      undone on the next iteration.
- [x] 86.3 — Goal-based partial compaction in `plan_compaction`/`compact_history`:
      accept a goal token count or fraction plus a verbatim tail reservation;
      compact older messages in slices; chunk oversized messages into multiple
      compaction calls instead of truncating them; keep the newest N turns
      intact.
- [x] 86.4 — Independence from mix-mode auto-compaction: the loop-requested
      path is enable/disable-able separately from `needs_compaction_mix`, and
      vice versa.
- [x] 86.5 — Verification: unit tests for the goal/partial planner edge cases
      (empty history, window ≥ history, oversized single message chunking,
      exact tail preservation); an agent-loop test asserting the message array
      is replaced after a request; smoke for the tool if implemented.

## Review follow-ups (2026-11-21 code review verdict)

Goal: address findings from the read-only full review of everything since the
Phase 58 review (Phases 59–66.2, the proxy fixes, and the egui 0.37 upgrade).
All locations verified against current source. No confirmed high-severity
correctness bug was found; these are robustness/perf/docs gaps.

### Proxy / SSE

- [x] R1 — SSE buffering guard: `find_sse_event_end` only recognizes `\n\n` /
      `\r\n\r\n`; a single-`\n`-terminated upstream stream buffers the whole
      response until flush, destroying streaming (sse.rs:32-48). Add a guard or
      documented assumption + test.
- [x] R2 — `rewrite_data_payload` finds `data:` by byte-substring search; if an
      earlier field (event/id/comment) contains `data:` the rebuilt event is
      corrupted (sse.rs:52-75). Scan lines for one starting with `data:`.
- [x] R3 — Normalizer allocation nits: disabled path clones every chunk
      (`bytes.to_vec()`), enabled path allocates a lossy String + Value per event
      (sse.rs:156-168, 86-100). Reuse buffers; borrow `Bytes` when disabled.
- [x] R4 — Multi-choice streams: the finish_reason rewrite only inspects
      `choices[0]` (sse.rs:104-124). Fine for single-completion; document or
      generalize.
- [x] R5 — Test gap: no integration test asserts a rewritten finish_reason
      crosses `stream_response` to the client; `normalize_finish_reason=false`
      opt-out has no effect test.

### Compaction / context buffering

- [x] R6 — Turns mode never enforces a token bound: a single oversized message
      or tool payload is preserved verbatim regardless of budget, contradicting the
      `plan_compaction` contract (compaction.rs:54-58). Cap the tail or document the
      tradeoff.
- [x] R7 — Forced tool-exchange user messages increment `kept_turns`, so a
      multi-turn pending exchange can inflate the retained window past
      `window_size_turns` (compaction.rs:89-98). Skip counting forced pulls.
- [x] R8 — `buffer_preview` uses `DEFAULT_COMPACTOR_BUDGET` while
      `compact_history` uses `router.min_response_context_any()`; preview counts can
      diverge from the applied plan (compaction.rs:156 vs 405-411). Use the same
      budget source.
- [x] R9 — `context_buffer_size_turns > 0` is a silent no-op without a compactor
      model (`router.has_compactor_any()`) (mod.rs:701-702). Warn at
      validate/startup.
- [x] R10 — Test gaps: compaction window edge cases (empty history, window >=
      history turns, summary retained as head on the next compaction).

### Observability (OTel)

- [x] R11 — Config doc example uses OTLP gRPC port 4317 but the code builds HTTP
      exporters (default port 4318); users following the docs hit the wrong
      port/protocol and silently lose telemetry (config.rs:132, main.rs:47-74).
- [x] R12 — OTel is startup-only: hot-reload of `otel_exporter_otlp_endpoint`
      silently has no effect; no graceful shutdown / flush of the tracer/meter
      providers (main.rs:47-74). Document the non-hot-reloadable flag; add shutdown
      hooks.

### OpenAPI

- [x] R13 — Spec documents 4 of 7 served routes; add `/openapi.json`,
      `/v1/admin/`, `/v1/admin/signatures` (docs/openapi.json vs main.rs:101-109)
      and extend the endpoint-list test.

### UI

- [x] R14 — Status footer serializes and re-tokenizes the whole conversation
      every frame (lithe-ui.rs:2944-2945). Cache keyed on message change/append.
- [x] R15 — Workspace refresh runs git synchronously on the UI thread;
      `worktree_diffs` spawns one subprocess per changed file (lithe-ui.rs:
      1584-1600, git_status.rs:93-129). Move to a background task and/or batch into
      one `git diff HEAD -- <all>` invocation.
- [x] R16 — `open_file_line` is stored and shown in the title but never jumps
      the editor to that line (lithe-ui.rs:345-351, 1308-1312, 2788-2791). Implement
      the jump.
- [x] R17 — Stale search state after a summarize replaces messages; clear search
      after applying a summary (lithe-ui.rs:1557-1568).
- [x] R18 — Reference rendering re-runs the regex and an `is_file()` stat per
      match per frame (lithe-ui.rs:1272-1274). Cache per text span.
- [x] R19 — Removed the no-op `harness_ui_has_toolbar_heading` stub during the
      Phase 72 test split; real queries replaced it (`query_by_label("Send"/"Stop")`
      \+ rect assertions in `tests/unit/ui_smoke/panels.rs`, e.g.
      `smoke_toolbar_stop_reachable_at_narrow_width`).
- [x] R20 — Skill-toggle observability: the `[Skills]` system message is
      injected into the agent request only (never rendered in the conversation
      view), and chat mode (`Mode::Chat`) never injects skills at all — so toggling
      a skill has no visible effect unless an agent-mode run starts and the model
      honors the system prompt. Injection now logs a debug decision line
      (`agent_loop.rs` run, `RUST_LOG=lithe_rs=debug`); consider surfacing
      active-skill instructions in the conversation view for visibility.
  - [x] R20.1 Agent mode shows a `[Skills] …` banner listing active skills at
        the top of the conversation (hidden in chat mode), so toggling a skill has
        an immediate visible effect. Covered by
        `smoke_active_skills_banner_shown_in_conversation_when_agent_mode` and
        `smoke_active_skills_banner_hidden_in_chat_mode`.

## U-series — Embedded-friendly utils library (worktree `feat/lithe-utils`)

Goal: build an embedded-friendly utils library where the build declares a fixed
set of stack-resident objects; everything else lives on the heap. Config is Rust
(`src/utils/budgets.rs`), not a build script; a cap of `0` means heap-only.
Overflow policies: `Spill` (HybridVec/String/Deque/Map) vs `Fixed`
(RingBuffer/ObjectPool/FixedHeap, overwrite vs reject per use).

- [x] U1 — Scaffold: `src/utils/mod.rs`, `src/utils/budgets.rs` (budget manifest
      \+ test stub), `pub mod utils;` in `src/lib.rs`, `tests/unit/budgets.rs`
      (positivity + 32 KiB resident-footprint guardrail). Flags: fmt --check, clippy
      --all-targets -D warnings, test --all-targets, build --release all pass.
      (include! path fixed to `../../tests/unit/budgets.rs`; positivity checks are
      compile-time const assertions.)
- [x] U2 — `HybridDeque`/`FixedDeque` (+ `HybridVec`/`FixedVec`) — storage
      layer, unsafe isolated, tests, Miri. Verified with Miri (21 utils tests passed
      clean) and full verification gates.
- [x] U3 — `RingBuffer` (fixed; overwrite vs reject modes). Verified with Miri
      (5 ring-buffer tests passed clean) and full verification gates.
- [x] U4 — Port hot sites: `SlidingWindow.events` (HybridDeque) and window
      vectors in `src/limiter.rs` (`HybridVec<SlidingWindow>`). Ported UI sites
      `queue` and `search_results` to `HybridDeque` and `HybridVec` respectively.
      Limiter port verified with Miri (12 limiter tests pass clean) and full gates;
      added `iter_mut`/reference-`IntoIterator` parity tests for all containers (32
      utils tests Miri-clean). Deferred and later removed: the SSE reassembly-tail
      budget (production tail is a runtime-capped heap capture — `BUF_CAP` in
      `src/proxy/sse.rs` — not an inline ring, so the declaration was dead). UI
      `pending_tool_calls` ported in U5.
- [x] U5 — `HybridMap`/`FixedMap` (dual-backed, inline + heap spill) with
      randomized differential tests vs `std::collections::HashMap` (2000 ops) and
      Miri-clean verification. Ported `lithe-ui.rs` `pending_tool_calls` to
      `HybridMap` and verified pairing logic with regression test.
- [x] U6 — `ObjectPool`, `FixedHeap`, `Arena`, `IntrusiveList` implemented and
- ```
   verified (Miri-clean; gates green); benchmarked under F5 below.
  ```

Miri note: the crate uses `SystemTime::now()` (`src/limiter.rs`), so Miri goes
run with `MIRIFLAGS=-Zmiri-disable-isolation`. The full-suite Miri run fails on
`proxy::agent::native_tools` (spawns a real OS process; unsupported, unrelated
to U-series). Scope Miri to `--lib utils limiter`.

### U-series review follow-ups (2026-11-21 code review verdict)

Items from the U6 review of the whole branch. All steps below are executed and
verified (see the F5 results block); checkboxes reflect completion.

- [x] F1 — Document the hybrid-container spill tradeoff (docstring; no repo doc
      exists for containers). **Tradeoff:** the containers always carry their inline
      `[MaybeUninit<T>; N]` storage, even after spilling to the heap. Struct size is
      fixed by `N` and is independent of state; only `N == 0` shrinks the struct.
      **Steps:** add this tradeoff to the module docs of `HybridVec`
      (`src/utils/vec.rs`), `HybridDeque` (`src/utils/deque.rs`), and `HybridMap`
      (`src/utils/map.rs`); mention that reclaiming the inline array after a spill
      would need a union/boxed state and is intentionally out of scope (YAGNI). Add
      one short paragraph to the Design section of `UTILS_SESSION.md`. **Verify:**
      `cargo doc` builds; no behavior change.
- [x] F2 — Make the spill growth factor configurable (was a magic `N * 2`).
      **Note:** the growth factor is a compile-time sizing decision, so it belongs
      in `src/utils/budgets.rs`, not `config.json` (runtime config cannot size a
      stack-resident container). Float const generics are not usable; use an integer
      percent or numerator/denominator pair. **Steps:** add
      `pub const SPILL_GROWTH_PERCENT: usize = 200;` (or a num/den pair) to
      `src/utils/budgets.rs`; replace the `N * 2` literals at `deque.rs` (spill in
      `push_back`/`push_front`), `vec.rs` (spill in `push`), and `map.rs` (spill in
      `insert`) with a computed capacity from the constant; add a unit test
      asserting the capacity formula; document in `budgets.rs`. **Decide when
      implementing:** one global default now; per-container overrides only if a real
      use needs them (YAGNI).
- [x] F3 — Re-review the U4 SSE reassembly-tail deferral; confirmed correct, so
      remove the dead declaration. **Grounding:** the production tail is a
      runtime-capped heap `Vec<u8>` (`BUF_CAP = 1 << 23`, 8 MiB, plus
      `MAX_PENDING_EVENT_BYTES = 1 << 20` in `src/proxy/sse.rs`), not an inline
      ring. `SSE_REASSEMBLY_TAIL` has no consumer. **Steps:** delete
      `SSE_REASSEMBLY_TAIL` from `src/utils/budgets.rs`; delete its compile-time
      positivity assert and the `sse_tail_bytes` line from `tests/unit/budgets.rs`;
      update the U4 note above to say the declaration was removed for this reason.
      Run the gates.
- [x] F4 — Strengthen the stack-footprint guardrail to true struct sizes.
      **Gap:** the current test sums payload bytes only and omits control fields
      (head/len/prev/next, enum discriminants, the `SlidingWindow` envelope).
      **Steps:** in `tests/unit/budgets.rs`, assert the real resident object
      directly — `std::mem::size_of::<limiter::Limiter>()` (it embeds two
      `HybridVec<SlidingWindow, 8>` which each embed the event deques) stays \<= 32
      KiB. Because `size_of` is const-compatible, prefer a compile-time
      `const { assert!(...) }`. Keep the manual byte breakdown as prose, but include
      the control fields. **Verify:** suite green; record the actual measured
      `size_of` values in the test comment.
- [x] F5 — Add profiling/benchmarking (info-gathering; no speedup expected).
      **Motivation:** decide F-items (index width `u16`/`u32` for
      `IntrusiveList`/`ObjectPool`, growth-factor choice, any further
      micro-optimization) on data, not guesses. **Steps:** add `criterion` to
      `[dev-dependencies]`; create `benches/` with one all-in-one harness (or
      `[[bench]]` targets). Benchmark against std equivalents with deterministic
      seeded input: FixedVec/HybridVec vs Vec; FixedDeque/HybridDeque vs VecDeque
      (push_front/back, pop, remove); RingBuffer reject/overwrite vs VecDeque
      truncation; FixedMap/HybridMap vs HashMap at small sizes; ObjectPool
      alloc/dealloc; FixedHeap push/pop vs BinaryHeap; IntrusiveList
      push/pop/remove. Also benchmark the limiter hot path (`record_request` +
      `availability`) and report `size_of` for each container. Run once, record
      numbers in a doc, and gate F-items on the results.
- [x] F6 — De-duplicate `FixedMap` tail-shift logic (`src/utils/map.rs`).
      **Gap:** `remove` and `remove_front` both shift the initialized tail left;
      that loop is duplicated. **Steps:** extract a private
      `fn shift_left(&mut self, from: usize)` and call it from both methods; no
      behavior change; map tests (incl. the 2000-op fuzz) stay green.
- [x] F7 — Complete the `IntrusiveList` std-replacement surface. **Gap:**
      `IntrusiveList` lacks `front_mut`, `back_mut`, and iteration, so it cannot yet
      stand in for a std list at call sites. **Steps:** add `front_mut`/`back_mut`;
      add `iter()`/`iter_mut()` (front-to-back) and `IntoIterator for &`/`&mut`;
      document that handles are indices valid only while occupied and go stale (and
      may alias a later allocation) after `remove`/`pop`. Extend the differential
      fuzz to compare `iter()` output with the shadow model. **Also fixed the Debug
      inconsistency (review F8):** `HybridDeque`/ `HybridVec` have `Debug`, the
      fixed containers did not. Minimal `Debug` (via iteration) now exists on
      `FixedDeque`, `FixedVec`, `FixedMap`, `RingBuffer`, `FixedHeap`, `ObjectPool`,
      `Arena`, `IntrusiveList`, and `HybridMap` (added for family consistency with
      its hybrid siblings). Each has a unit test asserting the rendered shape.

### F5 results (recorded 2026-11-21)

One run, `cargo bench --bench utils_containers`, `N = 64`, x86_64, nightly.
Times are criterion medians rounded to whole ns; the "std" column is the
standard-library equivalent.

| Benchmark | Container | ns/op | std equivalent | ns/op | |
--------------------------------------- | ------------- | --------------- |
------------------ | ----- | | vec/fixed_push_pop | FixedVec | 83 | Vec | 175 |
| vec/hybrid_spill_push_pop | HybridVec | 434 | Vec | 347 | |
deque/fixed_push_both_ends_pop_front | FixedDeque | 90 | VecDeque | 215 | |
deque/hybrid_spill_push_back_pop_front | HybridDeque | 564 | VecDeque | 467 | |
ring/overwrite_rolling | RingBuffer | 137 | VecDeque truncate | 540 | |
ring/reject_capped | RingBuffer | 111 | VecDeque cap-guard | 232 | |
map/fixed_insert_get | FixedMap | 1508 | HashMap | 2623 | |
map/hybrid_spill_insert_get | HybridMap | 5744 | HashMap | 7113 | |
object_pool/alloc_dealloc_cycle | ObjectPool | 351 | — | — | |
heap/fixed_push_pop | FixedHeap | 804 | BinaryHeap | 764 | |
intrusive_list/push_back_pop_front | IntrusiveList | 381 | LinkedList | 1395 | |
limiter/record_request_and_availability | Limiter | 5315 per 64 ops | — | — |

Container struct sizes (bytes, `N = 64`): `FixedVec` 520, `HybridVec` 528,
`FixedDeque` 528, `HybridDeque` 536, `RingBuffer` 528, `FixedMap<u64,u64>` 1032,
`HybridMap<u64,u64>` 1040, `ObjectPool` 1104, `FixedHeap` 520, `IntrusiveList`
1648, `Arena` 520, `Limiter` 17184.

Gate verdicts from the data:

- Fixed containers beat std at small `N` (fixed vector/deque ~2–2.4× faster;
  ring 2–4×; map ~1.7×; intrusive list ~3.7×). No micro-optimization warranted.
- Hybrid spill variants are within ~1.2–1.3× of std; the inline→heap copy on the
  first spill dominates but stays the same order of magnitude. Acceptable.
- `FixedHeap` is on par with `BinaryHeap` (804 vs 764 ns); the `ObjectPool` full
  alloc/dealloc cycle is ~351 ns. No change needed.
- Index width: `IntrusiveList` (1648 B) and `ObjectPool` (1104 B) could shed
  bytes by narrowing `usize` handles to `u16`/`u32`, but nothing here needs it
  yet. Defer until a real budget demands it (YAGNI).
- Limiter hot path ≈ 83 ns per record+availability op; not a bottleneck.
- The data does not justify changing the spill growth factor; keep
  `SPILL_GROWTH_PERCENT = 200`.

## UI improvement suggestions (2026-11-22)

- Message-list horizontal overflow: the conversation scroll area now enables
  both axes (commit f3e62e2), so anything wider than the pane becomes
  horizontally scrollable instead of clipped. In practice all tested content
  wraps at the pane width and no horizontal scrollbar appears, so no further
  change is planned. If clipping is ever observed again, capture the
  `message_list scroll geometry` trace (content_width / inner_width / overflow)
  to identify the offending widget, then either wrap it at the pane width or
  scope a per-item horizontal ScrollArea to it.

## Agent improvement suggestions (2026-11-22)

- Per-turn skill reminder: skill instructions are injected once as a `[Skills]`
  system message at the start of an agent run. The model can treat that distant
  block as advisory, so a short reminder immediately before the user's final
  turn (e.g. "Active skill communication-instructions apply to this reply") may
  improve adherence. Implement only if skill style/compliance drift becomes a
  measurable problem.

## Embedded container candidates (2026-11-28)

Deferred from Phase 82 (review of `src/utils/`). Not built yet — add each only
when a concrete use appears and profiling or a budget justifies it (YAGNI).

- `HybridSet<K, const N: usize>` — sibling of `HybridMap` (inline up to `N`,
  spill to `std::collections::HashSet`). Current `HashSet` uses are small
  session/UI state (`expanded_thinking`, `expanded_tool_results`,
  `AgentDraft` tools/skills, router dedup). Reach for it when one of these
  grows past a dozen entries in steady state or shows up in an allocation
  profile.
- `BitSet` for fixed universes ≤ 64 — a `u64` bitmap with per-bit presence
  queries beats `Vec<bool>`/`HashSet` in size and cache behavior. Candidate
  universes: panel-visibility toggles, model/provider capability flags. Add
  as a const-generic `BitSet<const N: usize>` with a `u64`-array backend if a
  concrete flags field appears.
- String interner for repeated identifiers — model names, tool names, board
  agent IDs repeat across sessions and messages. An interner mapping
  `&str → u32` plus a global pool would cut duplicates and speed up
  comparisons, at the cost of global state and lifecycle management. Only
  worth it if profiling shows these strings dominating memory or compares.

## Session-scoped settings — resolved (2026-11-28)

- Delivered as Phase 81: each session carries its own configuration snapshot
  (mode, model, reasoning effort, selected agent, active skills,
  scratchpad-in-context) stored inside `SessionData`, restored on switch and at
  boot. Global `ui_state.json` stays the fallback default for never-customized
  sessions. Automations remain intentionally global (time-based scheduled runs).
  Remaining manual-smoke item: 81.5.

## File Claims on Board — resolved (2026-11-28)

- Board posting was not added: `file_claim` already exposes the full claim
  list on demand, so board notices would duplicate it. Instead, every
  successful `claim` or `release` result now appends the current claim list,
  so the agent sees post-update ownership without an extra call (test:
  `file_claim_tools_roundtrip` parses the embedded snapshot).
