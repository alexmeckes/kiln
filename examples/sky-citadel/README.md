# Sky Citadel — Kiln 3D Atmosphere & Deterministic Scripting Showcase

A compact, standalone 3D vertical-slice Kiln project demonstrating the
3D atmosphere pipeline (procedural sky dome, height fog, IBL, SSAO, soft PCF)
and fuel-bounded deterministic scripting VM together:

- **3D Floating Stone Courtyard (`scenes/citadel.scene.json`)**: elevated stone
  platform, four perimeter stone pillars, and a glossy central metallic beacon
  orb (`metallic: 0.9`, `roughness: 0.15`) lit by directional sun + warm accent
  point light.
- **3D Atmosphere & Post-FX (`engine.render_pipeline@1`)**:
  - Procedural 3D sky dome (`environment.sky.enabled: true`) with sun disc and
    synchronized analytic IBL reflection colors.
  - 2-cascade directional shadow maps (`environment.shadow.cascades: 2`,
    `cascade_split: 0.35`, `cascade_blend: 0.1`) with soft 9-tap PCF
    (`pcf_radius: 2.0`).
  - Exponential height fog & aerial-perspective sun-scatter
    (`environment.fog.height_falloff: 0.22`, `base_height: -0.5`,
    `sun_scatter: 0.65`).
  - Analytic sky/ground hemisphere IBL specular
    (`environment.ibl_specular: 1.2`).
  - HDR bloom (`hdr: "auto"`), cinema `AgX` tone mapping
    (`post.tone_mapping: "agx"` preserving sun disc & bloom highlights without
    hue skew), and packed-depth 8-direction SSAO (`post.ssao`).
- **Two Live `engine.script@1` Entities (`ScriptPlugin`)**:
  1. **Orbiting Sentinel Crystal**: orbits the central spire using
     deterministic `libm` `sin`/`cos`/`set_pos`/`tick`/`dt`, continuously
     orients toward the spire beacon via `look_at(0.0, 2.4, 0.0)`, and emits a
     `"pulse"` next-tick signal every 20 ticks.
  2. **Citadel Spire Beacon**: listens for `has_signal("pulse")` and the
     `"boost"` logical input action, persists its charge counter in
     `engine.script_state@1` (`get_var`/`set_var`), and emits
     `"citadel.charge"` script events.
- **Typed Simulation Telemetry (`game/src/lib.rs`)**: `SkyCitadelPlugin`
  installs `FeaturesPlugin` + `ScriptPlugin` and updates the checkpointed
  `sky_citadel.state@1` (`CitadelState`) resource and HUD overlay.

## Verify

```sh
cargo test --manifest-path examples/sky-citadel/game/Cargo.toml --offline --locked -j2
cargo clippy --manifest-path examples/sky-citadel/game/Cargo.toml --lib --tests --offline --locked -j2 -- -D warnings
```

Play natively with live `F6` script/scene hot-reload:

```sh
cargo run -p engine_cli --bin kiln -- play --project examples/sky-citadel --hot-reload
```
