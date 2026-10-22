# Atomic runtime command batches

`engine_core::atomic_commands` combines deferred entity edits, explicit typed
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
permission for every replaced resource and published channel. Observing a resource
requires its read permission. Scoped admission additionally requires scope read
permission. Use the checked view's `compare_exchange_atomic_resource` and
`publish_atomic_message` helpers to populate a batch without exposing the raw
world. Submission checks every requested write again. The structural capability
alone does not authorize resource writes.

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
[atomic-commands-acceptance.json](atomic-commands-acceptance.json).
