# Runtime entity lifecycle

Use `EngineWorld::spawn_batch` for a complete runtime fragment (including a prefab
expansion). It validates the final hierarchy and components before inserting any
entity, and rolls back the whole fragment if a runtime codec fails. IDs are
canonical UUIDs; labels and ECS indices are not identity.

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
Resources and queued gameplay work remain the plugin's responsibility. This is an
immediate scheduled operation, not a deferred command queue or a journaled authoring
transaction. Use guarded project operations for persistent scene-file edits.

## Explicit reference cleanup

Component descriptors declare `entity_references` as JSON pointers. `*` expands
object values or array entries; terminal values may be strings, null, or flat
string arrays. Missing optional paths are skipped. Escaped pointer segments work,
and overlapping selectors resolve each concrete field once. The walker bounds
selector depth, traversal and reference count. Declare live bindings explicitly;
do not declare historical provenance strings as live bindings.

The checked batch rejects any surviving declared reference into its removal set.
Repair those fields explicitly through `replace`, or include their owners in the
removed subtree. It never guesses which references to null or which unrelated
owners to delete. Component/domain validators still define other missing-target
policies. This is not a global strong-reference rule: the low-level `despawn`
continues to remove a subtree without repairing or checking surviving bindings,
for plugins that deliberately support missing targets. Neither API clears arbitrary
UUID-looking strings, resource fields, queued requests or historical observations.

`ComponentRegistry::entity_references` exposes the same bounded walker for custom
authoring/inspection. It describes declared edges, not ownership policy.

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

It reuses the SDK Cargo target and writes logs/results/generated bindings only to
a fresh evidence directory. It creates no game, project build cache or export.
Require 12 GiB free and pinned wasm-bindgen; follow [storage discipline](build-storage.md)
when the shared SDK target reaches 8 GiB.
