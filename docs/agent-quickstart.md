# Agent quickstart

The CLI, MCP server, and browser Studio share the same project operations and durable scene transaction layer. Discover capabilities and schemas before editing. Use the generic runtime catalog to discover a scene's systems, resources, and logical actions; stable UUIDs and versioned component names are the public addresses.

## Connect and prove the complete workflow

```sh
cargo build -p engine_cli --locked
./scripts/build-web.sh
python3 scripts/check-agent-workflow.py
```

The executable workflow starts a real MCP subprocess against a temporary project. It creates an empty scene, authors physics bodies, checks retry deduplication and stale guards, asserts the simulated result and collision evidence, tests failure reporting, undoes an edit, imports a GLB, and verifies an exported build's payload hashes. No browser clicking is required for these operations.

Launch `target/debug/engine mcp --project /absolute/project --web /absolute/engine/web` from any MCP client supporting the 2025-11-25 stdio protocol. Send `initialize`, `notifications/initialized`, then `tools/list`. Messages are newline-delimited JSON-RPC; stdout is reserved for protocol responses. Each tool supplies a JSON input schema. Tool responses contain an `{ok,result}` or `{ok:false,error}` envelope in `structuredContent`, with a text equivalent.

| Tool | Purpose |
| --- | --- |
| `engine_project`, `engine_schema` | Discover scenes, limits, authoring schema and transaction schema |
| `engine_inspect` | Read source, exact revision, semantic revision and composed runtime catalog |
| `engine_scene_create` | Create an empty scene or arena template at a fresh project-relative path |
| `engine_apply`, `engine_undo` | Commit structural transactions and guarded undo |
| `engine_assets`, `engine_asset_import` | List assets; import a project-local GLB into content-addressed storage |
| `engine_simulate` | Run the bundled compatibility input format and return a checkpoint |
| `engine_debug` | Isolated sessions, guarded stepping, bounded queries, event traces, replay and evidence bundles; see [debugger guide](debugger.md) |
| `engine_scenario` | Run named actions and assert generic components, resources and events |
| `engine_export` | Export a selected scene, runtime, referenced meshes and hash manifest |

The HTTP service uses the same `Project` methods. Start it with `cargo engine serve --project . --web web --port 4180`. Studio saves immediately through those operations. Studio polls external authored changes, and `engine dev` watches Rust builds while preserving the last successful application. Debugger experiments remain pinned to their original scene/build.

## Create, inspect, edit, verify, undo

Build the CLI once with `cargo build -p engine_cli --locked`. Run the following Python example from the repository root. It creates a new temporary project, discovers the player, increases speed, verifies the authored value, recovers the durable receipt, and undoes the edit. It never edits the checked-in arena.

```python
import json
import subprocess
import tempfile
from pathlib import Path

engine = Path("target/debug/engine").resolve()
root = Path(tempfile.mkdtemp(prefix="engine-example-"))
project = root / "game"
scene = project / "scene.json"

def call(*args):
    process = subprocess.run([str(engine), *map(str, args)], capture_output=True, text=True)
    response = json.loads(process.stdout)
    if not response["ok"]:
        raise RuntimeError(response["error"])
    return response["result"]

call("new", project)
before = call("inspect", scene)
player_id, player = next(
    (key, value) for key, value in before["scene"]["entities"].items()
    if "game.player@1" in value["components"]
)
speed = player["components"]["game.player@1"]["speed"]
request = {
    "protocol_version": "1.0",
    "request_id": "increase-speed-1",
    "method": "project.apply",
    "params": {
        "documents": {before["document_id"]: before["document_revision"]},
        "validation_catalog": before["validation_catalog"],
        "operations": [{
            "op": "component.set",
            "document_id": before["document_id"],
            "entity_id": player_id,
            "component": "game.player@1",
            "pointer": "/speed",
            "expected": speed,
            "value": speed + 1,
        }],
    },
}
request_path = root / "request.json"
request_path.write_text(json.dumps(request))
receipt = call("apply", scene.name, "--project", project, "--request", request_path)
assert call("apply", scene.name, "--project", project, "--request", request_path) == receipt
after = call("inspect", scene)
assert after["scene"]["entities"][player_id]["components"]["game.player@1"]["speed"] == speed + 1
print(call("simulate", scene, "--ticks", 300, "--seed", 17)["snapshot"]["state_hash"])
assert call("transaction", scene, "--request-id", "increase-speed-1") == receipt
call("undo", scene.name, "--project", project, "--transaction", receipt["transaction_id"], "--request-id", "undo-speed-1")
assert call("inspect", scene)["document_revision"] == before["document_revision"]
print("Edited, verified, and restored:", scene)
```

An edit requires both the current exact-byte document revision and expected field value. Validation runs on the complete candidate scene before commit. Retrying the same request ID with the same normalized request returns the recorded receipt; reusing it for a different request fails. A stale revision fails without overwriting newer content. Undo is another guarded transaction and refuses if the scene no longer matches that transaction's output.

Use `engine apply scenes/example.scene.json --project ROOT --request edit.json` and the equivalent `undo --project ROOT` to enforce project-relative paths and asset existence/integrity, matching HTTP/MCP. Omitting `--project` retains a legacy single-file edit mode that validates scene structure but cannot resolve a project asset root.

Transactions support `entity.create`, `entity.delete` (reject children or cascade), `entity.rename`, `entity.reparent`, `component.add`, `component.remove`, `component.set`, and `scene.replace`. A batch can create an entity and all required components atomically. Cyclic component requirements such as rigid-body/collider are validated against the whole candidate. Scene ID is preserved by replacement. Transactions currently cover one scene document; cross-file transactions remain future work. Prefab source writes and scene instantiation/rebase have their own guarded operations, described below.

## Named actions and assertions

Run `cargo engine scenario --project . --request examples/physics.scenario.json`, or call `engine_scenario` with `{"request": <scenario object>}`. A scenario has a project-relative `path`, bounded `ticks`, optional `seed` and `actions`, and 1–128 assertions:

```json
{
  "path": "scene.json",
  "ticks": 120,
  "seed": 17,
  "actions": [{"actions": {"move_x": 1, "dash": 1}}],
  "assertions": [
    {"path": "/tick", "op": "eq", "value": 120},
    {"path": "/fault", "op": "eq", "value": null},
    {"path": "/resources/game.arena.state@1/score", "op": "gte", "value": 0}
  ]
}
```

Use only action names declared in `runtime_catalog.actions`. Frames are indexed by tick; missing frames are neutral. Unknown names and out-of-range values fail with evidence. Input names are an engine facility; this example's actions belong to the arena plugin.

Assertions address the generic snapshot with JSON pointers, including `/scene/entities/<uuid>/components/<component>/<field>` and `/resources/<resource>/<field>`. Operations are `eq`, `lt`, `lte`, `gt`, `gte`, and `exists`. An assertion failure is a completed run with `passed:false`, expected/actual values, and the state hash. **Always check `passed`**, even when the transport envelope says `ok:true`. A runtime fault reports the completed tick and diagnostic; it does not masquerade as a passing assertion.

Scenarios accept up to 100,000 ticks on CLI/MCP and 10,000 over HTTP. Seed range is 0–4,294,967,295. Event observations are bounded recent history, so long-run assertions should prefer durable component/resource counters when available.

## Compatibility inputs and evidence

`simulate --inputs frames.json` accepts an array with one input object per tick, for example:

```json
[
  {"move_x": 1, "move_z": 0, "dash": true},
  {"move_x": 1, "move_z": 0, "dash": false}
]
```

Missing trailing frames mean neutral input. Extra frames beyond `--ticks` are rejected. Axes must be finite and between -1 and 1. A run is capped at 100,000 ticks. The result contains the final snapshot, state hash, bounded recent event log, authored revisions, seed, and a complete checkpoint. `--output` writes the result to a new file.

Use stable entity UUIDs, not labels or ECS indices. Scene diagnostics include a code, path, and message. Read errors, repair the request, and obtain a fresh revision after a conflicting edit; blindly replacing the guard defeats its purpose.

## Browser observations

The default workbench exposes `window.engineStudio` for local inspection and controlled stepping. It exposes `ready`, `scene`, `state`, `catalog`, `snapshot`, guarded `apply`, play/stop/pause, named `actionStep`, checkpoint/restore, and `runScenario`. The standalone `?play=1` view does not expose it. The bridge is an in-page development aid, not a network protocol or persistence service.

Frame rate, browser visibility, and GPU rendering never advance simulation independently: the host explicitly admits fixed ticks. Read-only snapshot and render calls do not mutate gameplay state. Checkpoint compatibility requires the same initial scene revision and declared runtime catalog. Manifest-based builds include the project/SDK source identity in the runtime catalog. Legacy custom builders must set an application identity or version their declared IDs for behavior changes. No save migration is implicit. Registered resources and physics solver state are captured. Returned system errors quarantine the runtime until reset/restore; arbitrary callbacks are not rolled back transactionally.


## Independent projects and builds

`engine new PATH --template game` creates `engine.toml`, a game crate and generated native/Wasm entrypoints. `engine build --project PATH` compiles both targets, validates the application registry and entry scene, and publishes a hash-addressed build. `engine dev --project PATH --port 4180` watches code and retains the last successful service during a compiler failure. `engine test --project PATH` runs the game crate tests and the manifest's scenario files. Inspect `engine build-status --project PATH` for status, source/build hashes, stale state, structured compiler diagnostics and primary spans. The matching MCP tools are discoverable through `tools/list`.

Custom game code is trusted Rust. Keep game rules in `game/src/lib.rs`; return an `EngineBuilder` from `build()`. Compose `PhysicsPlugin` before `FeaturesPlugin` to order animation before physics, then explicitly order gameplay systems relative to physics and feature systems. The generated `application()` adds compile identity automatically. Do not modify engine registries to add game-specific components.

## Reusable content

`engine prefab OP --project ROOT --request REQUEST.json` and MCP `engine_prefab_OP` expose `list`, `put`, `capture`, `instantiate` and `rebase`. HTTP uses `GET /api/prefabs` for listing and `POST /api/prefabs/OP` for mutations. CLI listing needs no `--request` file. List returns source paths, IDs, revisions and full templates. Every mutation requires a unique `request_id`; retry the same uncertain request unchanged.

- `put`: `{path, expected_revision, template, request_id}`. Null revision creates a new source; otherwise supply the observed template revision.
- `capture`: `{path, expected_revision, scene, expected_scene_revision, entity_ids, template_id, label, request_id}`. Roots and descendants are captured; `expected_scene_revision` is the inspected scene’s exact-byte `document_revision`. Entity UUIDs become template-local IDs; expansion remaps declared entity references.
- `instantiate`: `{scene, expected_revision, source, instance, request_id}`. Instance fields are `id`, `template_id`, `parent`, `transform`, `source` and `overrides`.
- `rebase`: `{scene, expected_revision, instance_id, source, request_id}`. Preserves anchor placement and declared overrides, rejects untracked child edits and stale override targets, and uses archived template revisions to establish provenance.

Instantiate/rebase read the latest prefab source while holding the content lock, then record the exact generated intent for retries. `expected_revision` guards the destination scene; it does not pin a previously inspected prefab source version.

A linked instance has a stable anchor and deterministic child IDs. Override operations are `set_property`, `set_component`, `remove_component` and `set_label`; they address template-local UUIDs. Custom component descriptors may declare `entity_references` JSON pointers for reference remapping. Sources and instance updates are separate transactions; updating a source does not silently rewrite all scenes.

The feature catalog documents `engine.animation@1`, `engine.ui@1`, `engine.audio_source@1` and `engine.input_map@1`. Their runtime state is serializable and observable through generic scenarios. UI binds a registered resource's scalar JSON pointer using a literal `{value}` format token. Device input maps produce named actions in Rust; scenarios can supply those actions directly without browser input emulation.

Materials reference PNG/JPEG asset IDs through `color_texture`; audio sources reference WAV IDs through `asset`. Content-addressed asset import, integrity checks, metadata and export support meshes, textures and audio. Engine saves contain complete checkpoints plus format/version/checksum. Browser `engineStudio.save(slot)`, `load(slot)`, `listSaves()`, `saveJson(label)` and `loadSaveJson(json)` expose the same validated save contract used by the UI. IndexedDB holds browser slots; native Rust applications can serialize `Simulation::save_game` and restore through `load_game`. Rebuilt code or a changed initial scene requires an explicit migration outside this initial save profile.
