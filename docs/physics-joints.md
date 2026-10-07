# Jointed mechanisms

`PhysicsPlugin` supplies fixed, revolute (hinge), prismatic (slider) and spherical
(ball) joints. They connect ordinary rigid bodies and participate in the same
fixed-tick simulation, inspection, prefab remapping, checkpoints and scenarios.
Install `PhysicsTypesPlugin` when only authoring validation is needed.

## Author a connection

Add `engine.physics_joint@1` to a separate entity with a stable UUID. `body_a` and
`body_b` name two distinct entities with `engine.rigid_body@1`; at least one must
be dynamic. Character controllers cannot be endpoints. The joint entity needs no
transform or render shape. Its hierarchy does not determine the connection.

```json
{
  "kind": "revolute",
  "body_a": "31000000-0000-4000-8000-000000000001",
  "body_b": "31000000-0000-4000-8000-000000000002",
  "local_frame_a": {
    "translation": [0, 0, 0],
    "rotation": [0, 0, 0.70710677, 0.70710677]
  },
  "local_frame_b": {
    "translation": [-1, 0, 0],
    "rotation": [0, 0, 0.70710677, 0.70710677]
  },
  "enabled": true,
  "contacts_enabled": false,
  "limits": [0, 1.57],
  "motor": {
    "target_position": 1.2,
    "target_velocity": 0,
    "stiffness": 80,
    "damping": 12,
    "max_force": 100
  }
}
```

Each frame is expressed relative to its body's physical pose. Its translation is
in **body-local meters**, and its rotation is a normalized XYZW quaternion. These
offsets are not multiplied by the body's collider/visual scale or a prefab's
scale. A body under a supported nonphysical parent still uses its composed world
position and rotation. Scale the authored anchor offsets explicitly when sizing
a mechanism.

Frame **+X** is the hinge or slider axis. The example rotates +X into +Y, making
a vertical door hinge. Matching world frames define the joint's zero position.
Fixed joints lock the complete relative frame, spherical joints connect the two
anchor points, hinges leave one angular axis free, and sliders leave one linear
axis free. Limits and motors are valid only on hinges and sliders.

Hinge positions and limits use radians in `[-π, π]`; they do not count accumulated
revolutions. Slider positions and limits use meters. Joint contacts are disabled
by default so overlapping connected parts do not fight their own constraint.
Enable them deliberately when connected parts should collide.

Discover the complete fields and bounds with `engine schema`. Both endpoint
fields are declared entity references, so prefab placement remaps them. Create
the bodies and joint in one guarded scene edit or one `EngineWorld::spawn_batch`
when none of the endpoints exists yet. Joint references must resolve in the
complete candidate scene.

## Drive and observe

Game systems change `PhysicsJoint.motor` or other settings **before
`physics.step`**. Zero stiffness selects velocity control; positive stiffness
adds a spring toward `target_position`, with damping and a force/torque cap.
Motor speeds are meters/second or radians/second. A force-based motor is subject
to body mass, collisions and joint limits: a target is not a teleport or a promise
that the mechanism reaches it in one tick. Game-specific controls, interaction
rules and motor curves belong in the game plugin.

`engine.physics_joint_state@1` is physics output:

| Field | Meaning |
| --- | --- |
| `position` | Signed relative hinge angle or slider displacement; `null` for fixed/ball joints. |
| `velocity` | Relative velocity along the free axis; `null` for fixed/ball joints. |
| `anchor_error` | Positional constraint error in meters; excludes allowed slider travel. |
| `enabled` | Whether the joint constraint is enabled. |

These values are ordinary registered components. Inspect them through complete
runtime state, use JSON-pointer scenario assertions, or select them in a debugger
query. They describe completed physics updates and are retained in checkpoints.
`anchor_error` does not measure angular misalignment or applied force. A numerical
constraint solver can have small residual error; test useful tolerances for
physical behavior while retaining exact full-state equality for replay.

## Lifecycle and saves

The physics bridge reconciles bodies before joints. A body rebuild rebinds its
connections; unchanged connections preserve their solver history. Remove a joint
entity when removing that connection, and remove connected joints together with
a body. Dangling references are rejected rather than silently retargeted. A
dynamic-to-dynamic body rebuild preserves angular velocity; changing body authority
resets angular velocity.

Schedule existing body/joint edits and removals before `physics.step`. A new joint
on existing bodies may be inserted later with no generated `JointState`; this is
an explicit pending state that can be checkpointed and is initialized next tick.
Changing an existing joint after the physics update leaves inconsistent backend
state and is rejected at the tick boundary.

Checkpoint validation verifies joint membership, endpoint handles, authored
configuration, derived observations and backend constraint data before accepting
a candidate. A save retains joint solver state; rebuilding a fresh set of joints
from authored poses is not equivalent to restoring that save. The backend
identity changes with this feature, so older saves are rejected under the existing
same-build compatibility rule.

There are at most 1,024 joints and 2,048 bodies. Frame offsets and slider limits
are bounded to ±1,000 meters; motor speed to ±1,000 units/second; stiffness and
damping to 100,000; and force/torque to 1,000,000. At least one of stiffness or
damping must be positive. Position targets with positive stiffness must lie
inside configured limits. These admission bounds do not guarantee that arbitrary
mass ratios or overlapping mechanisms are numerically well-conditioned.

## Example and verification

`examples/physics-joints.scene.json` demonstrates all four connections. Run its
scenario with the public interface:

```sh
target/debug/engine scenario --project . --request examples/physics-joints.scenario.json
```

Check `result.passed`. Open Studio with
`?scene=examples/physics-joints.scene.json` to inspect and play the mechanism lab.

```sh
cargo test -p engine_physics --locked
cargo build -p engine_cli --locked
./scripts/build-web.sh
node scripts/check-physics-conformance.mjs
```

The conformance script compares complete native/Wasm state and backend checkpoints,
then continues native checkpoints and saved games in Wasm. Physical browser
rendering remains a separate check: `node scripts/check-physics-joints-browser.mjs
--output NEW_DIRECTORY` exercises both backends. The [acceptance record](physics-joints-acceptance.json)
retains test scope, exact replay, the numerical negative control and reviewed browser
captures. This is impulse-joint support; multibody
articulations, automatic breakage, ropes, suspension and vehicle controllers remain
outside this contract.
