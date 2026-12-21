# Reserved navigation passages

Use `PhysicsNavigationPassagesPlugin` when a narrow doorway needs explicit,
one-at-a-time admission. It connects the existing [FIFO reservations](../architecture/reservations.md)
to [physical navigation followers](navigation.md). It does not add another queue,
move transforms, infer chokepoints from a mesh or guarantee arbitrary crowds can
clear every layout. Install `OwnershipScopesPlugin`, `ReservationsPlugin`,
`FeaturesPlugin`, `PhysicsPlugin` and `PhysicsNavigationPlugin` before this plugin.
Install it in the selected application factory to expose its component descriptor
and bounds through `engine discover`; it is not enabled by the default factory.
The [existing fixture](../../crates/engine_physics/examples/support/navigation_passage_fixture.rs)
shows the complete builder, authored passage and public calls.

For normal move/cancel controls across several doors, add explicit
[route portal bindings](navigation-route-passages.md). The manual API below remains
for unbound meshes; automatic travel owns its own admission and acknowledgement.

## Author and request

Add `engine.navigation_passage@1` to a stable entity. `mesh` identifies its
navigation mesh; `min`/`max` describe the occupied world AABB. `axis` is `0` for X
or `2` for Z. `ends[0]` is below the minimum on that axis; `ends[1]` is above the
maximum. Each end has an `entry`, an `exit` and 1–32 distinct `waiting` points in
world **foot** coordinates; the passage entity transform does not relocate these
points or bounds. Keep the exit lane separate from the waiting lane.
All points must be outside their own boundary by the requesting capsule's radius,
arrival radius and clearance margin. Admission projects the assigned waiting
point, entry and opposite exit onto eligible static navigation surfaces. That
check does not prove connectivity or dynamic clearance.

```rust,ignore
let ticket = request_navigation_passage(world, actor_id, passage_id, 0, Some(goal))?;
let observation = inspect_navigation_passage(world, &ticket)?;
```

A request captures the passage geometry and owner incarnation, allocates an
actor-owned scope and one core reservation ticket, and selects the lowest free
waiting slot on that side. The actor must be active, enabled, outside its entry
side, on the same mesh and using walking-only navigation (`traversal: false`).
There is one request per actor, including an unacknowledged terminal receipt.
Existing immediate, budgeted and shared planners retain their own routing policy.

Run game request/cancellation policy before `navigation.passages.prepare`, which
runs after installed `features.behavior` and before `navigation.follow`. Keep
external edits transactional through `Engine::edited_candidate`. Preflight rejects
invalid points before allocation; ledger exhaustion cleans up the temporary scope
but may consume a monotonic serial. Returned trusted-system errors still quarantine.

## Movement and observations

The saved phase advances through `Waiting`, `Approaching`, `Crossing` and
`Completed`. A waiting actor navigates to its assigned slot. The FIFO holder can
approach its entry only when sampled passage occupancy and its exit are clear.
After reaching entry it navigates to the opposite exit. Completion is sampled
**after physics** and requires both arrival and physical capsule clearance; only
then is capacity released and the optional continuation goal submitted.

The bridge samples physical navigation-agent envelopes once per tick and shares
occupancy per passage across waiters. Exit checks include other navigation agents;
arbitrary colliders are handled by physical movement and blocked receipts. A saved
entry-plane gate clamps the follower's complete intended displacement when entry
is disallowed, including avoidance steering. It is conservative across the whole
plane. It does not prevent external teleports, pushes or non-navigation actors.
Physics remains the sole displacement authority.

`blocked` distinguishes a sampled physical obstruction, inactive actor or
`Blocked`/`Unreachable` route from ordinary FIFO waiting. It is sampled before the
current follow/physics step; inspect navigation completion receipts for the latest
actual motion. `retry_navigation_passage` reissues the same destination after a
blocker is removed, retaining the ticket and FIFO position. No per-tick request
churn or automatic eviction is used.

## Cancellation, lifetime and retirement

- `cancel_navigation_passage`: outside the occupied volume, finish immediately.
  Inside, set `withdrawn` and enter `Clearing`, continuing toward the authored
  opposite exit before releasing capacity. A blocked exit retains the grant.
  Ordinary `move_navigation_to` / `cancel_navigation` reject while passage control
  is active; use the passage controls for this handoff.
- External scope cancellation can release the logical grant immediately. The
  next holder still waits for the old physical occupant to clear. This separates
  capacity ownership from evidence that the doorway is empty.
- Destroying an actor cancels its request without moving a same-UUID replacement.
  Destroying or disabling a passage withdraws its old requests; a replacement
  passage gets a new pool, never the previous incarnation's queue. Inactive actors
  remain physical occupants and require explicit recovery.
- Cancellation stops at the exit. Moving a parked cancelled actor away is game
  policy; the engine does not evict it. Our cancellation fixture deliberately
  waits 20 ticks and then moves that actor onward before expecting queue drainage.
- `take_navigation_passage` acknowledges only terminal receipts, releasing retained
  request history. `retire_navigation_passage` requires all pool receipts to be
  acknowledged. Retire before editing captured geometry; the next initialization,
  reconcile or running boundary creates a fresh pool for the new layout.

Bounds are 16 retained passage pools, 128 retained requests, 32 waiting positions
per side and 1 MiB serialized passage state. These share the core ledger's pool,
request and scope budgets with other systems. Acknowledge completed work to recover
capacity. Intersecting passages, inaccessible staging points and parked bodies can
still deadlock; choose layouts and game recovery policy explicitly.

## Saves and repeatable checks

`engine.navigation_passages@1` retains ticket/scope bindings, captured geometry,
owner incarnations, phase, assigned slot, continuation goal, issued waypoint and
sampled entry gate. Restore validates these against navigation samples and the
core ledger without granting capacity, resampling occupancy or restarting motion.
Player pause freezes movement; core boundary settlement can still grant a waiting
ticket. Saves are exact checkpoints for a compatible simulation identity, not
migration across engine rebuilds.

```sh
cargo test --locked -j2 -p engine_physics --test it -- navigation_passages::
cargo test --locked -j2 -p engine_physics --lib navigation::passages
node scripts/check-navigation-passages.mjs test-results/navigation-passages-RUN
cargo run --release --locked -j2 -p engine_physics --example navigation_passages -- --benchmark
```

The fixture reuses the existing physical doorway with four actors. Ten native/Wasm
cases cover FIFO both directions and X/Z axes, waiting/inside cancellation, actor
destruction/reuse, external scope cancellation, passage replacement, blocked exits
and pause. Every boundary compares complete native/cold-restored checkpoints;
matching native/Wasm checkpoint hashes and selected full snapshots are compared
exactly. Malformed rehashed saves must fail without modifying the live engine.

The verifier requires 12 GiB free, the pinned bindgen and a fresh output directory.
It reuses SDK caches, retains compressed traces and `report.json`, checks source
hashes and calls `finish_proof` in `finally`. No game or private build cache is
created. The benchmark alternates uncoordinated/coordinated runs over 1,500 ticks,
records goal arrival and full CPU tick times, and makes no timing assertion on a
busy machine. Neither check establishes GPU, browser rendering, audio or FPS.

## Recorded proof — 2026-11-01

The ten cases passed **8,541 exact native/Wasm checkpoint boundaries**, including
cold JSON restoration during waiting and crossing, pause, cancellation, destruction
and owner replacement. All 44 focused navigation regressions passed; the eight
passage tests were rerun after final save-validation hardening. Two additional
entry-gate unit tests cover fast crossings, both axes/directions and conservative
large-coordinate margins. Native all-target and Wasm library/example Clippy,
formatting, and fresh CLI/production Wasm builds passed.

The four-actor benchmark uses the same source doorway, initial positions, capsule
profiles and final goals. The uncoordinated runs use ordinary direct navigation;
the coordinated runs add the authored staging/entry/exit policy. The order was
uncoordinated, coordinated, coordinated, uncoordinated, with no owned compiler job
running during measurement:

| Policy | Goals reached by tick 1,500, both runs | Last goal tick | Median CPU tick, two runs (ms) | p95 CPU tick, two runs (ms) |
| --- | ---: | ---: | ---: | ---: |
| Uncoordinated | 0/4 | — | 0.470 / 0.540 | 0.639 / 0.734 |
| Reserved passage | 4/4 | 1,200 | 0.464 / 0.536 | 0.692 / 0.773 |

Each policy repeated identical arrival ticks and final checkpoint hashes. These
results demonstrate progress for this authored doorway; they do not establish a
CPU speedup, dense-crowd guarantee or target frame rate. Timing remains subject to
other work on the shared Mac.

The [source-pinned acceptance record](../evidence/navigation-passages-acceptance.json) retains
case coverage, hashes, timings and check results. Full evidence is local under
`test-results/navigation-passages-20261101/`. SDK caches were reused; seven completed
debug test executables (668 MiB allocated) were removed after process/open-file
checks. The current CLI retained its hash and passed `--help`; dependencies,
release fixtures, pending mobile/native fixtures, reports and saves were preserved.
