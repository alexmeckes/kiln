# Objective and game-flow recipe

`objective_game_flow2d@1` composes the [character](controllable-character.md) and
[interaction](interaction-recipe.md) recipes into an explicit local run. It adds
objective counters, prerequisites, a progress/result HUD, playing/won/failed
phases and a saved restart edge. Game plugins still own effects, rewards, health,
failure policy and their reset logic.

## Install and discover

Register the game's typed reset command and optional failure condition in the
`BehaviorRegistry` before `FeaturesPlugin`. After the interaction recipe:

```rust
builder.add_plugin(engine_runtime::recipes::ObjectiveGameFlowPlugin)?;
```

Rebuild matching native and Wasm artifacts. Discover through CLI `engine discover`,
MCP `engine_discover` or HTTP `/api/discover`:

```json
{"operation":"get","kind":"recipe","name":"objective_game_flow2d@1"}
```

The descriptor exists even when `available:false`. Preparation reports
`game_flow_recipe_unavailable` in that case; it never installs a plugin, compiles
or runs startup. Use the `character` operation schema for exact request shapes.

## Guarded preparation

First author the character, interaction targets and any game-owned callback
recipients. Observe the scene with `engine inspect --source-only --project ROOT
SCENE`. Submit through `engine character --project ROOT --request REQUEST.json`,
MCP `engine_character`, or HTTP `/api/character`:

```json
{
  "operation": "prepare_game_flow",
  "scene": "scenes/main.scene.json",
  "document_revision": "ORIGINAL_DOCUMENT_REVISION",
  "validation_catalog": "ORIGINAL_VALIDATION_CATALOG",
  "options": {
    "actor": "ca200000-0000-4000-8000-000000000001",
    "key": "KeyN",
    "flow": {
      "hud": "ca200000-0000-4000-8000-000000000014",
      "objectives": {
        "switches": {
          "label": "Activate switches",
          "targets": [
            "ca200000-0000-4000-8000-000000000010",
            "ca200000-0000-4000-8000-000000000011"
          ],
          "required_count": 2,
          "prerequisites": []
        }
      },
      "win_objectives": ["switches"],
      "won_text": "Run complete — N to restart",
      "failed_text": "Run failed — N to restart",
      "reset": {
        "bindings": [{"name": "door", "entity_id": "ca200000-0000-4000-8000-000000000012"}],
        "call": {"capability": "my_game.reset_run", "target": "door", "arguments": {}}
      }
    }
  }
}
```

Replace the IDs, original guards and illustrative `my_game.reset_run` capability
with the game's registered command. Optional `failure` has the same bound-call
shape but selects a condition. Argument types, required components and bindings
are validated through the shared [behavior contracts](../reference/behaviors.md); neither
callback executes during preparation.

Preparation adds `engine.objective_game_flow2d@1` to the existing interactor,
appends an unused keyboard restart binding and creates a dedicated HUD. It
returns three complete scene operations, original guards and a preparation hash.
Publish them together through ordinary guarded `engine apply`. Retry uncertain
publication with the same request ID/payload; reconsider after a confirmed
conflict. Preparation refuses existing flow components, occupied HUD IDs and
shared keys rather than overwriting them.

After edits, use `{"operation":"validate_game_flow","scene":"scenes/main.scene.json"}`.
Check `result.passed`. Ordinary scene admission runs the same wiring checks:
missing targets/objective names, cycles, reused target ownership, invalid counts,
unknown callbacks, invalid arguments/bindings, dedicated HUD ownership, restart
input collisions and declared writes to recipe-owned state. Validation does not
prove arbitrary Rust callbacks obey their declarations.

## Objectives and phases

- One local run, on the existing interactor. Between 1 and 32 objectives, keyed
  by 1–64 ASCII letters/digits/underscores. Each has a printable label of at most
  96 UTF-8 bytes. The complete source is bounded to 64 KiB.
- At most 64 distinct interaction target UUIDs across the objectives. Each target
  belongs to the interactor and to at most one objective. `required_count` is
  between one and that objective's source count. Unlisted interactions may still
  run while playing, but contribute no objective progress.
- A completed `InteractionProgress` is the explicit source receipt. Count it once;
  never infer progress from labels, proximity, the diagnostic ring or repeated
  button presses. Partial hold progress does not count. No arbitrary counter
  mutation API, quest scripting language or automatic reward policy is added.
- All prerequisites must complete before an objective's interactions become
  eligible. Eligibility also respects each target's own condition. A completed
  objective disables its remaining sources. Updated prerequisite availability is
  used on the next interaction tick. Graph order is independent of authored/map
  order; cycles are rejected.
- Objectives update after interaction completion and before UI. All configured
  `win_objectives` complete to enter `won`. The optional game condition is sampled
  after interaction effects; `true` enters `failed`, taking precedence if victory
  and failure happen together. The observation is saved.
- Terminal states latch until explicit restart. They suppress recipe movement,
  respawn and interaction input. They do not pause the whole engine or stop
  unrelated game systems; those systems can read `GameFlowState.phase` and should
  honor it when their game requires that policy.
- The dedicated HUD binds `engine.game_flow_state@1` at `/hud` with `{value}`.
  Playing shows completed/total objectives and the first unlocked unfinished
  objective in name order. Terminal UI shows authored result text (1–128 bytes).
  Per-objective count/unlocked/complete fields remain available in `/objectives`.
  Adjust the prepared rectangle/text style through ordinary UI operations and
  check the game's target viewports with `engine ui-layout` / `engine verify`.

## Restart, pause and saves

`game_flow.restart` uses exactly one positive keyboard binding on the actor.
It cannot share its key with another authored binding. Kernel pause remains the
only pause authority: a paused run does not consume restart or advance objectives.

On a restart press edge, `recipe.game_flow.controls` runs before character control
and physics. It executes the explicit game reset command, returns the actor to
its configured spawn, restarts idle animation, clears character counters and all
owned interaction holds, and clears objective/failure state. The camera follows
the completed physics pose as usual. The run's restart counter increments once.
Held movement, respawn, interaction and restart controls must all return neutral
before the recipe accepts gameplay again. Holding restart cannot repeat its
callback, including after restoring a checkpoint containing that held edge.

This is an **in-place run reset**. The simulation clock, RNG, unrelated entities,
other subsystem state and full physics solver history continue. It is not a fresh
scene/solver reload. The explicit game command must reset its own doors, rewards,
health, timers or other run state using the appropriate subsystem adapters. See
[physics reset guidance](../reference/top-down2d.md#restarting-or-respawning-an-actor). A command
that declares writes to recipe-owned state is rejected; trusted Rust callbacks
must still obey scheduling and authority. Callback failures quarantine the runtime
and prevent another step or checkpoint, rather than rolling back arbitrary writes.

Exact checkpoints preserve source identity, objective counts, phase, failure
observation, restart counter/edge and neutral-input barrier, alongside interaction
and complete solver state. Restore validates counts against interaction receipts
and recomputes expected UI/phase without executing callbacks or resampling failure.
Game plugins should validate their effects against completion/reset receipts too;
the fixture demonstrates this. Live source edits cannot silently repin state,
even on restart. Cross-build progress migration uses the separate explicit
[durable progress contract](../architecture/progress-saves.md).

## Verification

```sh
cargo test -p engine_runtime --test it --locked -- game_flow_recipe::
cargo test -p engine_cli --test it --locked -- game_flow_recipe::
node scripts/check-game-flow-recipe.mjs test-results/NEW_GAME_FLOW_PROOF
```

The proof extends the same character/two-switch/door fixture, with game-owned
reset and out-of-bounds failure callbacks. Full native/Wasm checkpoints compare
exactly. Chromium and WebKit use physical keyboard input through shipped
`GameHost`, Rust/DOM HUD layout, actual save/load buttons and `SaveSlots`/IndexedDB.
They save and reload the page with won, held-restart and failed saves; restore
one completed objective source, finish again, and verify no duplicated effects.
The entire captured input/save/load/reload tape replays natively to the same final
checkpoint. Browser/server cleanup failures are reported.

This creates no game project, export or separate compiler cache. It retains scoped
reports, tapes, saves and screenshots in the requested fresh evidence directory.
The canvas is fixture visualization, not GPU renderer or standalone packaging
acceptance. Requires installed Playwright browsers, the pinned toolchain/bindgen
and at least 12 GiB free; follow [build storage discipline](build-storage.md).
