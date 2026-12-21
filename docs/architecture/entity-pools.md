# Bounded entity pools

Install `engine_core::entity_pools::EntityPoolsPlugin` in your game factory. It
registers the discoverable scene resource `engine.entity_pools@1`. This is a
fixed set of reusable spawn fragments, separate from logical capacity
[reservations](reservations.md). Use it for repeated projectile, pickup or enemy
instances whose complete reset definitions are known in advance.

```rust,ignore
use engine_core::entity_pools::EntityPoolsPlugin;
builder.add_plugin(EntityPoolsPlugin)?;
// In startup/a trusted serial system, before physics and other consumers:
let pool = world.create_entity_pool(vec![first_expansion.entities, second_expansion.entities])?;
if let Some(lease) = world.acquire_entity_pool(&pool)? {
    // Store the complete serializable lease in a game resource/component.
    // Apply game-specific initial position/parameters before consumers run.
    world.return_entity_pool(&lease)?;
}
```

Prepare each prefab expansion once through `expand_prefab` with a distinct
instance UUID and the selected factory's registry. Slots also accept ordinary
`BTreeMap<String, EntityDef>` fragments. Each fragment must be nonempty and closed:
all parents and declared component references resolve inside that slot. Labels
and historical strings are not references. Across all pools, slot UUIDs must be
unique. Creation rejects currently live slot UUIDs and publishes nothing on error.

There are at most **32 pools, 256 slots, 1024 reset members and 1 MiB of serialized
pool authority** per scene. These are aggregate bounds. Prewarming validates each
closed fragment as a standalone scene under the selected registry, as prefab
expansion does. It decodes typed components into private reset storage without
running startup or game effect callbacks. Cached resets use the registered
component's `Clone` implementation. Like codecs, it must be pure and preserve the
serialized value; mutable gameplay state must not alias the reset source.
The byte bound covers serialized authority, not arbitrary heap memory allocated
by trusted custom codecs or clones.

## Acquire, reset and return

`acquire_entity_pool(&pool)` chooses the lowest idle slot. Exhaustion returns
`Ok(None)` without growing the pool, evicting a lease or advancing entity history.
A live UUID conflict at the selected slot returns an error; it does not skip to
another slot. Acquisition checks the complete current candidate scene, then
copies predecoded components and assigns a fresh entity generation to all members.
No old live component values are retained. Acquiring after a return resets every
component, parent and label to the prepared definition. Position/velocity overrides
are ordinary game writes using their subsystem's public controls before consumers.

Keep the complete `EntityPoolLease`, including pool identity, slot and sorted
member lifetimes. `return_entity_pool` accepts only that exact occupied lease;
double returns and receipts from previous acquisitions reject. It atomically
removes surviving original members using checked structural removal. Missing
members from external destruction are tolerated. A replacement incarnation or
an unrelated descendant rejects the return; it is never deleted automatically.
Remove/reparent those foreign entities explicitly before trying again.

Surviving declared references must be repaired explicitly. Use
`return_entity_pool_with_repairs(&lease, replacements)` to publish complete
surviving entity definitions and removal together. Normal reference, hierarchy,
relationship and runtime-codec validation applies. Failure preserves the lease,
live scene and generation history. Returning a wholly externally destroyed lease
still explicitly frees its slot. `remove_entity_pool` requires all slots idle;
removed pool IDs never recycle within the scene lineage.

These are immediate trusted `EngineWorld` operations, with the same scheduling
obligation as `spawn_batch`: run before affected consumers, or use
`Engine::edited_candidate` between steps for isolated admission/reconciliation.
They are not exposed as an immediate structural escape hatch on checked
`SystemWorld`. There is no implicit queue, owner-destruction auto-return or eviction.

## Lifetimes, physics and saves

Idle slots have **no live ECS entities**, so they cannot participate in typed
queries, gameplay, physics, hierarchy or presentation. Their decoded reset storage
is separate from the live world. Return/acquire invalidates old entity lifetimes;
existing owned commands, timers and scopes expire at their established boundaries.
It does not retract already delivered messages or clean arbitrary UUID strings.
Use lifetime-aware operations for retained work.

Physics consumes the newly acquired generation as a new body/joint lifetime.
Its previous solver allocation, motion and contact history are not reused. Schedule
return before physics, or reconcile with an edited candidate, to remove solver
membership. This primitive does not retain native/GPU/device allocations and does
not make acquisition allocation-free. Asset availability and device admission
remain governed by the game's existing declared asset/loading contracts; keeping
an asset path only inside a pool resource is not an asset dependency declaration.

Checkpoints retain reset definitions, pool serials and occupied generations.
Restore validates and rebuilds decoded reset caches without acquiring, returning,
replaying callbacks or advancing serials. Expired leases remain historical until
explicit return. Pool handles are scene/checkpoint-lineage local, not portable
between independent runs or world sessions. Persist handles through ordinary typed
scene resources/components, not session transfers or durable progress saves.

## Verification and work measurement

```sh
cargo test -p engine_core --test entity_pools --test entity_lifecycle --locked -j2
cargo test -p engine_runtime --test it --locked -j2 -- entity_pools::
node scripts/check-entity-pools.mjs test-results/NEW-POOL-PROOF
```

The shared SDK fixture reuses the lifecycle prefab. It checks 2D/3D body reset,
idle absence, exhaustion, old scoped commands/timers and complete JSON save
continuation at every input boundary. The verifier compares full native and
Node-Wasm checkpoints, snapshots and presentation, including active and idle saves.
It creates no game and opens no devices.

The same command records `work.json`: native allocation calls/requested bytes for
32 acquire/return cycles against ordinary spawning from already-prepared definitions.
Both paths include complete scene validation and checked removal; setup, checkpoint
construction and device/solver work are excluded. Two structural operations per
cycle remain on both paths. Pool bookkeeping can cost more than decoding simple
components; use these measured counts instead of assuming a frame-time benefit.

The recorded eight-member fixture reduced 32-cycle allocation calls from 17,632
to 16,256 (7.8%) and requested bytes from 2,515,360 to 2,130,848 (15.3%). The native
helper checks that both remain below its paired ordinary-spawn baseline. These
counts do not include prewarming, retained cache memory or complete game frames.

[Feature acceptance](../evidence/entity-pools-acceptance.json) records the original checks,
work counts and storage cleanup. The [readability regression](../evidence/entity-pools-readability-acceptance.json)
records unchanged complete native/Wasm traces and allocation counts after source
reorganization. Public APIs and saved fields are unchanged; project builds still
apply their normal source-identity compatibility checks.
