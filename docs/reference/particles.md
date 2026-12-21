# Particle effects

`engine_features::FeaturesPlugin` installs `engine.particle_emitter@1`,
`engine.particle_state@1` and `features.particles`. Particles live in one bounded
pool per emitter. They do not create ECS entities, run game rules or consume the
engine's gameplay seed. A preset is an ordinary emitter component: reuse it in a
prefab or on multiple entities. Game plugins select when and where it fires.

Optional [attached trails](particle-trails.md) retain bounded per-birth histories,
including detached tails after death, through the shared ribbon renderer.

Optional [quad alignment and stretching](particle-billboards.md) adds aspect ratio,
velocity alignment and capped speed-based height through a shared `billboard` object.

## Authoring

An emitter requires `engine.transform3d@1`. All omitted source fields take the
public `ParticleEmitter::default()` values. This small impact preset is complete:

```json
{
  "capacity": 128,
  "seed": 37,
  "autoplay": false,
  "space": "world",
  "dimension": "billboard",
  "rate_per_second": 0,
  "burst": 24,
  "lifetime_ticks": [12, 30],
  "position_min": [-0.05, -0.05, -0.05],
  "position_max": [0.05, 0.05, 0.05],
  "velocity_min": [-2, 1, -2],
  "velocity_max": [2, 4, 2],
  "acceleration": [0, -9.8, 0],
  "size": [
    { "time": 0, "value": 0.12 },
    { "time": 1, "value": 0 }
  ],
  "color": [
    { "time": 0, "value": [1, 0.5, 0.1, 1] },
    { "time": 1, "value": [1, 0.1, 0, 0] }
  ],
  "rotation": [0, 6.283185],
  "angular_velocity": [-3, 3],
  "texture": null,
  "blend": "additive",
  "layer": 0
}
```

`dimension: "xy"` draws world-XY quads suitable for the 2D camera;
`"billboard"` faces the active camera. This field selects render orientation,
not a physics solver or trajectory constraint. Use zero Z velocity/acceleration
for a planar effect. `layer` participates in 2D ordering. Both dimensions use the
same deterministic simulation and linear RGBA curves.

Color keys accept **linear HDR RGB 0–64 and alpha 0–1**. Values above one can
keep sparks bright under low scene exposure and contribute to HDR bloom. For
example `[4, 2, 0.5, 1]` is bright orange, not an opacity above one. Quads use
the RGB values directly; mesh particles cap reflectance at one and put the
excess into emissive RGB. Existing 0–1 colors keep their prior behavior. Exposure,
tone mapping and bloom thresholds still apply; HDR is not a display-space
brightness bypass. As with other emitter source edits, restart the effect when
changing an admitted color curve.

Spawn position and velocity distributions default to axis-aligned ranges in the
emitter's local frame. Optional disk/sphere position shapes, cone velocity and
authored timed bursts are described in [shaped emission](vfx-expansion.md).
Each birth captures the current full composed affine
matrix, including parent rotation and scale. World-space simulation retains
that captured frame; later emitter motion cannot move an existing world
particle. Local simulation follows the emitter's current hierarchy. Acceleration
uses world axes in world mode and local axes in local mode. **Size is a diameter
in world metres**, independent of emitter scale. Sprite rotation and angular
velocity use radians and radians/second.

A texture is an ordinary content-addressed PNG/JPEG atlas:

```json
{ "asset": "<64 lowercase hex digits>", "columns": 4, "rows": 2, "frame_ticks": 3, "looped": false }
```

Frames advance left-to-right, then top-to-bottom. The first frame appears at
age zero. Nonlooping flipbooks hold their last frame. Sampling uses linear
filtering and clamped atlas coordinates; authors should pad atlas cells to avoid
cross-cell filtering. Untextured particles use a white quad tinted by the color
curve. Atlas pixels do not influence simulation.

## Game integration and controls

Run game triggers before `features.particles`. That system runs after the rig
system and, when present at plugin registration, after 3D `physics.step`. A game
using another movement system should declare its own ordering explicitly.

```rust
emit_particles(world, IMPACT_EMITTER, 24, Some(hit_world_position))?;
```

`emit_particles` queues a burst, captures the emitter frame immediately, and
optionally replaces the emission origin with an explicit world point. It works
before an emitter's first update, including on a newly spawned entity. It
resumes a paused clock without enabling continuous emission. A world-point
override is converted through the emitter's inverse matrix for local mode;
later parent motion then carries the effect normally.

| Control             | Result                                                                                                                                            |
| ------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------- |
| `play_particles`    | Resume the clock and enable the authored schedule and continuous rate.                                                                            |
| `pause_particles`   | Freeze birth age, rate remainder and pending commands. Local particles still follow their transform hierarchy.                                    |
| `stop_particles`    | Disable scheduled/continuous emission, discard pending commands and let live particles age out.                                                   |
| `restart_particles` | Clear live/pending births and counters, reset private sampling and both clocks, increment generation, and start the authored burst/schedule/rate. |
| `emit_particles`    | Queue an explicit count and origin; enable the particle clock.                                                                                    |

Autoplay queues the authored burst at initialization. It is admitted on the first
particle update. Existing particles age and expire before that update admits
new births; newborns render at age zero. At 60 Hz, the integer emission remainder
produces exact long-term rates such as seven particles/second. Expiration happens
when age reaches the lifetime, so the endpoint color/size describes the boundary
at which the particle disappears.

A source fingerprint binds runtime state to the complete emitter configuration.
Changing a live emitter's source requires `restart_particles` in the same game
system. It intentionally discards the previous effect. There is no migration
between preset versions. Despawning an emitter removes its complete pool and
releases its reserved capacity.

## Agent observation and isolated preview

`extract_particles(&EngineWorld)` returns stable emitter-UUID/serial order with
world position, world diameter, rotation, linear color, UV rectangle, texture,
dimension, layer and blend mode. It is read-only: render calls, camera changes,
inspection and texture loading cannot advance emission or consume random values.
`particle_texture_ids` reports all authored atlas dependencies even when no
particles are alive.

`preview_particles(scene, emitter, seed, ticks, burst)` validates the selected
source, retains only its transform ancestors, enables that emitter, and runs an
isolated `FeaturesPlugin` engine for at most 600 ticks. It never runs game startup
or changes the source scene. Its result contains the exact isolated scene, final
state, final render instances and observed peak live count. Optional seed/burst
values are preview overrides; `Some(0)` suppresses the startup burst. The returned
scene can run in the matching isolated FeaturesPlugin fixture for an independent
comparison (see the conformance example). Do not pass it to a custom game factory
that requires its own gameplay components. Project operations attach the original source guards before any persistent authored edit.

The shared operation is available as `engine effects --project ROOT --request
REQUEST.json`, MCP `engine_effects` and `POST /api/effects`. Inspect with:

```json
{ "action": "inspect", "scene": "scenes/main.scene.json" }
```

Preview an observed emitter with:

```json
{
  "action": "preview",
  "scene": "scenes/main.scene.json",
  "emitter": "99000000-0000-4000-8000-000000000001",
  "ticks": 24,
  "seed": 37,
  "burst": 24
}
```

A `candidate` supplies a complete replacement emitter component. Candidate preview
requires the **original** `document_revision` and `validation_catalog` from inspect;
a stale source or catalog returns `effects_conflict`. Preview-only seed, burst and
autoplay overrides do not change the returned `candidate_component`. Persist that
component through guarded `apply`/`transact` with the returned original guards.
This read-only path refuses pending recovery and stale project builds, never
compiles implicitly, and releases source locks before stepping its isolated world.
Atlas references are validated and exported even for dormant emitters.

Studio's **Effects** tab uses these same requests. Refresh emitters, edit a candidate,
preview a chosen tick/seed/burst, step or restart the preview, then apply the candidate.
The separate canvas draws detached Rust render instances through the normal GPU
renderer. Preview does not change the editor or game clock. Editing a candidate or
changing the scene/catalog invalidates the apply action. Regular scene edits and
undo share the project transaction journal.

`WasmSimulation.particles_state_json()` provides bounded emitter and total counts
without serializing every birth. Studio editor sources report `initialized:false`
until a running simulation initializes their pools. Full checkpoints retain all
birth records. Renderer capabilities report culling, batches and buffer capacity.

State exposes `playing`, `emitting`, `generation`, `elapsed_ticks`, `emission_ticks`,
`rate_remainder`, `next_serial`, `emitted`, `dropped`, `expired`, live births and
pending commands. `dropped` means requests rejected by emitter capacity when
processed. A pending-command overflow returns an explicit error before adding
the new command; cancelled commands are not processed emissions.

## Determinism, saves and limits

Each particle samples independent integer hash lanes from `(emitter seed,
emission serial)`. Full pools still consume serials. Dropping one birth therefore
cannot change a later birth's random sample, and one emitter cannot perturb
another. Restart intentionally repeats the same sample sequence. The authored
seed is separate from the engine's gameplay seed.

Checkpoints retain the complete queue, sampled birth frames, private serials and
clock. Position, velocity, color, size and atlas phase are derived from the saved
birth and integer age using the same Rust arithmetic. Restore verifies the source
fingerprint, seed-derived lifetime, ordered unique serials, birth-clock age,
finite invertible frames, capacity and counter relationships:

- `next_serial = emitted + dropped`
- `emitted = expired + live`
- `age_ticks = elapsed_ticks - born_elapsed_ticks`

Birth frames are explicit historical inputs. Restore checks their admissibility;
it does not authenticate past game events or reconstruct past parent motion.
Checksums detect corruption, not hostile forged game history.

| Bound                          | Limit                                           |
| ------------------------------ | ----------------------------------------------- |
| Emitters in one world          | 64                                              |
| Reserved particles per emitter | 1–2,048                                         |
| Sum of reserved capacities     | 8,192                                           |
| Pending commands per emitter   | 32 bursts / 8,192 requested births              |
| Continuous rate                | 0–12,000 particles/second                       |
| Lifetime                       | 1–3,600 ticks                                   |
| Size and color curves          | 2–16 increasing keys, including 0 and 1         |
| Atlas grid                     | 1–64 columns and rows                           |
| Atlas frame duration           | 1–3,600 ticks                                   |
| Preview                        | One emitter, 0–600 ticks                        |
| Emission serial                | `u32`; exhaustion returns an error, never wraps |

Capacity is reserved per emitter: one pool cannot steal another pool's slots.
Admission processes pending commands in their original order, then the scheduled
burst, then continuous emission. Scene validation rejects overcommitted reservations. Authored positions
are bounded to ±1,000, velocity/acceleration to ±100, sizes to 0–100, linear RGB to 0–64 and alpha to
0–1. Frames must be finite invertible affine matrices bounded to ±100,000;
presentation positions are bounded to ±10,000,000.

Collisions, sub-emitters, mesh particles, soft depth fading and surface decals
are described in [expanded effects](effects-expansion.md). Ribbons have their
separate [trail contract](trails.md), with [particle-attached histories](particle-trails.md)
sharing its renderer. Compute-driven visual effects use the separate [GPU particle
contract](gpu-particles.md). Cross-build exact-save migration is not provided.

## Verification

```sh
cargo test -p engine_features --test it --locked -- particles::
cargo test -p engine_features --test it --locked -- particles_shapes::
node crates/engine_features/examples/verify_particles.mjs
cargo run --release -p engine_features --example particles_bench --locked
```

The verifier compares the entire native/Wasm result: catalogs, complete snapshots
and checkpoints, local hierarchy motion, seeded samples, capacity drops, paused
saves, curves, atlas phases, and detached preview. Rendering requires the separate
shader and real-browser evidence for both GPU backends.

## Examples and verification

`examples/particles2d.scene.json` and `examples/particles3d.scene.json` contain three
continuous atlas effects. `scripts/author-particle-gallery.py` recreates their
procedural radial atlas and authors the scenes through public operations. The
atlas contains no externally sourced art. Existing prefabs can package any emitter.
Signal Run uses world-space pulse impacts, grounded dust and relay bursts; Lumen
Tactics uses XY attack and between-mission restoration effects. Their game-owned
Rust modules decide when effects fire; the engine has no knowledge of game events.

```sh
cargo test -p engine_features --test it --locked -- particles::
cargo test -p engine_cli --test it --locked -- effects::
node crates/engine_features/examples/verify_particles.mjs
cargo run --release -p engine_features --example particles_bench --locked
node scripts/check-particles-browser.mjs --output NEW_DIRECTORY
node scripts/check-effects-studio.mjs --url OWNED_PROJECT_SERVICE --output NEW_DIRECTORY
node scripts/check-game-effects.mjs --game signal --output NEW_DIRECTORY
node scripts/check-game-effects.mjs --game tactics --output NEW_DIRECTORY
node scripts/check-game-effects-export.mjs --package EXPORTED_GAME --game signal --output NEW_DIRECTORY
node scripts/check-particle-gallery-export.mjs --package EXPORTED_GALLERY --output NEW_DIRECTORY
```

Browser stress timings measure CPU update and draw submission separately; they
are not GPU completion times. The 8,192-particle admission limit is a memory/work
bound, not a promise that every device sustains 60 Hz at that population.

The native release benchmark warms 8,192 live particles for 30 ticks, then records
120 complete engine updates and separate read-only projections. It reports median
and p95 CPU times plus the final authoritative state hash. It measures this host
and fixture, not browser rendering, mobile performance or a universal frame SLO.

Export either gallery with the current SDK browser build:

```sh
target/debug/engine export --project . --scene examples/particles3d.scene.json --web web --output NEW_DIRECTORY
```

The [acceptance record](../evidence/particles-acceptance.json) retains build identities,
guarded game publication evidence, browser/save checks and measured costs.

[Weighted transparency](area-transparency.md) optionally replaces center sorting for nonadditive 3D meshes, billboard particles and billboard trails. Additive effects follow resolve; XY painter ordering is unchanged. Shared triangle, radiance, device and target-memory limits apply.

For collisions, child emitters, trails, decals and sequences in one isolated
experiment, use the [complete-scene effects preview](effects-preview.md).

## Optional gameplay bursts

Use `try_emit_particles(world, emitter, count, position)` for cosmetic requests
that may be dropped under load. `Ok(false)` means the bounded pending queue is
full; it leaves existing state unchanged. `Ok(true)` queues the burst. Invalid
counts, positions, emitters or saved state still return an error. The existing
`emit_particles` remains strict and returns an error on overflow. Neither API
consumes gameplay randomness. Both retain normal source/state and tick validation.

Commands now borrow and update the bounded pending queue without cloning and
serializing the entire live particle pool. Repeat the command-only benchmark with
`cargo run -p engine_features --example particle_commands_bench --locked`.
It reports its scope, sample count and final checkpoint alongside timings; it
excludes rendering, tick validation and restoration and is not an FPS measurement.
