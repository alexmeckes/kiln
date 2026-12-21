# Center of mass and rotational inertia

`PhysicsPlugin` and `Physics2dPlugin` support optional mass-distribution components
for ordinary dynamic bodies. Omission preserves collider-derived behavior and the
existing body format. Total mass remains `RigidBody.mass` / `RigidBody2d.mass`.

| Dimension | Component | Rust type |
| --- | --- | --- |
| 3D | `engine.body_mass3d@1` | `engine_physics::BodyMassProperties3d` |
| XY | `engine.body_mass2d@1` | `engine_physics2d::BodyMassProperties2d` |

The shared generic type is `engine_core::body_mass_properties::BodyMassProperties<D>`.
Types-only physics plugins register authoring validation; normal physics plugins
also reconcile the settings and expose inspection. Discover the component fields
and numeric bounds with `engine schema` or focused discovery.

```json
{
  "center_of_mass": [0.3, 0, 0],
  "inertia": {
    "principal": [2, 3, 4],
    "rotation": [0, 0, 0, 1]
  }
}
```

Each field independently accepts `null` (also the default when omitted):

- `center_of_mass`: derive from the complete scaled collider, or select a position
  in **body-local meters**. A custom center does not translate the collider or mesh.
- `inertia`: derive from collider geometry and total mass, or supply principal
  moments in **kg·m²** about the selected center. `rotation` is a unit XYZW quaternion
  mapping the principal axes to body-local axes; it defaults to identity.

XY custom inertia uses `[0, 0, Iz]` and identity rotation. Its center requires Z=0.
For example, `[0, 0, 2]` gives twice the rotational resistance of `[0, 0, 1]` for the
same angular impulse. In 3D, the principal frame permits oriented anisotropic inertia.

Custom distances and moments are physical values, independent of visual/entity
scale. Automatic values use the composed collider scale. Changing total mass
recomputes automatic inertia; explicit moments remain fixed. A center-only override
retains the automatically derived moments about the selected center; it does not
add a parallel-axis correction. This is explicit authored mass distribution, not
an inference about density or a simulation of moving internal ballast.

## Updates, impulses and inspection

Use ordinary guarded scene edits or trusted typed component edits before the
physics system. Effective changes reconcile in place, preserving body/collider
handles, body-origin pose and linear/angular velocities. They wake the body; they
do not conserve momentum across an authored mass change. Unchanged settings and
explicit automatic defaults do not reset sleep history. Removing the component
restores automatic properties. A shape/scale/mass edit can still rebuild a collider;
reconciliation reapplies custom settings and retains compatible dynamic motion.
A new entity incarnation receives only its new authored settings.

Admitted zero-time edits also reconcile mass properties. Pause freezes integration,
not authoring edits. Inactive bodies retain configured properties and recover them
on activation. Fixed, kinematic, character-controller and platform-controlled bodies
cannot carry this component; change authority and remove settings in one edit.

Both dimensional crates export:

```rust
let properties = engine_physics::body_mass_properties(world, body_id)?;
// properties.mass, center_of_mass, world_center_of_mass, inertia, enabled, target
```

This read-only sample reports reconciled collider mass distribution before axis
locks, world center and target incarnation. Pending callback edits are not sampled
until reconciliation. Disabled bodies report their configured distribution with
`enabled: false`, even though they do not participate in the solver. It is not a retained event or a live reference after later edits.

[Queued center/point impulses and torque](body-controls.md),
[owned forces and gravity](body-influences.md) and the immediate 2D point-impulse
helper use the same mass distribution. A center impulse adds no torque; an impulse
away from the world center uses that lever arm and the configured inertia. Axis
locks still constrain response. No game-specific vehicle/weapon policy is added.

## Validation and saves

Centers must be finite within ±1,000 meters. Each active principal moment must be
finite in `[0.000001, 1e12]`; the maximum/minimum ratio cannot exceed `1e6`.
3D moments must satisfy the triangle inequalities. Principal-frame squared length
must be within `0.0001` of one; the backend uses its normalized quaternion. Use
motion settings for locked axes rather than zero/infinite custom moments.
These bounds are admission limits, not guarantees for arbitrary mass ratios.

Saves retain authored settings, cached settings and complete solver mass data.
Restore checks their agreement without applying setters, rebuilding or stepping.
Matching authored/cache forgery cannot hide different backend mass properties.
No-op restoration preserves sleep and solver history. New catalog identity requires
matching native/Wasm builds; older exact saves are not migrated automatically.

## Repeatable fixture

```sh
CARGO_BUILD_JOBS=2 cargo test --locked -p engine_runtime --test it -- body_mass_properties::
node crates/engine_runtime/examples/verify_body_mass_properties.mjs test-results/body-mass-NEW
```

The small existing two-body setup checks center/offset impulses, world-center
motion, torque response, rotated principal axes, automatic fallback, scale/mass
rebuilds, pause, activation, sleep, replacement and exact saved continuation.
Negative tests cover invalid tensors/frames, authority, atomic rejected edits and
forged saves. A parented-body test checks that custom units stay unscaled under
composed transforms. The immediate XY helper agrees with queued impulses, and
custom inertia respects locks. The verifier compares complete native/Node-Wasm snapshots
and checkpoints using the shared SDK target, two Cargo jobs, pinned tools and a
fresh evidence directory. It creates no game, private cache, window or GPU context.

[Recorded acceptance](../evidence/body-mass-properties-acceptance.json) identifies the tested
source and artifacts; it does not establish correctness of future revisions.
