# Neon Swarm

A deterministic 2D arcade horde-survival vertical slice showcasing the engine's Wave 10–18 stack in a single independent project.

## Capabilities Demonstrated

- **2,048-unit `SpriteBatches2d` swarm**: Renders all 2,048 neon swarm units through a single homogeneous additive `engine.sprite_batches@1` batch outside the 4,096-entity ECS cap.
- **Parallel `SpatialHash2d` batch queries**: Runs `query_radius_batch` (32 sector/threat probes) and `raycast_nearest_batch` (16-ray radial auto-turret volley) every fixed tick over the 2,048-unit spatial grid.
- **Live 4-wide parallel ECS wave (`add_parallel_system` + `add_parallel_write_system`)**: Runs read-only observers (`neon_swarm.threat_observer`, `neon_swarm.score_observer`) alongside disjoint resource writers (`neon_swarm.write_telemetry` -> `neon_swarm.telemetry@1`, `neon_swarm.write_pacing` -> `neon_swarm.pacing@1`) concurrently via `ParallelCommandBuffer` and zero-`unsafe` `ParallelWriteBuffer`, matching sequential execution bit-for-bit.
- **Wave 17–18 2D spot lighting, specular & HDR emissive**: Includes `engine.light2d_environment@1`, a player-parented 2D spotlight (`engine.light2d@1` with `direction`, `cone_angle_deg`, `inner_cone_angle_deg`, `falloff`), and a glowing specular `engine.light2d_receiver@1` (`emissive_color`, `emissive_intensity`, `specular_intensity`, `shininess`).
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
