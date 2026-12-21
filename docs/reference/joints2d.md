# 2D jointed mechanisms

`Physics2dPlugin` supplies fixed, revolute (hinge), prismatic (slider) and soft
spring impulse joints. `Physics2dTypesPlugin` registers the same authoring
contracts without starting the solver. Joints are independent entities containing
`engine.physics_joint2d@1`; their endpoint fields name stable UUIDs of entities
with `engine.rigid_body2d@1` and `engine.collider2d@1`.

At least one endpoint must be dynamic. Character-controller bodies cannot be
endpoints. A joint must live on a separate entity, rather than either endpoint or
another rigid body. It needs no transform. The component descriptor declares
`body_a` and `body_b` as entity references, so prefab expansion remaps them.
Create a complete mechanism through one guarded scene operation or `spawn_batch`.

```json
{
  "kind": "revolute",
  "body_a": "b2d00000-0000-4000-8000-000000000001",
  "body_b": "b2d00000-0000-4000-8000-000000000002",
  "local_frame_a": {"translation": [0, 0], "rotation": 0},
  "local_frame_b": {"translation": [-1, 0], "rotation": 0},
  "enabled": true,
  "contacts_enabled": false,
  "limits": [-0.5, 1.2],
  "motor": {
    "target_position": 0.8,
    "target_velocity": 0,
    "stiffness": 40,
    "damping": 8,
    "max_force": 100
  }
}
```

Frame translations use body-local metres and are independent of collider/visual
scale. Rotation is a scalar angle about Z, in radians within ±π. Matching world
frames define zero position. A hinge locks both translations and leaves angular Z
free; a slider locks relative rotation and transverse movement, leaving frame A
+X free. Fixed joints lock the entire relative frame. Local offsets are bounded
to ±1,000 metres. Transform hierarchy does not select or retarget endpoints.

Only hinges and sliders accept `limits` and `motor`. Limits must be ordered;
hinges use radians within ±π, sliders use metres within ±1,000. Hinge positions
are principal relative angles, not accumulated revolutions. Force-based PD motors
use zero stiffness for velocity control. At least one of stiffness/damping must
be positive. Positive-stiffness targets must lie within configured limits. Motor
speed is bounded to ±1,000 units/second, stiffness/damping to 100,000 and force
(or hinge torque) to 1,000,000. Targets are physical requests subject to inertia,
collisions and limits, not guaranteed displacement.

For a spring, use `kind: "spring"` and omit limits/motor. Supply:

```json
"spring": {
  "rest_length": 1.5,
  "stiffness": 35,
  "damping": 5,
  "max_force": 100
}
```

A spring controls the distance between anchors and leaves relative rotation free.
It is a force-limited soft constraint, not a hard distance limit or rope. Rest
length must be 0.001–1,000 metres, stiffness 0.001–100,000, damping 0–100,000 and
max force 0–1,000,000. Other joint kinds reject spring settings. Coincident
anchors have no defined radial direction; observed radial speed is zero there.

## Controls and observations

Game systems edit joint settings before `physics2d.step`. Completed solver output
is `engine.physics_joint_state2d@1`:

| Field | Meaning |
| --- | --- |
| `position` | Hinge radians, signed slider metres or spring anchor distance; null for fixed joints. |
| `velocity` | Derivative of the reported position; null for fixed joints. |
| `anchor_error` | Hinge/fixed anchor distance, slider transverse separation or absolute spring rest-length error. |
| `enabled` | Whether the constraint is enabled. |

Slider velocity includes the changing frame-A axis when its body rotates.
`anchor_error` does not measure angular misalignment or applied force. Use useful
physical tolerances for gameplay assertions, while retaining exact full-state
comparisons for replay and saves. Contacts between attached bodies are disabled
by default; `contacts_enabled` may enable them explicitly.

`apply_impulse_at_point(world, id, impulse, point)` applies a world-space impulse
at a world-space point before `physics2d.step`. It uses the current authored mass,
shape centre of mass, inertia and pose, including edits earlier in the same tick.
Only dynamic bodies accept impulses; locked rotation suppresses angular motion.
The linear and angular velocity edit is atomic under component validation. Inputs
are bounded to ±100,000; resulting velocities retain the normal body limits. The
centre-of-mass `apply_impulse` and direct `set_velocity` helpers remain available.

## Lifecycle and checkpoints

At most 1,024 joints exist per scene. Bodies reconcile before joints; replacing a
body's collider or mass rebinds its joints to the new backend handle. Unchanged
joints retain solver impulses and sleeping state. Common motor updates retain
compatible warm starts. Toggling enablement, changing frames or changing spring
configuration resets incompatible solver history.

Remove connected joints with their bodies. Dangling endpoints reject rather than
silently changing the connection. Existing body/joint edits and removal must be
complete before the physics update; later edits fail completed-world validation.
A new joint on existing bodies may be spawned after physics with no fabricated
JointState2d. That pending state is checkpointable and initializes next tick.
Remove a joint entity to remove both its authored settings and generated state.

Checkpoints retain complete Rapier joint solver state. Restore verifies capacity,
unique handles, endpoint correspondence, authored configuration, finite impulses,
observable outputs and exact membership before replacing live state. Unsupported
multibody joints are rejected. Older backend identities do not migrate.

The [Rapier2D provenance note](../../crates/vendor/rapier2d-0.36.0/ENGINE-PATCH.md)
describes the deterministic angular-limit math path. Shared mechanisms fixtures
exercise every joint kind, active asymmetric limits, motors, spring warm starts
and exact native/Wasm checkpoint continuation through the physics2d conformance
helper. Multibody articulations, suspension and vehicle controllers remain outside this contract.

## Ropes and breakable constraints

`kind:"rope"` requires `rope:{"max_length":2}` and rejects ordinary limits,
motors and spring settings. It is a hard maximum anchor distance in metres
(0.001–1,000): slack does not push the bodies apart. Rope observations report
anchor distance, radial speed and excess length. This is a physical tether;
it does not generate a rendered rope, wrapping or a deformable rope mesh.

Any admitted joint accepts optional
`break_threshold:{"linear_impulse":5,"angular_impulse":2}`. Thresholds are
positive, bounded to 0.000001–1,000,000, in N·s and N·m·s. The completed state
reports `linear_impulse`, `angular_impulse` and `broken`. Load is the norm of
per-axis peak absolute solver-row impulses across the tick's biased substeps,
including limit and motor rows. These peaks need not be simultaneous; this is
a conservative solver-load measure, not a net body force or positional-error
heuristic. Impacts early in a tick remain visible even when its last substep
has zero impulse. The observation does not feed back into Rapier's solver.

Reaching either threshold latches a break after that solver tick completes.
The joint becomes disabled, endpoint contacts are permitted on the next solve,
and one `physics.joint.broken` event (`physics2d.joint.broken` in 2D) identifies
the joint and body B. Later ticks keep the latch and its triggering load; toggling
`enabled`, editing settings or rebuilding an endpoint does not silently repair it.
Call the physics crate's `repair_joint(world,id)` before its physics step to
explicitly rearm and clear incompatible warm starts. Settings must already match
the reconciled joint. Repair never moves bodies or guarantees the joint won't
break again under renewed load. Remove/recreate the joint to make a new connection.

Complete solver checkpoints retain peak observations, the latch and published
state. The backend identity rejects older formats. The small shared fixtures in
`examples/support/rope_break.rs` cover slack, tension, impacts, repair and exact
continuation. `node scripts/check-mechanism-expansion.mjs NEW_OUTPUT_DIRECTORY`
compares full native/Wasm checkpoints in both dimensions and exercises existing
2D mechanisms alongside the new carriers.
