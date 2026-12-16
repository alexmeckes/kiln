# Neon Swarm

A deterministic 2D arcade horde-survival vertical slice showcasing the engine's Wave 10–16 stack in a single independent project.

## Capabilities Demonstrated

- **2,048-unit `SpriteBatches2d` swarm**: Renders all 2,048 neon swarm units through a single homogeneous additive `engine.sprite_batches@1` batch outside the 4,096-entity ECS cap.
- **Parallel `SpatialHash2d` batch queries**: Runs `query_radius_batch` (32 sector/threat probes) and `raycast_nearest_batch` (16-ray radial auto-turret volley) every fixed tick over the 2,048-unit spatial grid.
- **Live parallel ECS system wave (`EngineBuilder::add_parallel_system`)**: Runs `neon_swarm.threat_observer` and `neon_swarm.score_observer` concurrently on `engine_model::parallel` inside one conflict-free `ParallelWave`, emitting deterministic events through `ParallelCommandBuffer` in strict registration order.
- **Custom 2D Sprite WGSL shaders (`ProgramDomain::Sprite`)**: Ships `assets/shaders/hit_flash.program.json` (`engine_palette_cos`, `engine_remap`) and `assets/shaders/dissolve.program.json` (`engine_fbm2d`, `engine_sdf_circle`), validated through `naga` WGSL + WebGL2 GLSL ES 300 translation.
- **Native desktop stereo Freeverb reverb & pitch/speed resampling**: Authored `engine.audio_mixer@1` cues (`pulse_fire` at `speed: 1.5`, `swarm_pop` at `speed: 0.75`) with generated stereo reverb (`dsp.reverb`).

## Build, Test, and Play

Run the Rust unit & determinism suite directly from the repository root:

```sh
cargo test --manifest-path examples/neon-swarm/game/Cargo.toml --locked -j2
```

Or run through the `engine` CLI (after building `engine_cli`):

```sh
target/debug/engine feedback --project examples/neon-swarm \
  --request examples/neon-swarm/tests/swarm_wave.scenario.json
target/debug/engine play --project examples/neon-swarm --hot-reload
```
