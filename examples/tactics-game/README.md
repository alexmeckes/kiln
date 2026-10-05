# Lumen Tactics

A complete, independent turn-based game built with the engine SDK. Restore three city relays with a two-unit squad. Machinery blocks both movement and sight; each unit gets two action points per turn. The Vanguard is a durable melee unit, while the Scout fires up to four cells away. Defeated guards disappear, surviving squad members heal between missions, and a lost mission can be retried.

## Play and verify

From the SDK repository root:

```sh
cargo run -p engine_cli -- build --project examples/tactics-game
cargo run -p engine_cli -- dev --project examples/tactics-game
cargo run -p engine_cli -- test --project examples/tactics-game
node examples/tactics-game/tools/check_conformance.mjs
```

Open the development URL and enter Play. Click or tap a squad member, then a cyan reachable cell to move or an amber-highlighted enemy to attack. A move spends one action point regardless of its length, up to the unit's movement budget. An attack also spends one point. Guards take their turn when every squad member has spent both points, or when you choose **End turn**. Use **Next** after victory to advance. The final victory screen completes the campaign; **Replay** starts it again.

| Input | Action |
| --- | --- |
| Click / tap | Select, move, or attack at the pointed cell |
| Arrows / WASD | Move the keyboard cursor |
| Enter / Space | Select or act at the cursor |
| Q / Tab | Select the next squad member |
| E | End turn, retry, or continue after victory |
| N | Continue after victory |
| R | Restart the current mission |

The shared browser host's **Save** and **Load** controls preserve the mission, squad health, action points, selected unit, AI queue, and presentation animations. Saves use the engine's catalog/application identity checks; a save from a different compiled game build is not silently migrated.

## Agent entry points

- `engine.toml` declares the scene, game crate, and five executable scenarios.
- `scenes/main.scene.json` is the authored scene. `tactics.campaign@1` on controller UUID `20000000-0000-4000-8000-000000000001` is the authoritative campaign used on Play. Edit `/levels/<index>/rows`, `/players`, or `/enemies` through guarded `engine apply` operations. A level has eight rows of ten cells; `.` is normal terrain, `#` is impassable machinery, and `~` costs two movement points.
- `game/src/lib.rs` registers discoverable components, logical actions, resources, and ordered systems. `game/src/rules.rs` owns combat and enemy decisions. `game/src/campaign.rs` owns mission loading. `game/src/view.rs` turns game state into reusable Sprite/Tilemap/UI components.
- The built-in authored board and unit entities are the editor preview of mission one. Play reconstructs them from the campaign. Editing only a preview unit does not change a campaign spawn; edit the campaign component instead.
- Runtime diagnostics and scenario assertions use `/resources/tactics.state@1`. Useful fields are `phase`, `level`, `turn`, `missions_completed`, `selected`, `moves`, `attacks`, and `kills`. Counters accumulate across retries; mission-specific turn/AP/health reset on restart.
- `tests/*.scenario.json` are public logical-action tapes. The campaign tape clears all three missions; defeat intentionally makes the squad pass every turn. `game/tests/gameplay.rs` also verifies movement budgets, blocked cells, attack range/damage/AP, keyboard/pointer controls, invalid campaign data, and checkpoint continuation.

The reusable engine features are the sprite/tilemap renderer, camera framing, integer grid navigation, symmetric line of sight, normalized world-pointer input, responsive UI layout, audio transport, snapshots, and saves. Unit roles, damage, action economy, missions, and enemy decisions stay inside this game crate. Navigation uses deterministic four-neighbor weighted paths; diagonal movement is not part of this game's rules. Guard turns are deliberately paced over fixed ticks so their moves remain legible.

## Reproduce original assets and acceptance tapes

`tools/generate_content.py` created the original pixel atlas and short action sound using only Python's standard library. The files in `assets/` are addressed by SHA-256 and require no external downloads. The generator also rebuilds the initial scene from `content/levels.json`; running it overwrites scene edits, so normal authoring uses guarded project operations.

```sh
python3 examples/tactics-game/tools/generate_content.py
ENGINE_PROJECT_BUILD_ID=1111111111111111111111111111111111111111111111111111111111111111 \
  cargo run --manifest-path examples/tactics-game/Cargo.toml -p game --example record_scenarios
```

The recording driver uses only logical input actions and never mutates simulation state. Regenerate tapes only after reviewing intentional campaign changes. Native/Wasm conformance separately replays the checked-in tapes and compares the complete resulting snapshots, including UI/audio state and all components.
