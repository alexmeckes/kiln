# Motion warping, shared-body IK and surface feet

These opt-in `FeaturesPlugin` components extend the existing animation sampling
and checkpoint contracts. They are generic engine capabilities with explicit
budgets. Author through guarded scene operations; discover their exact registered
contracts with `engine discover`. The engine-only fixture is
`crates/engine_physics/examples/advanced_animation.rs`.

## Motion warping

Add `engine.motion_warp@1` to a graph/controller rig with planar `RootMotion`
(axes `[true,false,true]`). Its external target UUID supplies a world position and
Y heading. Both composed frames must be positive uniform, affine and world-Y-up.
The component contains:

```json
{
  "target":"89000000-0000-4000-8000-000000000021",
  "generation":0,
  "duration_ticks":40,
  "expected_translation":[2,0,0],
  "expected_yaw":0,
  "max_translation_correction":0.04,
  "max_yaw_correction":0.02,
  "enabled":true
}
```

Provide the expected **total unwarped travel** for the complete window, in its
initial rig frame, and expected total yaw in radians. Each advancing sample
predicts remaining unwarped travel and spreads endpoint error over the remaining
ticks. Correction is bounded independently to 0..100 world units/tick and 0..π
radians/tick. Turn correction requires yaw extraction. The complete intent must
also fit the character motor's speed/displacement bounds. Invalid oversized
requests fail normally; caps do not bypass the motor contract.

At most 16 warp rigs are admitted per scene. The window lasts 1..3600 advancing samples. Paused/explicitly resampled root output
never advances it or invents travel. On completion, raw root intent resumes. Change
`generation` to restart or change configuration, including `enabled:false` to
cancel correction. Target transforms may move without restarting. The generation
is not required to be monotonic, but must differ from the last sampled generation.

`features.motion_warp` runs after animation. `RootMotionState` remains the raw
extractor output. `resolved_root_motion_intent`, the parent/world conversion
helpers, the nonphysical parent-transform proposal and `PhysicsRootMotionPlugin`
use the corrected intent. Custom movement consumers must run after
`features.motion_warp` and consume once per fixed tick. Only the physical motor
moves a bound capsule. A wall may prevent arrival; there is no teleport or stored
blocked-motion debt. `MotionWarpState` reports the sampled pre-movement endpoint
error, applied correction, cap flag, window progress and resolved local intent.

State retains raw source, pre-movement rig/target frames and prior progress.
Restore replays the reduction exactly and the physics bridge compares corrected
intent with its motor receipt. Dormancy rebases producer ticks and freezes window
progress. These checks establish internal consistency, not historical authenticity.
No automatic clip-event windows, obstacle planning, vertical warp or full XYZ
orientation correction are included.

## Shared-body IK

`engine.full_body_ik@1` goes on one modifier entity per rig. Set `rig`, a direct-child
`root_joint`, `iterations` (1..16), `max_root_offset` (0..10 rig units), `enabled`,
and 1..8 ordered effectors. Each effector specifies a direct root-to-tip `chain`
of 2..16 joint UUIDs, an external target transform UUID and a `weight` in 0..1.
There are at most eight such rigs per scene. Tips must be distinct; shared torso
and root joints are allowed. All chain bones have nonzero rest length and positive
uniform transforms.

The fixed-budget CCD solve starts from fresh base animation, visits effectors in
authored order and rotates each chain from its distal joint to its root. An
optional bounded root-joint offset distributes the shared residual. It never moves
the rig owner or a physical body and does not stretch bones. Competing/unreachable
constraints may remain unsatisfied; `FullBodyIkState` exposes each final tip,
residual error and root offset. This is a positional multi-effector solver, with
no physical balance, anatomy inference or automatic contacts.

A rig cannot combine this solver with `TwoBoneIk`/foot planting. Subsequent
orientation constraints may rotate tips, but cannot rotate ancestors of any
positional effector. Paused rigs retain their sampled targets and pose. Use
`sample_pose_modifiers(world, rig)` for an explicit sample without advancing
animation. Binding changes require a new sample; numeric controls and external
target edits may remain pending. Saved samples replay from reconstructed base
animation and compare every solved pose and output exactly.

## Feet attached to moving surfaces

On a `FootPlant`/`TwoBoneIk` modifier, add:

```json
{"engine.foot_plant_surface@1":{"surface":"79000000-0000-4000-8000-000000000024"}}
```

The surface is an explicit external nonanimated Transform hierarchy with positive
uniform scale. Initial world contact is captured in surface-local coordinates.
Each subsequent pose sample transforms the same local anchor by the current
surface frame. Translating and rotating surfaces are supported; surface switches
reacquire. Existing release/fade/generation controls still apply, and paused poses
retain their saved surface sample. Saves retain the sampled surface frame and
local anchor so restoration does not read a later live transform.

A physics integration must supply contact and update the surface before animation
samples it. The optional [character environment adapter](character-environment.md)
provides automatic probes, normal alignment and bounded capsule balance through
a separate collider-local anchor contract. This does not add automatic ground queries, normal alignment or
balance, nor does it carry the character's physical body.

## Verification

```sh
cargo test -p engine_features --test advanced_animation --test ik --test animation_modifiers --test root_motion --test dormancy --locked
cargo test -p engine_physics --test motion_warp --test root_motion_character --locked
node scripts/check-advanced-animation.mjs test-results/NEW-ANIMATION-PROOF
```

The proof uses the existing SDK native-dev/release-Wasm caches, requires 12 GiB
free, and writes raw outputs, a small Wasm binding package and `report.json` into a
fresh output directory. It compares complete snapshots/checkpoints and continued
saves for body rigs/graphs, moving surfaces, paused targets, capped/blocked warp
and physical receipts. This is simulation evidence, not visual-quality evidence.
