# Working on this engine

This is a Rust browser game engine whose authoring tools serve coding agents and a human editor. Keep the generic engine independent of example-game rules.

## Start with the task

1. For game authoring, use [the agent quickstart](docs/agent-quickstart.md). For an engine change, use the relevant row in [the code map](docs/code-map.md) to find its owner, contract and checks.
2. Read the scoped instructions for files you touch: [CLI](crates/engine_cli/AGENTS.md) or [browser](web/AGENTS.md). Read the relevant domain guide below; these links are a reference, not a requirement to read every guide.
3. Check [implementation status](docs/implementation-status.md) before assuming a feature from [the design](docs/design.md) exists. [README](README.md) covers launch commands; [the scripts guide](scripts/README.md) covers authoring helpers and evidence prerequisites.

## Architecture

- `engine_assets`: bounded shared GLB decoding, skeleton/clip/material inspection, deterministic animation resampling and portable material-program validation. No gameplay dependencies or source-asset-specific branches.
- `engine_model`: authored scenes, UUIDs, schemas, validation and source revisions.
- `engine_core`: generic typed components/resources, plugins, logical actions, serial systems, hierarchy, snapshots and checkpoints. No `game.*` dependencies.
- `engine_physics`: reusable Rapier plugin. Physical bodies may descend from nonphysical anchors with positive uniform composed scale and no shear; nested rigid-body authority is rejected.
- `engine_physics2d`: dedicated XY Rapier plugin, planar hierarchy validation, filtered queries and complete solver checkpoints. Keep 2D and 3D transform authority separate.
- `engine_features`: prefabs, animation, sprites/level maps, particles, audio mixing, UI/resource bindings, input maps and bounded navigation.
- `game_arena`: the example game's rules. Put game behavior here or in another plugin, not in core/rendering.
- `engine_runtime`: application factory composition, world sessions, prepared scene admission and save envelopes. `engine.toml` projects compile one matching native/Wasm game factory.
- `engine_cli`: shared project operations, transactions, scenarios, MCP, HTTP and export.
- `engine_render`: read-only GPU rendering, geometry, picking and shaders. Accept sampled presentation data; do not depend on runtime sessions or browser bindings.
- `engine_web`: Wasm runtime bindings and the renderer adapter. Keep authoritative state reads, interpolation sampling and input here. `web/` is Studio, a client of project operations.
- `engine_desktop`: optional Wry/Tao window around the exact standalone player, bounded verified local transport and app-scoped native saves. No gameplay or authoring bridge.

## Domain contracts

`docs/prefab-composition.md` defines nested sources, single-parent variants and typed
instance parameters. Source semantic revisions pin dependency content; exact file
revisions guard observations. Never silently repin a changed dependency. Preserve
source-local, flattened-local and expanded entity identities separately, and keep
named arguments distinct from explicit overrides. Preparation is read-only; use
its original complete source/scene guards for publication, including absence guards
for dependencies resolved from history. Source updates and scene rollouts remain
separate decisions.

`docs/behaviors.md` defines bounded gameplay state machines and typed registered
commands/conditions. UUID references belong in explicit binding tables. Preserve
signal delivery, input edges, timers and transition decisions on restore; failed
trusted callbacks quarantine the runtime. Authoring preparation never executes
commands. Entity capability arguments resolve binding names, never UUID text.
Keep movement and animation writes behind their subsystem adapters. Interaction
and animation conditions read producer-owned prior-tick observations, never the
lossy diagnostic event ring; preserve pending requests and deliveries on restore.

`docs/ui-controls.md` defines widgets, localization and ordered input messages.
Browser edits carry the observed value revision and commit only at a fixed tick.
Multi-tick advance repeats held actions but delivers messages only on its first
tick. Locale selection is explicit checkpoint state; DOM focus and composition
remain device observations. Keep fallback reports and unsupported shaping limits
visible to authors.

`docs/lighting2d.md` defines opt-in sprite/tile illumination, masks and polygon
occluders. Rendering remains read-only and preserves geometric picking. Validate
complete lighting capacity and planar composed transforms before GPU admission.
Legacy sprites and particles remain unlit unless their contract opts in.

### Assets and characters

`docs/asset-pipeline.md` defines stable source recipes, complete dependency observations and reviewed reimport. Runtime content hashes stay immutable. Keep generated baselines separate from authored overlays; arrays and ambiguous topology changes require explicit conflicts. Publish recipes and scenes through one mixed project transaction, using the original preparation hash.

`docs/asset-dependencies.md` defines typed plugin asset declarations. Register authored component references after their component through `EngineBuilder::register_component_asset_references`; keep game field knowledge in plugins. Validation, reimport and export share the bounded registry resolver and catalog identity. Do not infer references from arbitrary strings or runtime/resource defaults; reimport still requires explicit bindings.

`docs/characters.md` describes character inspect/prepare/apply. Preparation returns a fragment without writing a scene; persist it through guarded scene operations. Keep imported source node indices, joint UUIDs and skin palette order distinct. Export carries a project's bounded `CREDITS.md` attribution file.

`docs/retargeting.md` defines explicit local-rest transfer: inspect both assets,
provide a node map and translation policy, then apply the returned target fragment
with the destination's original guards. Retarget preparation requires a current
compiled project and never rebuilds it. `docs/ik.md` defines two-bone pose modifiers;
sampled targets are checkpoint state, and restore reconstructs animation plus IK.
Keep the base pose separate from solved poses when changing playback or crossfades.

### Movement, animation and rendering

`docs/physics2d.md` defines swept capsule motors and fixed tile collision. Motor
inputs belong before `physics2d.step`; button edges belong in the game plugin.
`docs/platforms2d.md` defines translating support carry and one-way character
platforms and per-run tile support/drop identity. `docs/joints2d.md` defines stable
2D joint endpoints, local frames, motors and complete solver restoration.
`docs/mechanics2d.md` connects polygons, compound colliders, shape queries and tile
surfaces to a playable game example. One-way filtering affects motor sweeps, not
dynamic bodies, rays or geometric collision events; inspect motor support and
movement receipts.
`docs/animation-blending.md` defines explicit 1D/2D blend spaces and override/additive pose layers.
`docs/sequences.md` defines registered typed property targets, captured blend bases
and ordered cues. Sequence owners remain exclusive while paused or finished.
Register custom adapters before FeaturesPlugin; descriptors and declared write paths
participate in identity. Controls belong before `features.sequence`; cues run before
audio/particle/trail consumers. Trail cues control flags/history but never sample
points; forward seeks sample only on the next real trail update. Preflight restart
capacity across the complete cue batch before property writes. Preview replaces
game callbacks with an isolated schedule and binds its selected owner on restore;
its fresh clock rejects retained nonzero trail clocks rather than clearing them.
`docs/root-motion.md` defines translation and optional Y-axis turn extraction. Root-motion deltas are
read-only intent: one scheduled consumer converts/applies them to its movement
system. The extractor never writes the rig owner's physical transform.
`docs/character-root-motion.md` defines the optional physics bridge and per-tick
displacement authority. Bound rigs follow their capsule ancestor; never consume
their motion a second time by directly moving the rig. Inspect requested and actual
motion in the physics receipt, and preserve the recorded pre-turn frame on restore.

`docs/worlds.md` defines additive layer namespaces, persistent closed entity groups and
region hysteresis. Composed worlds retain a continuous simulation clock across travel.
Prepare candidates against the observed epoch; reconcile plugin membership at zero delta
time without rerunning gameplay startup. Never author `engine.scene_origin@1`, merge
ambiguous persistent UUIDs or bypass source/clock guards on restore.
`docs/animation-modifiers.md`, `docs/physics3d-geometry.md`, `docs/render-capabilities.md`
and `docs/ui.md` define expanded animation, collider preparation, local shadows/LOD/morphs
and measured rich text. Browser text uses the same embedded hash-bound font bytes as Rust;
font readiness is part of candidate admission. Complex-script shaping remains unsupported.

`docs/physics2d.md`, `docs/animation-blending.md` and `docs/materials-lighting.md` define the lab systems and their bounds. Standalone blend graphs exclusively own their rig and emit no clip markers. Unified animation controllers instead own embedded graphs, explicit phase synchronization and an authored event source. Frozen transition poses are root-stripped and pre-IK; destination graphs alone supply root motion. Texture roles determine linear/sRGB interpretation; picking remains geometric for alpha materials.

`docs/navigation.md` defines static world-space navigation surfaces, bounded planar
recipe preparation and capsule followers. Preparation is read-only; persist the
candidate through guarded scene operations. Route clearance includes physics skin.
Game policy runs before `navigation.follow`; only `physics.step` moves capsules.
Inspect `navigation.complete` receipts for actual motion. Navigation and root motion
cannot share displacement authority; physical blockers do not silently edit a mesh.

`docs/navigation2d.md`, `docs/navigation2d-following.md` and
`docs/navigation2d-authoring.md` define explicit world-XY weighted grids, conservative
clearance, physical circle followers and guarded preparation. Grid rows advance +Y
from the minimum corner; never silently reinterpret LevelMap's -Y frame. Followers
derive clearance from composed physical radius and skin. One-shot motor intent is
consumed inside physics before backend publication; completion reads its matching
receipt and never writes motor intent. Preserve request identity, scene-scoped
ownership and exact zero-delta history. Use explicit release for a manual handoff;
historical route and hit UUIDs are provenance, while an agent's grid is a live
entity reference. No implicit collider bake, dynamic carving or platformer routing.

### Effects, sprites, maps and audio

`docs/particles.md` defines bounded pooled effects and isolated previews. Game
triggers run before `features.particles`; the private particle sampler must never
consume gameplay RNG. Preserve source/counter/birth-clock validation on saves.
World-space births capture their frame; local births follow the current hierarchy.
Candidate previews require original scene/catalog guards. Rendering and preview
inspection never step the live game, and dormant atlas assets still ship in exports.

`docs/vfx-expansion.md` defines shaped births and fixed-tick burst schedules.
Validate newly admitted emitters before sampling. The emission clock advances
only while emitting; preserve its relation to the age clock and legacy sampler
lanes. Preview burst overrides affect startup births, not authored schedules.

`docs/trails.md` defines bounded fixed-tick point histories and read-only ribbon
presentation. Sample after solved rig and physical movement; controls run before
`features.trails`. World points retain birth positions; local points follow the
owner and need relative target motion. Pausing freezes age; stopping drains;
resuming starts a new strip. Only explicit restart binds changed live sources.
Keep clocks, retained serial suffixes and strip breaks valid on restore. Candidate
previews preserve original guards and validate the complete selected application
before isolation; preview motion never becomes authored component data.

`docs/sprites.md` defines named rectangular frames and fixed-tick sprite clips.
Playback projects into presentation; never overwrite authored Sprite UVs/pivots
with sampled frames. Game clip decisions run before `features.sprite_animation`.
`docs/tilesets.md` defines named level maps, semantic tags and room stamps. The
map owns its generated tilemap and fixed collision components. Prepare the complete
source/projection edit through `engine tiles`; partial projection edits are rejected.
Sprite and map previews retain the original document/catalog guards and run no
game startup. New map ownership requires an otherwise unowned destination entity.
Terrain rules select frames from the same semantic source grid; they do not change
solid flags or tags. Keep rule validation, neighbor resolution and projection in
Rust, shared by runtime and authoring.

`docs/animated-tiles.md` defines shared integer map clocks and one frame
substitution after terrain resolution. Sampled tile frames never overwrite the
authored visual/collision projection. Detached previews omit ownership and
physics; publish the separate complete candidate operations with original guards.

`docs/audio.md` defines deterministic cues, bus envelopes, ducking and synchronized
music. Game requests run before `features.audio_mixer`; Web Audio only renders
resolved intent. Voice admission, private variation counters and pending fades
are checkpoint state. Device completion never drives gameplay. Isolated audio
previews retain original guards and never run game startup; dormant cue assets
remain export dependencies. Game event readers must filter the current tick,
because the engine retains a bounded history rather than clearing events each tick.

`docs/renderer-extensibility.md` defines named camera targets, HDR/post-processing and portable fragment programs. Programs are immutable assets with explicit texture dependencies; component parameter overrides must validate against the program. GPU candidates retain prior resources until successful admission. Prepare target configurations before drawing; never hold a mutable Wasm renderer borrow across an asynchronous device check. Material clocks follow fixed ticks, and shader output cannot change geometry, picking or simulation. `docs/material-programs.md` defines the shared inspect/prepare/preview operations and original publication guards.

## Build and run

```sh
cargo build -p engine_cli --locked
./scripts/build-web.sh
cargo engine serve --project . --port 4180 --web web
```

Rust and wasm-bindgen versions are pinned. Do not hand-edit generated `web/pkg`. Rebuild the native CLI and Wasm together after changing simulation, registries or checkpoint semantics. Restart a running project service after rebuilding its binary.

`docs/desktop-exports.md` defines optional native packaging. Keep `app_id` stable
for saves and compile shells for the actual host triple. Export must preserve the
selected preview and release scene locks before shell compilation. Desktop runtime
changes require `cargo clippy -p engine_desktop --features shell --all-targets
--locked -- -D warnings` and real native `scripts/check-desktop-export.py`
acceptance on the affected OS; layout tests alone are not native execution evidence.

## Author through public operations

Discover with `engine project --project ROOT`, `engine schema`, and `engine inspect SCENE`. Use `engine world --project ROOT --request REQUEST.json` for world graph discovery; `docs/worlds.md` defines transitions, session resources and campaign saves. An MCP client can launch `target/debug/engine mcp --project ROOT --web ABSOLUTE_WEB_DIR` and discover its tools.

Prefer `engine discover --project ROOT --request REQUEST.json` for a compact
catalog search or exact registered contract. [Focused discovery](docs/discovery.md)
requires a current build without compiling or running game startup. Preserve its
catalog identity across pages/detail requests; it does not replace scene guards.
Component descriptors are not universally JSON Schema, and system access remains
advisory. Keep full-schema providers shared rather than copying contracts.

`docs/project-query.md` defines bounded authored entity and declared asset-consumer
queries. Use `engine query` / `engine_query` to obtain an original project
observation; queries require a current selected application and never build or
run startup. Preserve that `query_observation` through asset preparation or project
transactions, and include the complete `guards` read set, even for nonmatching
documents. Use `apply_content` for read sets containing prefabs or recipes; prefab
sources are read guards only. New authored documents invalidate the observation.
Never refresh query-derived guards without reconsidering the edit.

For persistent project edits, use `engine apply RELATIVE_SCENE --project ROOT --request REQUEST.json`, or the matching HTTP/MCP operation. Supply the observed document revision and validation catalog. Reuse the same request ID and payload when retrying an uncertain outcome; obtain a new revision and reconsider the edit after a confirmed conflict. Do not substitute a newer guard blindly. Use stable UUIDs, not labels or ECS indices.

For coordinated scene changes, use `engine transact --project ROOT --request REQUEST.json` / `engine_transact`. Guard the complete consumed read set, including unchanged world members, and validate the candidate world before publication. [Project transactions](docs/project-transactions.md) defines creation/deletion, retries, recovery and grouped undo. Acquire the project guard before content/scene locks, after application dispatch; release source locks before startup or stepping callbacks.

`docs/changes.md` defines immutable scene-change candidates, declared regression
suites and supervised evaluation jobs. Manifest plans pin the complete suite;
additional cases supplement it. Publication rechecks original scene/query guards
and exact test sources independently of build freshness. Job completion is not a
passing result; never rerun an admitted side whose outcome was lost. See
`docs/prefab-changes.md` for guarded project-wide rollouts that preserve overrides
and store resolved writes rather than regenerating them during publication.

Without `--project`, an existing scene inside a manifest project still discovers
that project. Outside a manifest project, legacy single-file `apply` does not
resolve project assets. Export uses a fresh output directory and never overwrites an existing package. Studio edits and CLI edits share the same journal; Studio polls external scene changes and successful code rebuilds.

## Gameplay and verification

Use `crates/engine_core/examples/support/motion.rs` as the minimal complete custom plugin. Register serializable typed data, validators, named actions and ordered systems. Components/resources participate in snapshots and checkpoints. System access metadata is advisory; plugins are trusted Rust code. Returned system errors quarantine the runtime rather than rolling arbitrary writes back.

Scenario assertions address generic state by JSON pointer. Check `result.passed`, not just transport `ok`. See `examples/physics.scenario.json` and `scripts/check-agent-workflow.py` for complete public-interface examples.

Choose checks from [the task-based code map](docs/code-map.md#where-to-make-a-change).
Run the affected crate/test target first, then the relevant public workflow or
native/Wasm comparison. The broad workspace checks remain:

```sh
cargo fmt --all -- --check
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
```

| Change | Additional verification route |
| --- | --- |
| Simulation, registry or checkpoints | Matching native/Wasm builds and the subsystem's exact conformance helper |
| Public authoring, transactions or jobs | Relevant CLI tests and public-interface workflow, including conflicts/retries/recovery |
| Terrain, sprites or platforms | Feature/physics tests, CLI preparation tests when affected, and the relevant Engine Lab proof |
| Browser/renderer/device behavior | Host tests; renderer changes also need Wasm Clippy, shader tests and a real browser check of affected backends |
| Desktop runtime | Native shell Clippy and actual OS acceptance described above |

The [scripts guide](scripts/README.md) states prerequisites and output effects.
Bundled runtime conformance uses fresh `target/debug/engine` and `web/pkg`;
independent-game proofs use that project's current native/Wasm build. Native tests
cannot establish GPU or browser behavior. `docs/debugger.md` defines isolated
runtime experiments; `docs/performance.md` records measurement methods and limits.

Project builds bind checkpoints to `identities.simulation`, catalog/schedule and initial scene. Overall `source_hash` and publication `build_id` include authoring/editor/presentation inputs and are not checkpoint identities. Validation guards additionally bind `identities.authoring`. See `docs/build-identities.md` for dependency promotion, conservative fallback, verified artifact reuse and the one-time legacy identity boundary. Legacy direct builders must version declarations or set application identity when behavior changes. Exact checkpoint saves do not migrate across incompatible simulation builds. Durable game progress uses the separate explicit contract in `docs/progress-saves.md`: validate each schema step, preserve original preparation and slot guards, and seed typed game resources before fresh startup. Never import physics/session authority or overwrite the source save during loading. JSON numeric transport normalizes signed zero and requires string/binary encoding for values outside supported bounds. Never bypass validation just to make native/Wasm evidence agree.

Shared transform math pins glam's `scalar-math` and `libm` features so native and Wasm use the same arithmetic path. Keep exact snapshot comparisons; `crates/engine_core/tests/presentation_math.rs` covers the x86 SIMD decomposition regression with immutable floating-point bits.

## Readability

Keep source formatted and organized by responsibility. Use named public types and functions for contracts; put game rules in game crates and transport-independent authoring behavior in `Project`. Explain invariants and surprising ordering/recovery choices near the code. Do not compress browser code into one-line callbacks or duplicate native simulation logic in JavaScript.

`npm ci` installs pinned development formatting tools. Run `npm run format:check` and `npm run test:host` after browser changes. Generated artifacts and unrelated preview media are ignored. See scoped instructions in `web/AGENTS.md` and `crates/engine_cli/AGENTS.md` for their local contracts.

Keep authored game code, scenes, scenarios and reusable helpers in their source
locations. `web/pkg`, `target`, `.engine/builds` and exports are generated; fix the
source and rebuild. Use `.engine/scratch/` for prepared requests/drafts,
`.engine/evidence/` for project reports, and ignored `test-results/` for repository
acceptance runs. Retained evidence describes its recorded build and scope; it does
not establish correctness of later changes.
