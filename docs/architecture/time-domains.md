# Time domains and reusable timers

`engine_core::time::TimePlugin` provides bounded, deterministic scene clocks and
one-shot/repeating timers. Applications opt in with named domains; default games
keep their existing pause and fixed-tick behavior. The plugin is discoverable in
the registered catalog as `engine.time_domains@1`: its extension describes the
configured names, initial scales and pause policies, and its scene resource holds
current clocks, timer tickets and unread outcomes.

## Register and consume

```rust
use engine_core::time::{PausePolicy, TimeDomain, TimePlugin, TimerOutcome};

builder.add_plugin(TimePlugin {
    domains: vec![
        TimeDomain {
            name: "game".into(),
            pause_policy: PausePolicy::FollowPlayer,
            scale: 1024,
        },
        TimeDomain {
            name: "independent".into(),
            pause_policy: PausePolicy::Independent,
            scale: 1024,
        },
    ],
})?;

// Inside startup, a scheduled system, or an Engine::edited_candidate operation:
let owner = world.entity_lifetime(actor_id).ok_or("Missing actor")?;
let timer = world.start_timer("game", 60, Some(60), Some(&owner))?;
// Store this TimerId in your registered typed game state.

// A consumer inspects and acknowledges results on its own schedule:
if world.timer(timer).is_some_and(|t| {
    t.pending_firings > 0 || t.outcome != TimerOutcome::Active
}) {
    let result = world.take_timer_observation(timer).unwrap();
    // Apply game policy using result.pending_firings and result.outcome.
}
```

Durations are **positive whole domain ticks**. At normal speed, 60 domain ticks
are one second of accepted fixed-step calls. `None` for the period creates a
one-shot timer; `None` for the owner creates a scene-owned timer. No callbacks or
closures are serialized or invoked by timers. Existing behavior, animation,
audio and physics clocks do not automatically adopt these domains.

## Clock and pause contract

Each domain stores integer `elapsed_subticks`, with 1024 subticks per domain tick.
Scale is the number added per accepted step: 1024 is normal speed, 512 half speed,
and 8192 the maximum 8x speed. `set_domain_scale(name, scale)` preserves fractional
progress and deadlines. Zero freezes advancement. `set_domain_paused(name, bool)`
is a separate domain-local freeze; it never changes the registered player pause.

The kernel processes each valid `Engine::step` in this order:

1. Validate input and admit the registered player pause edge.
2. If gameplay is admitted, flush deferred structural commands.
3. Advance registered typed message delivery boundaries.
4. Advance eligible time domains and resolve due or expired-owner timers.
5. Run eligible systems in their existing serial order. Ordinary systems require
   admitted gameplay; domain-aware systems use their explicit processing mode.
6. Advance the simulation tick only if gameplay was admitted.

`FollowPlayer` clocks freeze while registered player controls are paused.
`Independent` clocks advance even on paused **step calls**. A domain's own pause
or zero scale still freezes it. A timer started by a system first becomes
eligible at the following step boundary. Controls changed by a system affect the
following sample; zero-time edits, saves and restores never sample a clock.
Deferred owner destruction is visible before timer delivery in the same step.

These are deterministic step clocks, not wall-clock timers. If the host sends no
steps, every domain freezes. Standalone player and Studio visible playback send
neutral paused samples when `needs_paused_steps()` reports an unfrozen independent
domain. Hidden pages and operation/asset holds still freeze sampling. Hosts must
retain/replay that call sequence, including paused calls: simulation tick alone
does not identify those samples.

Use `SystemDescriptor::in_domain` to run a callback against a domain's sampled dt,
with `Gameplay`, `Always` or `WhenPaused` processing. Ordinary systems retain their
fixed dt. Domains never automatically rescale physics or existing subsystem clocks.
See [processing and browser verification](core-primitives.md#domain-aware-processing)
for the full contract. The older headless time fixture remains a timer proof;
real browser paused processing is covered by the combined core fixture.

## Delivery, cancellation and ownership

`timer(id)` returns the current observation. `pending_firings` counts every
unacknowledged occurrence, including multiple periods crossed at high speed.
Repeating deadlines advance from the previous deadline, never from polling time,
so delayed consumers neither drift nor lose occurrences. Consumers decide how to
handle a count greater than one; processing is bounded by the game, not hidden
inside a timer callback.

`take_timer_observation(id)` clears the count for an active repeater. For a
completed or cancelled timer it removes the record and releases capacity. Results
are retained until acknowledged; they are not delivered through the diagnostic
event ring. A one-shot completion therefore cannot be consumed twice.

`cancel_timer(id)` and `cancel_timers_owned(&lifetime)` cancel active timers
immediately, retaining any previously produced firings. Repeated cancellation
returns false/zero. Owner tokens capture UUID **and entity generation**, so
same-UUID recreation cannot revive old timers. At the next step boundary an
expired owner cancels active work before considering its deadline, even when
its domain is frozen. Completed outcomes remain historical provenance.
Acknowledging a ticket never rewinds its serial; restarting means requesting a
new ticket. This policy cancels timer work, not entities or other subsystem work.

## Saves, travel and bounds

The private scene resource checkpoints clocks, fractional progress, scales,
local pause flags, ticket serials, deadlines, periods, owner generations and
unacknowledged outcomes. Restore validates the complete state without firing or
cancelling anything. Stale owners are allowed until the next boundary; future
owner generations are rejected. Domain declarations participate in catalog
identity, and exact saves require a compatible build. Rebuild native and Wasm
together after changing the plugin or application contract.

Clocks are local elapsed durations, so they do **not** register absolute simulation
`ClockFields`. Archived whole scenes freeze these clocks and resume their saved
state; ordinary world travel creates the destination's scene-local state. Timer
ownership does not implicitly transfer pending work with persistent entities or
session resources. Tickets and lifetimes must not be reused across scenes.

There are at most 16 named domains and 256 timer records, including terminal
results. Names use 1–64 ASCII letters, digits, dots, underscores or hyphens.
Clock values, deadlines, counters and serials stay within the engine's exact JSON
integer bound. Invalid requests fail before mutation. A clock, repeat deadline
or occurrence-count overflow faults the runtime without publishing a partial
time-resource update; earlier pause/deferred work follows the kernel's normal
fault semantics. Checkpoint data cannot bypass these bounds.

## Repeatable verification

```sh
cargo test -p engine_core --test time_domains --test player_controls --test deferred_commands --test profiling --locked
node scripts/check-entity-lifecycle.mjs test-results/NEW-TIME-PROOF --time-domains
```

The shared small fixture uses two domains, one entity and no game project. Eight
observations cover fractional progress, held pause edges, independent repeated
firings, local pause, cancellation, resume, acknowledgement, queued owner
destruction and UUID reuse. Every observation round-trips a checkpoint and
compares six subsequent steps. Native and release Node-Wasm outputs must match
exactly, including full checkpoints and snapshots. Additional tests cover
capacity, malformed state, zero scale, overflow and system-boundary ordering.

The helper requires 12 GiB free, reuses SDK caches, and writes raw output and a
report to a fresh evidence directory. It creates no disposable project target.
See [recorded acceptance](../evidence/time-domains-acceptance.json) for this build's evidence
and [storage discipline](../guides/build-storage.md) for cache maintenance.

For one nested action lifetime shared with other subsystem work, use the explicit
[ownership-scope adapters](ownership-scopes.md). Cancellation preserves prior
observations and completed effects; each subsystem retains its existing bounds.

For an executable composition with input, refresh, deferred effects and reusable
scope cleanup, see the [timed switch and gate example](../history/timed-gate-trial.md).
