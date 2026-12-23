# Ember Vault (Zero-Compile 3D Scripted Flagship)

A snappy, 3D top-down relic-heist arcade game authored **100% in scene JSON + `engine.script@1`** — zero Rust files, zero `Cargo.toml`, instant iteration and deterministic verification.

## How to Play

- **Move:** `WASD` or Arrow keys (8-way normalized movement with smooth pillar collision)
- **Dash:** `Space` or `Left Shift` (short speed burst with brief invulnerability frames, dash sparks, and camera shake)
- **Goal:** Collect all **5 Ember Relics** across the vault wings (chaining pickups within 4s escalates the combo multiplier `x1`..`x5`) to unlock the **North Vault Exit Gate**, then escape through the archway!

## Hazards

1. **Patrolling Sentinel** (`Sentinel_Corridor`): sweeps horizontally across the central corridor.
2. **Pulse Beacon** (`Trap_Beacon_Pulse` + `Trap_Beacon_Ring`): rhythmic 2-second cycle — idle → bright expanding telegraph ring → scorching active blast.
3. **Vault Stalker** (`Stalker_Guard_Sanctum`): prowls the northern sanctum, telegraphs when it spots you, lunges along the locked vector, then recovers.

## Audio (Procedural SFX + Freeverb Mixer)

7 deterministic 44.1 kHz 16-bit mono WAV cues synthesized by [`scripts/dev/make_sfx.py`](../../scripts/dev/make_sfx.py) and wired via `engine.audio_mixer@1` + `play_cue(...)`: `dash`, `relic`, `combo`, `hit`, `gate_unlock`, `victory`, and `loss` (with vault Freeverb reverb on relic chimes, gate unlock, and fanfare).

## Verify & Export Locally

```bash
kiln health --project examples/ember-vault --compact
kiln test --project examples/ember-vault --compact
kiln feedback --project examples/ember-vault --request tests/escape_win.scenario.json --compact
kiln why --project examples/ember-vault --scenario tests/hazard_loss.scenario.json --pointer /resources/engine.script_state@1/globals/hp --compact
kiln playtest --project examples/ember-vault --policy compare --runs 30 --compact
kiln see --project examples/ember-vault --compact
kiln export --project examples/ember-vault --target web --output exports/web
```
