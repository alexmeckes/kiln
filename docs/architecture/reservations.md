# Ownership-scoped reservations

`engine_core::reservations::ReservationsPlugin` coordinates access to scarce
capacity without adding interaction, combat, navigation or other game rules.
Install `OwnershipScopesPlugin` first. Each pool belongs to an entity incarnation;
each request belongs to an action scope, which may belong to a different entity.

```rust,ignore
use engine_core::{reservations::ReservationsPlugin, scopes::OwnershipScopesPlugin};
builder.add_plugin(OwnershipScopesPlugin)?;
builder.add_plugin(ReservationsPlugin)?;

let doorway = world.entity_lifetime(doorway_id).ok_or("Missing doorway")?;
let pool = world.create_reservation_pool(&doorway, 1)?;
let actor = world.entity_lifetime(actor_id).ok_or("Missing actor")?;
let action = world.create_scope(&actor, None)?;
let request = world.request_reservation(&pool, &action, 1)?;
// Save pool/action/request handles in your registered game state.
// The request is Waiting until an accepted step boundary grants it.

if world.reservation_is_held(&request)? {
    // Game code may now begin the action that requires this capacity.
}
// On completion or withdrawal:
world.release_reservation(&request)?;
let receipt = world.take_reservation_receipt(&request)?;
world.cancel_scope(&action)?;
world.release_scope(&action)?;
```

A pool represents a count, not named physical positions. Use a capacity-one pool
per seat when seat identity matters; a capacity-three pool only limits the number
of simultaneous users. The engine does not move actors or prevent game code from
ignoring a grant. Combine existing timers and scope cancellation for timeouts.

## Admission, FIFO and boundaries

Pools have fixed capacity **1..1,024 units**. Requests capture **1..pool capacity**
units and receive a monotonically increasing scene-local ticket. Every successful
request starts `Waiting`, even when capacity is available. Repeating a request
creates another ticket; game code must retain the original handle rather than
resubmitting a waiting action.

At each accepted step boundary, after deferred commands and the second scope-owner
expiry pass, the engine removes expired pools and grants waiting tickets in request
serial order. This is strict FIFO **within each pool**, with all-or-nothing grants.
A head requesting two units blocks a later one-unit request even if one unit is
free. No younger waiter bypasses it. Existing grants remain held until released,
cancelled or invalidated; there is no preemption or automatic expiration.

`release_reservation` immediately relinquishes a grant or withdraws a waiter and
records `Released`. Repeated release returns `false`. Scope cancellation immediately
cancels its active requests, including descendants, and frees their capacity.
Neither operation grants another request synchronously; promotion occurs at the
next accepted boundary. Calls while globally paused still settle and grant
reservations, without advancing gameplay time. Invalid input calls do neither.
Entity inactivity is not cancellation. There is no wall-clock background service.

## Observation and lifetime safety

`reservation_pool` returns the pool owner/capacity, currently recorded held units
and oldest-first waiting tickets. `reservation_observation` returns the captured
owner, units, pool, optional scope and status:

| Status | Meaning |
| --- | --- |
| `Waiting` | Queued; has no authority to consume capacity |
| `Granted` | Recorded grant; use the live check before acting |
| `Released` | Explicitly withdrawn/relinquished, possibly before ever being granted |
| `Cancelled` | Scope cancellation, claimant expiry, pool removal or pool expiry |

Zero-time entity edits can leave historical grants awaiting boundary cleanup.
**Use `reservation_is_held` before consuming a grant**: it checks the current pool
and claimant incarnations and live scope, so a destroyed/recreated entity cannot
use an old grant even before cleanup. Ordinary observations intentionally preserve
saved history until that boundary.

Removing a pool immediately cancels its active requests. Pool-owner destruction
removes the pool at the next boundary; claimant destruction follows scope expiry.
A same-UUID replacement cannot inherit the old pool or request. Scope expiry runs
before pool expiry, and a terminal status keeps its first reason. Already released
or cancelled receipts are not rewritten by later cancellation.

Pool removal cancels requests, not their entire action scopes or other attached
work. A plain grant observation does not guard effects queued for a later boundary.
Use [atomic reservation guards](atomic-commands.md#live-reservation-preconditions)
to recheck the exact live grant immediately before a batch commits. These guards
do not consume capacity. Game code owns cancellation/compensation for other work;
already applied effects are never undone by this ledger.

Pool and request serials never recycle, including after explicit retirement. Handles
belong to one scene's checkpoint lineage, not independently started runs that happen
to share a scene UUID. Observing/releasing retired handles returns `None`/`false`; new requests against
retired pools reject. Malformed or
foreign-scene handles are errors. Creation requires live owners/scopes and failed
admission leaves counters and all ledger state unchanged.

## Bounds, retirement and saves

The scene-scoped `engine.reservations@1` resource retains at most **64 pools** and
**256 requests including terminal receipts**, within a **256 KiB serialized ledger**.
Its discoverable `reservation_contract` descriptor records capacities, FIFO,
boundary and lifetime policies in the selected factory's catalog. This plugin is
opt-in; install it before discovering that project's resource contract.

Terminal receipts detach their scope binding but retain claimant provenance. They
do not prevent scope retirement. Call `take_reservation_receipt` to remove them;
taking an active request is an error, and taking an already acknowledged receipt
returns `None`. Releasing capacity alone does not free a ledger entry. Pool removal
also preserves terminal receipts. A game that never acknowledges outcomes will
hit the explicit request bound rather than silently losing history.

Checkpoints retain pools, queue order, grant status, serials, owner incarnations
and active scope bindings. Restore validates capacity totals, FIFO ordering, scope
bindings, scene/serial bounds and owner history. It never grants, cancels, restarts
a queue or executes callbacks. Expired owners are valid historical state until the
next accepted boundary. JSON round trips preserve complete continuation. Pools and
claims do not transfer with an entity or session resource into another world.

## Checked systems and scope

`$reservations` read permits observations. Write permits pool creation/removal,
request admission, release and terminal acknowledgement. Creation additionally
requires `$entities` read; requests require both `$entities` and `$scopes` read.
The live `reservation_is_held` check also requires both reads. Access failures latch
before mutation. Declaring the capability without the plugin fails factory admission.

`$scopes` write can cancel attached requests without `$reservations` access, matching
the existing broad cancellation contract. These are trusted scene-wide subsystem
permissions, not a per-actor security boundary. There is no multi-pool atomic claim,
priority policy, deadlock-free crowd routing or automatic interaction target choice.
Game code owns resource ordering when one action needs several pools.

## Verification

```sh
cargo test -p engine_core --locked -j2 --test reservations_fixture
node scripts/check-reservations.mjs test-results/NEW-RESERVATION-PROOF
```

The shared small fixture checks four actors/two slots, weighted FIFO head blocking,
release, recursive cancellation, owner and pool reuse, waiting withdrawal, paused
admission and deferred destruction. Eight cases each compare eight complete saved
continuation boundaries in native and Node-Wasm, with explicit grant/waiting oracles.
Twelve additional atomic cases each compare four saved continuation boundaries,
including released/taken grants, mixed effects, queued destruction and paused
cancellation. Focused tests also exercise rejected admission, bounded retirement, rehashed corrupt
saves and denied checked access. This is simulation evidence, not physical movement,
GPU or device-input evidence. The helper reuses the SDK cache with two Cargo jobs,
requires 12 GiB free and the evidence budget, pins wasm-bindgen, retains compressed
traces, and creates no game or private Cargo target. See the
[initial reservation acceptance](../evidence/reservations-acceptance.json) and
[atomic guard acceptance](../evidence/reservation-guards-acceptance.json).
