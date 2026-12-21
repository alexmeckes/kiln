# Passage bindings in normal route following

Add `engine.navigation_passage_route@1` to an existing
[reserved passage](navigation-passages.md) to use it through ordinary
`move_navigation_to` and `cancel_navigation` calls. `PhysicsNavigationPassagesPlugin`
registers the binding and its discovery descriptor; no additional plugin is
needed. Applications still install that opt-in plugin in their selected factory.

```json
{
  "portals": [
    "ed000000-0000-4000-9000-00000000000a",
    "ed000000-0000-4000-9000-00000000000b"
  ]
}
```

Each UUID is a **portal within this passage's navigation mesh**, not an entity.
Portal zero lies exactly on the minimum X/Z boundary and portal one on the maximum.
Both must be bidirectional, share exactly one interior region and connect distinct
outside regions. The interior must fit within the passage occupancy bounds and
have exactly these two portal entrances. Each entry, exit and waiting point must
project onto its own outside region. Scene validation reports missing, duplicate,
misaligned or ambiguous wiring before execution. No automatic chokepoint inference
or collider bake is involved.

The [two-door fixture](../../crates/engine_physics/examples/support/navigation_route_passage_fixture.rs)
shows the complete authored layout and factory. It extends the previous doorway;
it does not create a new game.

[Entity-targeted navigation](navigation-targets.md) can drive these ordinary
requests. It retains the current ticket while sampling a moving target and admits
an updated point after clearance, subject to its update budget.

## Logical goals and physical staging

```rust,ignore
let request = move_navigation_to(world, actor_id, final_goal)?;
let navigation = inspect_navigation_request(world, actor_id)?;
let passage = inspect_navigation_passage_route(world, actor_id)?;
```

The accepted ordinary route selects the first upcoming bound entry. A sampled
entry-plane gate protects the **first planned tick**, before the next boundary
can issue a reservation. Admission then uses the existing actor-owned FIFO ticket
and assigned waiting slot. The physical follower visits waiting, entry and opposite
exit points. After physical clearance, the bridge acknowledges its own receipt,
resumes the logical goal and lets the normal planner select the next doorway.

All future bound entries in the current walking corridor are gated, including
smoothed paths. The currently owned passage uses its existing physical occupancy
and exit checks. Physics owns every displacement; this bridge never teleports,
changes collision authority or skips corridor gates. Actors initially placed
inside an unowned passage may exit; their physical occupancy still blocks holders.

`inspect_navigation_request` exposes the caller's logical destination and request
revision while internal staging requests change. Arrival at a waiting point is
still `Following` at the logical level. `inspect_navigation_passage_route` exposes
pending admission, current ticket/phase, deferred changes, stopped reason and
cumulative admission/completion counts. Low-level `NavigationAgent.destination`
and `NavigationAgentState` continue to describe the current **physical** waypoint
request. Use the public controls to change a logical goal; directly overwriting
that destination conflicts with ownership.

FIFO order begins when an accepted route obtains its core reservation ticket;
it is not the submission order of logical goals still waiting on route searches.
A full waiting area keeps a pending selection and gate without creating another
ticket. Other admission failures produce a stopped reason and zero navigation
intent; submit a fresh normal move request after correcting the cause.

## Cancellation, retry and changed routes

- A new destination or cancellation outside the occupied passage releases the old
  request. Inside, it retains physical clearing before applying the latest logical
  request. Several changes while clearing coalesce to the latest goal, with each
  public call retaining its own monotonic logical revision.
- Reissuing the same goal to an active, non-withdrawn passage retries its current
  waypoint with the same ticket. This supports removing a physical blocker without
  losing FIFO position. After an external cancellation, a fresh move starts a new
  trip rather than reviving the old receipt.
- Policy/obstacle changes invalidate a pending selection before admission. The
  existing immediate, budgeted or shared planner supplies the replacement route.
  Whole-region closures are supported. Carving rewrites portal identities and is
  rejected on a bound mesh; it cannot silently bypass admission.
  An active ticket stays owned while its physical route replans or becomes blocked.
- Binding removal, passage loss or external cancellation stops the logical trip
  after safe clearing. A same-UUID actor replacement inherits neither the ticket
  nor the logical goal. The bridge acknowledges obsolete automatic receipts.
- Automatic admission and acknowledgement are exclusively owned by this bridge.
  Use the manual passage API on unbound meshes. It cannot steal an automatically
  managed actor or receipt; scope cancellation and ordinary navigation controls
  remain supported.

Cancellation can leave a body parked at its exit. Moving that body away remains
game policy. Inactive actors, intersecting passages and staging paths that require
another reserved passage can still prevent progress. Other entry gates remain
closed while an actor owns one passage; author accessible staging lanes and choose
explicit recovery policy. This is bounded walking coordination, not global
multi-passage deadlock avoidance, rotated/volumetric passages or jump/ride control.

## Work and save invariants

The bridge consumes accepted routes instead of running a separate path search.
Portal lookup is prepared once per tick, uses borrowed mesh/portal keys and reuses
validated topology and shared mesh storage while authored sources are unchanged.
It scans the bounded remaining corridor and samples at most 16 entry gates per
actor. Waiting does not reissue tickets or destinations on every tick. Searches
occur for initial goals, staging waypoint handoffs, requested retries and ordinary
navigation invalidation; existing planner quotas still apply.

There are at most 128 retained logical trips and 2 MiB of serialized route state,
in addition to the existing 16 passage pools, per-side waiting slots and core
scope/ledger budgets. Logical trip identity remains for the actor lifetime, so a
later move cannot accidentally reuse a prior request number. Destroyed actors are
retired at the completion boundary. Derived topology caches are not saved.

`engine.navigation_passage_routes@1` retains logical requests, pending selections,
owned tickets, captured binding/owner incarnations, deferred goals and sampled
gates. Navigation samples explicitly mark managed intent even when there are no
remaining gates. Restoration rejects orphaned automatic receipts, missing logical
owners, forged portal gates, changed captured wiring and inconsistent clocks.
It never reacquires a ticket, reissues a goal or resamples occupancy. Exact saves
still require a compatible simulation identity.

```sh
cargo test --locked -j2 -p engine_physics --test it -- navigation_route_passages::
node scripts/check-navigation-route-passages.mjs test-results/navigation-route-passages-RUN
```

The verifier compares every native/Wasm checkpoint boundary plus selected full
snapshots and cold JSON continuations. Cases cover two doors in both directions,
sustained FIFO waiting, budgeted/shared planning, smoothing, changed goals,
inside cancellation, same-ticket blocked-exit retry and pause. A legacy manual
passage case checks compatibility. Native tests additionally cover first-tick
fast entry, invalid wiring, forged saves, stale selection replanning and actor
replacement. The waiting fixture asserts that its stationary waiter retains the
same physical plan tick and request revision; reports record total plan changes.

Requires 12 GiB free, pinned bindgen, a fresh output directory and evidence within
the 8 GiB budget. The verifier reuses SDK caches, retains compressed traces and
`report.json`, and calls `finish_proof` in `finally`. It creates no game or private
build cache. These CPU simulation checks do not establish device rendering,
audio or a target frame rate.

## Recorded acceptance

The November 1, 2026 fixture run matched native and Wasm across **7,160 checkpoint
boundaries** in ten cases, including the legacy manual-passage case. Normal
opposing trips completed both doors with nine physical plan changes per actor.
The sustained queue case completed in 952 boundaries, with nine plan changes per
actor and **266 stationary waiting samples without a new plan or request**.
Budgeted/shared cases retained their existing asynchronous planning behavior;
the fixture bounds each actor to 32 plan changes rather than claiming equal work
across planner modes.

The 37 focused native tests cover route integration, manual passages, navigation
conformance and behavior control. Native/Wasm Clippy, formatting and matching CLI
and production Wasm builds also passed. See the
[source-pinned acceptance record](../evidence/navigation-route-passages-acceptance.json) for
case counts, hashes, commands and storage cleanup. This evidence describes its
recorded sources and CPU simulation scope; it is not a browser/device or frame-rate
benchmark.
