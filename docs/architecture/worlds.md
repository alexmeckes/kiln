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
[project transactions](../guides/project-transactions.md) for exact requests and recovery.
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

## Source validation and saves

A new session defaults to Full. Release desktop and standalone browser players choose [Periodic validation](validation-policy.md) with a 300-step interval. Host policy, schedule and receipts are absent from tickets, saves, archives, catalogs, hashes and simulation identity. A prepared destination retains its own validators and watermarks. Each activation, restore, pause, page replacement and progress restart keeps the owning player's policy.

Both scene travel and layer changes validate the source before extracting any state, including streamed loads and unloads. A failed source validation faults the session. Cancellation can clear a failed destination build but cannot clear that fault.

- Exact captures require a settled session and valid context. `save_game` calls `try_checkpoint`, which validates the world and restore invariants. For worlds, browser `checkpoint_json` uses the same session save. The playtest recorder accepts single scenes only. Portable progress also checks phase and context, then validates the complete active world before calling the game capture hook.
- Native quick saves and named host-event saves explicitly call faulting `validate_full` before slot capture. Both slot paths also use `save_game` before submitting bytes to storage. A failed write cannot increment the host save count. Closing the desktop window does not implicitly save the world. Mobile lifecycle saves are scene-only.
- Browser manual saves and the progress panel capture before writing and report success only after storage resolves. Shipping autosave and flushes on visibility loss, page hide, fatal restart or platform request capture synchronously between ticks. The queue rejects failed captures before writing their records. Success counts advance only for completed writes, and `progressCommitted` requires a durable progress write. A delayed write represents the validated tick captured when the pass began.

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
engine snapshot, and a session `state_hash`. For replay, Rust
`WorldSession::state_hash()` and Wasm `simulation.state_hash()` return the
same digest without building a presentation snapshot or copying archives.
They include the active engine hash, world identity, clocks and any base
or layer archives. A transition ticket uses the active engine hash alone.
Control phase, pending ticket and
failure appear separately in `session_status_json()`, together with lightweight
scene/tick identities. Renderer/host views still project the active scene. A
legacy replacement-only scene's local tick resets on entry; composed worlds
keep the same simulation and session tick across travel. `session_tick` counts
completed ticks across transitions. Asset loading never silently advances simulation.

## Retain unloaded base scenes

Add `engine.world_archive@1` beside the root's `engine.world@1` to opt specific
playable scenes into retention:

```json
{"scenes":["70000000-0000-4000-8000-000000000001"],"max_bytes":4194304}
```

The policy accepts 1–64 declared base-scene UUIDs and a total serialized archive
budget of 1–4,194,304 bytes. Scenes outside this set keep fresh-entry behavior.
A successful departure retains the complete checkpoint: runtime spawns, deletions,
ordinary entity components, scene-local resources, RNG, solver state and currently
loaded additive layers. Reentry restores it without gameplay startup. Self-travel
retains the current live scene. The current persistent groups and session-scoped
resources replace their old archived copies; ordinary UUID collisions fail admission.
Entry context updates to the new edge, but a startup-only teleport does not run on
reentry. Put repeated entry policy in an ordinary system observing the context.

Inactive scenes freeze. Absolute producer timestamps and delivery deadlines shift
by the elapsed campaign ticks; local behavior/animation/audio timers and effect
ages do not advance. Plugin authors must register absolute serialized tick fields
with `EngineBuilder::register_component_clock_fields::<T>` or
`register_resource_clock_fields::<T>` after registering the matching type. Use
`ClockFields::new(&["/last_tick", "/pending/*/delivery_tick"])`; `*` traverses an
array or object. Optional missing/null values stay absent. Paths must be nonempty,
nonoverlapping and bounded; fields must be integer ticks. Local elapsed counters
must not be declared. These declarations participate in catalog identity. The
engine never guesses clock fields from names, and normal restore validators still
run after rebasing. Custom callbacks and diagnostics containing opaque absolute
clock data remain the plugin author's responsibility.

Archives are source-bound exact checkpoints, not durable progress migrations.
Campaign saves and complete session snapshots include the `archives` map, omitted
when empty. Load validates every archive's source, catalog, seed, context, clock,
layer membership and control requests. Preparing a transition does not publish or
evict an archive. Cancellation, stale activation and failed admission leave source
state unchanged. A budget overflow returns `archive_size`; no silent eviction.
Travel with an archive policy also preflights the complete 8 MiB save envelope.
Later gameplay growth can still exceed the ordinary save bound.

This policy retains a whole base scene and its loaded layers. Independently
unloading/reloading a layer still recreates its ordinary entities; layer UUIDs
are rejected in the archive policy. Archives do not run background ECS/physics or merge independent solver checkpoints.
[Reduced offscreen models](../reference/background-regions.md) use separate session state. Use persistent groups for selected entities
that must survive an individual layer unload.

Run the focused `world_archives` runtime and `dormancy` core/features tests. The
`world_archives` native example plus `scripts/check-world-archives-browser.mjs`
compare complete native/Wasm snapshots, physics history, frozen timers and saved
continuation through the public browser bindings. The browser also checks
that the direct digest matches the full snapshot while the archive is
dormant, after restoration and through the return trip.

## Background render-asset preloading

Studio and the standalone player automatically prefetch while the current world
continues to step. `WorldSession::preload_plan()` and Wasm
`world_preload_plan_json()` return a read-only, world-revision-bound hint:

- Every outgoing edge's destination from the active base scene.
- Unloaded additive layers eligible in that base, plus initially loaded layers of
  those destinations. This is graph-based prefetch, not distance prediction.
- Deduplicated mesh, texture and material-program hashes resolved through the
  application's registered component asset declarations. Arbitrary strings and
  game resource defaults are not interpreted as assets. Audio and terrain/tile
  source pages are excluded; pages use the current guarded residency plan.
  Plans reject more than
  4,096 references; discovery never constructs a candidate or runs startup.
- Up to 64 distinct authored render-pipeline configurations, parsed in Rust.
  Startup-generated configurations still require final candidate admission.

The shared `WorldAssetPreloader` in `web/player-runtime.js` fetches **encoded
bytes**, checks the ordinary SHA256 identity and preserves the 32 MiB per-asset
limit. Material-program texture dependencies use the shared Rust parser through
`WasmSimulation.material_program_dependencies(bytes)` and join the same queue.
The queue permits two speculative downloads and 4,096 distinct kind/hash entries;
the retained cache also caps entries at 4,096.
Its default 64 MiB budget includes retained bytes and conservative 32 MiB
reservations for live readers. Unpinned cached bytes can be evicted for a new plan;
shared dependencies stay pinned. Tight budgets can leave the plan partially ready
rather than evicting its own needed bytes or repeatedly downloading them. Reader
chunks/concatenation, hashing, Wasm copies and GPU/decoded allocations are separate
transient costs; the cache budget is not a process-RSS limit.

The encoded-byte cache never imports GPU resources, changes simulation clocks,
updates save state, or decides when travel occurs. Studio and the player also
connect a separate `WorldRenderStager` to warm device resources after byte loading.
A foreground transition shares ready device resources, verified bytes or an
in-flight request, then follows ordinary complete candidate admission.
Missing hints and failed speculative requests fall back to normal verified
loading. Startup-generated references are still discovered during admission.
Active and candidate GPU dependencies retain their existing union and limits;
camera culling does not change asset ownership. GPU admission failure still
cancels the ticket and preserves the active world.

Hosts refresh hints after activation and invalidate prefetch on runtime
replacement. Aborted readers keep their reservations until settled, and their
late completions cannot populate the replacement cache. Cancelling foreground
admission does not cancel a shared speculative fetch. A browser save/load owner
and its async generation remain independent of saved transition history.

`enginePlayer.progress().preloading` and `engineStudio.progress().preloading`
report phase (`idle`, `loading`, `ready`, `partial`, `cancelled`, or `failed`),
ready/total/deferred counts, bounded errors, cache hits, resident and reserved
bytes, and in-flight count. `ready` means the hint's verified bytes are available;
it does **not** mean a destination has passed GPU admission. Custom hosts can use
`refresh(simulation)`, `status()`, `cancel({clear:true})` and pass the preloader to
`admitPreparedScene`. Await its `task` before tearing down a proof. Hint failure is
nonfatal to the active game.

The `render_staging` observation reports `waiting`, `preparing`, `ready`, `partial`,
`cancelled`, or `unavailable`, plus ready/deferred counts, source bytes, bounded
errors, operation time and the longest operation. `device_ready` additionally
checks current asset and target residency at the current viewport; discarded
targets invalidate it, while a successful resize can rebuild them. Neither status authorizes a transition. A hint cannot account for entities,
assets or configuration introduced by destination startup.

Staging accepts at most 16 assets totaling 16 MiB of encoded source bytes and
one authored target configuration. The renderer's existing decoded geometry,
texture, shader and target limits include active and speculative resources.
Budget or device failures defer work to actual admission without evicting the
active world. `retainRenderAssets` preserves active plus warm references, and
`cancel({clear:true})` drops warm ownership and revokes pending device candidates.
Foreground admission suspends future warm work and waits only for its current
device operation, not all outstanding speculative network requests.

Each decode/upload/compile runs after a yielded browser turn. This spreads work
across frames but does not make an individual decoder or upload preemptible and
does not use a Worker. Inspect the measured longest operation for large assets.
The target hint prepares resources without changing active/manual configuration,
projection, camera or simulation. Custom hosts opt in with the preloader's
`renderContext: owner => ({renderer, retained: []})` option; otherwise it remains
an encoded-byte-only cache. Await both `task` and `stager.task` when disposing a
proof after cancellation.

Destination construction and final guarded admission still freeze stepping.
Prepared assets remove repeat decoding/uploads from that phase when resident;
this is not a universal hitch-free guarantee. Staging never simulates an inactive
scene or adds remote content to the pinned bundle.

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
must still match. Exact session saves do not migrate across incompatible builds.
Unloaded scene/layer state is retained only by the explicit archive policies
described above and below; ordinary unloaded entities are otherwise recreated.
Explicit persistent entities and progression in session resources survive a return visit. Saves are
available only when no transition is pending; a failed load preserves the active
session. Browser slots are scoped to the world as well as the player/project.

Export the root through the existing export operation. The standalone package
contains `world.json`, all declared world members including dormant additive layers, the
union of their referenced assets, and an explicit source revision/hash manifest.
It boots through `entry_kind:"world"` and `entry_world:"world.json"`. The root's
ordinary `scene.json` remains available for single-scene tooling. A package needs
no authoring service. Required simulation sources are pinned together before the
first scene starts; render asset bytes may prefetch ahead of travel, with device
admission when a destination is prepared.

Current bounds: 64 scenes, 256 edges, 8 MiB per scene, 64 MiB combined world
bundle, 8 MiB session save, and the existing 256 MiB export cap. Peak candidate
admission includes both worlds and both asset sets. There is no unbounded asset cache. [Explicit offscreen models](../reference/background-regions.md) can advance reduced typed state for unloaded regions; archived ECS and physics remain frozen.
Entity transfer requires explicit persistent roots. The [isolated debugger](../guides/debugger.md) accepts `mode:"session"`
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
- `cargo test -p engine_features --test it --locked -- world::`
- `cargo test -p engine_runtime --test it --locked -- sessions:: scene_layers::`
- `node crates/engine_runtime/examples/verify_scene_layers.mjs`
- `cargo test -p engine_cli --test it --locked -- worlds::`
- `npm run test:host` and `node scripts/check-player.mjs`
- `node scripts/check-world-bindings.mjs` after rebuilding `web/pkg`
- `node scripts/check-world-preload.mjs` for cache budgets, failures and cancellation
- `cargo run -p engine_runtime --features bundled-arena --example world_preload --locked -j2 > test-results/world-preload-native.json`, then `node scripts/check-world-preload-browser.mjs --native test-results/world-preload-native.json --output test-results/world-preload-run` with matching native/Wasm builds. This small source fixture reuses SDK artifacts and creates no game project or compiler cache. It checks exact native/Wasm state and save continuation, slow/failed fetches, repeated GPU admission on both backends, and the shipped player frame loop.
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

## Ordinary unloaded layer retention

Opt in with `engine.world_layer_archive@1` on the same world metadata entity as
`engine.scene_layers@1`: `{"layers":["LAYER_UUID"],"max_bytes":4194304}`.
Retention is scoped by **base scene and layer source**. Unloading records the
ordinary layer entities, their deletions, runtime-spawned descendants and typed
component state. Reload shifts registered absolute clocks by the dormant interval
and reconciles entities at zero delta. Persistent groups keep their current live
values. Root spawns without a layer ancestor are not implicitly assigned ownership.

Preparation retains validated complete checkpoint witnesses, bounded by the
aggregate policy budget (at most 4 MiB). The runtime validates and rebases each
witness before extracting its ordinary layer entities. It never imports witness
resources, RNG, global signal queues or solver bytes into the live world. Shared
resources continue while the layer is absent; games needing durable per-layer
progress should put it in typed components. Newly reinserted bodies reconcile into
the current solver. Full inactive base-world retention remains a separate policy.

Travel retains eligible loaded layers, and initially-loaded destination layers
resume their retained state. Complete base archives remain authoritative for their
already-loaded layers. Campaign saves and hashes include all dormant records.
Exceeding either the layer budget or campaign save limit rejects preparation;
there is no eviction. Cancellation, stale tickets and failed device admission
publish no retention changes.

`cargo test -p engine_runtime --test it --locked -- layer_archives::` covers deletions,
spawns, frozen timers, per-base identity, initial loading, budgets, cancellation,
forged records and coexistence with complete base archives. The engine-only
`scripts/check-layer-archives.mjs NEW_DIRECTORY` compares complete native/Wasm
snapshots and saves; it reuses SDK caches and makes no GPU claim.

## Network authority

Private-view multiplayer can own a composed continuous-clock WorldSession. Travel
prepares the ordinary guarded candidate, publishes only each peer's reviewed
projection, then waits for all connected peers to admit that epoch. It preserves
persistent groups and the simulation clock; connection leases continue while
simulation is frozen. See [multiplayer world travel](multiplayer.md#authoritative-world-travel)
for the client admission flow, failed-candidate cancellation and campaign restore.
Full-checkpoint predictive clients remain single-scene.
