# Engine Lab

A separate Rust application exercising reusable 2D physics, character movement,
directional animation blending/root motion, retargeting/two-bone IK and 3D material/light plugins. Its game code maps
logical actions to engine controls, detects jump button edges and consumes root
motion. Its mechanisms course adds game-owned projectile/melee decisions over
engine shape queries and joint observations. The reusable algorithms remain in
engine plugins.

From the SDK root:

```sh
cargo build -p engine_cli --locked
target/debug/engine build --project examples/engine-lab --profile dev
target/debug/engine test --project examples/engine-lab
target/debug/engine serve --project examples/engine-lab --port 4181 --web web
```

Select scenes in Studio, then enter Play:

- **01 · 2D physics playground** — Arrow Left/Right push the gold capsule; Space
  applies upward thrust. Push stacked boxes into bouncing circles and a sensor.
  Camera, sprites and dedicated XY physics share ordinary authored transforms.
- **02 · Animation blend laboratory** — Hold W for walk, R for run, and Space
  to layer a wave on the right arm. E adds a chest lean over the current pose.
  Locomotion clips move the rig through extracted root translation while the hip
  stays in place locally. Inspect `engine.animation_blend_state@1` for leaf clocks
  and weights, and `engine.root_motion_state@1` for the current displacement.
- **Materials and local lights** — Independent color, normal, metallic/roughness
  and emissive maps; masked shadows, two transparent surfaces, a skinned GLB,
  and point/spot illumination. Studio's editor camera can inspect the gallery.
- **04 · Character and tile collision** — Arrow keys walk; pressing Space jumps.
  A swept capsule collides with a bounded tile grid and a dynamic obstacle. The
  visual tilemap and collision component use the same authored cell array. Inspect
  `engine.character_motor2d@1` for grounded state, support normal and actual velocity.

- **05 · Retargeting and two-bone IK** — The left skinned character plays the source
  clip. The right uses explicit retargeting onto longer bones and different rest
  rotations, then solves its arm toward the gold target. Arrows move the target in
  XY; Q/E move it in depth. Hold Space to see the underlying retargeted pose.
  The cyan marker sets elbow bend direction. Inspect `engine.two_bone_ik_state@1`
  for sampled targets, resolved wrist, residual error and unreachable-target clamp.
- **06 · Directional locomotion and turning** — W/A/S/D blend forward, backward
  and sideways travel; Q/E add turns. An explicit triangulated 2D blend space
  exposes every leaf weight. The readout shows those weights, position, local
  displacement and yaw per tick. Root extraction keeps the hip centered and
  consumes travel in the owner's previous heading before applying the turn.
  `lab.motion_consumption@1` checkpoints which sample the game consumed.
  This actor demonstrates animation-driven motion without collision response.
- **07 · Animation-driven collision course** — WASD requests travel from the same
  directional graph, Q/E turns, and Space jumps. Push against the blue wall, slide
  around its right edge, climb the gold stair lane, and walk off the landing.
  The readout shows requested versus actual movement, shortfall, grounded state
  and vertical velocity. A separate capsule owns collision; the visual rig follows
  its resolved pose. The reusable [physics bridge](../../docs/reference/character-root-motion.md)
  performs conversion and submission, while the game owns inputs and HUD text.

- **Moving platforms and one-way ledges** — A/D or arrows walk, Space jumps,
  S/Down drops and R restarts. Ride the horizontal ferry and vertical lift to
  reach the summit. Inspect support UUIDs, drop exclusions and requested/applied
  carry in `engine.character_motor2d@1`. See [platform contracts](../../docs/reference/platforms2d.md)
  for guarded scene preparation and the compiled native/Wasm proof.
- **Terrain courier** — The courier course uses connected ground with outer
  edges and inner corners, two palettes sharing one terrain group, decorative
  cardinal conduits and manually placed stone/lamps. A/D or arrows move, Space
  jumps and R restarts. `engine tiles inspect` explains each resolved frame;
  `prepare` reports the neighboring cells affected by painting or erasing.
  Regenerate through `python3 scripts/dev/prepare-terrain-course.py --publish`
  (add `--replace` only after reviewing an existing course). Verify with
  `node scripts/verify/check-terrain-course.mjs NEW_OUTPUT_DIRECTORY`. See
  [terrain rules](../../docs/reference/tilesets.md) for the explicit mask convention.
- **14 · Slopes, query combat and jointed mechanisms** — A/D or arrows move,
  Space jumps, S/Down drops through one contiguous tile ledge, E fires a swept
  bolt, and F checks a melee volume. Traverse the compound crate and tile slopes,
  and inspect the hinge, motor slider, soft spring and fixed bracket. R resets
  the rider and attack counters while mechanisms retain their current state.
  The HUD and typed `lab.mechanics_course@1` resource expose attack results;
  `engine.physics_joint_state2d@1` exposes each joint's completed observations.
  See [the mechanisms guide](../../docs/reference/mechanics2d.md) for bounds and controls.
  Author through `python3 scripts/dev/prepare-mechanics-course.py --publish`
  (an existing scene requires `--replace`), then verify with
  `node scripts/verify/check-mechanics-course.mjs NEW_OUTPUT_DIRECTORY` after a current
  project build.

The checked-in scenes and assets are ready to use. To deliberately regenerate them,
run `python3 examples/engine-lab/tools/author.py` after the native build. It imports
original procedural textures/GLB through public operations and publishes its seven
base scenes in one revision-guarded transaction. Conflicts are returned without retrying
with newer guards. Scene UUIDs remain stable when regenerated.

Scenarios use the compiled game factory and assert observable simulation state.
For exact native/Wasm proofs of the reusable systems, see the SDK's
`verify_physics2d.mjs` and `verify_animation_blend.mjs` helpers.

Browser acceptance uses isolated test pages with the compiled game factory:

```sh
node scripts/verify/check-engine-lab.mjs
node scripts/browser/check-lab-browser.mjs --project examples/engine-lab --output test-results/lab-check --backend all
node scripts/browser/check-material-browser.mjs --project examples/engine-lab --output test-results/material-check --backend all
```

Choose fresh output directories for each browser run. These checks retain complete
state, actual backend identity and screenshots; they do not measure mobile or
production frame-time readiness. The [milestone evidence](../../docs/evidence/development-milestone-acceptance.json)
records native/Wasm parity, browser checks and the remaining engine limits.
The [movement and animation follow-up](../../docs/evidence/movement-animation-acceptance.json)
records the character/tile scene, additive poses, extracted root translation and
68 browser checks across WebGPU and WebGL2.

The [IK and retargeting follow-up](../../docs/evidence/ik-retargeting-acceptance.json) records
explicit animation transfer, reconstructed pose modifiers, 96 browser checks
across eight contexts and a verified standalone character-scene export.

The [directional locomotion follow-up](../../docs/evidence/directional-locomotion-acceptance.json)
records explicit 2D blend spaces, translation/yaw extraction, five native/Wasm
scenario endpoints and 124 browser checks across ten contexts. Each scenario also
compares 60 restored versus uninterrupted Wasm ticks. A standalone locomotion
export passes a functional player smoke check.

The [collision locomotion follow-up](../../docs/evidence/collision-locomotion-acceptance.json)
records displacement/yaw capsule control, animation-to-physics receipts, nine
native/Wasm scenario endpoints and 164 browser checks across twelve contexts.
Wall-contact and airborne saves continue exactly in both browser backends; a
  standalone collision-course export passes a functional player smoke check.

## Courier: sprites and tilesets

**08 · Courier sprite and tileset course** (`scenes/sprites.scene.json`) is a
small complete action level. Arrows or A/D move, Space jumps, and R restarts.
Collect three energy cells, jump the red spikes, and reach the cyan gate.
Death retains collected energy; restart clears progress. Sprite clips show idle,
walking, jumping and victory. A checkpointed respawn decision is consumed before
the next physics step so saves made on contact restore the same solver state.

The map's named tiles and room stamp were prepared through `engine_tiles` and
published through guarded operations. Visual and physical cells share one source.
`python3 scripts/dev/author-content2d.py --project engine-lab` deliberately rebuilds
this content after a current project build; it retains original guards and writes
pending requests for uncertain retries. All atlas artwork is generated by
`scripts/dev/content2d_assets.py`.

```sh
node scripts/verify/check-content2d-games.mjs --game lab --output test-results/content2d-lab
```

The input-only test completes the course, compares walking/airborne/victory state
against native execution, and verifies exact saved continuation.
