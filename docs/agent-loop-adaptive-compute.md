# Implementing adaptive compute in the LitheRs agent loop

## Purpose

LitheRs should gain an opt-in adaptive-compute policy in its IDE agent loop.
The policy will use an already available model and adapt how much work the
agent performs based on task progress and verification results. It should
preserve the current model-directed loop as the default and compare the new
policy against that baseline.

This is a future LitheRs improvement, separate from the ai-dev AGL work. AGL
continues to investigate language-model architectures using a local model. The
LitheRs feature instead studies orchestration around a fixed model; it does not
train or modify model weights.

## Research question

Can an adaptive agent-loop policy maintain task success while reducing
unnecessary model calls or time to a verified result on IDE tasks?

Some tasks should finish with few model/tool rounds; others may need bounded
repair after a concrete failure signal such as a failed test or tool error.
The controller should stop once independent checks pass and spend additional
compute only when verification shows that work remains.

The feature is worthwhile only if it preserves task quality and improves the
quality-cost tradeoff. If a simpler fixed-policy loop performs as well or
better at comparable cost, keep the current loop.

## Scope and limits

With model weights held fixed, this feature can adapt request count,
verification, and bounded repair. It cannot establish that LitheRs has created
a more efficient neural-network architecture. The model remains a black box.
Model calls, token counts, and latency are system-level measurements; they
are not FLOPs or proof of lower internal model compute. Any claim about energy
or edge-device efficiency requires a local model and direct resource
measurements.

Keep the first implementation narrow: one configured model route, one
opt-in policy, and deterministic verification for tasks that provide a
verifier. Do not start with automatic model switching, learned control
policies, model-internal changes, or a new training pipeline.

## Why LitheRs is a suitable testbed

Agent mode already implements an observe/think/act/observe loop in
[`src/proxy/agent/agent_loop.rs`](../src/proxy/agent/agent_loop.rs). It sends
requests through the existing proxy, executes registered tools, feeds tool
results back to the model, supports cancellation and user steering, and stops
when the model returns a final answer or the iteration cap is reached.
`max_agent_iterations` bounds the current loop. Named agents can select a
model, tools, skills, and a system prompt. The README describes the current
Agent mode and its tool set in [Agent mode](../README.md#agent-mode).

That means the feature can reuse the existing model connection, tool registry,
proxy routing, session history, and UI. Add a small policy seam to the current
loop rather than creating a second agent runtime. Keep cancellation, user
steering, session history, tool permissions, and the iteration cap intact.

## Experimental design

### Hold the model and task conditions fixed

For each paired comparison, keep these conditions identical:

- upstream provider, exact model identifier or local model revision, and
  quantization/backend where applicable;
- system prompt, active skills, tool schemas, tool permissions, and
  `reasoning_effort`;
- temperature and other sampling settings, context-management settings, and
  maximum total budget;
- task prompt, repository snapshot, initial session state, and verifier; and
- timeout, concurrency, and machine conditions.

Start with one fixed model and one route. Do not enable model switching or
reasoning-effort escalation in the first comparison. Those mechanisms change
the model as well as the loop policy and should be tested later as separate
variables.

For hosted models, record the provider and model identifier on every run.
Provider aliases may change over time, so record the date and any available
revision metadata. If the provider does not expose a stable revision, state
that limitation and avoid claiming bit-for-bit reproducibility. A local
OpenAI-compatible model is preferable when practical for resource and
repeatability measurements, but it is not a prerequisite for the initial
system-level probe.

### Use tasks with machine-checkable outcomes

Build a small benchmark from disposable, versioned workspace snapshots. Each
task should specify its starting repository state, user request, allowed tools,
timeout, and success checks. Include a held-out task set so policy tuning does
not use every evaluation task.

Begin with a few task families that exercise different loop needs:

1. **Find and explain:** locate a symbol or behavior and return a response
   checked against known files or a short rubric.
2. **Small change:** make a bounded change in a temporary repository and pass
   focused tests.
3. **Diagnose and repair:** start from a known failing test, identify the
   cause, make a scoped correction, and pass the test.

Keep tasks small enough to run repeatedly. Use the same task instances for
each policy, randomize policy order, and restore the same clean snapshot before
every run. Do not let the verifier expose hidden expected answers to the
agent. Keep write and command permissions identical across policies, use
temporary workspaces, and preserve the existing user confirmation and
pending-change protections.

### Adaptive policy behavior

The current model-directed loop remains the control. It sends model requests
until the model returns a final answer or the configured iteration cap is
reached.

The adaptive policy should use observable progress, not the model's
self-reported confidence, as its main control signal:

1. Start with the same model, prompt, and available tools as the current loop.
2. Let the model act through the existing tools, under the same permissions.
3. When the model reports completion, run the task's independent verifier if
   the task supplies one. A verifier may be a focused test command or another
   deterministic check whose scope and success condition were defined before
   the run.
4. If checks pass, accept the result and stop early.
5. If checks fail, return a concise, factual failure summary to the same model
   and allow a bounded repair round. Re-run the verifier after the repair.
6. Stop when checks pass, the repair/request budget runs out, the user
   cancels, or the user steers the active run. Report budget exhaustion as an
   incomplete result and preserve the conversation history.

Do not run arbitrary verifier commands automatically. Keep verification in
the workspace, use an allowlisted or explicitly approved command, apply the
existing tool and pending-change safeguards, and make failures visible.
If a task has no independent verifier, fall back to the current loop rather
than treating the model's final answer as verified success.

To distinguish verification from adaptation, evaluate three modes separately:

1. **Current loop:** existing model-directed tool use and current iteration
   cap.
2. **Bounded verify-and-repair:** verify the final result and allow a fixed,
   predeclared number of repairs.
3. **Adaptive verify-and-repair:** stop when checks pass and spend additional
   requests only when checks fail, up to the same hard total budget.

Keep the model route, system prompt, skills, tool schemas, permissions,
reasoning effort, temperature, context policy, and total budget identical
across modes. Do not enable model switching or reasoning-effort escalation in
the first comparison. Test either later as a separate variable.

Set hard per-run limits for model requests, input/output tokens when
available, wall-clock time, tool calls, and repairs. Use the same maximum
budget for every mode. Make the adaptive policy opt-in; leave the current
behavior as the default until the results justify changing it.

### Define success and costs before evaluating

Use **verified task success** as the primary quality measure. A task succeeds
only when its independent checks pass and any required final response is
present. Report partial completion, test failures, malformed tool calls,
timeouts, cancellation, and iteration-cap exhaustion separately. For
explanation tasks, define the answer key or grading rubric before evaluation
and report any human-graded results separately from machine-checked results.

For every run, collect:

- verified task success and failure categories;
- end-to-end time from submission to verified completion, including model,
  tool, verifier, and controller time;
- model request count and input/output tokens, using provider-reported usage
  when available and labeling estimates as estimates;
- tool-call counts by tool, retries, repair rounds, and verifier invocations;
- peak process RAM and, for local inference, peak VRAM and backend details; and
- energy only when directly measured with a stated measurement method.

Report success and costs together. Summarize time-to-verified-success over all
attempts, including failures and timeouts under a declared timeout rule; also
show latency among successful runs so those views cannot be confused. Report
median and tail latency, plus per-task results. Token and request reductions
are useful cost proxies for hosted models, but do not label them FLOP, energy,
or local-compute savings.

### Repeat and analyze paired runs

Run each policy on the same held-out task instances at least three times.
Model output may remain stochastic even with a fixed seed or zero temperature,
so preserve every run rather than selecting the best result. Record the model,
provider, date, seed if supported, exact task/snapshot id, prompt/config
hashes, tool outputs, verifier result, and timing data.

Compare paired task-level outcomes and costs. Report per-task values and
aggregate uncertainty; do not treat repeated runs of one task as independent
tasks. Separate model/provider variance from task difficulty where the sample
size permits. Keep failed and timed-out runs in the data.

Before collecting results, set a minimum acceptable success-rate difference
and a minimum meaningful cost reduction. The adaptive policy is promising
only if it meets the quality threshold and shows a repeatable reduction in at
least one declared cost measure without an unacceptable increase in other
costs. If the sample is too small to support that conclusion, report the probe
as inconclusive and keep the task open.

## Implementation sequence

1. **Baseline instrumentation:** add or reuse per-run events to collect model
   requests, tool calls, verifier outcomes, elapsed time, and termination
   reasons. Confirm that instrumentation does not change model prompts or
   tool behavior.
2. **Benchmark harness:** create disposable repository fixtures and
   machine-checkable task definitions. Test snapshot reset, isolated execution,
   and outcome collection without live model calls first.
3. **Policy seam and setting:** add a small explicit choice between the
   existing fixed behavior and opt-in adaptive behavior. Store the choice with
   the agent/session configuration using the existing settings pattern. Do not
   change the default.
4. **Verifier contract:** support only an explicitly configured or
   task-supplied deterministic verifier. Make verifier execution bounded and
   visible, and fail closed to the fixed loop when no verifier is available.
5. **Adaptive controller:** implement the stop/repair state transitions above
   with a hard shared budget. Keep the same model, route, prompt, and tools.
   Avoid a learned controller until a hand-specified policy demonstrates a
   measurable limitation.
6. **Focused tests:** test policy transitions, success and failure outcomes,
   budget exhaustion, cancellation, user steering, missing verifiers, and
   verifier errors with mock model/tool results. Confirm the fixed-mode
   regression tests still pass.
7. **Paired evaluation:** run all three modes on the same held-out tasks and
   budgets. Record the protocol and results in the project's experiment
   records.
8. **Optional local-efficiency follow-up:** after the policy shows value,
   measure actual host/GPU resources with a local model. Keep those results
   separate from hosted-model token and latency comparisons.

## Decision gate

Keep the adaptive mode only if it preserves task success and improves the
quality-cost tradeoff over both the current loop and bounded verify-and-repair.
If it does not, retain the simplest policy supported by the evidence and
record the result. Add model routing, reasoning-effort escalation, learned
controllers, or model-internal changes only as separate experiments with
their own baselines.
