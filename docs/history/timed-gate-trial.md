# Timed switch and gate: composing existing primitives

Use [the fixture module](../../crates/engine_core/examples/support/timed_gate.rs) as a
small Rust example of composing [input edges](../reference/input-contexts.md),
[time domains](../architecture/time-domains.md), [ownership scopes](../architecture/ownership-scopes.md) and
[guarded deferred component edits](../architecture/atomic-commands.md#read-only-preconditions).
It extends the existing atomic-read-guards fixture; it is not a new game or a
built-in gameplay recipe.

## Policy and ordering

An activation edge opens the gate immediately. A five-tick gameplay timer queues
its close for the following boundary, giving six admitted gameplay boundaries
before closure. Held input does not repeatedly activate it. A new edge refreshes
the action, cancelling and retiring the previous scope before starting another.
Global pause freezes the gameplay timer and callback.

Refresh at the timer's expiry boundary wins before the callback queues a close.
Refresh at an already queued close's publication boundary has a different order:
the engine commits the close before the callback, then the new edge reopens the
gate. Cancellation cannot undo a publication that already happened.

Destroying the switch cancels its pending work and deliberately leaves an open
gate open. Recreating a gate with the same UUID does not give the old command
authority over the new incarnation. These are explicit example policies; a game
may choose compensation, a different duration, or different pause behavior.

## Reuse and saves

The mechanic retains one live action and eight historical summaries. Retirement
closes the scope, takes retained timer observations and deferred receipts, then
releases the scope. Historical handles are provenance, not live work. Increasing
adapter capacities or dropping handles without acknowledgement would only defer
a capacity failure. See [scope retirement](../architecture/ownership-scopes.md#reusing-an-action-without-retaining-live-work).

Registered state includes the current action and its timer, scope, target
incarnation and queued-command handles. Checkpoints also preserve input edges and
adapter state. Restore continues those observations without resampling or
restarting the timer. Owner expiry cancels work even while paused; this example
retires its bounded retained action on the next gameplay callback. Activation
counters are checked `u32`; clock and handle bounds remain the engine defaults.
The fixture compares original and JSON-restored complete
checkpoints at every sampled boundary.

## Run the check

```sh
CARGO_BUILD_JOBS=2 cargo test -p engine_core --locked --test atomic_read_guards_fixture
node scripts/check-atomic-read-guards.mjs test-results/NEW-TIMED-GATE
```

The verifier preserves the original eight read-guard cases and actual JavaScript
checkpoint-number normalization check. It adds timed-action traces and sustained
reuse checks: 300 refreshes and 300 completed cycles, plus queued-publication
and held-resume edges. It compares native dev and release Node-Wasm results. It uses the
shared SDK target, two Cargo jobs and a fresh evidence directory, requires 12 GiB
free, and creates no private compiler cache. This is simulation/save evidence;
it does not test rendering or physical device input.

## What the fresh-agent trial found

On 2026-10-22 a fresh `gpt-6.1-sol` agent received the task and normal repository
guidance without prior conversation or a solution. Protected SDK/docs stayed
unchanged during the trial. Source and the participant's log were frozen before
independent review. This was procedural context isolation, not a security sandbox.

The participant recorded a first native pass at about 4 minutes 30 seconds and
native/Wasm parity at about 5 minutes 44 seconds. Six bounded traces covered pause,
held input, refresh, switch destruction and gate incarnation reuse, with 86
complete original/restored observations. One compile attempt failed after assuming
a nonexistent `EngineWorld::entity_definition` API; the agent corrected it. These
are self-recorded timings, not full tool or token telemetry.

Independent repetition then failed on activation nine: the example intentionally
retained an eight-action proof ledger. The existing engine APIs already supported
cleanup. The coordinator repair therefore completed the reusable lifecycle example
and its regression checks rather than adding another engine primitive. That repair
and its longer reuse checks are separate from the fresh participant's result.

Local evidence is under `test-results/timed-gate-trial-20261022/`, including frozen
`participant-submission/`, `participant-submission.json`, `reuse-before.log`, and
separate participant and final parity reports. The committed
[acceptance record](../evidence/timed-gate-acceptance.json) records the final scope and hashes.
