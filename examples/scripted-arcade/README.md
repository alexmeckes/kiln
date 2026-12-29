# Prism Dash (`examples/scripted-arcade`)

A complete, deterministic, playable 3D arcade collector-dodger authored with **zero Rust code and zero `Cargo.toml`** (`runtime = "scripted"` in `engine.toml`).

## Controls

- `WASD` / Arrow keys: Move Runner
- `Space` / `Left Shift`: Dash burst (2.8× speed + brief invulnerability, 24-tick cooldown)

## Instant Zero-Compile Iteration

```bash
kiln health --project examples/scripted-arcade
kiln feedback --project examples/scripted-arcade --request tests/playthrough.scenario.json --compact
kiln test --project examples/scripted-arcade --compact
kiln play --project examples/scripted-arcade --target web
```

To inspect health at the end of a run, include
`"response":{"mode":"compact","paths":["/resources/engine.script_state@1/globals/hp"]}`
alongside the scenario's assertions. To trace when health changed, run
`kiln why --project examples/scripted-arcade --scenario tests/hazard_loss.scenario.json --pointer /resources/engine.script_state@1/globals/hp --compact`.
