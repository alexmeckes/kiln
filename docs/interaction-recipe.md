# Local interaction recipe

`interaction2d@1` adds explicit target selection, hold/press progress, typed
completion commands and prompt UI to the [controllable character](controllable-character.md).
It composes the existing `HoldInteraction` and `BehaviorRegistry`; game plugins
own eligibility, rewards, doors and inventory policy. Duration one is a press
interaction; longer durations require held input over active fixed ticks.

## Install and discover

Register custom typed commands/conditions in the application's `BehaviorRegistry`
before installing `FeaturesPlugin`. Retain the built-in registry contracts; use
`engine_runtime::gameplay_behavior_registry()` when the application needs the
engine's combined physics/animation adapters. After the character plugin, add:

```rust
builder.add_plugin(engine_runtime::recipes::InteractionRecipePlugin)?;
```

Rebuild matching native/Wasm artifacts explicitly. Existing character controls
continue to own movement, camera, pause and respawn. No second pause action is
registered. Discover through CLI `engine discover`, MCP `engine_discover`, or
HTTP `/api/discover`:

```json
{"operation":"get","kind":"recipe","name":"interaction2d@1"}
```

Read `available` and installation guidance first. An absent plugin produces
`interaction_recipe_unavailable`; discovery and preparation never install it or
compile. Find command/condition descriptors through
`engine behavior --project ROOT --request REQUEST.json` with
`{"action":"inspect","scene":"scenes/main.scene.json"}`. Capability descriptors
include argument types, required target components, declared reads and writes.

## Guarded authoring

Create the character with its recipe. Author the target entities and game-owned
effect recipients first, including transforms and any components required by
callbacks. Then use `engine inspect --source-only --project ROOT SCENE` to capture
the original destination revision/catalog without startup. Fetch the `character`
operation schema through focused discovery.

Submit `engine character --project ROOT --request REQUEST.json`, MCP
`engine_character`, or HTTP `/api/character`:

```json
{
  "operation": "prepare_interaction",
  "scene": "scenes/main.scene.json",
  "document_revision": "ORIGINAL_DOCUMENT_REVISION",
  "validation_catalog": "ORIGINAL_VALIDATION_CATALOG",
  "options": {
    "actor": "ca200000-0000-4000-8000-000000000001",
    "hud": "ca200000-0000-4000-8000-000000000013",
    "key": "KeyE",
    "targets": {
      "ca200000-0000-4000-8000-000000000010": {
        "radius": 0.6,
        "prompt": "Hold E: open door",
        "unavailable_prompt": "Door unavailable",
        "hold": {"duration_ticks": 30, "on_release": "retain", "on_ineligible": "reset"},
        "completion": {
          "bindings": [{"name": "door", "entity_id": "ca200000-0000-4000-8000-000000000012"}],
          "call": {"capability": "my_game.open_door", "target": "door", "arguments": {}}
        }
      }
    }
  }
}
```

Replace IDs, guards, key, prompts and the registered command. `my_game.open_door`
is illustrative, not a built-in capability. `eligibility` optionally supplies a
second bound call referring to a registered condition. Each bound call has an
explicit `bindings` table and a `call`; `call.target` is a binding name, omitted
for the interaction target itself. Arguments use existing typed
`BehaviorArgument` literals or entity bindings. Parameter arguments are not
supported by this recipe; UUID text must never masquerade as a scalar argument.
The selected capability's exact argument set and required components are checked
before publication. Preparation does not execute commands or conditions.

Preparation attaches `engine.interactor2d@1` to the existing character, appends
one keyboard binding, attaches target components to existing target entities and
creates a dedicated HUD. It rejects an already-used actor key/action, existing
recipe configuration, and an existing HUD UUID. It returns exact `operations`, a
`preparation_hash`, and the original document/catalog guards without writing the
scene. Publish all operations together with ordinary `engine apply`; preserve
the original guards and reuse the request ID/payload for uncertain retries.
Confirmed conflicts require a fresh observation and reconsideration.

Validate after edits with:

```json
{"operation":"validate_interaction","scene":"scenes/main.scene.json"}
```

Check `result.passed`, not just transport `ok`. Structured diagnostic paths cover
missing or orphan targets, multiple owners, HUD/input ownership, unknown
commands/conditions, missing bindings, wrong typed arguments and declared writes
to recipe-owned movement/presentation or interaction state. Ordinary scene
admission and guarded publication run the same checks. A valid scene without an
interactor reports `interaction_missing` through this explicit validation command.

## Selection, ordering and saved state

- One local interactor and 1–64 explicitly owned targets. Range is world-space XY
  point distance, radius 0.01–100 meters, using composed positions after physics.
  It does not imply collision overlap, reachability or line of sight. Use an
  explicit registered condition when those restrictions matter.
- Among in-range eligible unfinished targets, select distance then stable UUID.
  If none qualify, the closest in-range target supplies unavailable/completed
  feedback. The authored array order does not break ties.
- Sample all positions and conditions before executing a completion. Losing
  selection follows `on_ineligible`; releasing follows `on_release`. Switching
  targets while held requires release before the new target advances. Completion
  also arms that release requirement, preventing one held input from chaining.
- Recipe processing follows completed character/physics movement and precedes
  UI, audio, particles and trails. Commands must respect subsystem scheduling:
  request physics changes for the next tick; do not rewrite completed solver
  output. Custom callbacks are trusted and declared access metadata is advisory.
- The dedicated HUD binds `engine.interaction_state@1` at `/prompt`. The resource
  also exposes `selected`, `status` and `progress_percent` for additional UI.
  Prompts are authored strings, with bounded recipe progress/completion feedback.
- Pause stops the owning schedule. Respawn interrupts the current interaction
  and requires release if held, but never rearms completed targets or clears
  game-owned rewards. A fresh run is an explicit application decision; the optional
  [objective/game-flow recipe](objective-game-flow.md) coordinates in-place
  restart with a mandatory game-owned reset command.
- Each target's entire hold counter/configuration is source-pinned checkpoint
  state. Selection, held/release latches, respawn observation and resolved prompt
  are saved too. Restore validates them without re-evaluating eligibility or
  replaying completion. Changing a live target's configuration requires a fresh
  runtime; no silent repinning or cross-build save migration is provided.
- Completion executes once, synchronously with the hold boundary. A callback
  failure propagates to engine quarantine, preventing another step or checkpoint.
  Game plugins must validate relationships between completion and their own
  rewards/effects; the recipe cannot infer arbitrary callback policy.
  This guarantee concerns registered simulation state; it does not make external
  network/file side effects transactional or exactly once.

## Focused verification

```sh
cargo test -p engine_runtime --test it --locked -- interaction_recipe::
cargo test -p engine_cli --test it --locked -- interaction_recipe::
node scripts/check-interaction-recipe.mjs test-results/NEW_INTERACTION_PROOF
```

The proof extends the existing character-and-wall fixture with two switches and
a door receipt. Fixture-only commands implement the door policy; they are not
built-in game rules. The SDK native and release-Wasm example must produce exactly
equal checkpoints. Chromium and WebKit then send actual keyboard events through
the shipped `GameHost`, resolve/render HUD text through Rust and the shipped DOM
UI, and roundtrip saves through `SaveSlots`/IndexedDB. Captured physical samples
and save/load operations replay natively to an exactly equal final checkpoint.

Cases include range interruption, release retention, unavailable target feedback,
respawn, pause, saving halfway, target switching while held, two completion calls
and no duplicates after restoring completed state. Evidence retains input tapes,
full results, browser screenshots and a scoped report. The canvas is a fixture
visualization, not GPU-renderer or standalone-player acceptance. No game project,
export or disposable compiler cache is created. The helper closes browsers/server
on success and failure and reports cleanup errors. Use a fresh output directory,
the pinned bindgen CLI and installed Playwright browsers; follow
[build storage discipline](build-storage.md).
