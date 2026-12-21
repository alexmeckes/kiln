# Damped motion

`engine_core::damping` provides serializable `DampedScalar`, `DampedVector3`,
`DampedAngle` and `DampedRotation` values, with `DampingSettings` or
`AngularDampingSettings`. Games can use them for follower intent, camera lag,
recoil recovery or UI values. They do not install a system, acquire transform
ownership or write physics. Store the state in a registered component/resource
when its continuation must survive a save. Call the value's `validate()` from
your component/resource validator; deserialization alone does not enforce bounds.

```rust
use engine_core::damping::{DampedVector3, DampingSettings};

let settings = DampingSettings { response_seconds: 0.5, max_speed: 12.0 };
let mut motion = DampedVector3::at([0.0, 0.0, 0.0])?;
motion = motion.step([4.0, 0.0, 0.0], ctx.dt, settings)?;
// Consume motion.value through the subsystem that owns the destination.
```

## Response and bounds

The first version is critically damped: each sample uses the closed-form solution
for a target held constant over that sample. `response_seconds` defines natural
frequency `omega = 2 / response_seconds`; it is not a deadline. Velocity survives
retargeting, so a reversing target can initially move away from the follower's
current velocity. Existing momentum can carry a value past the target. There is
no underdamped oscillation mode. Angular motion uses the separate contracts below.

The analytic displacement magnitude is capped to `max_speed * dt`; outgoing
velocity magnitude is capped separately to `max_speed`. Vector limits apply to
the complete vector rather than each axis. Caps change the analytic trajectory
when active. Final values are rounded to f32; very small motion at large
coordinates can round away. This is kinematic smoothing, not a force simulation.

- Response: 0.001–60 seconds; speed: 0.001–100,000 units/second.
- State values, target coordinates and velocity components: finite, ±100,000.
- Explicit `dt`: finite, 0–1 second. Zero time validates but preserves state.
- Invalid inputs or an out-of-bounds result return an error without changing the
  input. `step` returns a candidate; assign only after success.

The shared implementation uses pinned `libm` with f64 intermediate arithmetic.
The mathematical reference is the [critically damped closed-form derivation](https://www.ryanjuckett.com/damped-springs/).
Exact native/Wasm continuation is checked by the fixture; equivalence across
arbitrary time subdivisions is approximate because outputs use f32 and caps may
activate at different samples.

## Damped transform following

Opt in through `engine.transform_constraint@1`:

```json
{
  "target": "ba8a0000-0000-4000-8000-000000000001",
  "weight": 1.0,
  "position": {
    "offset": [0, 1, 2],
    "damping": { "response_seconds": 0.5, "max_speed": 12.0 }
  }
}
```

Discover the component for its bounds and runtime state contract. Persist authored
changes through the usual guarded operations. Damping requires weight one to
avoid mixing a per-tick blend with velocity integration. Rotation retains its
existing aim/copy behavior unless `rotation.damping` is also supplied. Omitting damping preserves legacy weighted
position copying. All [transform authority and frame bounds](transform-constraints.md#ownership-and-ordering)
still apply, including physical descendants and competing writers. The target
plus offset must fit the damping coordinate bounds.

The adapter advances on positive gameplay ticks and stores **world-space**
input/output velocity and sample duration alongside the captured transform frames.
Owner/parent movement contributes the current world position; velocity is not
rotated or rescaled by a parent change. The cap bounds the constraint's own world
correction, not motion supplied by a parent or trusted callback.

Global pause and inherited inactivity retain momentum without sampling. Source
edits and target destruction/recreation latch the existing statuses and retain
historical samples. They do not silently rebind or clear velocity.

Call `reset_transform_constraint(world, owner_id)` before the solver after an
owner teleport when momentum should be discarded, or to adopt changed settings or
a new target incarnation. Reset captures the current pose and clears velocity;
it never moves the owner. Target teleports normally retarget with existing
momentum; reset explicitly when that is unwanted. Initialization also starts at
zero velocity.

Restore replays only saved frames, settings, duration and input velocity, checking
both the output transform and velocity. It neither samples current targets nor
rewrites later zero-time edits. Missing damping records, forged outputs and
non-fixed-tick durations reject. Complete graph staging includes momentum, so a
later failing constraint cannot publish earlier velocity changes.

## Angular motion

Use `DampedAngle` for a wrapped 2D heading and `DampedRotation` for a normalized
XYZW quaternion. `AngularDampingSettings` uses `response_seconds` (0.001–60) and
`max_angular_speed` (0.001–100,000 **radians/second**). Sample duration is 0–1 second;
zero time validates everything and returns the original state exactly. Like the
linear primitive, these values install no systems and acquire no ownership.

```rust
use engine_core::damping::{AngularDampingSettings, DampedRotation};

let settings = AngularDampingSettings {
    response_seconds: 0.25,
    max_angular_speed: 4.0,
};
let mut turn = DampedRotation::at(current_world_rotation)?;
turn = turn.step(target_world_rotation, ctx.dt, settings)?;
// Consume turn.rotation through the subsystem that owns rotation.
```

`DampedAngle::at(radians)` wraps a finite bounded angle and clears velocity.
Saved `angle` is in `(-PI, PI]`; the interval and period use `f32::PI`, and an
exact half-turn chooses positive PI. Targets and reset inputs may contain
multiple turns within ±100,000 radians; whole turns are not retained. The
shortest wrapped error drives the same scalar response. Existing angular momentum
can continue away from a reversing target or carry past it.

`DampedRotation` stores `rotation` and **world-space** `angular_velocity` as an
axis vector in radians/second, not Euler rates. Inputs must be finite unit
quaternions (squared-length tolerance 0.0001); reset and positive-time results
normalize them. The solver takes the shortest world rotation error
`target * inverse(current)`, damps that rotation vector for one sample, then
left-multiplies the resulting turn. Saved velocity stays in world coordinates,
including through parent changes. It does not rotate with the owner or parent.

Equivalent `q` and `-q` inputs produce identical positive-time results. Canonical
quaternions choose positive W; at exactly W=0, the first nonzero X/Y/Z component
is positive. This defines the axis at the ambiguous 180° boundary. Quaternion
components may flip sign across that boundary while the represented orientation
remains continuous. Near 180°, the shortest target direction can change sides;
there is no history-based choice of a longer route.

The quaternion update is a **per-sample rotation-vector approximation** using the
critical response. It agrees with scalar damping for a fixed axis, but it is not
an exact finite-time solution for general changing-axis rotation, nor invariant
under time subdivision. Caps bound sampled turn magnitude / dt and outgoing
angular-velocity magnitude separately. Very large caps/durations may permit
multiple turns in one sample; the quaternion retains orientation, not turn count.
Velocity components remain finite within ±100,000. No physical torque, inertia
tensor, angular limits or automatic teleport detection is implied.

### Angular transform constraints

Both aim and copy accept optional `rotation.damping`:

```json
{
  "target": "ba8a0000-0000-4000-8000-000000000001",
  "rotation": {
    "kind": "copy",
    "offset": [0, 0, 0, 1],
    "damping": { "response_seconds": 0.25, "max_angular_speed": 4.0 }
  }
}
```

This requires weight one and the existing rotation-authority rules, including a
uniformly scaled composed parent. Aim computes its desired direction after any
position update, then damps toward that orientation. Coincident targets and
collinear aim/up frames keep both orientation and angular momentum; a valid
later sample resumes from that retained momentum.

`angular_damping` in the runtime state captures fixed sample duration and world
input/output velocities, independently of positional `damping`. Pause/inactivity,
source-change latches and target destruction/recreation retain both. Explicit
`reset_transform_constraint` clears both velocities without moving or rotating
the owner. Restore validates captured pose and momentum without reading current
targets. Complete graph staging includes angular state; a later failed constraint
cannot publish an earlier angular update. Omitted settings preserve legacy
weighted rotation copying/aiming.

## Verification

The [recorded acceptance](../evidence/damping-acceptance.json) identifies the tested build,
coverage and retained evidence for linear motion. The [angular acceptance](../evidence/angular-damping-acceptance.json)
records angle/quaternion and constraint checks; neither establishes later builds.

```sh
CARGO_BUILD_JOBS=2 cargo test -p engine_core --test damping --test angular_damping --locked
CARGO_BUILD_JOBS=2 cargo test -p engine_features --test it --locked -- transform_constraints::
node crates/engine_features/examples/verify_transform_constraints.mjs NEW_DIRECTORY
```

The extended existing fixture checks a closed-form scalar oracle, vector caps,
moving/reversing targets, parent conversion, pause/inactivity, teleport/reset,
source changes, deletion/recreation and repeated JSON save continuation. The
native/Wasm helper compares all primitive samples and complete runtime states.
Angular checks cover ±180° crossings, sign-equivalent quaternions, fixed-axis
oracles, changing-axis saved continuation, reversal, degenerate aim and reset.
Both physics crates' `transform_constraints` tests additionally check damped
followers against the completed solver in both plugin installation orders.
After matching CLI/Wasm builds, run
`node scripts/check-transform-constraints-browser.mjs --output NEW_DIRECTORY`
for real WebGPU/WebGL drawing and complete save continuation with a visible damped
follower. It creates no game or private Cargo cache. Use fresh evidence paths and
keep at least 12 GiB free; see the [script guide](../../scripts/README.md).
