# Neon Swarm — Playable 2D Horde-Survival Vertical Slice

A standalone playable 2D arcade horde-survival vertical slice showcasing Kiln's
high-throughput 2D sprite batching, parallel spatial hashing, 4-wide live
parallel ECS waves, 2D spot lighting/specular, custom WGSL sprite shaders, and
stereo Freeverb SFX in one independent project.

## Capabilities Demonstrated

- **2,048-unit `SpriteBatches2d` swarm**: Renders all 2,048 neon swarm units through a single homogeneous additive `engine.sprite_batches@1` batch outside the 4,096-entity ECS cap.
- **Parallel `SpatialHash2d` batch queries**: Runs `query_radius_batch` (32 sector/threat probes) and `raycast_nearest_batch` (16-ray radial auto-turret volley) every fixed tick over the 2,048-unit spatial grid.
- **Live 4-wide parallel ECS wave (`add_parallel_system` + `add_parallel_write_system`)**: Runs read-only observers (`neon_swarm.threat_observer`, `neon_swarm.score_observer`) alongside disjoint resource writers (`neon_swarm.write_telemetry` -> `neon_swarm.telemetry@1`, `neon_swarm.write_pacing` -> `neon_swarm.pacing@1`) concurrently via `ParallelCommandBuffer` and zero-`unsafe` `ParallelWriteBuffer`, matching sequential execution bit-for-bit.
- **Playable Arcade Survival Loop (`game/src/lib.rs`)**:
  - Kite the 2,048-unit swarm with `move_x`/`move_y`, dash through tight gaps, and trigger **Pulse Nova** (`Space`) on cooldown to vaporize nearby clusters with a spotlight flare, stereo Freeverb audio shockwave, and deterministic `engine.camera_shake2d@1` trauma shake.
  - Survive swarm contact with **3 shields** (post-hit invulnerability, knockback repulsion, and high-impact 2D camera shake; `0` shields -> **Defeated**), advance through waves (`Wave 1 -> Wave 4` / 75 kills -> **Victory**), and reset instantly with `R`.
  - Live HUD overlay (`engine.ui@1`) showing phase, wave progress, shields, Pulse Nova readiness, kills, score, and controls hint.
- **2D Spot Lighting, Specular & HDR Emissive**: Includes `engine.light2d_environment@1`, a player-parented directional 2D spotlight (`engine.light2d@1`) that tracks player movement and flares on Pulse Nova, and a glowing specular `engine.light2d_receiver@1`.
- **Custom 2D Sprite WGSL Shaders (`ProgramDomain::Sprite`)**: Ships `assets/shaders/hit_flash.program.json` (`engine_palette_cos`, `engine_remap`) and `assets/shaders/dissolve.program.json` (`engine_fbm2d`, `engine_sdf_circle`), validated through `naga` WGSL + WebGL2 GLSL ES 300 translation.
- **Native Desktop Stereo Freeverb Reverb & Speed Resampling**: Authored `engine.audio_mixer@1` cues (`pulse_fire` at `speed: 1.5`, `swarm_pop` at `speed: 0.75`, and `pulse_nova` at `speed: 0.55` with lush stereo Freeverb reverb).

## Controls

| Input | Logical Action | Effect |
| --- | --- | --- |
| `W` / `A` / `S` / `D` or Arrow keys | `move_x`, `move_y` | Move the Player Core across the neon arena |
| `Space` | `pulse_nova` | Clear all nearby swarm units on cooldown + trigger Freeverb nova cue |
| `Left Shift` | `dash` | Short invulnerable speed dash burst |
| `R` | `restart` | Instant wave & shield reset (`Playing`, 3/3 shields, Wave 1) |

## Play, Inspect & Verify

Play natively with live `F6` hot-reload:

```sh
cargo run -p engine_cli --bin kiln -- play --project examples/neon-swarm --hot-reload
```

Run zero-compile health & headless closed-loop scenario verification:

```sh
cargo run -p engine_cli --bin kiln -- health --project examples/neon-swarm
cargo run -p engine_cli --bin kiln -- feedback --project examples/neon-swarm --scenario tests/swarm_playthrough.scenario.json
```

Run Rust unit, release, and clippy checks:

```sh
cargo test --manifest-path examples/neon-swarm/game/Cargo.toml --release --locked -j2
cargo clippy --manifest-path examples/neon-swarm/game/Cargo.toml --all-targets --locked -j2 -- -D warnings
```
