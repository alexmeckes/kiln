# Pairwise collision exceptions

The normal `PhysicsPlugin` and `Physics2dPlugin` install bounded runtime pair
filtering. Use it when a projectile should ignore its shooter or a held object
should ignore its carrier while other physical pairs retain their normal rules.
No extra collision layer or joint is required.

```rust,ignore
let projectile = world.entity_lifetime(projectile_id).ok_or("Missing projectile")?;
let shooter = world.entity_lifetime(shooter_id).ok_or("Missing shooter")?;
engine_physics::add_collision_exception(world, &projectile, &shooter)?;
// For XY physics, use engine_physics2d::add_collision_exception instead.

// Later: removing the same pair again is harmless. Use <2> for XY physics.
engine_core::collision_exceptions::remove_collision_exception::<3>(
    world, &projectile, &shooter,
)?;
```

Both endpoints must currently carry a body in the selected dimension. Dynamic,
fixed and kinematic bodies, sensors, characters, platforms and 2D tile bodies are
eligible. Endpoints pin `EntityLifetime`, not just UUID text. Self-pairs and stale
pins reject. Pair order is immaterial; duplicate insertion returns `false` without
changing state. Removal only matches the exact two incarnations, so an old caller
cannot remove a replacement entity's exception.

Each dimension allows **128 unordered pairs**. Failed admission leaves prior
requests intact. `collision_exceptions::<2/3>(world)` returns a read-only slice of
requested pairs. These are trusted Rust runtime operations; author gameplay
policy in a plugin, rather than hand-editing engine-owned saved resources. The
resource descriptors expose the limit, timing and affected systems in discovery.

## Timing and filtering

Requests take effect during the next dimensional physics reconciliation, before
character movement and solver integration. Schedule game decisions before
`physics.step` / `physics2d.step` for same-tick application. A request submitted
after physics remains pending until the next reconciliation. Accepted zero-time
edits reconcile policy immediately without advancing physical contacts or events.
Global pause freezes integration; explicit edits can still change the policy.

An exception suppresses:

- Solver contacts and impulses for that pair, including the pinned solver's CCD
  sweeps. Other pairs retain their collision masks, joints and normal CCD policy.
- Sensor intersections for that pair. This does not add swept sensor detection;
  ordinary sensor observations still describe completed-tick overlap.
- 2D/3D capsule movement, grounding and support carry against the excluded body;
  2D top-down sweeps; 2D platform pushes and scratch one-way tile surfaces.

Exceptions cover all shapes belonging to the two bodies. They only suppress
collisions: removing an exception does not override incompatible collision masks
or a joint that also disables contact. Re-enabling contact while shapes overlap
uses ordinary solver/controller resolution, without a special teleport policy.
Changed pairs dirty collision filtering and wake affected bodies so resting pairs
are reconsidered. Unchanged requests preserve sleep and solver history. Only
participating bodies enable Rapier's filtering hooks; the empty policy leaves
ordinary colliders on their existing path.

Generic ray, shape and overlap queries remain geometric and use their own
explicit exclusions. Perception, vehicle suspension, ground-probe observations,
particles and collider-free spatial watches do not silently inherit physical pair
exceptions. If gameplay needs matching query filtering, supply its query's
excluded entities explicitly. An exception is not a visibility or targeting rule.

## Lifetimes and saves

At reconciliation, destruction or removal of either dimensional body discards
its requested pair. A replacement using the same UUID never inherits it. While
reconciliation is deferred, inspection can retain the expired request; restoration
validates that history without cleaning it or repinning an endpoint.

Saves retain requested pairs separately from the last reconciled physical policy,
along with the complete solver, contact and sensor histories. Restore checks pair
ordering, capacity, lifetime history, applied body incarnations and backend hook
flags. It does not apply pending requests, wake bodies or sample new contacts.
Previously published contact observations remain historical until the next
completed step. This registered resource changes catalog identity; rebuild native
and Wasm together. Older exact checkpoints are not migrated.

## Repeatable verification

```sh
cargo test --locked -p engine_runtime --test it -- collision_exceptions::
node crates/engine_runtime/examples/verify_collision_exceptions.mjs NEW_OUTPUT_DIRECTORY
```

The [acceptance record](../evidence/collision-exceptions-acceptance.json) pins the checked build.
The small shared fixture compares complete native-dev and release Node-Wasm
snapshots/checkpoints, including save continuation, fast CCD crossings of an
excluded wall into an ordinary wall, removal, same-UUID replacement, pause,
sensor changes from sleep, capsule sweeps, top-down sweeps, platform support/carry,
one-way tile support and unchanged geometric
ray queries. Focused Rust tests additionally check capacity rejection, malformed
saves, pending requests and stale removal. This establishes simulation parity,
not browser pixels, device behavior or a performance improvement.

The helper uses two Cargo jobs and the existing SDK `target`, checks for 12 GiB
free, and writes compressed traces and a report in a fresh output directory.
It creates no game or private build cache. Keep the shared cache for development;
prune identified closed test executables after verification, as described in the
[storage guide](../guides/build-storage.md).
