# Damped motion

`engine_core::damping` provides serializable `DampedScalar`, `DampedVector3` and
`DampingSettings` values. Games can use them for follower intent, camera lag,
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
no underdamped oscillation mode or quaternion/angle solver.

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
avoid mixing a per-tick blend with velocity integration; rotation, if selected,
retains the existing aim/copy behavior. Omitting damping preserves legacy weighted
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

## Verification

The [recorded acceptance](damping-acceptance.json) identifies the tested build,
coverage and retained evidence; it does not establish later builds.

```sh
CARGO_BUILD_JOBS=2 cargo test -p engine_core --test damping --locked
CARGO_BUILD_JOBS=2 cargo test -p engine_features --test transform_constraints --locked
node crates/engine_features/examples/verify_transform_constraints.mjs NEW_DIRECTORY
```

The extended existing fixture checks a closed-form scalar oracle, vector caps,
moving/reversing targets, parent conversion, pause/inactivity, teleport/reset,
source changes, deletion/recreation and repeated JSON save continuation. The
native/Wasm helper compares all primitive samples and complete runtime states.
Both physics crates' `transform_constraints` tests additionally check damped
followers against the completed solver in both plugin installation orders.
After matching CLI/Wasm builds, run
`node scripts/check-transform-constraints-browser.mjs --output NEW_DIRECTORY`
for real WebGPU/WebGL drawing and complete save continuation with a visible damped
follower. It creates no game or private Cargo cache. Use fresh evidence paths and
keep at least 12 GiB free; see the [script guide](../scripts/README.md).
