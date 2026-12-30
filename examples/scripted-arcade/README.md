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

To inspect health without predicting it, use an `exists` assertion and read
`result.scenario.assertions[0].actual`. Every feedback scenario needs at least
one assertion, even when selecting extra fields with `response.paths`.

```bash
kiln feedback --project examples/scripted-arcade --compact --request-json '{"path":"scenes/main.scene.json","ticks":60,"assertions":[{"op":"exists","path":"/resources/engine.script_state@1/globals/hp"}]}'
kiln why --project examples/scripted-arcade --scenario tests/hazard_loss.scenario.json --pointer /resources/engine.script_state@1/globals/hp --compact
```

## Explore the opening

```sh
kiln explore --project examples/scripted-arcade --request checks/opening.json --compact
kiln test --project examples/scripted-arcade --changed --compact
```

The [gameplay contracts guide](../../docs/guides/gameplay-contracts.md) also
uses `checks/first-hit.json` to demonstrate an intentional failure, its
six-input replay and a regression download in Studio.
## Check the health display

```sh
kiln loop --project examples/scripted-arcade --request-json '{"operation":"check","probes":0}' --compact
```

[The visual policy](checks/visual.json) runs alongside the two gameplay tests.
Open **Tests → Check visuals** in Studio. Inspect the first hit at input 6
and the frames on either side. The HUD should drop from three health points
to two without obscuring the player. See [visual verification](../../docs/guides/visual-verification.md)
for the renderer requirements and how to pin reviewed images.
