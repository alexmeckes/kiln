# Sky Citadel — Playable 3D Atmosphere & Scripting Vertical Slice

A standalone playable 3D vertical-slice Kiln game combining the 3D atmosphere
pipeline, deterministic fixed-tick gameplay, and fuel-bounded scripting VM:

- **Playable 3D Courtyard (`scenes/citadel.scene.json`)**: elevated floating
  stone platform, four perimeter stone pillars, a glossy central metallic spire
  beacon (`metallic: 0.9`, `roughness: 0.15`), a controllable **Sky Runner**
  player entity with third-person `engine.follow_camera@1` + deterministic
  `engine.camera_shake3d@1` impact feedback (dash, crystal attunement, beacon
  surge, and sentinel impact), and three glowing clearcoat **Citadel Crystal Spires**.
- **Objective & Gameplay Loop (`game/src/lib.rs`)**:
  - Navigate the courtyard and attune all **3 Crystal Spires** (`0/3 -> 3/3`) to
    restore the Citadel and achieve **Victory**.
  - Evade or dash through the orbiting **Sentinel Drone**'s hazard pulse (3
    shields before **Defeated**, with brief post-hit invulnerability, knockback,
    and instant `R` restart).
  - Live 3D HUD overlay (`engine.ui@1`) displaying phase (`PLAYING`, `VICTORY!`,
    `DEFEATED`), crystal progress, shield health, dash readiness, beacon charge,
    score, and controls hint.
- **3D Atmosphere & Post-FX (`engine.render_pipeline@1`)**:
  - Procedural 3D sky dome (`environment.sky.enabled: true`) with drifting
    clouds, sun disc, and synchronized analytic IBL reflection colors.
  - 2-cascade directional shadow maps (`environment.shadow.cascades: 2`,
    `cascade_split: 0.35`, `cascade_blend: 0.1`) with soft 9-tap PCF
    (`pcf_radius: 2.0`).
  - Exponential height fog & aerial-perspective sun-scatter
    (`environment.fog.height_falloff: 0.22`, `base_height: -0.5`,
    `sun_scatter: 0.65`), analytic IBL specular (`environment.ibl_specular: 1.2`),
    sky-to-ground hemisphere ambient GI bounce (`environment.hemisphere_ambient: 0.65`),
    and Kaplanyan/Toksvig geometric specular anti-aliasing (`environment.specular_aa: 0.75`)
    for clean clearcoat crystal highlights without specular fireflies.
  - HDR bloom (`hdr: "auto"`), `AgX` tone mapping, Wave 43
    `"cinematic_warm"` built-in LUT color grading (`post.lut_preset`), and
    packed-depth 8-direction SSAO (`post.ssao`).
- **Two Live `engine.script@1` Entities (`ScriptPlugin`)**:
  1. **Orbiting Sentinel Crystal**: orbits the central spire using
     deterministic `libm` `sin`/`cos`/`set_pos`/`tick`/`dt`, continuously
     orients toward the spire beacon via `look_at(0.0, 2.4, 0.0)`, emits a
     `"pulse"` next-tick signal every 20 ticks, and pulses its crystal core via
     Script VM v12 `set_emissive(r, g, b)`.
  2. **Citadel Spire Beacon**: listens for `has_signal("pulse")` and the
     `"boost"` logical input action, persists its charge counter in
     `engine.script_state@1` (`get_var`/`set_var`), emits `"citadel.charge"`
     script events, and scales its sapphire emissive glow dynamically with
     accumulated charge via `set_emissive(r, g, b)`.

## Controls

| Input | Logical Action | Effect |
| --- | --- | --- |
| `W` / `A` / `S` / `D` or Arrow keys | `move_x`, `move_z` | Move the Sky Runner across the courtyard |
| `Space` or `Left Shift` | `dash` | High-speed invulnerable dash (12 ticks, 45-tick cooldown) |
| `E` | `interact` | Extended-reach crystal spire attunement (+50 bonus score) |
| `F` | `boost` | Inject surge charge into the central Citadel Spire Beacon |
| `R` | `restart` | Instant run reset (`Playing`, full shields, 0/3 crystals) |

## Play, Inspect & Verify

Play natively with live `F6` script/scene hot-reload:

```sh
cargo run -p engine_cli --bin kiln -- play --project examples/sky-citadel --hot-reload
```

Run headless closed-loop agent verification (`kiln feedback` & `kiln health`):

```sh
cargo run -p engine_cli --bin kiln -- health --project examples/sky-citadel
cargo run -p engine_cli --bin kiln -- feedback --project examples/sky-citadel --scenario tests/citadel_playthrough.scenario.json
```

Run Rust unit tests and clippy:

```sh
cargo test --manifest-path examples/sky-citadel/Cargo.toml --locked -j2
cargo test --manifest-path examples/sky-citadel/Cargo.toml --release --locked -j2
cargo clippy --manifest-path examples/sky-citadel/Cargo.toml --all-targets --locked -j2 -- -D warnings
```
