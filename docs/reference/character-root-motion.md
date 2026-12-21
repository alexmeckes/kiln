# Collision-aware animation locomotion

`PhysicsRootMotionPlugin` connects graph root motion to the existing upright 3D
capsule controller. Install `FeaturesPlugin` and `PhysicsPlugin` first, then the
bridge. Game code chooses animation parameters and jump button policy. The engine
extracts a fresh animation sample, submits one planar displacement request, and
sweeps the capsule through ordinary physics. Only physics writes the body pose.

## Authoring and coordinate frames

Put `engine.character_root_motion@1` on a character body, alongside its controller,
motor, rigid body, collider and transform:

```json
{
  "engine.character_motion@1": {},
  "engine.character_root_motion@1": {
    "rig": "88000000-0000-4000-8000-000000000100"
  }
}
```

The referenced rig must have a standalone blend graph or unified animation
controller, and `engine.root_motion@1` with
`axes: [true, false, true]`. Yaw extraction is optional. The existing graph and
[root-motion contracts](root-motion.md) still apply. The rig must be a separate,
nonphysical descendant of this body, with no intervening physical body. A rig
cannot drive two characters. Its origin must align **exactly** with the body's
X/Z pivot in body-local coordinates; a vertical feet offset is allowed. Otherwise
the visual root would orbit a different pivot when the capsule turns.

Capsule dimensions come from the body's scale; visual proportions and animation
stride come from the rig's **composed** frame. For a body scaled `[0.8,1.8,0.8]`, a
direct-child rig scaled `[1.25, 1/1.8, 1.25]` cancels those collider dimensions.
Author the resulting numeric values in JSON. All local ancestry scales must be
positive. The rig's composed frame must be uniform, without shear, and upright
in world Y. Matrix entries are finite and bounded to ±100,000; uniformity and
orthogonality use relative `1e-5`, and squared upright-vector error is at most
`1e-8`. These are frame admission limits, not replay comparison tolerances.

Each request transforms the extracted delta through the exact **pre-turn** rig
matrix, then projects onto world X/Z. The planar projection is explicit: tiny Y
roundoff allowed by upright admission does not become authored vertical travel.
Controller gravity, ground snap, steps and jump own vertical movement. The
capsule applies the accepted world-Y turn after its translation sweep. Upright
capsules have yaw-invariant collision geometry; this is not rotational sweeping
for arbitrary shapes.

For a unified controller, the selected destination graph supplies root intent
even during a visual crossfade. The outgoing frozen pose never becomes travel.
Explicit clock synchronization integrates the crossed clip intervals; phase
handoff itself does not create displacement. The same physics receipt and
pre-turn-frame checks apply to both playback authorities.

## Movement authority and scheduling

The order is game parameters → `features.animation_blend` →
`physics.root_motion` → `physics.step` → `physics.root_motion.complete` →
camera/UI. Game observations may run after `physics.step`, alongside the
completion phase. Completion checks that physics consumed the same fresh request
and orders follow cameras after the resolved body. A bound rig
follows its body through the hierarchy. Do not additionally apply root motion to
the rig transform or write the body's transform as a movement shortcut. Game
systems must not resample the bound graph after the bridge has consumed its sample.
Systems that read the resolved pose or receipts should explicitly run after
`physics.step`; schedule follow cameras and bound readouts after those updates.

The underlying `engine.character_motion@1` is also useful without animation.
Presence selects displacement authority. Use `submit_character_motion` with a
`CharacterMotionRequest { tick, displacement, delta_yaw }` before `physics.step`.
The helper checks the current tick, rejects an occupied request slot or a request
after that tick was consumed, and rejects nonzero `CharacterMotor.desired_velocity`.
It never moves the body. Requests have world-metre displacement with Y exactly
zero, components within ±2 m, planar magnitude bounded by `max_speed / 60`, and
yaw within ±one complete turn. The speed admission allows eight f32 epsilons of
relative arithmetic roundoff; zero maximum admits exactly zero motion. Overspeed
is rejected rather than silently clamped.

Physics clears each request after consumption. An empty request slot means zero
authored travel and turn, while gravity/jump continue. It never resumes stale
velocity input. Blocked travel is not carried into a later tick. Characters
without this component retain their existing velocity-mode arithmetic and wire
shape. Existing character, collision-filter and sensor limits remain unchanged.

## Observations and saves

`CharacterMotion.receipt` records the sampled tick, requested displacement, actual
end-minus-start world displacement, start/end position and rotation, accepted yaw,
and signed X/Z residual. Actual displacement includes gravity, steps, support
motion and depenetration. The `blocked` flag means progress along the requested
direction fell short by more than `1e-5` world metres. It is not a contact detector
or proof of a particular obstruction; a signed residual can also be negative.

A receipt names the character's last completed physical step, which can predate the
latest global tick while its entity is inactive. Both the typed component and
physics-owned receipt retain that exact history until the body steps again. An
explicit physics suspension marker distinguishes this from stale active history.
Restore rejects stale active or future-dated receipts and requires exact physics/endpoint agreement;
reactivation does not reuse an old request. This is the displacement receipt
contract, not a guarantee that every animation consumer supports inactivity.

`engine.character_root_motion_state@1` records the rig UUID, admission tick and last animation
sample, including local delta and the historical pre-turn rig matrix. Restore
validates the current binding/hierarchy, compares the source output and sample
tick, recomputes the world request through that stored matrix, and compares it
exactly with the physics-owned receipt. Physics separately validates its cached
receipt, endpoint and backend state. No collision sweep is rerun during restore,
and the historical matrix never drives a future tick. This establishes internal
consistency, not cryptographic authenticity of history.

Before the first fixed tick, the bridge's sample is null. It submits fresh zero
requests during animation pause and discontinuities too. Bindings added at runtime
must reach the bridge update before checkpointing; removing a binding also requires
removing its runtime state. Stale or conflicting authority is an error, not a
fallback. As with other trusted engine plugins, returned system errors quarantine
the runtime; they do not roll arbitrary prior system writes back.

## Verification and boundaries

The [acceptance record](../evidence/collision-locomotion-acceptance.json) binds these checks to
the tested source, published build and authored scene revisions.

The [Engine Lab](../../examples/engine-lab/README.md) has an animation-driven course
with a wall, a stair lane and a drop. Its readout compares requested and actual
motion. The reusable physical request and bridge fixtures cover invalid input,
wall sliding, turning, state corruption, and exact native/Wasm save continuation.

```sh
cargo test -p engine_physics --test it --locked -- character_motion:: root_motion_character::
node crates/engine_physics/examples/verify_character_motion.mjs
node crates/engine_physics/examples/verify_root_motion_character.mjs
node scripts/check-engine-lab.mjs
```

This is planar animation-driven capsule locomotion. It adds no authored vertical
root displacement, arbitrary-shape rotation sweep, automatic animation phase
synchronization, motion warping, post-movement IK pass or foot planting. A gait can
continue playing while a wall blocks travel; games can use the receipt to choose
their next animation parameters. The procedural lab actor is diagnostic art.

The admission tick distinguishes an unstepped bridge from missing history at a
nonzero campaign clock. Dormant world restoration shifts it with the sample and
physics receipt timestamps; it never manufactures a movement receipt.

See [advanced animation](advanced-animation.md) for bounded motion warping, shared-body IK and explicit moving-surface foot anchors. Custom root-motion consumers use `resolved_root_motion_intent` after `features.motion_warp`; raw extraction remains in `RootMotionState`.
