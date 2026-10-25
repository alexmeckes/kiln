# Agent quickstart

The CLI, MCP server, and browser Studio share project operations and durable scene
transactions. Address entities by stable UUID and components by registered,
versioned name. Discover the selected application's contracts before editing.

| Your task | First step |
| --- | --- |
| Create a game | Follow the [independent-project setup](../README.md#create-an-independent-game), then return here |
| Edit or repair a game | [Select the application](#find-the-right-application), inspect its source and discover only the contracts you need |
| Change the engine | Read [AGENTS.md](../AGENTS.md), then use the [code map](code-map.md#where-to-make-a-change) for the owner, contract and focused checks |

Use [implementation status](implementation-status.md) to distinguish implemented
features from [design proposals](design.md). A historical acceptance record is
evidence for its recorded source and host. For engine changes, read the relevant
[domain invariants](engine-contracts.md) and guide, then run affected checks;
reading or running every guide is unnecessary.

For the first edit:

1. [Select and inspect the application](#find-the-right-application); build explicitly if it is stale.
2. Use [focused discovery](discovery.md) to find the relevant registered types and exact operation contract. Use [a query](#query-authored-sources-before-a-compound-edit) for a cross-document selection, or inspect a single destination directly.
3. Prepare with the original guards. Use [a change plan](#test-a-candidate-before-publishing) when the edit needs baseline/candidate evidence, then publish that exact candidate.
4. Check `result.passed`, retain the request and receipt, and retry an uncertain mutation with the same ID and payload. A confirmed conflict requires reconsidering the edit.

For engine source work, start with [AGENTS.md](../AGENTS.md) and the relevant
[code-map row](code-map.md#where-to-make-a-change). The longer examples below are
references; running every workflow is not a prerequisite to an ordinary edit.

For a local top-down player, start with the [controllable character
recipe](controllable-character.md): discover `kind:"recipe"`, install its opt-in
plugin once, then prepare and validate the complete input/motor/sprite/camera/HUD
wiring through `engine character`. It uses the existing pause and save flow.
Then attach the [interaction recipe](interaction-recipe.md) for explicit targets,
typed completion commands and a prompt/progress HUD; prepare and validate it
through the same guarded character operation. Then attach the
[objective and game-flow recipe](objective-game-flow.md) for explicit completion
sources, prerequisites, result UI and a validated game-owned reset callback.

After a gameplay Rust edit, use `engine feedback --project ROOT --request CASE.json`
for a native-only dev build and supervised assertions/save continuation. Check
`result.passed`; this leaves the selected native/Wasm publication unchanged.
For several checks, use `engine feedback --batch --request BATCH.json` with
`{"cases":[{"id":"case-name","scenario":SCENARIO_REQUEST}]}`. It builds once,
resets runtime state per case and reports every case under one worker deadline.
Follow with `engine verify --mode iteration` for exact parity and full target
verification for device behavior. See [native feedback](native-feedback.md).

For short targeted checks, add `"response":{"mode":"compact","paths":["/tick","/fault"]}`
to a scenario request. This returns bounded assertions and selected state while
preserving full execution/save checks. Check `passed` and `response.truncated`;
use full output for replay. See [scenario feedback](scenario-feedback.md).

## Import, prepare, verify

- Start with `engine doctor --project ROOT --target web` (or a native/mobile target)
  for [structured static diagnostics](project-doctor.md). It never builds or runs
  startup; stale selected applications block their dependent checks. Inspect
  `result.passed`, coverage and remediation before continuing.

- `engine asset-import --project ROOT --path sources/atlas.png` uses the same
  import as MCP. The source must be inside the project. Use **`result.asset_id`**
  in components, not `id`; identical imports safely return the same receipt.
  `engine assets --project ROOT` lists existing imports.
- `engine sprites --project ROOT --request REQUEST.json` supports guarded
  `action:"prepare"` with a pixel `[x,y,width,height]` rectangle and decoded image
  bounds. See [sprite setup](sprites.md#set-up-a-sprite-from-image-pixels).
- `engine ui-layout --project ROOT --request REQUEST.json` exposes Rust layout
  diagnostics. See [UI](ui.md) for anchors, clipping and measured text.
- After edits, **`engine verify --project ROOT --output ROOT/.engine/evidence/NEW`**
  runs the complete workflow, including UI checks at three viewport sizes.
  Add `--mode iteration` during development to run the dev build, tests, authored
  UI and native/Wasm parity/save checks without release export or a browser.
  Iteration success reports `full_acceptance:false`; full acceptance uses the
  default full mode for the selected target. Web requires both browser backends;
  `--target macos` requires native package/device checks on the current Mac.
  Configure a project browser hook and explicit UI allowances in `verification.json`;
  see [verification](game-verification.md). Every invocation needs a fresh output.

## Repair an existing project

Start with `doctor` for the intended target, then source-only `inspect` and
focused discovery. Restore missing asset references using the source import's
`asset_id` and a guarded component edit. A binding can name a valid action and
still implement the wrong behavior: compare the intended control with its
physical-input browser hook, not just static validation.

Keep press-edge history in serialized game state when it affects continuation.
Test saves taken while an action is held, including restart/rearm; resetting
that history on restore can fabricate a second press. Preserve the existing
tests and hook, run iteration checks after repair, then full verification for
each supported target (`--target web` and `--target macos` are separate runs).

Read compact verifier findings and scenario summaries before dumping complete
action traces or native save reports. For a failed child stage, follow
`findings[].details.stage_report` and its bounded `causes`; empty stderr does not
mean there is no diagnostic. Distinguish game failures from local permission or
device prerequisites. See the [fresh-agent repair pilot](agent-repair-evaluation.md)
for measured results and limits.

## Find the right application

Set `ENGINE` to the absolute executable path and `PROJECT` to the absolute game
directory. Start with operations that do not build implicitly:

```sh
"$ENGINE" build-status --project "$PROJECT"
"$ENGINE" inspect --source-only --project "$PROJECT" scenes/main.scene.json
```

Use focused discovery below for exact contracts. When you need the full project
or schema inventory, these commands may compile a missing or stale application:

```sh
"$ENGINE" project --project "$PROJECT"
(cd "$PROJECT" && "$ENGINE" schema)
```

`schema` selects the custom application only when the current directory itself contains `engine.toml`; it does not search parent directories. `inspect SCENE` without `--project` resolves the existing scene and searches its ancestors for the nearest manifest. `inspect --source-only --project ROOT SCENE` returns authored content and guards without startup or an implicit build. Outside a manifest project, these commands use the bundled runtime. MCP/HTTP operations use the project root supplied when their service starts.

General project/schema inspection can compile missing or stale manifest applications. Focused `discover`, `doctor`, source-only `inspect` and authored `query` never build; their application-dependent checks require a current selected build. `build-status` recomputes freshness without compiling or selecting a build. See [build effects below](#independent-projects-and-builds) before using project inspection as a polling loop.

Engine commands use `engine.toml` `[build].jobs` (default **2**, range 1–64), so
you do not need to export `CARGO_BUILD_JOBS` between commands. For a stale build,
inspect `invalidation.changed_inputs`, `invalidation.configuration_changes`, and
`rebuild_plan` before following `invalidation.remediation.command`. Configuration
rows name changed keys and hash their values. Changing genuine compiler inputs or
the project job setting still requires a rebuild. See [build settings](build-identities.md#stable-project-build-settings).

Prefer `engine discover --project ROOT --request REQUEST.json` for compact,
explicit-project catalog reads. Unlike the legacy `schema` and `project` calls
above, it never compiles: a missing or stale selected build fails explicitly.
Start with `{"operation":"list","kind":"component","search":"sprite"}`,
then fetch an exact descriptor with
`{"operation":"get","kind":"component","name":"engine.sprite@1"}`.
Use `kind:"operation"` and a command name such as `tiles` for its request schema.
Retain `catalog_revision` on detail requests and the original `next_cursor` on
later pages. [Focused discovery](discovery.md) defines identities, bounds and
exact JSON-pointer lookups.

Keep temporary request JSON in `.engine/scratch/` inside the game project, and generated logs or evidence in `.engine/evidence/`. These output directories are excluded from build and content scans; large reports in ordinary directories add work to Studio reload polling. Keep game source, reusable helpers, authored scenes and regression tests in their normal project directories so they remain discoverable.

Before editing an unfamiliar checkout, inspect `git status --short` and preserve
existing changes. Choose the scene from the project manifest or project response;
`scenes/main.scene.json` above is an example path. Keep the original observation's
document/catalog guards until publication. If source changes, reconsider the
candidate instead of substituting newer guards into the old request.

## Connect through MCP

Launch `target/debug/engine mcp --project /absolute/project --web /absolute/engine/web` from any MCP client supporting the 2025-11-25 stdio protocol. Send `initialize`, `notifications/initialized`, then `tools/list`. Messages are newline-delimited JSON-RPC; stdout is reserved for protocol responses. Each tool supplies a JSON input schema. Tool responses contain an `{ok,result}` or `{ok:false,error}` envelope in `structuredContent`, with a text equivalent.

| Tool | Purpose |
| --- | --- |
| `engine_discover` | Search a bounded registered catalog and fetch exact component/action/resource/system/operation details; never builds or runs game startup |
| `engine_doctor` | Read-only target-aware source, asset and prerequisite diagnostics; see [doctor](project-doctor.md) |
| `engine_project`, `engine_schema` | Discover scenes, limits, authoring schema and transaction schema |
| `engine_change` | Discover the declared suite, prepare immutable scene changes, evaluate synchronously or as a background job, and publish guarded results; see [change plans](changes.md) |
| `engine_query` | Page authored entities or declared asset consumers, then verify the original observation for a complete guarded edit; see [project queries](project-query.md) |
| `engine_inspect` | Read source, exact revision, semantic revision and composed runtime catalog |
| `engine_scene_create` | Create an empty scene or arena template at a fresh project-relative path |
| `engine_apply`, `engine_undo` | Commit structural transactions and guarded undo |
| `engine_transact` | Commit, inspect, recover or undo a guarded group of scene documents; validate its complete candidate world |
| `engine_assets`, `engine_asset_import` | List assets; import project-local GLB, PNG, JPEG or WAV into content-addressed storage |
| `engine_character` | Inspect a GLB's nodes, skins and clips, or prepare entities for one guarded apply; see [character guide](characters.md) |
| `engine_behavior` | Inspect typed command/condition capabilities and prepare authored state machines with original guards; see [behaviors](behaviors.md) |
| `engine_ui_layout` | Inspect resolved rectangles, focus order, typed control values and locale resolution without applying device edits; see [UI](ui.md) and [controls](ui-controls.md) |
| `engine_sequence`, `engine_audio`, `engine_material` | Inspect and prepare property sequences, audio intent and portable material programs through their shared operations; see [sequences](sequences.md), [audio](audio.md) and [materials](material-programs.md) |
| `engine_effects`, `engine_trails` | Inspect and prepare guarded particle emitters and ribbon trails, including isolated previews; see [particle effects](particles.md), [shaped emission](vfx-expansion.md), [trail runtime](trails.md) and [trail authoring](trails-authoring.md) |
| `engine_progress` | Inspect saves, prepare guarded migrations and verify isolated fresh-entry reconstruction without changing live games or save slots; see [progress saves](progress-saves.md) |
| `engine_sprites`, `engine_tiles` | Inspect and prepare sprite clips, level maps, terrain neighbors and animated-tile definitions; see [sprites](sprites.md), [tilesets](tilesets.md) and [animated tiles](animated-tiles.md) |
| `engine_navigation2d` | Inspect grids and prepare guarded world-XY navigation edits; see [routing](navigation2d.md), [following](navigation2d-following.md) and [agent authoring](navigation2d-authoring.md) |
| `engine_world` | Validate a scene graph and discover its pinned scene bundle, revisions and destinations; see [world guide](worlds.md) |
| `engine_simulate` | Run the bundled compatibility input format and return a checkpoint |
| `engine_debug` | Isolated sessions, guarded stepping, bounded queries, event traces, opt-in per-system watched fields, replay and evidence bundles; see [debugger guide](debugger.md#opt-in-watched-fields-around-systems) |
| `engine_scenario` | Run named actions and assert generic state; `mode:"session"` follows a world's scene transitions |
| `engine_export` | Export a selected scene or complete world, runtime, referenced assets and hash manifest |
| `engine_build`, `engine_build_status`, `engine_test` | Compile, observe build freshness without compiling, or run game tests and scenarios |

The HTTP service uses the same `Project` methods. Start it with `cargo engine serve --project . --web web --port 4180`. Studio saves immediately through those operations. Studio polls external authored changes, and `engine dev` watches Rust builds while preserving the last successful application. Debugger experiments remain pinned to their original scene/build.

To verify the complete public workflow after changing these interfaces, build
`cargo build -p engine_cli --locked` and `./scripts/build-web.sh`, then run
`python3 scripts/check-agent-workflow.py`. It uses a real MCP subprocess in a
temporary project to test discovery, authoring, retry/conflict behavior,
simulation, undo, import and export. See the [script guide](../scripts/README.md)
for other targeted checks and their effects.

## Query authored sources before a compound edit

`engine query --project ROOT --request REQUEST.json`, MCP `engine_query` and HTTP
`POST /api/query` share the `query_schema` contract. For example:

```json
{
  "operation": "entities",
  "filter": {"components": ["engine.sprite@1"]},
  "fields": ["/label", "/components/engine.sprite@1/texture"],
  "limit": 25
}
```

All listed components must be registered and present. Add exact `paths`, a
`document_kind` or entity-relative `eq`/`exists` predicates to narrow the result.
Use `{"operation":"asset_consumers","asset_id":"<actual SHA-256>"}` for declared
component references, including custom plugin fields. Reuse `next_cursor` with
the same selection until it is null; all pages pin the full authored inventory.
No query builds, runs startup, writes sources or recovers a pending decision.

For a query-derived edit, retain the first `observation` and submit
`{"operation":"guards","observation": ORIGINAL_OBSERVATION}`. Carry that original
value as `query_observation` into asset pipeline `prepare` or project transaction
`apply`/`apply_content`. Transactions must include the complete returned `read_set`,
including unchanged/nonmatching documents; use `apply_content` when it includes
prefabs or recipes. Prefab sources remain read guards only. A new document or a
changed catalog invalidates the observation even when existing matching rows are
unchanged. On conflict, re-observe and reconsider the edit instead of blindly
refreshing guards. Identical committed retries return their historical receipt.

The scanner remains capped at 64 authored documents and 64 MiB, with no persistent
index. Requests and replies are capped at 64 KiB; oversized selected fields fail
explicitly. See [project queries](project-query.md) for exact row shapes,
null/missing semantics, ownership metadata, bounds and proof commands.

## Test a candidate before publishing

Use `engine change --project ROOT --request REQUEST.json`, MCP `engine_change`,
or HTTP `POST /api/change`. Discover the exact request shapes from `change_schema`
and follow [the change-plan guide](changes.md).

1. Request `{"operation":"suite"}`. Retain its `suite_id`: it pins the exact manifest and declared scenario bytes/order without compiling or running startup.
2. Query the authored sources and obtain the complete original guards. Prepare proposed writes with that observation, read set, validation catalog and suite selection. Manifest projects require the suite; extra cases supplement its tests.
3. Run `evaluate`, or start `job_start` and poll `job_status` for a longer evaluation. Inspect every case and `result.passed`; a completed job can contain failures. Evaluation executes pinned baseline/candidate runtimes and does not publish scenes.
4. Publish the tested candidate. Publication rechecks original content guards, build selection and exact suite sources; changing a scenario can reject publication even when the compiled build remains fresh.

Use returned generations for `job_cancel`/`job_resume` controls and preserve exact
request IDs on retries. Recovery retains completed sides and does not replay an
admitted side whose outcome was lost; use a new evaluation when that side must
run again. Browser captures and play quality are separate evidence from passing
native scenarios.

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

Supply the observed exact-byte `document_revision`, `validation_catalog`, and each operation's preconditions; a field edit includes its expected old value. Validation runs on the complete candidate scene before commit. Retrying the same request ID with the same normalized request returns the recorded receipt; reusing it for a different request fails. A stale revision fails without overwriting newer content. Undo is another guarded transaction and refuses if the scene no longer matches that transaction's output. Do not substitute `scene_revision`, `source_hash` or `build_id` for the document guard; see the [identity contracts](code-map.md#state-and-identity-contracts).

Use `engine apply scenes/example.scene.json --project ROOT --request edit.json` and the equivalent `undo --project ROOT` to enforce project-relative paths and asset existence/integrity, matching HTTP/MCP. Without `--project`, an existing scene inside a manifest project still discovers that project. Outside a manifest project, legacy single-file mode validates scene structure but cannot resolve project assets.

Single-scene transactions support `entity.create`, `entity.delete` (reject children or cascade), `entity.rename`, `entity.reparent`, `component.add`, `component.remove`, `component.set`, and `scene.replace`. A batch can create an entity and all required components atomically. Cyclic component requirements such as rigid-body/collider are validated against the whole candidate. Scene ID is preserved by replacement.

For edits spanning scenes, discover `transaction_schema` and use `engine transact --project ROOT --request REQUEST.json` or MCP `engine_transact`. Supply complete candidate scenes in `writes` and a `read_set` mapping each consumed path to its observed `document_id` and exact-byte `revision`. A null revision requires an absent path; a null write deletes a guarded scene. Include unchanged world members in the read set and select `world_roots` for candidate graph validation. One durable decision covers the group; retry, status, recovery and undo use this same operation. See [project transactions](project-transactions.md) for exact requests, limits and cooperating-reader isolation. Prefab source archives and Rust/build files remain outside the group; prefab instances inside scene documents are included.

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

Use alternative `device_inputs: [{"sample":{"keys":["KeyD"]},"hold":60}]`
to exercise the current world's InputMap bindings, including after save/restore.
See [scenario input tapes](scenario-inputs.md) for impulse, bounds and replay rules.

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

The default workbench exposes `window.engineStudio` for local inspection and controlled stepping. Await `engineStudio.ready` before observing it. The standalone player and `?play=1` view do not expose this mutation bridge.

| Observation | Contents and use |
| --- | --- |
| `engineStudio.scene()` | Authored document; gameplay changes are not copied here |
| `engineStudio.state()` | Complete registered runtime state; a world returns the session snapshot with its active engine snapshot under `active`; use for gameplay assertions |
| `engineStudio.snapshot()` | Compatibility/render snapshot with presented entities and legacy arena HUD fields; it omits custom components/resources |
| `engineStudio.catalog()` | Active world's declarations and application identity; preview disables systems, so compare runtime catalogs with runtime catalogs |
| `engineStudio.hostState()` | Full live scene plus presentation/events, without resources or a state hash |
| `engineStudio.visualPreviewContract()` / `visualPreview()` / `previewVisuals(request)` | Discover and replace/revert guarded UI/material overlays on a playtest; no steps or authored writes. See [live visual tuning](visual-preview.md). |
| `await engineStudio.previewDebugFrame(frame)` | Restore a complete public debugger frame/bundle, admit assets and submit canvas + DOM UI without ticks; returns exact-state and live-layout receipt. See [direct debugger handoff](debugger.md#direct-agent-handoff-to-an-open-studio). |
| `engineStudio.progress()` | Read-only loading/build/frame telemetry; submitted frames do not establish physical display presentation |
| `engineStudio.session()` | Cheap world control phase, epoch, pending edge and failure; does not hash the full state |

Internally, `WasmSimulation.game_host_state_json()` supplies a typed device projection: input-map, UI/UI-state and legacy audio/audio-state components plus presentation/events and an optional resolved `audio_mix`. It intentionally omits rigs, gameplay components, mixer source/receipt history and resources. It is neither a complete observation nor a save format; its partial `scene` must not be persisted as authored content.

Use play/stop/pause, named `actionStep`, checkpoint/restore and `runScenario` for controlled experiments. Await `play()`, `actionStep(...)`, `actionTape(...)`, `restore(...)` and save loading before observing their results: world transitions and candidate admission can load assets asynchronously. `actionTape` accepts up to 3,600 ordinary `{actions:{...}}` frames and pauses at admission boundaries. Studio scenarios select session mode for a world root. Persistent changes use guarded `apply`. For bounded queries, replay and retained evidence through CLI/MCP, follow the [debugger guide](debugger.md).

Frame rate, browser visibility, and GPU rendering never advance simulation independently: the host explicitly admits fixed ticks. Read-only snapshot and render calls do not mutate gameplay state. Checkpoint compatibility requires the same initial scene revision and declared runtime catalog. Manifest-based builds bind the runtime catalog to `identities.simulation`, not the overall `source_hash` or publication `build_id`; compatible authoring/editor/renderer rebuilds can retain checkpoint compatibility. Legacy custom builders must set an application identity or version their declared IDs for behavior changes. No save migration is implicit. Registered resources and physics solver state are captured. Returned system errors quarantine the runtime until reset/restore; arbitrary callbacks are not rolled back transactionally.

For proximity and hold-to-interact gameplay, start with the tested
[interaction pattern](interaction-patterns.md): explicit interruption policies,
once-only completion, HUD binding, reset and saved continuation.

## Independent projects and builds

For a complete build → test → export → browser check, use the
[game verification workflow](game-verification.md). It retains detailed evidence,
fails on changed inputs, and leaves the development build selected. For restarting
top-down actors, use the supported [physics reset recipe](top-down2d.md#restarting-or-respawning-an-actor).

`engine new PATH --template game` creates `engine.toml`, a game crate and matching native/Wasm entrypoints. Build and export execute trusted local Cargo code.

A project's first build normally compiles its private native/Wasm dependencies.
When another trusted project already has a current compatible build, an optional
hint can seed dependencies for an additional project's first build:

```sh
ENGINE_BUILD_CACHE_SOURCE=/absolute/completed-project \
  "$ENGINE" build --project "$PROJECT" --profile dev
```

Inspect `build_cache_seed.status` and its `reason` when skipped. Seeding uses
independent bounded copies; Cargo still validates fingerprints and compiles the
destination game and entrypoints. It requires matching SDK, dependencies,
compiler, profile and configuration, and an absent destination `.engine/target`.
It does not accelerate the first ever build without a compatible donor.
See [cache admission](build-identities.md#optional-private-dependency-seeding)
and [storage limits](build-storage.md).

| Command | Effect |
| --- | --- |
| `engine build-status --project ROOT` | Recompute freshness and read diagnostics; no compilation, publication or selection |
| `engine build --project ROOT --profile dev` | Build/select a coherent native/Wasm development application; reuse verified artifacts when possible |
| `engine build --project ROOT --profile release` | Build/select a production application; `release` is the default profile |
| `engine dev --project ROOT --port 4180` | Build/watch development code and serve it; retain the last successful service on compile failure |
| `engine test-suite --project ROOT` | Observe all declared scenario paths and exact source guards without compiling; independent of change-plan limits |
| `engine test --project ROOT` | Ensure a current application, run game crate tests and manifest scenarios; check `result.passed` |
| `engine export --project ROOT --scene scenes/main.scene.json --output /absolute/game/exports/web-01` | Ensure a current release build and write a fresh player package; preserve the selected preview |

`project`, `schema`, `inspect`, character preparation and other manifest project operations may also ensure a current build before dispatching to the compiled application. In Rust this is `toolchain::ensure_current_build`; `current_build` is an effectful compatibility alias. Queries, suite discovery and retarget preparation require their documented read-only paths; they do not build. Use `build-status`/`engine_build_status` for polling. Each retained profile has its own `stale` value and `current_source_hash`; a retained build ID alone does not prove freshness.

Choose a new `exports/` directory under the project, or an output outside it when using CLI. MCP/HTTP export paths are project-relative. Never overwrite an existing package. Code-bearing files copied into other project directories participate in source identity and can immediately stale the build you just exported; helper scripts there also count as source inputs. Manifest projects select their compiled web bundle automatically; scene-only projects require `--web /absolute/engine/web` for CLI export.

Custom game code is trusted Rust. Keep game rules in `game/src/lib.rs`; return an `EngineBuilder` from `build()`. Compose `PhysicsPlugin` before `FeaturesPlugin` to order animation before physics, then explicitly order gameplay systems relative to physics and feature systems. The generated `application()` adds compile identity automatically. Do not modify engine registries to add game-specific components.

### Read failure evidence

Start at the response's `error`. Build failures wrap the underlying error in `details.cause`; inspect that cause's `details` for the phase and evidence. The saved build status retains the same underlying error in `error`.

| Error | Evidence to inspect |
| --- | --- |
| `manifest_input_missing` | `details.field` and `details.path` identify a declared input that must exist before compilation; create it or correct the manifest entry |
| `build_inputs_changed` (possibly under `build_failed`) | Source changed during compilation/publication; finish edits, then rerun verification into a fresh evidence directory rather than accepting earlier test results |
| `test_failed`, phase `rust_tests` | `details.stdout` includes retained assertion/test output; `details.diagnostics` contains compiler messages and source spans when available |
| `build_failed`, phase `native_build` or `wasm_build` | The underlying error's `details.diagnostics`, `stdout`, `stderr` and `exit_code` identify which target failed |
| `server_exit` or `dev_server_exit` | On Unix, `details.child_error` preserves the child's `code`, `message` and `details`; `child_protocol_error` explains why a complete child response was unavailable or invalid |

Native/Wasm compilation and Rust-test failure strings are bounded tails. `details.output.stdout` and `.stderr` report byte counts, `truncated`, UTF-8 and read errors; `details.output.messages` reports dropped or malformed diagnostic records. Service errors put stream text and the same capture metadata together in `details.stdout`/`stderr`. A truncated tail is not a complete log. Successful `cargo_output` and `rust_test_output` contain metadata only, with compiler diagnostics returned separately; raw compiler progress is omitted.

Service capture is currently Unix-only. Other platforms report `details.capture_supported:false`, inherit stderr and use the direct child's exit status. On Unix, readers stop 250 ms after the supervisor observes that child's exit, even if descendants retain or keep writing to its pipes. Missing EOF becomes a `read_error`; incomplete stdout is never promoted to `child_error`. Both readers are joined and the supervisor does not signal descendants. An externally blocked stderr consumer can still delay live forwarding and shutdown.

## Reusable content

For characters, discover `engine_character` or the `character_schema` returned by `engine schema`, then use `engine character --project ROOT --request REQUEST.json`. MCP wraps the same request as `{"request": {...}}`. `inspect` reports source nodes, skins, clips and rest-pose bounds; `prepare` returns an entity fragment without writing a scene. Merge it using the destination's observed guards in one `engine_apply` transaction. The [character guide](characters.md) contains the complete request shapes and limits.

For runtime spawning and destruction, read [entity lifecycle](entity-lifecycle.md): expand a prefab read-only, publish its complete fragment, and repair incoming references atomically when removing it.

For a small Rust gameplay composition, start with the [timed switch and gate](timed-gate-trial.md).
It combines shared input edges, timers, cancellation scopes, guarded deferred
component changes and saves, including the cleanup needed for repeated use.

`engine prefab OP --project ROOT --request REQUEST.json` and MCP `engine_prefab_OP` expose `list`, `put`, `capture`, `instantiate` and `rebase`. HTTP uses `GET /api/prefabs` for listing and `POST /api/prefabs/OP` for mutations. CLI listing needs no `--request` file. List returns source paths, IDs, revisions and full templates. Every mutation requires a unique `request_id`; retry the same uncertain request unchanged.

- `put`: `{path, expected_revision, template, request_id}`. Null revision creates a new source; otherwise supply the observed template revision.
- `capture`: `{path, expected_revision, scene, expected_scene_revision, entity_ids, hierarchy?, template_id, label, request_id}`. Default `hierarchy:"transform"` captures transform descendants; `hierarchy:"ui"` captures UI subtrees plus transform descendants and detaches explicitly selected external UI parents; `expected_scene_revision` is the inspected scene’s exact-byte `document_revision`. Entity UUIDs become template-local IDs; expansion remaps declared entity references.
- `instantiate`: `{scene, expected_revision, source, instance, request_id}`. Instance fields are `id`, `template_id`, `parent`, `transform`, `source` and `overrides`.
- `rebase`: `{scene, expected_revision, instance_id, source, request_id}`. Preserves anchor placement and declared overrides, rejects untracked child edits and stale override targets, and uses archived template revisions to establish provenance.

Instantiate/rebase read the latest prefab source while holding the content lock, then record the exact generated intent for retries. `expected_revision` guards the destination scene; it does not pin a previously inspected prefab source version.

For a tested rollout across the project, use `engine change` operation
`prepare_prefab_rebase` with
the source path and an original complete query observation after updating the
source. It derives all linked scene instances, preserves explicit overrides,
rejects conflicting local edits, and feeds the existing mandatory-suite,
background-evaluation and grouped-publication workflow. See
[tested prefab rollouts](prefab-changes.md).

A linked instance has a stable anchor and deterministic child IDs. Override operations are `set_property`, `set_component`, `remove_component` and `set_label`; they address template-local UUIDs. Custom component descriptors may declare `entity_references` JSON pointers for reference remapping. Sources and instance updates are separate transactions; updating a source does not silently rewrite all scenes.

For 2D levels, `engine tiles` / `engine_tiles` inspect semantic map cells and their
resolved frames. Prepare paint/fill/stamp or definition changes, inspect the full
source/visual/solid/resolution diff, then apply its complete source/projection
operations with the original guards. Terrain groups choose neighboring frames
from the same source grid; they do not change collision or tags. Do not hand-edit
the map's generated tilemap/collision components. See [tilesets](tilesets.md).
Sprite clips similarly project playback without rewriting authored frames;
see [sprites](sprites.md).

For [moving and one-way character platforms](platforms2d.md), schedule game input
and platform velocity before `physics2d.step`, and edge-detect jump/drop in game
code. Use the motor's support and carry receipts to assert movement. One-way
filtering applies to character movement; dynamic bodies, rays and geometric
collision events keep their existing contract.

The feature catalog documents `engine.animation@1`, `engine.ui@1`, `engine.audio_source@1` and `engine.input_map@1`. Their runtime state is serializable and observable through generic scenarios. UI binds a registered resource's scalar JSON pointer using a literal `{value}` format token. Device input maps produce named actions in Rust; scenarios can supply those actions directly without browser input emulation.

`engine.audio_mixer@1` adds named overlapping cues, bus envelopes and synchronized
adaptive music. Discover with `engine audio --project ROOT --request inspect.json`
or MCP `engine_audio`; preview a candidate with the observed document/catalog
guards, inspect its admission receipts and resolved voices, then apply the returned
operations through the ordinary journal. Preview never rebuilds or runs game
startup. See [the audio contract](audio.md) for exact request examples and limits.

Materials reference PNG/JPEG asset IDs through `color_texture`; audio sources reference WAV IDs through `asset`. Content-addressed asset import, integrity checks, metadata and export support meshes, textures and audio. Engine saves contain complete checkpoints plus format/version/checksum. Browser `engineStudio.save(slot)`, `load(slot)`, `listSaves()`, `saveJson(label)` and `loadSaveJson(json)` expose the same validated save contract used by the UI. IndexedDB holds browser slots; native Rust applications can serialize `Simulation::save_game` and restore through `load_game`. Exact checkpoints require compatible simulation/catalog identity and the same initial scene; compatible renderer/editor changes need not invalidate them. Durable game data crosses supported updates through the separate, explicit [progress-save migration contract](progress-saves.md), not by migrating physics or session checkpoints.

## Consistent player controls

New projects enable [shared pause/resume controls](player-controls.md). Existing
games should register their pause flag with `register_player_controls` and remove
their old action toggle. One Resume or mapped key then resumes a loaded paused
save. The [game verifier](game-verification.md) requires native/Wasm final-state
parity and save continuation for every declared scenario. Use `checkpoint_at`
(input-frame index) to choose a meaningful save boundary instead of the midpoint.

## Verify the intended player

Use `engine verify --project ROOT --target web|macos --output NEW_DIRECTORY`.
Web defaults to both browser backends; macOS uses the native Rust player and must
run on a Mac. Start with `--mode iteration` for development checks without
packaging or devices. Inspect `passed`, `coverage`, `findings` and
`full_acceptance`; a successful build/export alone is not device evidence.
[Target-aware verification](game-verification.md#target-selection) defines the
remaining physical-input, audio and platform limits.

## Repair a reported playtest

Use the [playtest-to-regression workflow](playtest-recording.md) when a human gives
you `playtest.json` and its exact scenario. First replay against the original
compatible project. Preserve the recording, write explicit desired assertions,
and promote a separate fresh-start or checkpoint regression. Confirm the failure,
repair through guarded project operations, then run the scenario and target-aware
verification. Fresh promotion is verified with the original Wasm before the fix;
never force an old checkpoint onto changed gameplay or silently replace its guards.

## Reliable iteration and bug evidence

- Build prerequisites are checked before compiling an independent project.
  `engine doctor` reports a missing pinned bindgen executable; launch errors name
  the Cargo executable/arguments and PATH remediation. A first implicit build uses
  dev; request release explicitly for production measurements.
- CLI `test`, `scenario`, `profile`, `doctor` and `verify` exit nonzero when their
  completed result does not pass. A completed failed assertion can still have
  `ok:true`; inspect `result.passed` and failure details. HTTP/MCP transport success
  is likewise distinct from assertion success. Profile/test `outcome:invalidated`
  and test `outcome:error` have `passed:null`; they are source/provenance or
  infrastructure failures, rather than failed gameplay assertions. Project tests
  pin the complete declared suite and selected executable before Rust tests;
  scene/world sources pin at scenario admission, after Rust tests and before any
  scenario startup or stepping callbacks. They never rebuild between cases, and source
  or selection changes invalidate the suite instead of refreshing its guards.
  Retained per-case results describe the pinned inputs; rerun the complete suite
  after a conflict. Compact scenario response selection is accepted by profile;
  it always retains complete internal state for comparisons.
- Scenario frames use `{"actions":{"move":1},"hold":60}` for a 60-tick hold.
  Optional messages fire on the first held tick only. Release with a neutral
  `{"actions":{}}` frame. Expansion is bounded to 100,000 frames and 16 MiB; this
  logical-input tape does not exercise InputMap bindings. Use alternative
  [device input samples](scenario-inputs.md) for headless binding checks, and real
  host input checks for OS/device routing. Pass an explicit seed in reproducibility
  evidence rather than relying on different hosts' historical defaults.
- Source freshness is an admission guard, including newly discovered authored
  files that can alter dependency closure. Finish edits, build, then run tests.
  A stale publication is not evidence of a gameplay failure. Never disable source
  or checksum validation to keep an old capture running.
- For exact screenshots during active development, use a pinned debugger bundle
  and [batch capture](batch-capture.md), rather than Studio's live-reload tab.
  `capture-debug-session.mjs --width 960 --height 540` renders a dedicated canvas
  at that size without editor chrome or advancing a tick. Captures verify the
  state before and after rendering and retain the matching publication. Editing
  or rebuilding the project does not mutate that retained runtime.
- Checkpoints are exact continuation artifacts with checksums and compatibility
  guards. Do not hand-edit them or call Play/startup after restoring a checkpoint.
  Use a guarded scene edit for authored changes, an isolated debugger experiment
  for runtime experiments, or the explicit progress-save migration contract.
  Studio's **Preview exact state** is the controlled handoff for a compatible run.
- GLB imports now pass the shared runtime decoder before publication. Unsupported
  extensions/attributes fail with decoder diagnostics rather than waiting until
  rendering. Container validity alone does not establish runtime support.

The [repair ledger](loot-goblins-repairs.md) records the Loot Goblins findings,
verified fixes, and remaining work without treating review hypotheses as confirmed
runtime bugs.

New Studio/player runs now use seed **1**, matching native packages and omitted
CLI/HTTP/MCP scenario seeds. Historical browser runs used 17; recordings and saves
carry their explicit seed. Set an explicit scenario seed when reproducing older
runs, and retain exact save compatibility checks.

For Rust callers, scene parsing returns `Vec<engine_model::Diagnostic>`. Preserve
that structured list for tooling, or use
`.map_err(|diagnostics| engine_model::format_diagnostics(&diagnostics))?` at a
string-error boundary. Each diagnostic also implements `Display` with its code,
JSON pointer and message.
