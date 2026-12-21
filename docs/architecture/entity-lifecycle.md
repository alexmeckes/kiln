# Runtime entity lifecycle

Use `EngineWorld::spawn_batch` for a complete runtime fragment (including a prefab
expansion). It validates the final hierarchy and components before inserting any
entity, and rolls back the whole fragment if a runtime codec fails. IDs are
canonical UUIDs; labels and ECS indices are not identity.

Batch related spawns: each nonempty call projects and validates the complete
candidate scene. Spawning N entities one at a time repeats that work N times.
An empty `spawn_batch` returns immediately without projection or history changes.
Gameplay systems can prepare prefab fragments against `world.model_registry()`;
do not construct a second registry that can drift from the active application.
`world.iter::<T>()` and `world.iter_pair::<A, B>()` borrow components in stable UUID
order without allocating IDs. Collect IDs before mutation; `query::<T>()` remains
the allocating convenience API.

Use `EngineWorld::apply_entity_batch(EntityBatch { spawn, replace, despawn })` when
creation or removal also needs reference repair. `replace` contains complete
surviving entity definitions. `despawn` contains roots; their **original** descendant
closure is removed, with overlapping roots deduplicated. Reparenting in the same
batch cannot rescue a removed descendant. Existing IDs cannot appear in `spawn`,
and removed IDs cannot appear in `replace` or `spawn` in that same checked batch.
An absent deletion root is an error. Empty/unchanged batches are no-ops.

The operation validates and decodes the complete candidate before committing.
Failure leaves entities, resources, lifecycle generations and presentation history
unchanged. Successful structural publication invalidates presentation interpolation.
Resources and subsystem-specific queued gameplay work remain the plugin's
responsibility. This API commits immediately. For owned structural work at the
next tick boundary, opt into the deferred queue below. Use guarded project
operations for persistent scene-file edits.

## Deferred commands and lifetime ownership

Checked systems use the same queue through the explicit `$commands` capability;
see [checked structural access](system-access.md). They can collect an
`EntityBatch` while visiting [typed component rows](typed-queries.md), then enqueue
it after the row borrow ends. Queue access does not authorize immediate mutation.


Install `engine_core::deferred_commands::DeferredCommandsPlugin` with
`EngineBuilder::add_plugin`. The kernel publishes its boundary in the runtime
catalog and flushes once **after pause input admission, before all scheduled
systems**, including physics. Work queued by a system executes at the next
unpaused tick; work queued between ticks executes at the next unpaused step.
Startup, checkpoint inspection/restoration and zero-time reconciliation never
flush it. A paused step leaves the queue untouched. This is a structural-command
boundary, not a timer, arbitrary callback runner or worker thread.

```rust,ignore
use engine_core::{EntityBatch, deferred_commands::DeferredCommandsPlugin};
builder.add_plugin(DeferredCommandsPlugin)?;
// Inside a game system (or Engine::edited_candidate between ticks):
let owner = world.entity_lifetime(owner_id).ok_or("Missing owner")?;
let ticket = world.defer_entity_batch(&owner, EntityBatch {
    spawn: prepared_fragment,
    ..Default::default()
})?;
```

`EntityLifetime` contains a canonical UUID and its generation. Capture it when
starting work; enqueue rejects a stale lifetime rather than attaching old work
to a replacement with the same UUID. A pending command belongs to that owner
incarnation. Destroying an owner cancels its pending commands at the next flush,
including commands encountered later in the same flush. This ownership governs
**pending work**, not the lifetime of entities it has already spawned; use authored
parentage and explicit removal for those entities.

Admission validates and privately decodes the complete candidate without changing
live entities. Failed admission consumes neither a ticket nor a generation.
Dependent new entities belong in one `EntityBatch`; a later command cannot target
an entity that has not been created yet. Existing replacement/removal targets,
the complete removal subtree, external parents and declared component references
are pinned to their observed generations. Historical UUID strings are not links.

Commands execute in ascending ticket order. A stale owner yields
`Cancelled { reason: OwnerExpired }`; stale guarded endpoints yield `TargetExpired`.
Each remaining batch revalidates the current complete scene and decodes privately
before committing. A changed removal closure, new incoming reference, conflicting
spawn or other invalid candidate yields `Rejected` without partial entity edits;
later commands still execute. Newly attached descendants cannot be swept into an
old removal. Complete replacements use the submitted definitions: same-incarnation
component changes are not revision guarded and can be overwritten. Use explicit
game policy when that is inappropriate.

`cancel_deferred_command(ticket)` cancels pending work immediately, returning
false if already completed, cancelled, acknowledged or unknown.
`cancel_deferred_owned(&lifetime)` cancels all pending work for precisely that
incarnation. Both produce `Explicit` cancellation receipts. Cancellation cannot
undo an applied batch.

`pending_deferred_commands()` lists pending tickets. `deferred_receipt(ticket)`
and `deferred_receipts()` inspect completed results. Receipts are durable authority,
not the diagnostic event ring: `take_deferred_receipt(ticket)` explicitly
acknowledges a result and releases its slot. They remain readable after owner
destruction, with the owner recorded as provenance. Tickets monotonically increase
within one scene runtime and are not portable across independent runtimes.

The queue allows **64 total pending commands plus unacknowledged receipts** and
**512 KiB of serialized pending data**, including lifetime guards. Full admission
fails; it never drops old work/results. Rejection text is bounded to 512 UTF-8 bytes.
A receipt contains no entity payload, so its bounded storage is separate from the
pending-data budget. Batches retain the existing scene entity/byte limits.

The private `engine.deferred_commands@1` scene resource checkpoints pending batches,
observed incarnations, the ticket serial and all unacknowledged results. Restore
validates bounds, component payloads, endpoint guard coverage and generation limits.
An owner or target that expired before a save is intentionally restorable: the next
real boundary records cancellation. Restore never reruns completed commands or
executes startup. The queue is not a session-scoped resource and must not be copied
between worlds. Ordinary runtime checkpoints and full-world archives retain it;
entity-only persistent/layer transfers do not transfer pending work. The opt-in
resource and boundary contract participate in catalog identity. Direct builders
without the plugin retain their existing catalog and schedule; compiled projects
still follow normal simulation build-identity invalidation after an SDK change.

Existing application-specific timers, audio requests, subscriptions and resource
references are not automatically owned or cleaned up by this primitive. Registered
codecs remain trusted and must be pure. A returned batch-validation failure becomes
a receipt; invalid internal queue state or a subsequent failing system still
quarantines the runtime under the normal kernel contract.

## Explicit reference cleanup

Component descriptors declare `entity_references` as JSON pointers. `*` expands
object values or array entries; terminal values may be strings, null, or flat
string arrays. Missing optional paths are skipped. Escaped pointer segments work,
and overlapping selectors resolve each concrete field once. The walker bounds
selector depth, traversal and reference count. Declare live bindings explicitly;
do not declare historical provenance strings as live bindings.

By default, the checked batch rejects a surviving declared reference into its removal set.
Repair those fields explicitly through `replace`, or include their owners in the
removed subtree. It never guesses which references to null or which unrelated
owners to delete. Component/domain validators still define other missing-target
policies. This is not a global strong-reference rule: the low-level `despawn`
continues to remove a subtree without repairing or checking surviving bindings,
for plugins that deliberately support missing targets. Neither API clears arbitrary
UUID-looking strings, resource fields, queued requests or historical observations.

`ComponentRegistry::entity_references` exposes the same bounded walker for custom
authoring/inspection. It describes declared edges, not ownership policy.

A registered component whose runtime deliberately handles target expiry may opt
in with descriptor metadata `retain_entity_references_on_delete: true`. This
applies to that component's declared references only. Absent, malformed or false
metadata retains the default protection. Checked deletion preserves the referring
component unchanged and still validates the complete candidate; it does not
invent cleanup or bypass the component's missing-target rules. Reference discovery,
prefab remapping and incarnation guards for new deferred work remain unchanged.
[Transform constraints](../reference/transform-constraints.md) use this policy to hold their
historical sample until expiry is observed, including after save/load.

For fixed-capacity reuse of prepared fragments, see [entity pools](entity-pools.md).
Each acquisition creates fresh member incarnations; idle slots have no live entities.

## Runtime prefab instantiation

Call `expand_prefab(template, instance, registry)`, then publish `expansion.entities`
with `spawn_batch` or `apply_entity_batch`. Expansion is read-only. It remaps
parentage and every declared reference, including wildcard binding tables, through
its closed identity map. References outside the map reject the expansion; unrelated
strings remain untouched. The remap itself resolves every target before writing,
so a failure cannot leave a partially remapped fragment.

Prefab UUIDs are deterministic for the template/instance/local ID tuple. The
instance anchor owns its expanded children through hierarchy. Destroy the anchor
to remove the complete instance, repairing incoming references in the same batch.
`PrefabLink.entity_map` records expansion provenance; it is not a live ownership
list or an instruction to cascade deletion beyond hierarchy. A partially destroyed
instance is not an intact authored rebase baseline.

## Scheduling, physics and saves

Run structural changes before affected consumers, especially `physics.step` and
`physics2d.step`. For an edit between ticks, use `Engine::edited_candidate`, which
isolates changes and performs zero-time subsystem reconciliation before publication.
Failure retains the original engine. Do not mutate a solver-owned body after its
physics step and expect an exact checkpoint: restore validators reject stale
backend state and failed scheduled systems quarantine the runtime.

Every committed spawn receives a checkpointed generation from
`engine.entity_lifecycle@1`. Initial scene entities have generation zero; all
members of one spawn batch share its new generation. `entity_generation(id)`
returns `None` for an absent entity. Failed batches consume no generation, and
destruction does not rewind the counter. The state is bounded to live spawned
entities plus a monotonic counter. It is internal authority, not authored data or
a resource to reset manually.

Physics bodies and joints match both UUID and generation. Explicit low-level
despawn followed by spawn of the same UUID before physics creates a fresh solver
allocation, rather than inheriting the old body's hidden solver motion/cache or a joint's
broken latch. Contacts for a recycled identity are forgotten; the next completed
step reports new starts/enters. Zero-time reconciliation synthesizes no events.
Surviving entities retain their solver state. This change versions the core and
physics backend identities; older exact checkpoints are incompatible. Durable
progress migration remains the separate [progress-save contract](progress-saves.md).

A checkpoint preserves live generations, serial, entity definitions and solver
state. Restore does not rerun startup. Save after deletion, load, and respawn may
reuse deterministic UUIDs but must receive fresh generations. Game-specific
resource bindings and pending requests still need explicit lifetime policies.

## Small fixture and verification

`node scripts/check-entity-lifecycle.mjs test-results/NEW-LIFECYCLE-PROOF`

The engine-only fixture expands a two-body prefab, repairs an outside watcher,
recycles both 2D and 3D bodies, rejects an uncorrected removal, atomically repairs
and destroys the subtree, restores both live and empty solver checkpoints, and
respawns the same instance. It compares complete native/Node-Wasm checkpoints and
presentation data across seven observations, with exact restored continuation.
This checks presentation membership, not GPU rendering or browser input.

The fixture reuses the SDK Cargo target and writes `native.json`, `wasm.json`
and `report.json` to a fresh evidence directory. The generated Node bindings
are temporary. It creates no game, project build cache or export.
Use the pinned wasm-bindgen and allow 12 GiB free. Follow [storage discipline](../guides/build-storage.md)
when the shared SDK target reaches 8 GiB.

### Deferred boundary proof

```sh
node scripts/check-entity-lifecycle.mjs test-results/NEW-DEFERRED-PROOF --deferred
```

This extends the same prefab fixture, without a new game or private build cache.
It compares complete native/Wasm checkpoints and presentation across 21 observations:
queued prefab spawning, explicit cancellation, paused pending removal, repaired
subtree destruction, repeated spawning, recycled targets and recycled owners.
Every stage restores from serialized checkpoint data and compares two subsequent
steps, including complete 2D/3D solver state. Core tests additionally cover system
submission ordering, same-flush owner destruction, conflicting batches, late
references/descendants, stale submissions, capacity/byte bounds, acknowledgement
and malformed saved queues. This is simulation evidence, not a browser/GPU claim.

[Recorded acceptance](../evidence/deferred-commands-acceptance.json) retains source/report hashes,
the 25 focused checks, both conformance results and build-storage maintenance.

For one nested action lifetime shared with other subsystem work, use the explicit
[ownership-scope adapters](ownership-scopes.md). Cancellation preserves prior
observations and completed effects; each subsystem retains its existing bounds.

## Mixed atomic commands

For one queued operation that combines structural edits with typed resource
compare/exchange and message publication, see [atomic runtime batches](atomic-commands.md).
It reuses this queue, owner guards, ticket ordering and receipts while adding
explicit opt-in adapters and complete preflight before publication.
