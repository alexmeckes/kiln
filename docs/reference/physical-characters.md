# Physical characters and vehicles

These are reusable physics adapters. Game code chooses when a character falls,
when recovery is requested and what driver input to submit. They use the
same Rapier world, stable entity identities and complete solver checkpoints as
ordinary [bodies and joints](physics-joints.md).

## Ragdoll authoring

Install `PhysicsRagdollPlugin` after `PhysicsPlugin` and `FeaturesPlugin`. Bundled
runtime/catalog factories include it. Put `engine.ragdoll@1` on a standalone
`engine.rig@1` owner:

```json
{
  "bones": [
    { "joint": "<hip joint UUID>", "body": "<hip body UUID>" },
    {
      "joint": "<head joint UUID>",
      "body": "<head body UUID>",
      "offset": { "translation": [0, 0.1, 0], "rotation": [0, 0, 0, 1] }
    }
  ],
  "constraints": ["<spherical physics joint UUID>"]
}
```

The binding covers every rig joint exactly once, at most 32 bones per rig and
16 ragdolls per world. Each skeletal joint has a direct mapped-joint or rig parent,
unit rest/composed scale, and no scale animation tracks. Bodies are distinct,
solid, top-level dynamic/kinematic entities with ordinary authored colliders.
They must not be vehicles, platforms or character motors. Collider scale does not
scale the binding offset: `body_world_pose = joint_world_pose * offset` in metres.
Use separate body entities; nested physical skeletons are rejected.

The explicit physics constraints form a connected closed group. No outside
constraint may touch a ragdoll body, no body is shared between ragdolls, and owned
constraints cannot use break thresholds. Up to 64 constraints per rig are allowed.
Author bodies as kinematic and constraints disabled for the initial animated mode.
Disabled joints may connect kinematic bodies; enabled joints still require a
dynamic endpoint. The adapter owns both body kind and constraint enabled flags.

This bounded adapter supports standalone named rig clips. Blend graphs,
controllers, root-motion extraction, IK/pose constraints and physical rig ancestors
are rejected. It does not silently weaken their independent pose replay contracts.
Read-only bone-segment collider fitting and explicit orientation-based recovery are described below. Anatomical constraint limits are not inferred.

## Handoffs and recovery

Game systems call `request_ragdoll(world, rig_id, request)` before
`physics.ragdoll.controls`. `RagdollRequest::Physical` pauses timeline playback,
changes the mapped bodies to dynamic, enables their constraints and starts from
the last visible pose. Linear body velocity is retained; authority changes reset
angular velocity under the ordinary physics contract. Repeating physical mode
preserves the existing solver state.

`RagdollRequest::Recover { clip, fade_ticks }` requires an existing clip and a
0–3600 tick blend. It captures the fallen local joint pose, restarts that clip and
returns the bodies to kinematic animation following. The animation system performs
the crossfade. Manual recovery uses the supplied clip; optional automatic recovery below selects among authored orientation cases. Game policy owns explicit rig-root relocation and capsule position.
The authored rig root remains the recovery destination.

Only one pending handoff is allowed. Requests and interrupted recovery blends
survive saves. Controls run before rig sampling, animated body following runs
before `physics.step`, and physical skeleton projection runs after the solver and
before camera, particles and trails. All target world poses are computed before
local conversion, so parent/child UUID order cannot affect the result. Rendering
only reads the resulting transforms and skin palette.

`engine.ragdoll_state@1` records source bindings, mode, pending request, complete
local joint poses and the completed world tick. Restore checks pose/clock/source,
body/constraint authority and physical joint-to-body agreement. Original authored
references remain distinct from runtime solver handles. Source binding changes
require reconstructing the closed group; they are not silently repinned. Zero-time
world reconciliation does not advance recovery or physics.

## Suspension vehicles

Add `engine.vehicle@1` to a solid dynamic chassis with a collider and transform.
The body cannot also be a character motor. `Vehicle` contains 2–8 `VehicleWheel`
entries, `engine_force`, `brake_force`, `max_steer` and optional collision `groups`.
At most 32 vehicles are admitted. The Rust fixture
[`physical_characters.rs`](../../crates/engine_physics/examples/support/physical_characters.rs)
is a complete four-wheel source example.

A wheel defines its body-local `connection` (±100 m), `radius` and
`suspension_length` (0.01–10 m), `spring` (0–1e6 N/m), `damping` (0–1e5 N s/m),
`max_suspension_force` (0–1e6 N), `friction` (0–10), and `driven`/`steering` flags.
Connections use rigid-body metres independently of collider scale. Chassis +Y is
up and +Z is forward. `max_steer` is 0–1.4 radians; drive/brake forces are 0–100000 N
per wheel. Ray contact remains the default; opt-in swept tire volumes are described below.

`engine.vehicle_control@1` holds `throttle`/`steering` in −1..1 and `brake` in 0..1.
Game code writes held intent before `physics.step`; omission means neutral input.
After body reconciliation, each wheel casts a downward ray, excluding its chassis
and sensors and applying the configured masks. Equal-distance ties use entity
UUIDs. Contacts whose normal points away from chassis up are ignored.

Compression and relative contact velocity resolve a clamped spring/damper force.
Steered longitudinal drive/brake and lateral slip cancellation share a friction
circle capped by suspension force. Impulses act at the contact, with an equal
opposite impulse on dynamic ground. Sequential wheel order is authored order.
Airborne wheels cannot apply traction. The real solver advances chassis translation,
rotation, collisions and contacts; there is no separate vehicle position simulation.

`engine.vehicle_state@1` reports ordered wheel hits, point/normal, suspension
length/force, traction impulse, steering and wrapped rotation, plus completed
chassis velocity and tick. Wheel hits are historical provenance, not live ownership
references. Receipts/angles/source and all solver state survive saves. A wheel
visual can use these observations; no browser-side steering simulation is needed.
Source edits require explicit controller reconstruction. Optional geared torque and
differentials are described below; tire deformation, aerodynamics and arbitrary
wheel-mesh collision remain unsupported.

## Verification

`cargo test -p engine_physics --test it --locked -- physical_characters:: joints::`
checks real falling/recovery, braking, airborne drive, reaction on dynamic ground,
filters, invalid authority and resigned checkpoint corruption. The engine-only
fixture also compares complete continuation with a pending request, physical fall
and mid-recovery blend in both plugin installation orders.

`node scripts/check-physical-characters.mjs NEW_OUTPUT` compares exact complete
native/release-Wasm snapshots and solver saves. It reuses SDK caches, requires
12 GiB free and creates no game. Match the native CLI and Web build after changing
these contracts. The public project-service test validates atomic closed-group
publication, idempotent retry and rejected partial/invalid edits.

Ragdoll admission initializes only its own standalone rig before physics bodies.
Grounding then samples completed physics before ordinary feature initialization.
This ordering avoids a features/ragdoll/physics/grounding startup or reconciliation
cycle; existing rig samples and surviving body velocities remain unchanged.

## Contact-driven ragdoll balance

`engine.ragdoll_balance@1` adds opt-in dynamic balance assistance on a ragdoll
rig. Choose a mapped `root` body, 1–8 mapped `supports`, desired world `rotation`
(whose +Y defines up), and desired group center-of-mass `height` above support.
`position_gain` and `velocity_damping` drive a COM target; `angular_gain` and
`angular_damping` drive the root orientation. `max_force` and `max_torque` cap
the total actuator, and `enabled` is explicit game control.

Only real completed solver contacts on the declared supports are admitted;
internal ragdoll contacts and normals below dot(up,normal)=0.5 are excluded.
At most 64 contact points form a support hull. The complete group's mass-weighted
COM is projected onto that hull, with contact-plane height plus authored height
as the target. Position/velocity correction includes gravity compensation.
Orientation uses shortest-arc quaternion error. Physics applies the capped
linear/angular impulses to the root before its ordinary solver step. Animated,
disabled and unsupported ragdolls receive zero actuation. Controls run before
`physics.step` and body authority remains with the ragdoll adapter.

This is an explicitly assisted external force/torque controller. It does not
infer muscles, distribute internal joint torques, guarantee standing, or choose
steps. Author support bones and gains for the rig's size and mass; full-body IK
and animation controllers remain separate exclusive pose owners. Height is
0.01–10m, position/velocity gains 0–100, angular gains 0–10000, force/torque caps
0–1e6. Saved `RagdollBalanceState` contains the exact sampled COM, masses,
velocities, support points and capped output; restore replays that reduction
without querying new contacts.

## Automatic recovery choice

Author `engine.ragdoll_recovery@1` with a mapped `body`, its local unit
`front_axis`, world unit `up`, existing `face_up_clip`, `face_down_clip` and
`side_clip`, `side_threshold` in 0–1 and `fade_ticks` in 0–3600. Queue
`RagdollRequest::RecoverAutomatic` while physical. The adapter dots the completed
body's front axis with up, selects face-up above the threshold, face-down below
its negative, and side otherwise. It then uses the existing captured-pose recovery
crossfade. The pending request and exact orientation/selection receipt survive
saves. Games still choose when to request recovery and where to relocate the rig;
there is no inferred ground alignment or root teleport.

## Read-only collider fitting

`engine character --project ROOT --request request.json` accepts:

```json
{
  "operation": "fit_ragdoll",
  "scene": "rig.scene.json",
  "rig": "<rig UUID>",
  "document_revision": "<observed revision>",
  "validation_catalog": "<observed catalog>",
  "options": {
    "total_mass": 70,
    "radius_ratio": 0.15,
    "minimum_radius": 0.03,
    "maximum_radius": 0.3,
    "terminal_radius": 0.08,
    "tails": {}
  }
}
```

The same operation is available through HTTP/MCP. It requires a current selected
application and never rebuilds, runs startup or writes a scene. It returns
complete entity-create/component-add operations, a preparation hash, original
publication guards and per-bone fitting reports. Publish those exact operations
through guarded `apply`. Existing ragdolls and colliding generated UUIDs are
rejected.

The fitter uses one connected direct tree of 1–32 unit-scale rest joints. A
single-child bone gets a capsule from the joint to its child's rest origin;
branches and leaves get spheres. Explicit `tails` override any bone with a local
segment endpoint. Segment lengths are 0.01–10m; radii 0.005–2m. Capsule offsets
align their local Y axis to the segment and preserve separate joint/body frames.
Stable derived UUIDs identify independent kinematic bodies. Parent joints are
free spherical constraints, disabled until physical mode. Total mass 0.1–100000kg
is allocated by fitted volume at uniform density; every body must meet ordinary
mass bounds. This is bone-segment fitting, not a weighted skinned-surface envelope
or anatomical joint-limit inference. Review radii, branches and limits before
publication.

`node scripts/check-character-expansion.mjs NEW_OUTPUT` verifies exact native/Wasm
receipts, fitting fragments and complete solver continuation for balance,
recovery, arbitrary gravity, foot probes and pushing. Public fitting checks cover
original guards, grouped publication, retries and rejected partial edits.

## Geared drivetrain and differential

`Vehicle.drivetrain` opts into lumped wheel angular dynamics. Set legacy
`engine_force` to0 and provide `forward_ratios` (1–8 positive values0.1..20),
`reverse_ratio` and `final_drive` (0.1..20), `peak_torque` (0..10000Nm),
`idle_rpm` (100..3000), `redline_rpm` (at least100 above idle, up to20000), and
`differential`. At least one wheel must be driven. Each wheel's `inertia` is
0.01..100kg m², default1; it controls angular response, not chassis mass.

Held `VehicleControl.gear` selects−1 reverse,0 neutral or1..N forward; default1.
`clutch` is engagement0..1, default1. With drivetrain enabled, throttle is0..1;
reverse comes from the selected gear. Game code owns shift timing and policy.
Without a drivetrain, nondefault gear/clutch is rejected rather than ignored.

Coupled engine RPM is average driven wheel angular speed times gear/final ratio,
clamped between idle and redline. An open clutch/neutral reports throttle-selected
free RPM; it is not a separate flywheel simulation. Torque tapers linearly to half
peak approaching redline and cuts at/above redline. Ratio, throttle and clutch
scale total torque, initially divided equally among driven wheels.

- `{ "kind": "open" }` leaves that equal torque allocation intact.
- `{ "kind": "limited_slip", "coupling":10, "max_torque":30 }` redistributes
  viscous torque toward slower wheels. Coupling and per-wheel raw correction cap
  are0..10000; subtracting the mean preserves zero net differential torque (the
  final correction can be up to twice the raw cap).
- `{ "kind": "locked" }` equalizes driven angular velocities after road reactions
  using their inertia-weighted momentum. It operates over the declared driven
  set, not inferred front/rear axles.

Wheel momentum integrates drive and brake torque at the fixed tick. Longitudinal
slip uses wheel surface speed versus actual contact-relative chassis speed and an
effective wheel/chassis mass, then shares the existing friction circle with lateral
traction. Ground reaction removes the corresponding wheel angular momentum.
Airborne wheels can spin but apply no chassis traction. Angular velocity is capped
at±2000rad/s. These are explicit query tires with lumped inertia, not independent
solver wheel bodies, flexible tires or an engine/transmission shaft simulation.

`VehicleState.drive` retains sampled controls, prior wheel speeds/angles, selected
ratio, engine RPM and wheel torque. Each wheel receipt adds `dynamics` with actual
angular velocity, longitudinal road impulse and brake impulse. Restore recomputes
the torque reduction and momentum/rotation update from these original observations;
it does not resample live contacts. Complete Rapier state remains authoritative.
Legacy vehicles omit these fields and retain their original transport behavior.

## Swept tire contact volumes

Each wheel may select `contact: { "kind":"sphere" }` or
`contact: { "kind":"cylinder", "width":0.4 }`. Cylinder width is0.01..10m;
radius remains the wheel radius. The cylinder's axle is chassis-local X after
steering; it uses actual convex cylinder geometry, not a wheel mesh or ray fan.
Sphere/cylinder centers sweep from the suspension connection down through the
suspension length. Their radius is already part of the shape; it is not subtracted
from the resulting travel a second time.

The shared bounded shape query supplies world witnesses, original collider normal,
initial overlap handling, collision masks, sensor/chassis exclusion and stable UUID
ties. Only upward support normals (dot with chassis up>0.1) create suspension
forces. This catches ledge/rail support missed by a center ray. It does not install
persistent wheel colliders or perform a separate lateral tire-body collision solve;
chassis collision still owns that authority. Wheel rotation is a saved visual/drive
observation and does not rotate the axis-symmetric query shape.

`cargo test -p engine_physics --test it --locked -- vehicle_expansion::
physical_characters::` checks gear/clutch/reverse, real split-grip differential behavior, swept
rail contacts, invalid admission, resigned state corruption and saved continuation.
`node scripts/check-vehicle-expansion.mjs NEW_OUTPUT` compares complete native/Wasm
solver checkpoints for gear changes and all three differential modes using the warm
SDK cache, without creating a game. Rebuild matching CLI/Wasm after changes.
