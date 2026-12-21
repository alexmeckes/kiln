# Atomic runtime command batches

`engine_core::atomic_commands` combines deferred entity and component edits, explicit typed
resource compare/exchange and typed message publication in one bounded operation.
For example, a game can consume an inventory item, spawn its effect entity and
publish an activation message together. If any part fails admission or boundary
validation, none of those changes is published.

The batch uses the existing deferred-command queue and completion receipts.
It supplies a commit primitive; game code still decides what an activation means.

## Register and prepare

Install `DeferredCommandsPlugin`, then `AtomicCommandsPlugin`. Register ordinary
typed resources and messages before enabling their atomic adapters:

```rust,ignore
use engine_core::{EntityBatch, Plugin};
use engine_core::deferred_commands::DeferredCommandsPlugin;
use engine_core::atomic_commands::{AtomicCommandsPlugin, AtomicCommandBatch};

DeferredCommandsPlugin.build(&mut builder)?;
AtomicCommandsPlugin.build(&mut builder)?;
// Inventory and Activated have already been registered with their validators.
builder.enable_atomic_resource::<Inventory>()?;
builder.enable_atomic_message::<Activated>()?;

let owner = world.entity_lifetime(actor_id).ok_or("Missing actor")?;
let observed = world.observe_atomic_resource::<Inventory>()?;
let mut batch = AtomicCommandBatch::new(EntityBatch::default());
// Add entity spawn/replace/despawn operations to batch.entities as needed.
batch.compare_exchange_resource(&world, &observed, replacement_inventory)?;
batch.publish_message(&world, Activated { actor: actor_id.into() })?;
let ticket = world.defer_atomic_batch(&owner, batch)?;
```

Only explicitly enabled resource types are replaceable. Engine-owned resources
and message-channel resources cannot be enabled as generic replacements. Message
publication uses its own typed adapter, preserving subscriber cursors, retention
and next-boundary delivery. Registration participates in the selected application
catalog; applications that do not install this plugin retain their existing
catalog and deferred-command wire format.

Resource observations capture the scene, registered type and normalized serialized
value. The resource must still match that value when the batch is admitted and
when it commits. This is value comparison, not a revision or mutation-history
check: a value that changes and then returns to the observed value matches again.
Numeric comparisons follow the engine's canonical JSON rules: `1` and `1.0`
match, as do positive and negative zero. Other finite floating-point values must
match exactly; field omission and shape changes are not numeric normalization.
This preserves pending saves through JavaScript stringify/parse.
Duplicate writes to one resource in a batch are rejected. Observations and queued
payloads can survive checkpoints; they are not portable authorization tokens.

Entity replacement and destruction capture original entity data when enqueued. A queued
operation rejects if those entities change, even when their incarnations remain
live. Existing endpoint incarnation guards prevent a destroyed-and-recreated UUID
from receiving an old command. The complete destruction subtree is captured;
newly attached children are never silently added to a queued removal. Replacements
cover the complete entity definition. Schedule their capture after other systems
that write that entity in the same tick, or expect those later edits to invalidate
the queued replacement.

## Typed component operations

Enable each registered Rust component type with
`builder.enable_atomic_component::<Health>()`. Capture an observation with
`world.observe_atomic_component::<Health>(&target_lifetime)`, then add a typed
operation to the existing batch:

```rust,ignore
builder.enable_atomic_component::<Health>()?;
let target = world.entity_lifetime(target_id).ok_or("Missing target")?;
let observed = world.observe_atomic_component::<Health>(&target)?;
let mut batch = AtomicCommandBatch::default();
batch.replace_component(&world, &observed, Health { current: 75 })?;
let ticket = world.defer_atomic_batch(&owner, batch)?;
```

`insert_component` requires observed absence. `replace_component` and
`remove_component` require observed presence. They capture the registered type,
scene and target incarnation along with a canonical value or explicit absence.
A present component serialized as JSON `null` remains distinct from an absent
component through saves. Capture never mutates the live entity.

Both admission and commit compare only the touched component's value or absence.
For example, a queued Health replacement survives an intervening Transform edit,
a label change or reparenting. Its candidate preserves those latest unrelated
values. Two competing Health replacements still conflict, and destroying and
recreating the target never retargets a captured observation. As with resources,
this is exact-value comparison; a value that changes and returns to the observed
value matches again.

Each `(entity, component)` pair may appear only once per batch. Different components
on the same entity can be edited together. A component operation cannot target an
entity also spawned, completely replaced or removed by that batch, including a
descendant in its destruction closure. Put initial components in a spawn's entity
definition. These restrictions make overlapping writes explicit rather than
assigning a hidden order to them.

Declared entity references in replacement component values receive incarnation
guards; references to entities spawned by the same batch resolve in its complete
candidate. Complete final-scene validation still applies. Removing a component or
repairing a reference cannot bypass registered scene constraints, hierarchy rules
or subsystem authority. The batch can combine these changes with resource writes
and messages under the same all-or-nothing publication contract.

Historical component observations remain saved inputs. Restore checks their
registered types, canonical values, bounds and guard coverage without refreshing
them from the live world. A well-formed stale observation settles at the normal
boundary. Registration and its limits are discoverable in the atomic contract.
Applications without component opt-in omit the component-operation contract and
empty component-operation fields from the queue wire format.

Limits are 64 enabled component kinds, 128 component operations per batch and
64 KiB per present expected/replacement value. All operations and guards count
toward the existing 512 KiB pending queue envelope. Rejected capture/admission
leaves the batch or queue unchanged and consumes no ticket.

The implementation builds complete entity candidates from current state and
passes them through the existing structural validation/publication path. It
preserves unrelated component data but still has whole-scene staging costs and
conservative change-journal invalidation; it is not an in-place sparse ECS commit.

## Read-only preconditions

Use `guard_component` or `guard_resource` when a batch depends on captured state
that it should not change. These use the existing component/resource opt-ins and
observations. For example, verify the player's key component while changing the
door and publishing its event:

```rust,ignore
builder.enable_atomic_component::<Key>()?;
let player = world.entity_lifetime(player_id).ok_or("Missing player")?;
let key = world.observe_atomic_component::<Key>(&player)?;
let mut batch = AtomicCommandBatch::default();
batch.guard_component(&world, &key)?;
// Add the door's component replacement and event publication to this batch.
let ticket = world.defer_atomic_batch(&owner, batch)?;
```

Game code must first interpret the observed value and decide whether the action
is allowed. The guard preserves that decision's input; it does not infer that a
present key is suitable for a particular door. `guard_resource(&world, &observed)`
likewise retains an existing typed resource observation without replacing it.

Admission and execution compare each guarded value against its captured value.
Component guards distinguish absence from present JSON null and pin the target's
incarnation. Unrelated component, label or parent edits do not invalidate a guard.
A guard does not additionally pin entities named inside its observed value; those
UUIDs are captured data. Capture a separate target observation when that target's
incarnation or state matters. Equality uses the same exact-value/ABA and numeric
transport rules as writes.

All guards read the state before this batch's effects. A guard may therefore
inspect an entity that the same batch wholly replaces or destroys. A failed guard
prevents every effect in the batch. Guard-only batches are allowed and produce a
normal queue receipt without changing guarded data or emitting its change-journal
entries. Actual structural writes retain their existing conservative journal rules.

Resource guards and resource writes together share the 32-entry limit; component
guards and component writes share the 128-entry limit. Repeating a guard or adding
a guard and a write for the same resource or `(entity, component)` is rejected in
either construction order. Writes already carry their own expected value. Guards
share the existing per-value and complete pending-payload byte limits.

Saves retain the original observations and target guards. Restore validates types,
canonical values, bounds and guard coverage without refreshing values or requiring
the historical target still to be live. Stale values reject at the normal execution
boundary; expired targets use the queue's existing incarnation cancellation.
Global pause defers execution, while explicit and scope cancellation keep their
existing behavior. Guards run no user-defined predicates.

The atomic catalog advertises read-guard semantics and combined limits. Empty
guard arrays are omitted from queue payloads. Exact saves still require compatible
simulation/catalog identities; omitted fields do not migrate an incompatible save.

Checked helpers `guard_atomic_component` and `guard_atomic_resource` require the
corresponding read permission; component capture also requires `$entities` read.
Both submission methods recheck all declared reads, including externally captured
batches, in addition to their ordinary effect permissions. Write access is needed
only for actual effects. A dependency does not need a dummy write.

## Live reservation preconditions

After installing both `ReservationsPlugin` and `AtomicCommandsPlugin`, call
`builder.enable_atomic_reservation_guards()?`. This explicit opt-in adds the
reservation guard contract to the catalog; other factories retain their existing
atomic contract and omit empty guard arrays from queued payloads.

```rust,ignore
builder.enable_atomic_reservation_guards()?;
let mut batch = AtomicCommandBatch::default();
batch.guard_reservation(world, &granted_request)?;
// Add typed component/resource writes, spawns or messages to this same batch.
let ticket = world.defer_atomic_batch(&issuer, batch)?;
```

The exact request must be live and `Granted` at capture, submission, and immediately
before the batch's effects. A waiting request is not permission to queue a future
action. Release, cancellation, pool removal, or claimant/pool incarnation expiry
invalidates the guard. Another request receiving the same slot cannot satisfy it.
A failed guard rejects the entire batch with the ordinary deferred receipt, without
publishing entities, component/resource writes or messages. Existing scoped queue
cancellation may instead produce a cancelled receipt before guard evaluation.

Guards inspect prebatch state. The same batch may destroy the grant's owner or pool
owner after passing its guard. Earlier queued destruction is visible to later
guards even before the post-flush reservation cleanup. Grant promotion runs after
the deferred flush; an expired grant cannot borrow a newly promoted request's
permission. Paused calls may settle reservations, but atomic batches still wait
for an unpaused gameplay boundary and recheck then.

This is a read precondition, **not consumption**: a successful batch leaves the
grant held. Multiple batches may legitimately use it. Use existing value guards
or compare/exchange for single-use effects, and explicitly release the reservation
when the action ends. The batch issuer may differ from the claimant; this is
trusted game coordination, not an identity or security boundary. The guard covers
only effects inside its batch, not previously applied or separately queued work.

At most **32 distinct reservation guards** fit in one batch, within the existing
512 KiB pending queue envelope. Duplicates and overflow reject without mutation.
All supplied guards must hold; there is no multi-pool acquisition or deadlock policy.
`SystemWorld::guard_atomic_reservation` requires `$reservations`, `$scopes` and
`$entities` reads. Both checked submission methods recheck these permissions for
prebuilt/deserialized batches; no reservation write permission is granted.

Saves preserve request handles, never renew or rebind grants. Restore validates
opt-in, scene identity, serial history, shape and bounds without live admission.
Released, cancelled, expired and already acknowledged requests are valid historical
pending guards; they reject on execution. Future or malformed handles reject on
restore. Compatible simulation/catalog identities remain required.

The extended [reservation fixture](reservations.md#verification) compares twelve
atomic cases over four native/Wasm continuation boundaries each, including mixed
effects, contention, paused release, destruction, cancellation and acknowledged
receipts. See [recorded acceptance](../evidence/reservation-guards-acceptance.json).

## Boundary and failure behavior

Admission validates the complete entity candidate, resource values and grouped
message publications without changing live domain state or consuming a ticket on
failure. At the next unpaused gameplay boundary, batches execute in ticket order
alongside ordinary deferred structural commands. Each batch stages all resource
and channel candidates before the structural commit, then publishes them together.
A preceding ticket can invalidate a later ticket's observation; that later ticket
receives a rejection without blocking subsequent tickets.

The existing `DeferredOutcome` distinguishes applied, rejected and cancelled
work. `deferred_receipt` inspects a terminal result; `take_deferred_receipt`
acknowledges it and releases queue capacity. Rejected work leaves its entities,
resources and messages unchanged, while the queue still records its outcome.

`defer_scoped_atomic_batch` attaches the batch to a live ownership scope. Explicit
cancellation, scope cancellation and owner expiry use the ordinary deferred
receipt flow. Global pause freezes execution; ownership expiry and explicit
cancellation retain their existing behavior. A cancelled batch publishes nothing.

Messages become visible at the message boundary following the queue flush,
consistent with existing next-boundary publication. Channel capacity is checked
for the entire batch, including multiple publications to the same channel. The
normal boundary removes expired readers; a successful publication does not promise
that a reader remains alive or that game code consumes the message.

## Validation and limits

This contract covers staged engine operations and their registered validators.
It does not roll back arbitrary Rust callbacks, subsequent systems, device effects
or external I/O. Resource validators must be pure and validate their own values.
Entity/model checks and message validators run during preparation; subsystem
reconciliation retains its ordinary schedule. Game-specific invariants spanning
multiple resources remain the game's responsibility.

The shared queue retains at most 64 pending commands plus unacknowledged receipts,
with a 512 KiB pending payload envelope. Atomic registration admits at most 32
resource types; a batch has at most 32 resource replacements and 64 message
publications. Each expected/replacement resource value is limited to 64 KiB.
Existing entity limits and message payload/channel limits also apply. All wire
numbers obey the engine's finite JavaScript-safe numeric contract.

Restore validates queued types, bounds, ownership and payload structure without
executing the batch or refreshing its observations. Stale but well-formed work
restores and rejects or cancels at its normal boundary. Derived prepared ECS and
channel candidates are transient and are rebuilt rather than checkpointed.

Checked callbacks require `$commands` write and `$entities` read, plus write
permission for every touched component, replaced resource and published channel. Observing a resource
requires its read permission. Scoped admission additionally requires scope read
permission. Use the checked view's `compare_exchange_atomic_resource` and
`publish_atomic_message` helpers to populate a batch without exposing the raw
world. Submission checks every requested write again. The structural capability
alone does not authorize resource or component operations through these typed
adapters. The existing whole-entity structural capability retains its broad scope.

Checked component observations require component read and `$entities` read.
Use `insert_atomic_component`, `replace_atomic_component` and
`remove_atomic_component` on the checked view to populate a batch; each requires
the named component's write permission. Submission checks all component writes
again, including batches captured elsewhere.

## Verification

```sh
cargo test -p engine_core --test atomic_commands --test atomic_commands_fixture --locked
node scripts/check-atomic-commands.mjs NEW_DIRECTORY
```

The small engine-only fixture compares complete native and Node/Wasm checkpoints
and snapshots, including restored continuation. It exercises mixed commits,
conflicts, cancellation, pause and capacity failures. The helper reuses the SDK
build cache and compresses its traces. It does not create a game or claim browser,
GPU or device parity.

The recorded acceptance results and storage accounting are in
[evidence/atomic-commands-acceptance.json](../evidence/atomic-commands-acceptance.json).

For typed component continuation and staging measurements:

```sh
cargo test -p engine_core --test atomic_components --test atomic_components_fixture --locked
node scripts/check-atomic-components.mjs NEW_DIRECTORY
cargo build -p engine_core --example atomic_components_bench --release --locked
target/release/examples/atomic_components_bench
```

Run the benchmark after compilation stops. It compares successful whole-entity
and typed-component batches at 32 and 256 entities in alternating trials, with
allocation and timing scope recorded in its output. CPU staging measurements do
not establish game frame rates. The typed-component acceptance results are in
[evidence/atomic-components-acceptance.json](../evidence/atomic-components-acceptance.json).

The recorded release run edits 32 components per batch. Removing redundant
scratch ECS construction from plain-component normalization reduced capture
allocation calls from 11,620 to 1,252 (89%), with requested bytes falling from
2,109,568 to 213,472. Median capture time fell from 0.66–0.68 ms to 0.09–0.10 ms
across the two scene sizes. Components with hooks or required components retain
the original detached insertion/encoding path; complete candidate validation and
commit remain unchanged.

| Scene entities | Component admission allocations, before → after | Complete step allocations, before → after |
|---|---:|---:|
| 32 | 10,603 → 3,691 | 11,673 → 4,761 |
| 256 | 16,130 → 9,218 | 23,107 → 16,195 |

These are medians of five trial means with eight paired samples each, after two
warmup pairs per scene size. All 80 final complete checkpoints matched the
whole-entity arm. Before/after timings were collected sequentially on a development
host; the larger scene's complete-step time did not improve, and the unchanged
whole-entity arm also slowed. Allocation reductions are repeatable in this fixture,
but the measurements do not establish an overall staging or frame-rate speedup.

For read-only guard continuation:

```sh
cargo test -p engine_core --test atomic_read_guards --test atomic_read_guards_fixture --locked
node scripts/check-atomic-read-guards.mjs NEW_DIRECTORY
```

The engine-only fixture compares complete original/restored native and Node/Wasm
state, including a pending save normalized by actual JavaScript stringify/parse.
Recorded checks and storage accounting are in
[evidence/atomic-read-guards-acceptance.json](../evidence/atomic-read-guards-acceptance.json).

The same verifier also runs the [timed switch and gate example](../history/timed-gate-trial.md):
input edges, timer refresh, queued-close cancellation, lifetime reuse and bounded
retirement of terminal results, with complete restored continuation.

For the 1/8/32-edit matrix through 4,096 entities, phase attribution and the
measured validation-allocation reduction, see [atomic staging performance](../history/atomic-staging-performance.md).
