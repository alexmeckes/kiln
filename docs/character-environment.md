# Character contacts, foot normals and balance

Install `PhysicsCharacterEnvironmentPlugin` after `PhysicsPlugin` and
`FeaturesPlugin`. The bundled single-scene and world-session runtimes install it
when 3D physics is available. Custom application factories must opt in explicitly.
Types are part of `PhysicsTypesPlugin`, so discovery and scene validation do not
run queries or gameplay. Author through guarded scene operations.

## Automatic foot probes

Add `engine.ground_probe@1` to an existing `TwoBoneIk` + `FootPlant` modifier.
On that same entity, add a `JointConstraint` whose `rig` and `joint` identify the
IK rig and tip, with `kind:{"kind":"align_normal","normal":[0,1,0],"axis":[0,1,0]}`.
The joint-local unit `axis` is the sole's upward axis. Normal alignment applies the
shortest tilt after positional IK, preserving the animated heading. Constraint
weight remains authored. The probe owns its normal/enabled fields and the foot
plant's tracking/contact fields.

Example probe:

```json
{
  "body": "78000000-0000-4000-8000-000000000001",
  "offset": [0.15, 0, 0],
  "above": 0.5,
  "below": 0.5,
  "snap_distance": 0.2,
  "max_slope_radians": 0.8,
  "sole_height": 0.02,
  "max_anchor_drift": 0.2,
  "memberships": 4294967295,
  "filter": 4294967295,
  "generation": 0,
  "enabled": true
}
```

`body` is a 3D capsule with `CharacterController`. Offsets are meters in
its rigid local frame measured from its bottom, without multiplying by capsule scale.
The downward ray starts `above` that point and reaches `below` it. It excludes the
body and sensors and uses explicit collision masks. A nearest hit must have a
valid normal, an acceptable slope and vertical distance within `snap_distance`.
An invalid nearer hit is not skipped to plant through a wall or steep surface.
Probes use the capsule's composed +Y axis, including an explicit arbitrary-gravity `CharacterFrame`. There is no gait/anatomy inference. Game policy sets `enabled` for each planting phase before
`physics.grounding`, and changes `generation` to force reacquisition.

The system samples **completed prior-tick geometry**, before animation and
root-motion extraction. There is one fixed tick of contact latency. It retains
accepted points/normals in the collider's rigid local frame, including colliders
with nonuniform shape dimensions. A retained anchor follows a translating or
rotating surface while within `max_anchor_drift` of the new ray hit; otherwise it
reacquires. Changing any probe configuration also reacquires. This does not carry
the capsule; physical character platforms own that behavior.

The probe sets `FootPlant.tracking:true`: accept the producer's resolved world
anchor each sample without resetting blend progress. Do not combine this with
`FootPlantSurface`, which is a separate explicit-transform anchor owner. Null
contact still releases using the authored blend ticks. Paused rigs preserve their
sampled pose even while new probe controls are pending. Normal alignment disables
when contact is absent; positional release may continue fading. An ordinary
standalone `align_normal` constraint is also available without physics.

Bounds: 64 probes per scene; offsets ±10m; above 0.001..10m, below 0..10m;
snap distance 0..below; slope 0..1.5 radians; sole height 0..1m; anchor drift 0..2m.
Existing IK rig/hierarchy admission and physical query capacities still apply.

## Bounded physical balance

Add `engine.character_balance@1` to a capsule with `CharacterController`,
`CharacterMotor` and `CharacterMotion`:

```json
{
  "probes": ["79000000-0000-4000-8000-000000000007"],
  "desired_velocity": [0, 0],
  "center_offset": [0, 0, 0],
  "gain": 10,
  "max_correction_speed": 0.3,
  "enabled": true
}
```

The controller projects the body center plus its explicit yaw-frame center offset
onto the convex hull of accepted probe contacts in world XZ. A point or segment is
a valid degenerate support hull. It applies a proportional correction capped by
`max_correction_speed`, combines that with world-XZ game `desired_velocity`, and
caps the **combined** request to `CharacterController.max_speed`. This submits one
`CharacterMotionRequest` before physics; only the capsule solver moves the body.
A wall can block correction. No support means zero correction and continued game
input. Disabling balance correction also retains game input. Jump/gravity stay
with the character motor.

This adapter is kinematic support correction. Separate [ragdoll balance](physical-characters.md#contact-driven-ragdoll-balance) uses physical COM and bounded force/torque assistance. Neither infers anatomy or pelvis IK. It exclusively owns
planar displacement: navigation and root-motion bindings on the same capsule are
rejected, and nonzero legacy motor velocity is rejected by displacement mode.
Game controls must run before `physics.balance`; do not also submit motion.

Bounds: 16 controllers per scene, 1..8 distinct probes belonging to that capsule;
gain 0..60/sec, correction speed 0..10m/s, center offset ±10m, desired velocity
components ±100m/s. The ordinary controller speed bound still applies.

## Observations, saves and zero-time edits

`GroundProbeState` retains the sampled definition, body and collider frames, ray
hit, prior/local anchor and resolved contact/normal. `CharacterBalanceState`
retains input contacts, support hull, projected center, correction cap, combined
speed cap and the complete physical request/receipt. Actual motion includes
collision, gravity and platform carry; it cannot be attributed uniquely to the
balance correction. Samples are read-only observations, not future requests.

Restore recomputes contact and balance reductions, reconstructs IK and foot
orientation from their saved inputs, and checks the consumed motion receipt.
These checks establish consistency, not authenticity of a rewritten history.
Pending numeric controls are legal. Zero-delta reconciliation refreshes probes
against admitted geometry without stepping physics or advancing animation;
retained animation samples stay historical until sampled again. Dormancy rebases
the registered absolute clocks. Do not resample a root-motion rig after its
physics receipt: that would replace already-consumed intent.

## Verification

```sh
cargo test -p engine_physics --test it --locked -- character_environment:: root_motion_character:: character_motion::
cargo test -p engine_physics --lib --locked
cargo test -p engine_features --test it --locked -- animation_modifiers:: advanced_animation:: ik:: dormancy::
node scripts/check-character-environment.mjs test-results/NEW-CONTACT-PROOF
```

The SDK-only fixture covers sloped foot orientation, moving physical supports,
release/filter/pause controls, capped and blocked balance, missing support and
saved continuation. The proof compares full native/release-Wasm snapshots and
solver checkpoints exactly. Rust tests additionally check ownership, malformed
bindings, re-signed corruption, zero-time edits and root-motion ordering. It does
not claim visual quality or dynamic ragdoll balance. It reuses the SDK cache,
requires 12 GiB free and writes evidence to a fresh directory.
