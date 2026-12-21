# Contact-aware movement and explicit recovery

Collision-aware turns, marked platform moves and coordinated kinematic batches
can move away from, or tangentially along, an existing contact. They use the shared
`InitialContact::AllowSeparation` rotation-sweep policy. Translation-only
`MoveAndCollide` / `MoveAndSlide` retain their existing separating-touch behavior.

## Separating contact is a geometric decision

A starting contact is not excluded from the rest of a query. At a nonpenetrating
contact within the 0.0001 m query tolerance, the engine tries to certify an interval
using a translating separating plane. It computes analytic projection extrema for
**every support vertex** over the interval, including interior rotational extrema.
Boxes and convex hulls use their actual vertices; spheres and capsules use their
centers/endpoints plus an invariant radius. Compound children are checked separately.
No compound AABB, contact witness alone or clear endpoint substitutes for geometry.

If the whole remaining interval is not certified, a bounded halving search tries
a shorter interval. Only a certified interval can be skipped; normal conservative
advancement resumes afterwards and can detect later re-entry. Inward movement,
strict initial penetration, unsupported certificate geometry and uncertifiable
contact keep the conservative hit. Some mathematically clear grazing/rotating paths
can therefore still stop. This is a bounded numerical query, not a guarantee that
all possible separating paths will be accepted.

The common `max_samples` budget charges both narrowphase contact queries and each
support-point projection/extrema evaluation. Certificate search uses at most 24
halvings per contact and up to three plane velocities (either pivot velocity or
their midpoint); pair limits are unchanged. Exhaustion rejects the complete
plan before movement. Equal-time ordering remains stable by body UUID and child.
No fixed angular sampling can silently miss an intermediate collision.

Raw `test_rotation_sweep` requests keep `InitialContact::Stop` as their serde
default. Set `initial_contact: InitialContact::AllowSeparation` explicitly when
requesting contact-aware prediction. Movement adapters choose it automatically.
Saved winning observations retain that policy; restoration never reruns a query.

## Explicit bounded recovery

Strict overlap still needs an explicit correction. Submit `KinematicCommand::Recover`
through the existing dimensional `queue_kinematic_command`:

```rust
use engine_core::kinematic_commands::KinematicCommand;
let owner = world.entity_lifetime(body_id).ok_or("Missing body")?;
let ticket = engine_physics::queue_kinematic_command(world, &owner,
    KinematicCommand::Recover {
        clearance: 0.001,
        max_distance: 0.5,
        max_iterations: 8,
    })?;
```

Use `engine_physics2d::queue_kinematic_command` for XY. The target must be an
ordinary kinematic body or a resting marked kinematic platform with no competing velocity
intent. Controllers and dynamic bodies retain their separate authority. Pending
batch membership rejects individual recovery, just like other commands. Recover
individual bodies explicitly before admitting a later coordinated batch; this is
not a coupled multi-body recovery solver.

At the next positive physics boundary, recovery uses the body's **current** pose
and the existing [bounded recovery query](recovery-tests.md). It does not apply a
previously observed suggestion. Limits remain clearance 0..1 m, total correction
path 0..10 m, 1..16 iterations, 64 contacts/sample and 65,536 pair tests. All newly
encountered geometry participates in each recovery sample.

- A satisfied result publishes a zero-velocity placement and returns `Applied`.
  It does not sweep its correction path, impart travel velocity, or carry riders.
  Games should use this explicitly for placement/overlap repair, not locomotion.
- An unresolved result returns `RecoveryUnresolved` and publishes **no correction**,
  even if the query found a partial improvement.
- `KinematicRecord.recovery` retains the complete result, contacts, correction,
  status and work counts. Numerical/query failure returns `QueryFailed` without
  a partial result. Cancellation, expiry, supersession and explicit acknowledgement
  reuse the existing command queue.

Commands for one target share the queue's existing supersession rules. Wait for
the recovery receipt before queuing movement that depends on its correction.

The movement owner decides when to recover and what to do if no placement is found.
Normal moves never invoke recovery implicitly. Platform stop/reverse/damage policy
remains game-owned.

## Saved state and verification

Pending requests retain target incarnations. Recovery receipts validate their
bounds, statuses, endpoints and historical contact identities on restore without
resampling or applying corrections. Successful correction and unresolved attempts
both survive save/restore. Incompatible simulation/catalog builds retain the
existing checkpoint compatibility rules.

```sh
CARGO_BUILD_JOBS=2 cargo test --locked -p engine_runtime --test it -- contact_motion::
node crates/engine_runtime/examples/verify_contact_motion.mjs NEW_OUTPUT_DIRECTORY
```

The existing body-query fixture verifies reversal from a clipped wall contact,
tangential/inward movement, a lift descending from a ceiling, touching coordinated
bodies, rotating compounds with later re-entry, executed turns, recovery success,
unresolved/cancelled recovery, work exhaustion and exact saved continuation.
Negative tests cover malformed requests, forged recovery histories, replacement
and supersession. Full native-dev and release Node-Wasm observations are compared.
No new game, private compiler cache, GPU/device or performance claim.

[Recorded acceptance](../evidence/contact-motion-acceptance.json) pins source hashes, checks
and artifact evidence. Older acceptance records keep their original scope.
