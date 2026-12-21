# Controllable character recipe

`controllable_character2d@1` composes existing engine systems into one local,
controllable top-down character: swept-circle movement, idle/move sprite clips,
a following camera, a respawn counter HUD, and the application's existing pause
control. Game code still owns health, death, objectives and when to request respawn.
This is an opt-in engine plugin and a guarded authoring recipe, not another game.

## Install and discover

In the selected game's existing native/Wasm application factory, register controls
and prerequisites before the recipe. Do not register controls or plugins a second
time if the factory already installs them:

```rust
builder.enable_player_controls("pause")?;
builder.add_plugin(engine_physics2d::Physics2dPlugin)?;
builder.add_plugin(engine_features::FeaturesPlugin)?;
builder.add_plugin(engine_runtime::recipes::ControllableCharacterPlugin)?;
```

Explicitly rebuild matching native and Wasm artifacts after changing the factory.
Discover through `engine discover --project ROOT --request REQUEST.json`,
MCP `engine_discover`, or HTTP `POST /api/discover`:

```json
{"operation":"get","kind":"recipe","name":"controllable_character2d@1"}
```

The descriptor includes `available`, `missing`, installation instructions,
actions, system ordering, ownership and authoring operations. It remains visible
when the selected application has not installed the plugin; `available:false`
is not permission to author unregistered components. Preparation/validation then
fail with `character_recipe_unavailable`. Discovery and preparation never compile
or run gameplay startup; a manifest project must have a current selected build.

## Prepare and publish

1. Import your atlas with `engine asset-import --project ROOT --path sources/atlas.png`.
   Use the returned `result.asset_id`, not a source path.
2. Use `engine inspect --source-only --project ROOT SCENE` to observe the destination
   without startup, and retain its original `document_revision` and
   `validation_catalog`. Choose four fresh stable UUIDs for actor, visual, camera
   and HUD. The recipe does not replace an existing character or camera.
3. Fetch `kind:"operation", name:"character"` for the request schema. Submit
   `engine character --project ROOT --request REQUEST.json` (or `engine_character`
   / `POST /api/character`) with this shape:

```json
{
  "operation": "prepare_controllable",
  "scene": "scenes/main.scene.json",
  "document_revision": "ORIGINAL_DOCUMENT_REVISION",
  "validation_catalog": "ORIGINAL_VALIDATION_CATALOG",
  "options": {
    "actor": "ca200000-0000-4000-8000-000000000001",
    "visual": "ca200000-0000-4000-8000-000000000002",
    "camera": "ca200000-0000-4000-8000-000000000003",
    "hud": "ca200000-0000-4000-8000-000000000004",
    "texture": "IMPORTED_TEXTURE_SHA256",
    "spawn": [0, 0],
    "max_speed": 3,
    "idle_clip": "idle",
    "move_clip": "move",
    "animation": {
      "frames": {
        "standing": {"uv_rect": [0, 0, 0.5, 1]},
        "stride": {"uv_rect": [0.5, 0, 1, 1]}
      },
      "clips": {
        "idle": {"looped": true, "frames": [{"frame": "standing", "duration_ticks": 6}]},
        "move": {"looped": true, "frames": [{"frame": "standing", "duration_ticks": 3}, {"frame": "stride", "duration_ticks": 3}]}
      },
      "initial_clip": "idle",
      "autoplay": true
    }
  }
}
```

Replace the texture and guards; frame rectangles must describe your actual atlas.
The [fixture options](../../scripts/fixtures/controllable-character-options.json)
provide a complete machine-readable example using the tiny existing test texture.
Options are capped at 256 KiB; existing scene and animation limits still apply.

The response contains `passed:true`, four `entity.create` operations, a
`preparation_hash`, and the original observation. It validates the complete merged
scene and imported assets without writing it. Publish the returned operations
using ordinary `engine apply`, preserving the original document/catalog guards.
For `project.apply`, set `params.documents[document_id]` to that original revision,
`params.validation_catalog` to the original catalog, and `params.operations` to
the exact returned array. Reuse the same request ID and payload for an uncertain
retry. A confirmed conflict requires inspecting and reconsidering; do not blindly
refresh guards. See [agent authoring](agent-quickstart.md).

Validate a published or edited scene:

```json
{"operation":"validate_controllable","scene":"scenes/main.scene.json"}
```

Check `result.passed`, not only transport `ok`. `diagnostics` identify component
paths and corrective actions. Missing bindings, aliased UUIDs, wrong parenting,
missing clips/input/HUD bindings, and conflicting local movement components fail
both this check and ordinary scene admission. A scene without a recipe actor
reports `character_missing`; installing the plugin alone does not require every
scene to contain a character.

## Runtime ownership and limits

- W/A/S/D map to `character.move_x`/`character.move_y`; diagonals are clamped by
  the existing top-down motor. R maps to `character.respawn`. Escape maps to the
  application's registered pause action, including a custom action name.
- Recipe controls run before `physics2d.step`. The motor owns collision and actual
  displacement. Presentation follows completed movement before sprite animation
  and UI resolution: pushing against a wall selects idle, not walking in place.
- Respawn teleports the actor to its configured XY spawn and submits zero motor
  intent for that tick. It never writes solver velocity, caches or receipts.
  Keep spawn positions clear of obstacles. Holding R does not repeatedly respawn;
  release and press again to rearm. Game code can request the same logical action.
- Pause uses the kernel's existing control flow. The respawn edge and count,
  animation clock, camera and complete physics solver state survive checkpoints.
  Release observations during paused simulation follow normal kernel semantics;
  no gameplay system runs while paused. Saves remain bound to simulation identity.
- One local actor per composed scene; actor and camera are unparented, unit-scale
  and unrotated. The sprite is a direct nonphysical child. The dedicated HUD binds
  `engine.controllable_character_state@1` at `/respawns`. Size the sprite separately.
  This recipe does not support platforming, 3D, networking, or automatic death.
- Conflicting components on bound entities are rejected. Trusted custom systems,
  cross-entity animation/sequence writers and game callbacks must still respect
  exclusive movement, sprite-clip and camera authority; metadata cannot prove
  arbitrary Rust callback behavior.

The [interaction recipe](interaction-recipe.md) attaches explicit targets, typed
completion actions and a dedicated prompt HUD to this character. Its extended
fixture adds real Chromium/WebKit keyboard and DOM UI checks.

## Small-fixture evidence

```sh
cargo test -p engine_runtime --test it --locked -- controllable_character::
cargo test -p engine_cli --test it --locked -- controllable_character::
node scripts/check-controllable-character.mjs test-results/NEW_CHARACTER_PROOF
```

The proof uses four recipe entities and a wall, reuses the SDK build cache and
compares full native/Wasm checkpoints and snapshots exactly. It covers mapped
input, diagonal speed, collision, blocked idle selection, camera following,
pause/JSON save continuation, HUD updates and held respawn restoration. CLI tests
cover discovery with/without installation, MCP/HTTP equivalence, read-only preparation,
guarded apply/retry, stale guards, duplicate IDs and rejection of broken wiring.
This is headless simulation evidence, not a browser rendering or device-input test.
No game project or disposable compiler cache is created. Follow the
[build storage policy](build-storage.md) before and after running it.
