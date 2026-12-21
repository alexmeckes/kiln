# Prism Dash (`examples/scripted-arcade`)

A complete, deterministic, playable 3D arcade collector-dodger authored with **zero Rust code and zero `Cargo.toml`** (`runtime = "scripted"` in `engine.toml`).

## Controls

- `WASD` / Arrow keys: Move Runner
- `Space` / `Left Shift`: Dash burst (2.8× speed + brief invulnerability, 24-tick cooldown)

## Instant Zero-Compile Iteration

```bash
kiln health --project examples/scripted-arcade
kiln feedback --project examples/scripted-arcade --request examples/scripted-arcade/tests/playthrough.scenario.json
kiln test --project examples/scripted-arcade
kiln play --project examples/scripted-arcade
```
