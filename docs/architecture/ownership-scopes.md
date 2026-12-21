# Ownership and cancellation scopes

`engine_core::scopes::OwnershipScopesPlugin` adds bounded action lifetimes inside
one entity incarnation. A character can own two independent actions; cancelling
one stops only work explicitly attached to that scope and its descendants.
Scopes do not add attack, interaction or AI policy, change transform hierarchy,
inherit activation, or destroy entities.

```rust,ignore
use engine_core::scopes::OwnershipScopesPlugin;
builder.add_plugin(OwnershipScopesPlugin)?;
// Install TimePlugin, DeferredCommandsPlugin and RuntimeJobsPlugin as needed;
// register message types and job kinds through their existing APIs.

let actor = world.entity_lifetime(actor_id).ok_or("Missing actor")?;
let action = world.create_scope(&actor, None)?;
let child = world.create_scope(&actor, Some(&action))?;
let timer = world.start_scoped_timer("game", 30, None, &child)?;
let subscription = world.subscribe_scoped_messages::<Notice>(&action)?;
let command = world.defer_scoped_entity_batch(&action, prepared_batch)?;
let job = world.submit_scoped_job::<Search>(&action, input, progress, options)?;
world.cancel_scope(&action)?;
// Inspect these retained outcomes before acknowledging them in real game code.
world.take_timer_observation(timer);
world.take_job_receipt(&job)?;
world.take_deferred_receipt(command);
world.release_scope(&action)?;
```

Use `scope_observation` to inspect a handle's parent, incarnation owner and status.
Store `ScopeId` in registered state if game logic must retain it through a save.
Handles carry scene identity and a monotonically increasing serial. Released IDs
are never reused. They are local to their scene's checkpoint lineage, not portable
references between independent runs that happen to use the same scene.

## Admission and bounds

A factory retains at most 128 scopes, including cancelled scopes not yet released.
Nesting is at most 16 levels including the root. A child must have exactly the
same entity incarnation as its parent. Creation requires a live owner and active
ancestors; cancelled or released parents cannot accept children. Scope creation
and adapter admission failures leave counters and existing work unchanged.

Each adapter preserves its existing capacity limits. Scoped job and deferred
command admission includes the additional ownership metadata in byte accounting
before publication. Job reservations include that metadata, and replacement
preserves the original scope while still requiring a live action. Existing
unscoped APIs remain available and omit scope metadata from serialization.

Scopes do not pool jobs, increase timer/channel capacity or schedule threads.
Cancellation is synchronous bounded work over the retained scopes and adapter
records; it is not a wall-time preemption guarantee or rollback of prior effects.

## Cancellation and retained results

`cancel_scope(&id)` immediately closes the selected scope and every descendant.
It returns `true` on the first closure and `false` for an already closed or
released handle. A malformed or foreign-scene handle returns an error. Closing a
parent preserves a child's already recorded cancellation reason.

| Adapter | Effect of cancellation | What remains |
| --- | --- | --- |
| Timers | Active timers stop; no new firings accrue | Prior firing counts and terminal observations remain until taken |
| Message subscriptions | Scoped readers are removed and channel retention is pruned | Other readers and their pending publications remain intact |
| Runtime jobs | Running and pending work becomes cancelled before successful publication | Already completed/cancelled receipts remain until acknowledged |
| Deferred commands | Queued batches become cancelled receipts without executing | Already applied effects and terminal receipts remain unchanged |
| Runtime property tweens | Attached tweens stop immediately and release property ownership | Last sampled values remain; no terminal acknowledgement |
| Reservations | Waiting requests and grants are cancelled; capacity is freed immediately | Detached terminal receipts remain until taken; waiters promote at the next accepted boundary |
| Scalar modifiers | Contributions on any target are removed and resolved values recomputed | Current bases and unrelated contributions remain; no terminal acknowledgement |

A scope owns subscriptions, not arbitrary published messages. Cancelling it does
not retract messages from other readers. Likewise, cancellation does not undo a
spawn already applied, clear an already completed job result, or remove a timer
firing that game code has already observed. Game code decides what compensation,
if any, an interrupted action needs.

`release_scope(&id)` removes a cancelled subtree only when no adapter still
references it. Take retained timer observations and terminal job receipts first.
Attempting to release active or referenced scopes returns an error without partial
cleanup. Deferred receipts retain entity-owner provenance rather than a scope
binding, so they can outlive a released scope. Game-held handles become stale;
their observation is `None` after release. New scopes receive new serials.

## Reusing an action without retaining live work

Cancellation alone does not free capacity. When an action completes or is
superseded, close its scope, inspect and acknowledge its terminal timer/job/command
results, then release the scope. A completed timer can still report a firing after
cancellation; decide whether the action is authorized before acting on that result.
Deferred receipts can outlive a released scope but still consume their own bounded
ledger until taken. Retain any useful history in a separately bounded application
summary rather than retaining adapter records indefinitely.

The [timed switch and gate example](../history/timed-gate-trial.md) composes input edges,
scoped timers and guarded deferred edits with this retirement path. It exercises
repeated refresh and completion beyond the adapter capacities without increasing
those capacities.

## Boundary order, pause and ownership

Owner expiry closes active scopes before deferred work at each accepted step,
including paused calls. The engine checks again after deferred commands, before
runtime jobs, message delivery and timers. A deferred destruction therefore
prevents that owner's scoped work from publishing later in the same boundary.
Commands inside one flush retain their ordinary per-command incarnation checks;
all descendants share the same entity owner.

Entity destruction and same-UUID recreation never retarget the old action to the
new incarnation. A zero-time edit can leave an active scope with an expired owner
awaiting its boundary; new scoped work is already refused. An invalid input call
does not settle expiry. Scope cancellation itself is explicit and can happen
while paused. Independent timers in unrelated scopes retain their normal paused
processing rules. Inherited entity inactivity follows each adapter's existing
contract and does not implicitly cancel a scope.

## Saves, restoration and checked systems

The scene-scoped `engine.ownership_scopes@1` resource saves serials, ancestry,
entity incarnations and cancellation statuses. Adapter records save their scope
bindings. Restore validates the complete graph, parent ordering/depth, scene and
owner history, and every adapter binding. It rejects active work under a cancelled
scope, dangling bindings and owner mismatches.

Restore and zero-time reconciliation never run cancellation or callbacks.
Expired owners remain valid saved history until the next accepted boundary.
There are no clocks to rebase in the scope ledger. Full-scene checkpoints retain
it; entity-only travel and session-resource transfer do not carry scopes into a
new scene. Scope creation runs no game startup and cancellation invokes only the
built-in bounded adapter mutations.

Checked systems declare `$scopes` read permission for observations and scoped
queue admission, and write permission for creation, cancellation and release.
Creation also requires `$entities` read. Scoped jobs additionally require `$jobs`
write and `$entities` read; scoped deferred commands require `$commands` write
and `$entities` read. Replacing a scoped job requires `$scopes` read too.
`$scopes` write deliberately grants broad scene-local cancellation across attached
subsystems, even without their individual queue write permissions. It is not a
per-action security boundary. Denied accesses latch like other checked operations.

## Verification

```sh
CARGO_BUILD_JOBS=2 cargo test -p engine_core --locked \
  --test ownership_scopes --test ownership_scope_adapters \
  --test ownership_scope_jobs --test ownership_scopes_fixture
node scripts/check-ownership-scopes.mjs test-results/NEW-SCOPES-PROOF
```

The shared engine-only fixture covers eight cases, each with eight complete
JSON-restored continuation boundaries: sibling/nested actions, retained firings,
pending job completion, owner reuse, paused expiry, scoped spawning and bounded
capacity/release. The verifier compares complete native/Node-Wasm snapshots,
checkpoints and adapter observations. It reuses the SDK target with two Cargo
jobs, requires 12 GiB free and pinned wasm-bindgen, and writes compressed traces
and `report.json` to a fresh output directory. It creates no game or private
compiler cache and makes no GPU or device-input claim.

The [recorded acceptance](../evidence/ownership-scopes-acceptance.json) contains 118 focused
integration tests plus 11 unit tests, all eight exact native/Wasm cases, and the
existing motion fixture's complete-state compatibility check. It also records
native/Wasm Clippy, matching CLI/web rebuilds and bounded storage cleanup.

[Scoped scalar modifiers](value-modifiers.md) also attach to scopes. Cancellation
removes their contributions immediately, preserving each target's current base
and unrelated effects. These records require no terminal acknowledgement. Target
entities may differ from the scope owner; both incarnations are checked.

[Runtime property tweens](../reference/runtime-tweens.md) optionally attach their captured
interpolation to a scope; the target may differ from the action owner.

[Reservations](reservations.md) attach scarce-capacity requests to a scope. Their
terminal receipts detach scope references, so scope release does not require
acknowledgement; the separately bounded reservation ledger still does.
