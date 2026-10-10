# Worlds and campaign sessions

A world groups separately authored scenes into one game session. The Rust session
owns one active simulation and at most one prepared replacement. Playable base
scenes support travel; optional additive layers share the same ECS and physics
world. Explicit persistent entity groups and session resources carry state
between visits. Regions can request layer loads and unloads with hysteresis.

## Author and discover a world

Put one `engine.world@1` component on an entity in the playable root scene. Its
scene map uses the actual scene UUIDs; paths locate the source documents. Every
playable base scene must be reachable from `entry_scene`. Additive source scenes
are declared separately by `engine.scene_layers@1` and cannot be travel endpoints. Cycles and self-transitions
are allowed. Other member scenes cannot contain another world definition.
Ordinary entity UUIDs are scoped to their scene; an authored cross-scene address needs both
the scene UUID and entity UUID. Reusing a player or prefab UUID in separate scenes
does not make it one persistent entity. Persistent groups in different playable
base scenes must use distinct UUIDs; ambiguous ownership fails bundle validation.

```json
{
  "entry_scene": "70000000-0000-4000-8000-000000000001",
  "scenes": {
    "70000000-0000-4000-8000-000000000001": {"path": "scenes/hub.scene.json"},
    "70000000-0000-4000-8000-000000000002": {"path": "scenes/mission.scene.json"}
  },
  "transitions": {
    "70000000-0000-4000-8000-000000000003": {
      "label": "Enter mission",
      "from": "70000000-0000-4000-8000-000000000001",
      "to": "70000000-0000-4000-8000-000000000002",
      "entry_anchor": null
    },
    "70000000-0000-4000-8000-000000000004": {
      "label": "Return to hub",
      "from": "70000000-0000-4000-8000-000000000002",
      "to": "70000000-0000-4000-8000-000000000001",
      "entry_anchor": null
    }
  }
}
```

Use `engine_transact` to create a mission and update its world root together.
Observe each existing scene's document revision and validation catalog, include
all consumed world members in the read set, and supply complete candidate scenes.
The final graph validates before one durable publication decision. Grouped undo
restores the original documents and removes newly created scenes. See
[project transactions](project-transactions.md) for exact requests and recovery.
Independent `engine_scene_create` / `engine_apply` operations remain available;
separate commits do not gain automatic group semantics.

Save `{"path":"scenes/hub.scene.json","op":"inspect"}` as a request file:

```sh
engine world --project /absolute/game --request /absolute/world-request.json
```

The same request is `engine_world {"request":{...}}` over MCP, or a direct JSON
body to `POST /api/world`. `op:"bundle"` also returns the immutable resolved
`bundle` used to start a runtime. Discovery reports source paths, stable IDs,
document and semantic revisions, graph edges and `world_revision`. Errors identify
missing/mismatched scenes, invalid anchors, unreachable nodes and corrupt assets.
As with other manifest-backed project operations, discovery can ensure a current
compiled application; use `build-status` for a read-only build freshness check.

The resolver acquires the project lock followed by cooperative scene locks in
canonical path order, checks the root revision, and pins the read set. It releases
source locks before startup or stepping game systems. Cooperating readers recover
the complete pending group or receive an explicit recovery error; uncontrolled
filesystem readers and writers remain outside this isolation contract.

One application factory and catalog serve the entire campaign. Custom game
projects provide that factory. In the bundled fallback, a legacy arena campaign
requires exactly one `game.player@1` in every scene; mixing arena and generic
scenes requires a custom application factory.

## Register progression and request travel

`EngineBuilder::register_resource` creates scene-local state.
`register_session_resource` has the same typed initial-value and validator
arguments, but marks the resource's catalog scope as `session`. Use it for
portable progression such as completed mission IDs, inventory counts or score.
Do not persist physics handles, scene-local entity identities or device objects.
The engine transfers only explicitly scoped resources, decodes and validates
them, and installs them **before** the destination's startup systems run.

`FeaturesPlugin` registers scene-local control resources:

- `engine.session_context@1` exposes the world and current scene IDs, entry edge,
  optional destination anchor, and deterministic transition sequence. A game's
  startup system may use an entry anchor to position its player. The runtime
  validates the anchor exists and has a transform; it does not choose a player.
- `engine.session_transition@1` holds a requested edge. Gameplay calls
  `request_scene_transition(world, edge_uuid)` from a normal system. Conflicting
  requests fail; repeating the same pending edge is idempotent.

After a successful completed tick, `WorldSession` consumes the request and
prepares the destination. It freezes further stepping until activation or
cancellation. A failed destination leaves the active scene at that completed
tick, with a structured error. Cancel clears its pending request. A game fault
or corrupted session context requires valid restoration or restart.

World membership and session context are owned by the coordinator. Gameplay
systems must not mutate those contracts. Game eligibility rules remain ordinary
game code: for example, only request a mission exit after its unlock condition.
Explicit developer transition controls can exercise a declared edge directly;
they are not evidence that the player satisfied a game's eligibility rules.

## Candidate admission and observations

Native and Wasm use the same `WorldSession`. Browser bindings expose
`session_status_json`, `prepare_transition`, `prepare_layers`, `take_prepared`, `activate_prepared`
and `cancel_transition`. Each prepared candidate is a read-only owned runtime.
The host verifies and loads its assets, configures its camera and admits a draw
before committing it. A successful activation releases the prior Rust world and
resets input, UI and audio ownership. Render caches retain only referenced
content, with both scenes counted during candidate admission.

There are two different counters:

- `transition_sequence` is deterministic game history and survives saves.
- `epoch` is a control guard and never rolls back on load. The browser also uses
  an independent owner/generation guard to reject callbacks from freed or replaced
  runtime objects. A saved sequence alone cannot authorize an async completion.

World `state_json()` returns a `SessionSnapshot`: `world_id`, `world_revision`,
`active_scene`, `session_tick`, `transition_sequence`, the complete `active`
engine snapshot, and a session `state_hash`. Control phase, pending ticket and
failure appear separately in `session_status_json()`, together with lightweight
scene/tick identities. Renderer/host views still project the active scene. An
legacy replacement-only scene's local tick resets on entry; composed worlds
keep the same simulation and session tick across travel. `session_tick` counts
completed ticks across transitions. Asset loading never silently advances simulation.

## Scenarios, saves and export

Add `"mode":"session"` to an ordinary scenario request and point `path` to the
world root. Named input actions run through the complete session; the headless
runner activates prepared candidates at the same tick boundaries. Assertions use
JSON pointers such as `/active/resources/signal.progression@1/completed` or
`/active_scene`. Check `result.passed`, not transport `ok`. Reports include the
pinned world read set, control failure and complete session state. Existing
scenarios default to `mode:"scene"` and retain their original behavior.

Session saves use `engine-session-save` version 1. They retain the active
checkpoint, world revision, active scene and deterministic session counters.
Restoration validates every original checkpoint identity and checksum, and does
not run startup again. All authored member scenes and the compiled application
must still match. There is no save migration or archive of unloaded scene state.
Explicit persistent entities and progression in session resources survive a return visit. Saves are
available only when no transition is pending; a failed load preserves the active
session. Browser slots are scoped to the world as well as the player/project.

Export the root through the existing export operation. The standalone package
contains `world.json`, all declared world members including dormant additive layers, the
union of their referenced assets, and an explicit source revision/hash manifest.
It boots through `entry_kind:"world"` and `entry_world:"world.json"`. The root's
ordinary `scene.json` remains available for single-scene tooling. A package needs
no authoring service. Required simulation sources are pinned together before the
first scene starts; visual assets load when a destination is prepared.

Current bounds: 64 scenes, 256 edges, 8 MiB per scene, 64 MiB combined world
bundle, 8 MiB session save, and the existing 256 MiB export cap. Peak candidate
admission includes both worlds and both asset sets. There is no unbounded asset cache or background simulation of unloaded scenes.
Entity transfer requires explicit persistent roots. The [isolated debugger](debugger.md) accepts `mode:"session"`
to pin this complete bundle, step across transitions, retain campaign checkpoints
and compare replay. Browser captures restore the full session without startup.
The byte caps limit admitted serialized content; parsing, validation and candidate
construction also allocate memory, so they are not peak process-memory guarantees.

## Additive layers, streaming and persistent entities

Author `engine.scene_layers@1` once on the world root. Keys in `layers` are source
scene UUIDs already declared in `engine.world@1`. Each layer specifies `active_in`
(base UUIDs), `initially_loaded` (default false), and an optional region:

```json
{
  "layers": {
    "70000000-0000-4000-8000-000000000010": {
      "active_in": ["70000000-0000-4000-8000-000000000001"],
      "initially_loaded": false,
      "region": {
        "min": [-20, -5, -20], "max": [20, 10, 20],
        "load_margin": 2, "unload_margin": 8
      }
    }
  },
  "focus": "70000000-0000-4000-8000-000000000011"
}
```

A region requires an explicit transformed focus entity in the active simulation.
The inner margin triggers loading; the larger outer margin prevents oscillating
loads at a boundary. Selection runs after each completed tick. It prepares one
atomic batch and freezes stepping until ordinary host asset admission completes.
Explicit requests take precedence over automatic selection for that tick. Regions
resume control on the next tick, so use non-region layers for manual ownership.

Call Rust `request_scene_layers(world, SceneLayerRequest { load, unload })` in a
system, or `WorldSession::prepare_layers(request, observed_epoch)` as a guarded
developer control. Wasm `prepare_layers(request_json, epoch)` exposes the same
contract. Requests contain disjoint arrays of source UUIDs. Headless session
scenarios and the isolated debugger activate pending layer batches normally.
`SessionStatus.loaded_layers` and `engine.scene_layer_state@1` expose membership;
tickets distinguish `kind:"layers"` from `kind:"scene"`. Loading layers changes
neither `transition_sequence` nor the active base scene UUID.

Source entities receive deterministic namespaced UUIDs from
`engine_features::layer_entity_id(source_scene_uuid, local_entity_uuid)`. The
coordinator stamps `engine.scene_origin@1`; do not author it. Parent links and all
registered entity-reference fields are remapped together. Fragments must be
closed under these references. Two layers can reuse local UUIDs. Loading the same
source twice does not create two instances. Runtime-spawned descendants share the
parent's unload lifetime. Removing a layer with remaining authored references
fails admission, leaving the authoritative world unchanged.

Add `engine.persistent_entity@1: {}` to a root to retain it and its transform
descendants. Retained groups must be closed under declared entity references and
contain at most 256 entities. Their live component values survive layer unload
and travel. Returning to the same authored persistent root preserves the live
whole group, including removed children, instead of reapplying defaults.
Collisions with unrelated destination UUIDs fail before activation. Ordinary
unloaded entities are discarded and reload from source; persistence is explicit.

Worlds with a layer declaration or persistent markers use a continuous simulation
clock across travel. Legacy replacement-only worlds retain scene-relative ticks.
Destination startup runs with the admitted clock and persistent components
already installed. Scene-local backend resources are recreated during travel;
full solver bytes are preserved for additive edits and saves, not transferred
between different base scenes. Trusted custom startup code must honor retained
state. `EngineBuilder::add_reconcile_system` supplies a separately ordered,
catalog-versioned lifecycle hook for additive membership changes at zero delta
time. Built-in animation, physics and presentation state reconcile without a
gameplay tick or repeated gameplay startup.

At most 16 layers may be loaded, and the combined live world retains the engine's
entity/component and physics budgets. Scene metadata remains pinned in the
bounded 64 MiB bundle; device assets load on demand. This is bounded region
streaming, not an unbounded remote content service. Save files include loaded
membership, namespaced entities, persistent groups and complete active backend
state. Save restore validates them against the pinned bundle.

## Relevant checks

- `cargo test -p engine_core --test session_resources --locked`
- `cargo test -p engine_features --test world --locked`
- `cargo test -p engine_runtime --test sessions --test scene_layers --locked`
- `node crates/engine_runtime/examples/verify_scene_layers.mjs`
- `cargo test -p engine_cli --test worlds --locked`
- `npm run test:host` and `node scripts/check-player.mjs`
- `node scripts/check-world-bindings.mjs` after rebuilding `web/pkg`
- `node examples/action-game/tools/check_campaign_conformance.mjs` after building Signal Run
- `node scripts/check-world-browser.mjs --project examples/action-game --export /absolute/world-export --output /absolute/fresh-evidence` after a current dev build and world export

The browser harness owns its service, static server and browser context. It checks Studio and the player on both WebGPU and WebGL2 by default; `--backend webgl --software` selects the explicit CI scope. Studio replays the complete campaign through logical input; the player checks physical travel and save controls. These are separate evidence scopes, and the player check does not establish physical full-campaign completion.

Browser harness gate revision 2 reports functional/content-integrity acceptance
separately from `transport_clean` for uninjected requests. Deliberate failure
controls remain recorded separately. Chromium can report a CDP abort after the
application reader has consumed a complete payload; that outcome remains
transport-unclean and is explained only when the exact request reaches EOF with
the pinned byte count and SHA256. Missing, partial, ambiguous or mismatched
consumption fails acceptance. Reports pin the harness/observer sources and retain
raw request, CDP and actual-reader evidence. Earlier failed runs remain unchanged.

Native tests establish state and failure semantics. Verify actual transitions,
save/load, input ownership and repeated travel in both browser backends after
rebuilding the matching native/Wasm application.
