# Messages, processing, activation, hierarchy and queries

These opt-in Rust APIs compose with [deferred commands](entity-lifecycle.md) and
[time domains](time-domains.md). They are generic engine contracts; game rules
stay in application plugins. The small `core_primitives` fixture exercises them
together, including complete checkpoint restoration. No example game is required.

## Typed message channels

Implement `engine_core::messages::Message` on a serializable, cloneable payload:
provide a versioned `NAME` and `validate`. Register it with
`builder.register_message::<Notice>()`. Registration adds a discoverable resource
descriptor with the delivery contract and bounds. Version the name when changing
payload semantics; callbacks are trusted code and are not inferred from JSON.

Create a reader with `world.subscribe_messages::<Notice>(owner)`, where `owner`
is an optional `EntityLifetime`. Store the returned `SubscriptionId` in typed
game state. Publish with `publish_message`; read with `read_messages(id, limit)`;
acknowledge through a returned sequence using `acknowledge_messages`. Each reader
has its own cursor. Reads do not consume another reader's messages.

Delivery becomes visible at the **next accepted step boundary**, after admitted
deferred structural commands and before domain clocks and scheduled systems.
Publishers earlier in the schedule cannot expose a same-step message to later
readers. Paused calls still advance delivery boundaries. Zero-time edits do not.
New subscribers start at the current sequence and do not replay older messages.
Publishing with no subscribers is an error, not a silent discard.

`publish_message_batch(&payloads)` atomically admits a complete ordered batch at
one next-step boundary. An invalid payload or capacity failure leaves channel
contents and serials unchanged. Empty batches are no-ops; nonempty batches require
a subscriber and share the same channel limits as individual publication.

For a single deferred operation that also changes entities and typed resources,
use [atomic runtime batches](atomic-commands.md). Explicitly enabled channels
share this publication contract; their complete candidates are prepared before
any entity or resource effect is committed.

`pause_subscription` hides deliveries while retaining the backlog;
`unsubscribe_messages` releases that reader's retention. An expired owner is
removed at the next boundary, before delivery. Same-UUID recreation cannot revive
the old reader. Activation does not implicitly pause a subscription: skipped
consumers accumulate unread messages until they return or explicitly unsubscribe.
Payload UUIDs are provenance, not automatic live-reference bindings.

Limits are 16 channels, 128 retained messages and 64 readers per channel, 4 KiB
per payload and 512 KiB per complete channel. A slow reader can fill a channel;
publication then fails rather than losing messages. Channels checkpoint pending
payloads, boundaries, cursors, pauses, owners and serials. Restore rejects invalid
payloads, future cursors and holes in retained sequences. They are scene-local,
with no implicit transfer across worlds. The diagnostic event ring is unrelated.

## Domain-aware processing

After registering `TimePlugin`, use
`SystemDescriptor::new("game.menu").in_domain("ui", ProcessMode::Always)`.
Modes are `Gameplay`, `Always` and `WhenPaused`. All use the existing serial
before/after ordering; they do not create a second concurrent schedule.

An opted-in callback runs once for a positive domain delta and receives that
delta in seconds as `TickContext.dt`. Zero scale or local domain pause skips it.
An 8x scale supplies one larger delta, not eight physics substeps. Ordinary
systems retain `1/60` dt and only run when gameplay is admitted. Built-in physics
and animation systems do not automatically move into a custom domain.

Paused callbacks receive neutral input. The simulation tick stays frozen while
independent domains advance. Record accepted calls, including paused samples,
when replaying: the simulation tick alone cannot identify every boundary.
Domain declarations and processing descriptors participate in catalog identity.
Paused callbacks must respect subsystem write authority. Queue structural work
for the next admitted gameplay boundary; directly changing solver-owned state
while its reconciliation system is frozen can fail validation.

`Engine::needs_paused_steps()` and the matching Wasm method tell hosts when a
registered paused game has an unfrozen independent clock. Visible standalone
and Studio playback then send neutral samples at their normal fixed cadence,
including when only independent timers need work. Hidden pages, asset admission
and operations still hold stepping. This is deterministic sampled time, not a
background wall-clock service. Browser accounting reports paused-domain samples
separately from simulated gameplay ticks.

## Inherited entity activation

Install `ActivationPlugin` to register `engine.activation@1`. Set
`world.set_entity_active(id, false)` to disable an entity and descendants.
`is_entity_active` and `query_active::<T>` share the inherited rule: a disabled
ancestor wins, including when a child is explicitly enabled. Missing entities
are inactive. Missing activation components are enabled. Visibility is separate;
inactive objects can remain visible.

Use `.owned_by(entity_uuid)` on a system descriptor to skip the whole callback
while that scene entity is inactive or missing. For systems covering many
entities, use active queries. This owner is a stable scene UUID, not an
incarnation ticket; a new entity at the same UUID can run the callback again.
Trusted arbitrary writes are not intercepted by activation.

Integrated adapters freeze behavior/state-machine evaluation, animation and
sprite playback, sequences, particle and trail clocks, audio transport, character
and navigation movement, and physics participation. Trails start a new strip on
resume. Device audio is suppressed while authoritative transport is retained.
Physics bodies/colliders are disabled in place and excluded from queries; their
handles, velocities and solver history survive checkpoints. Zero-time edits
reconcile enabled state and collider mass participation without stepping physics.

This is not universal plugin suspension. Custom gameplay and other specialized
systems must adopt active queries or owner gates. Timers and message channels
retain their explicit domain/subscription policies. Authored data, source
validation, presentation and reference integrity still apply to inactive entities.
Use `Engine::edited_candidate` for activation edits that require reconciliation.

## Shared hierarchy propagation

`world.parent(id)` and `world.children(id)` expose immediate hierarchy edges;
children are returned in stable UUID order. Unknown entities have no parent or
children. The world maintains its child index on successful structural commits,
including same-UUID destruction/recreation. Failed batches and rejected parent
changes leave the live index and cached observations unchanged.

`world.world_matrix(id)` and `world.is_entity_active(id)` share derived caches.
Successful mutable Transform/Activation access conservatively invalidates its
owner and descendants, even when the reference is unused. Typed insertion/removal
and complete entity replacement also invalidate affected observations. Parent
changes invalidate both inherited lanes; local Transform writes leave activation
cached, and Activation writes leave matrices cached. These hooks work without
`ChangeTrackingPlugin`. Consumers lazily recompute only requested dirty ancestor
chains. Transformless nodes skip multiplication, and transformed nodes preserve
the original root-to-leaf multiplication order without decomposition or rounding.

The index, cached matrices/activation and `world.hierarchy_stats()` are transient
derived state. A fresh/restored/candidate world builds its own index and caches;
they never enter checkpoints, scene documents or simulation identity. The stats
fields `matrices_recomputed`, `activations_recomputed` and `index_rebuilds` are
saturating per-instance work counters. Resolving a transformless node counts as
one matrix recomputation; a cache hit counts as none. Counter values can differ
with read order without changing authoritative state. Propagation is shared by
readers; systems remain serial. Interior mutation through trusted custom shared
references still requires the ordinary mutable-access contract.

Run `cargo test -p engine_core --test hierarchy --locked` for exact arithmetic,
sparse work counters, mutation/lifecycle invalidation and restored continuation.

## World-preserving reparenting

`world.reparent(id, new_parent, ReparentMode::KeepLocal)` preserves the existing
local transform. `KeepWorld` computes a new local TRS from the previous world
matrix and the destination parent's inverse, then applies an atomic entity batch.
Entity generation and descendant local transforms remain unchanged.

Cycles, singular parents and transforms requiring shear are rejected. The
recomposition check uses per-element tolerance `1e-5 * (1 + abs(element))`;
floating-point roundoff is not a promise of bitwise matrix identity for every
rotation/scale combination. Physical hierarchy restrictions still apply. Use
`Engine::edited_candidate` to stage physical attachments and run zero-time
reconciliation; rejection preserves the live world.

## Runtime queries and explicit change observations

`RuntimeQuery` combines `all`, `any` and `without` registered component names,
an optional subtree root, and `active_only`. `world.query_runtime` returns UUIDs
in deterministic order. At most 16 component filters and 512 results are allowed;
overflow is an error requesting a narrower query, not silent truncation.

`observe_query` returns a serializable `QueryObservation`.
`query_changes(&previous)` returns added, changed and removed UUIDs plus the next
observation. Store that baseline in game state if it must survive saves. Hashes
cover each complete serialized entity and its incarnation, so same-UUID
recreation is a change. An entity's own parent/component edits count; changes to
resources or an ancestor's derived world transform do not change a descendant's
hash. Active-only membership changes still produce added/removed entries.

These are explicit snapshot comparisons, not an incremental dirty-index or
performance optimization. Observations are scene-scoped runtime data, not
publication guards for [project queries](../guides/project-query.md).

## Data-sharing primitives

- [Incremental change tracking](change-tracking.md) records mutation metadata
  without serializing whole entities to detect changes. Saved consumers advance
  independently and must explicitly resynchronize after retained-history overflow.
- [Typed entity relationships](entity-relationships.md) register bounded graph
  kinds with forward/reverse queries, incarnation-safe endpoints and explicit
  drop/reject policies on deletion.
- [Spatial queries](../reference/spatial-queries.md) sample collider-free XY/XYZ point indexes
  for radius, box and nearest queries, with masks and inherited activation.
- [Checked system access](system-access.md) restricts opted-in callbacks to
  declared typed reads/writes and exposes conflicts while retaining serial order.

These mechanisms are opt-in; the snapshot-based query observations above keep
their existing semantics. The combined engine-only fixture checks composition
and exact native/Wasm save continuation without adding a game or device host.

```sh
cargo test -p engine_core --test change_tracking --test relationships --test spatial --test system_access --test data_primitives --locked
node scripts/check-entity-lifecycle.mjs test-results/NEW-DATA-PROOF --data-primitives
```

The data fixture combines checked writes, independent change consumers,
relationship deletion and reincarnation, and spatial observations. It compares
complete native/Node-Wasm results across four checkpoint phases, each with four
continuation ticks after JSON restoration. See [recorded data primitive
acceptance](evidence/data-primitives-acceptance.json) for scope and storage evidence.

Hierarchy propagation and retained spatial refresh have a separate combined proof:

```sh
cargo test -p engine_core --test hierarchy --test retained_spatial --test hierarchy_spatial --locked
node scripts/check-entity-lifecycle.mjs test-results/NEW-HIERARCHY-PROOF --hierarchy-spatial
CARGO_BUILD_JOBS=2 cargo build -p engine_core --example hierarchy_spatial --release --locked
target/release/examples/hierarchy_spatial --bench
```

The proof compares bitwise matrices with an independent ancestor-traversal oracle
and retained query results with full samples, including eight checkpoints and
four continuation ticks after JSON restore. The measurement uses existing SDK
storage and a small engine fixture. Run it after builds stop; see
[measurement scope and evidence](../evidence/hierarchy-spatial-acceptance.json).

## Verification

```sh
cargo test -p engine_core --test core_primitives --test time_domains --test deferred_commands --test player_controls --test profiling --locked
node scripts/check-entity-lifecycle.mjs test-results/NEW-CORE-PROOF --core-primitives
node scripts/check-core-primitives-browser.mjs test-results/NEW-CORE-BROWSER test-results/NEW-CORE-PROOF/native.json
```

The first helper builds the native and release Wasm versions of the same fixture
and compares complete outputs: six core observations with four-step restoration
continuations, 2D/3D disable/restore/re-enable and query exclusion, particle freeze,
physical reparenting, and a paused save continuation. The browser helper uses that
Wasm, real DOM clicks and local storage to compare pause/save/load/resume against
the native result, sharing shipped host accounting. It does not claim GPU output
or exercise the standalone IndexedDB envelope. Shipped player RAF behavior also
has a host regression check in `check-player.mjs`.

Both helpers reuse the SDK build, require fresh evidence directories, and create
no disposable game project or copied Cargo cache. The build helper requires
12 GiB free. See [recorded acceptance](../evidence/core-primitives-acceptance.json) and
[storage discipline](../guides/build-storage.md).

## Gameplay randomness and validation callbacks

`engine_core::random::RandomStream::seeded(seed)` provides a portable xoshiro128**
stream with `next_u32()`, `unit_f32()` in `[0,1)`, and unbiased
`below(NonZeroU32)`. Store it inside a registered game resource or component:
its four u32 words serialize exactly through JSON and ordinary checkpoints retain
continuation. All-zero or out-of-range saved states reject. Keep independent
streams for gameplay and cosmetic decisions. This stream is not cryptographic.
Initializing it from `world.seed()` is explicit game policy; it does not mutate
particle/audio private streams. Pass the same explicit scenario/player seed when
comparing runs. Fresh Studio/player, native and default scenario runs now use 1;
historical browser recordings used 17, so retain their recorded seed.

Use the workspace's scalar-math/libm glam configuration and libm transcendentals
for authoritative game math. Do not repair parity failures by rounding checkpoints.
Decomposed world quaternions may change sign: `q` and `-q` represent the same
rotation. Use the composed world matrix for geometry; when measuring angular
change use quaternion-aware shortest-arc operations, not component subtraction.

`add_restore_validator` is a historical name for a repeated invariant checker:
it runs after startup, completed ticks, restore and candidate edits. Callbacks
must be pure and bounded, without I/O or gameplay effects. Whole-world and wire
validation remain enabled. A failure quarantines the run; hiding NaNs with zero
scale, zero-size UI or invalid material values is not an invisibility mechanism.
Use visibility/activation and supported component controls.

For ordinary Rust error boundaries, parse scenes with
`Scene::from_json_with_registry(...).map_err(|errors| engine_model::format_diagnostics(&errors))?`.
The helper retains every code/path/message in readable text. Public authoring tools
should retain the original structured diagnostics instead of flattening them.

Presentation history distinguishes local structural edits from explicit global
pose discontinuities. Committed spawn/despawn, away-and-back reparenting and
component removal invalidate affected incarnation/ancestor chains; unrelated
entities can continue interpolating. `mark_presentation_discontinuity` still
snaps every pose for a teleport. Per-entity presentation versions and global
reset epochs are bounded, transient observations and never enter checkpoints.

## Typed rows and checked structural commands

[Typed queries](typed-queries.md) complement the serialized runtime-query API:
required/optional/excluded component tuples borrow Rust rows in stable UUID order,
using archetype selection and reusable transient plans. Changed-only queries use
explicit independent journal cursors, preserve the read boundary through writes,
and leave removal handling to journal consumers. They do not change the existing
snapshot-based `QueryObservation` contract.

[Checked systems](system-access.md) can collect an `EntityBatch` during iteration
and enqueue it afterward with `$commands` write and `$entities` read access.
This is an explicit broad structural capability, including complete-candidate
validation; it does not grant immediate typed reads/writes. Existing next-unpaused
tick delivery, cancellation, incarnation ownership and save restoration apply.

```sh
cargo test -p engine_core --test typed_queries --test checked_commands --test query_commands_fixture --locked
CARGO_BUILD_JOBS=2 node scripts/check-entity-lifecycle.mjs test-results/NEW-QUERY-PROOF --query-commands
cargo build -p engine_core --example query_bench --release --locked
# Run after all builds stop; uses only the shared SDK target.
target/release/examples/query_bench
```

The combined fixture uses engine components and synthetic structural edits, with
complete native/Node-Wasm checkpoint equality and saved continuation. It creates
no game project and makes no browser, GPU or full-game performance claim.

## Resumable computation and spatial volumes

[Runtime jobs](runtime-jobs.md) provide typed captured input, resumable progress,
explicit operation quotas and durable results. Job algorithms run serially through
a pure trusted callback; the engine supplies scheduling, owner lifetime, request
revision and checkpoint behavior. This is distinct from host resource-loading
workers and does not promise hard wall-time preemption.

[Spatial volumes](../reference/spatial-volumes.md) extend nonphysical observations to authored
circles/spheres and boxes. Shape overlap queries use hierarchy-derived geometry,
layer/activation filters and owner incarnations. Their broadphase bounds are not
substituted for exact shape intersection. Existing spatial point APIs remain
available independently.

```sh
cargo test -p engine_core --test jobs --test spatial_volumes --test jobs_volumes_fixture --locked
CARGO_BUILD_JOBS=2 node scripts/check-entity-lifecycle.mjs test-results/NEW-JOBS-VOLUMES --jobs-volumes
```

The small shared fixture captures graph inputs from volume observations, compares
resumable search with an uninterrupted oracle, verifies operation quotas, and
checks complete native/Wasm saves and continuation, including dormant-scene clock
rebasing. It creates no game project.

## Tracked spatial membership

[Tracked overlaps](../reference/spatial-overlaps.md) retain volume membership across samples and
publish typed enter/exit messages. Games explicitly order the sampler after their
movement systems; physics is optional. Source and target incarnations distinguish
destruction from same-UUID replacement. Cancellation and expired sources produce
terminal exits on the next successful sample. Saved membership and message cursors
continue exactly, without synthesizing entry effects during restore.

```sh
cargo test -p engine_core --test spatial_overlaps --test spatial_overlaps_fixture --locked
CARGO_BUILD_JOBS=2 node scripts/check-entity-lifecycle.mjs test-results/NEW-OVERLAPS --spatial-overlaps
```

## Shared action lifetimes

[Ownership scopes](ownership-scopes.md) group timers, message subscriptions,
runtime jobs and deferred commands under nested entity-owned action lifetimes.
Cancellation closes only the selected subtree; other actions on the same entity
continue. Prior firings and completed results remain observable, and complete
scope/adapter bindings survive checkpoints without running cleanup on restore.

## Temporary scalar contributions

[Scoped value modifiers](value-modifiers.md) separate typed base values from
ordered additions, multipliers and priority overrides. Contributions belong to
ownership scopes; cancellation recomputes from the current base without undoing
other effects. Consumers explicitly use the resolved scalar through their
subsystem's existing authority. The bounded ledger and incarnation bindings
restore exactly without reapplying gameplay effects.

## Scarce capacity

[Ownership-scoped reservations](reservations.md) coordinate limited capacity with
strict FIFO waiting, all-or-nothing grants and explicit receipt retirement. They
reuse entity incarnations and action scopes; game code decides what a grant allows.
