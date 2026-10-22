# Working on this engine

This is a Rust game engine with browser and native desktop players. Its authoring tools serve coding agents and a human editor. Keep the generic engine independent of example-game rules.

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
- `engine_desktop`: optional WebView shell or native Tao/wgpu player using the same Rust application factory and renderer. Device adapters consume shared input/UI/audio contracts; bounded package verification and app-scoped saves stay independent of game rules. No authoring bridge.

## Domain contracts

`docs/input-contexts.md` defines scene-local stack routing, shared action edges,
release barriers and bounded buffered presses. Sample routes once before systems;
stack changes apply on the next boundary. Keep raw/routed history and buffers in
saves, cancel expired owners by incarnation, and record browser capture resets as
input messages. Contexts do not change global pause or route DOM widget edits.

`docs/core-primitives.md` defines typed next-boundary messages, domain-aware
processing, inherited activation, world-preserving reparenting and runtime query
observations. Keep subscriber cursors and incarnation owners in saves; never use
the diagnostic event ring for delivery. Paused domain callbacks receive neutral
input and do not rescale physics. Custom systems explicitly adopt activation;
visibility remains separate. Reparent through atomic candidate reconciliation,
reject unrepresentable shear, and keep query baselines distinct from publication
guards. `docs/time-domains.md` defines the independent clocks and owned timers.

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

`docs/perception.md` defines bounded sight/hearing, completed-physics visibility and
producer-owned awareness memory. Install PerceptionPlugin after features and physics.
Behaviors read the prior completed frame; pending hearing is explicit next-tick
state, never the diagnostic ring or device audio. Remembered UUIDs are provenance,
not live references. Preserve sampled frames across zero-time edits and replay them
on restore; physics query results remain immutable observations.

`docs/ui-controls.md` defines widgets, localization and ordered input messages.
Browser edits carry the observed value revision and commit only at a fixed tick.
Multi-tick advance repeats held actions but delivers messages only on its first
tick. Locale selection is explicit checkpoint state; DOM focus and composition
remain device observations. Keep fallback reports and unsupported shaping limits
visible to authors.

`docs/lighting2d.md` defines opt-in sprite/tile illumination, normal atlases, bounded soft shadows, masks and polygon
occluders. Physics-derived silhouettes are read-only presentation and share the complete polygon budget. Rendering remains read-only and preserves geometric picking. Validate
complete lighting capacity and planar composed transforms before GPU admission.
Legacy sprites and particles remain unlit unless their contract opts in.

`docs/change-tracking.md`, `docs/entity-relationships.md`, `docs/spatial-queries.md`
and `docs/system-access.md` define opt-in data primitives. Journal mutable access
conservatively; preserve independent cursors and explicit overflow resynchronization.
Relation endpoints pin incarnations, deletion policies preflight atomically, and
derived indexes rebuild from validated edge state. Spatial point indexes borrow an
immutable world; retained hits are observations, not live references. Checked
callbacks receive only the restricted typed view, latch ignored access errors,
and remain serial; legacy callbacks stay trusted and advisory.
Shared hierarchy caches preserve exact root-to-leaf arithmetic and invalidate
matrix/activation lanes separately. Retained spatial sampling borrows its cache
and world, refreshes complete journal suffixes, and rebuilds on source/reset/history
loss. Derived caches never enter saves; private journal/incarnation replacement
must invalidate external baselines after successful publication.

`docs/typed-queries.md` defines sealed component tuples, stable UUID iteration,
optional/excluded membership and explicit changed-only cursors. Retain transient
query plans outside checkpoints; bind compiled state to both runtime identity and
ECS WorldId. Journal every present mutable row before exposing it. Checked queries
preflight all term permissions, including absent optional components and exclusions.
The checked `$commands` capability authorizes broad deferred structural effects;
it never grants immediate live component references or bypasses incarnation guards.

`docs/ownership-scopes.md` defines bounded nested action lifetimes over timers,
subscriptions, jobs and deferred commands. Descendants share one entity incarnation.
Cancel pending work synchronously while retaining prior firings and terminal receipts;
never retract publications from other message readers. Expire owners before deferred
work and again before job/message/timer delivery, including paused calls. Restore
validates bindings without executing cleanup. Release closed subtrees only after
retained timer/job references are acknowledged; IDs never recycle. Scope metadata
must participate in adapter byte admission and checked access remains explicit.

`docs/atomic-commands.md` defines opt-in mixed deferred entity/resource/message
batches. Stage complete candidates before publication, keep exact value and entity
preimages distinct from incarnation guards, and reject stale work at its boundary.
Restore validates without executing or refreshing observations. Generic resource
replacement must never expose engine-owned authority or channel internals; checked
access requires each component/resource/channel write in addition to structural
permission. Component operations guard only typed presence/value and target
incarnation; build transient replacements from current entity definitions. Preserve
unrelated edits and distinguish present-null components from absence in saves.
Validate the complete candidate and reject overlapping whole-entity/component edits.
Read-only guards compare prebatch values without publishing writes or dirty entries;
static restore must preserve stale observations. Recheck named read permissions at
submission, distinguish absence from null, and share guard/write capacity bounds.

`docs/value-modifiers.md` defines typed scalar bases and scoped additive,
multiplicative and priority-override contributions. Consumers explicitly read
resolved values; never write subsystem-owned components implicitly. Pin target
and source incarnations separately, remove scoped contributions synchronously,
and settle expired targets only at accepted boundaries. Restore validates without
cleanup. Preserve stable operation ordering, finite saturating arithmetic, catalog
bounds and atomic failed admission; cancellation must not fail on numeric overflow.

`docs/runtime-jobs.md` defines opt-in typed captured computations with deterministic
work quotas and next-boundary receipts. Callbacks are pure bounded units, not
preemptible threads. Preserve cursor, progress, revisions and incarnation owners;
reserve terminal metadata capacity and acknowledge receipts explicitly. Producers
replace changed inputs; never silently resample live dependencies on restore.
`docs/spatial-volumes.md` defines collider-free sphere/affine-box overlaps and
retained transient indexes. Reject ill-conditioned composed geometry, use AABBs
only for broadphase, and keep historical hits separate from live references.

`docs/spatial-overlaps.md` defines incarnation-owned volume watches, sampled
membership and typed next-boundary enter/exit delivery. Order sampling after the
application's movement; preserve historical membership and pending messages on
restore. Stage complete membership and publication together; overflow must not
advance a partial baseline. Cancelled/expired watches emit final exits at the next
successful gameplay sample. Global pause freezes sampling, not already queued
message delivery at accepted boundaries.

`docs/swept-triggers.md` defines bounded relative-translation sphere/capsule
crossings against sampled volumes. Keep interval observations separate from
tracked membership; stage complete event batches and histories atomically. Save
source/target samples and explicit teleport resets; restore never resamples live
geometry. Changed frames use endpoint observations, and presentation resets do
not invalidate authoritative sweep history.

### Assets and characters

`docs/asset-pipeline.md` defines stable source recipes, complete dependency observations and reviewed reimport. Runtime content hashes stay immutable. Keep generated baselines separate from authored overlays; arrays and ambiguous topology changes require explicit conflicts. Publish recipes and scenes through one mixed project transaction, using the original preparation hash.

`docs/asset-dependencies.md` defines typed plugin asset declarations. Register authored component references after their component through `EngineBuilder::register_component_asset_references`; keep game field knowledge in plugins. Validation, reimport and export share the bounded registry resolver and catalog identity. Do not infer references from arbitrary strings or runtime/resource defaults; reimport still requires explicit bindings.

`docs/characters.md` describes character inspect/prepare/apply. Preparation returns a fragment without writing a scene; persist it through guarded scene operations. Keep imported source node indices, joint UUIDs and skin palette order distinct. Export carries a project's bounded `CREDITS.md` attribution file.

`docs/retargeting.md` defines explicit local-rest transfer: inspect both assets,
provide a node map and translation policy, optionally reviewed anatomical axes/poles and local length ratios, then apply the returned target fragment
with the destination's original guards. Retarget preparation requires a current
compiled project and never rebuilds it. `docs/ik.md` defines two-bone pose modifiers;
sampled targets are checkpoint state, and restore reconstructs animation plus IK.
Keep the base pose separate from solved poses when changing playback or crossfades.

### Movement, animation and rendering

`docs/physics2d.md` defines swept capsule motors and fixed tile collision. Motor
inputs belong before `physics2d.step`; button edges belong in the game plugin.
`docs/platforms2d.md` defines translating and opt-in solid rotating carry, earliest
relative-contact pushes, one-way tops and per-run tile support/drop identity.
One-way tops remain upright; swept receipts, rather than sensor history, own
carrier/crush observations. `docs/joints2d.md` defines stable
2D joint endpoints, local frames, motors, hard ropes and break/repair latches.
Peak-substep joint load is a diagnostic solver observation; never substitute
anchor error or last-substep impulse for it. Preserve complete solver restoration.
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
`docs/spatial-paths.md` defines bounded world-space XY/XYZ curves and saved
follower intent. Keep baked tables transient, preserve source/incarnation pins
and historical samples on restore, and require explicit reset after source
change/expiry. Followers never move physics directly; the opt-in root nonphysical
translation adapter rejects physical descendants and competing animation/sequence
writers, and preflights authority and bounds before writes.
`docs/transform-constraints.md` defines ordinary nonphysical aim/copy ownership.
Stage the complete hierarchy-aware dependency graph after movement and before
camera/trail consumers. Preserve unowned channels and reject competing writers;
constraints cannot move physical descendants. Bind owner and target incarnations,
retain declared target references on deletion through the explicit descriptor
policy without bypassing candidate validators or new-work guards,
require explicit reset after source change/target expiry, and replay captured
frames only for save validation. Zero-time edits never resample existing history.

`docs/root-motion.md` defines translation, optional Y-axis turn and opt-in full quaternion extraction. Full rotation requires a centered pivot and all/no translation axes; planar consumers reject it. Root-motion deltas are
read-only intent: one scheduled consumer converts/applies them to its movement
system. The extractor never writes the rig owner's physical transform.
`docs/advanced-animation.md` defines bounded motion warping, shared-tree full-body IK and moving-surface foot anchors. Preserve raw extraction; consumers use resolved intent after `features.motion_warp`. Shared-body and two-bone solvers cannot own one rig. Restore sampled frames/targets and replay poses; do not infer contacts or physical balance.
`docs/character-environment.md` defines prior-physics ground probes, tracked foot
anchors, normal alignment and exclusive capped capsule balance. Probe before
animation; never resample consumed root intent after physics. Preserve sampled
surface frames and support hulls; balance cannot share navigation/root-motion
authority. This is kinematic support correction, not ragdoll dynamics.
`docs/physical-characters.md` defines explicit standalone-rig ragdoll authority and
ray/swept-volume suspension vehicles with explicit geared torque and differential state. Keep skeletal joints separate from physical bodies, retain
pending handoffs, publish solved poses before trails/cameras, and preserve actual
wheel impulses and full solver state. Game code owns recovery and driver policy.

`docs/camera-composition.md` defines owned follow-camera overrides, interruptible
blends and additive impulses. Pin requester/provider incarnations separately,
blend from the retained unshaken view, and preserve sampled offsets and cut
generations through saves. Restore never resamples providers.
`docs/camera-obstruction.md` defines the opt-in final physics bridge. Keep requested
composition separate from corrected output; preserve historical query receipts
without resampling on restore. Render completed protected camera views without
interpolating through untested geometry. Unresolved placements remain explicit.

`docs/character-root-motion.md` defines the optional physics bridge and per-tick
displacement authority. Bound rigs follow their capsule ancestor; never consume
their motion a second time by directly moving the rig. Inspect requested and actual
motion in the physics receipt, and preserve the recorded pre-turn frame on restore.

`docs/resource-loading.md` defines host-only immutable resource owners, byte reservations and worker tickets. Cancelled producers retain reservations until settlement; stale completions cannot publish. Preserve active/candidate pins, reconstruct owners from restored runtime state, and never checkpoint I/O jobs. GPU publication remains on the device thread; native teardown joins workers.

`docs/worlds.md` defines additive layer namespaces, persistent closed entity groups and
region hysteresis. Composed worlds retain a continuous simulation clock across travel.
Prepare candidates against the observed epoch; reconcile plugin membership at zero delta
time without rerunning gameplay startup. Never author `engine.scene_origin@1`, merge
ambiguous persistent UUIDs or bypass source/clock guards on restore.
`docs/animation-modifiers.md`, `docs/physics3d-geometry.md`, `docs/render-capabilities.md`
and `docs/ui.md` define expanded animation, collider preparation, local shadows/LOD/morphs
and measured rich text. Browser text uses the same embedded hash-bound font bytes as Rust;
font readiness is part of candidate admission. `docs/text-shaping.md` defines opt-in authored font packets, Rust shaping/bidi and browser outline painting; never reshape those glyphs in JavaScript or infer a device locale.

`docs/physics2d.md`, `docs/animation-blending.md` and `docs/materials-lighting.md` define the lab systems and their bounds. Standalone blend graphs exclusively own their rig and emit no clip markers. Unified animation controllers instead own embedded graphs, explicit phase synchronization and an authored event source. Frozen transition poses are root-stripped and pre-IK; destination graphs alone supply root motion. Texture roles determine linear/sRGB interpretation; picking remains geometric for alpha materials.

`docs/environment-lighting.md` defines explicit equirectangular image lighting, static owner-selected probes and baked irradiance maps. Keep dormant texture dependencies, original scene guards and complete candidate image/UV admission. GPU receipts are presentation observations, never gameplay authority.

`docs/terrain3d.md` defines bounded heightfields, optional XZ/triplanar layer textures,
edge-preserving geometric LOD morphs, atomic brushes and immutable terrain pages.
Physics and rendering share one source; collision stays full resolution and holes
remove both cell triangles. Never change collision with camera detail or substitute
box picking. Page admission uses the original simulation plan and complete candidate;
generated chunks are owner-controlled, and saved edits survive eviction. Retain
complete original document guards for authored source edits.

`docs/navigation.md` defines static world-space navigation surfaces, bounded planar
recipe preparation and capsule followers. Preparation is read-only; persist the
candidate through guarded scene operations. Route clearance includes physics skin.
Game policy runs before `navigation.follow`; only `physics.step` moves capsules.
Inspect `navigation.complete` receipts for actual motion. Navigation and root motion
cannot share displacement authority; physical blockers do not silently edit a mesh. Explicit carving subtracts sampled AABBs from immutable surfaces per capsule profile; restore uses saved samples, not pending live obstacle edits. Ride links require explicit carrier/station bindings; physics alone owns support carry, while navigation retains replayable dock/board/ride/leave decisions.

`docs/navigation2d.md`, `docs/navigation2d-following.md` and
`docs/navigation2d-authoring.md` define explicit world-XY weighted grids, conservative
clearance, physical circle followers and guarded preparation. Grid rows advance +Y
from the minimum corner; never silently reinterpret LevelMap's -Y frame. Followers
derive clearance from composed physical radius and skin. One-shot motor intent is
consumed inside physics before backend publication; completion reads its matching
receipt and never writes motor intent. Preserve request identity, scene-scoped
ownership and exact zero-delta history. Use explicit release for a manual handoff;
historical route and hit UUIDs are provenance, while an agent's grid is a live
entity reference. No implicit collider bake. `docs/navigation-expansion.md` defines explicit sampled
2D carving, local crowd steering, tile-run platformer stations and bounded rotating
2D/3D carriers. Preserve recorded obstacle/neighbor frames through receipts and
restore; never resample post-physics or synthesize proxy tile colliders.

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

`docs/effects-expansion.md` defines point-swept visual collisions, delayed acyclic
sub-emitter delivery, mesh particles, opaque-depth fading and clipped decals.
Save historical particle motion and pending deliveries; never apply particle
impulses or recurse into child updates in the same tick. Typed dormant mesh/decal
assets remain dependencies. Renderer projections never alter receiver geometry.

`docs/trails.md` defines bounded fixed-tick point histories and read-only ribbon
presentation. Sample after solved rig and physical movement; controls run before
`features.trails`. World points retain birth positions; local points follow the
owner and need relative target motion. Pausing freezes age; stopping drains;
resuming starts a new strip. Only explicit restart binds changed live sources.
Keep clocks, retained serial suffixes and strip breaks valid on restore. Candidate
previews preserve original guards and validate the complete selected application
before isolation; preview motion never becomes authored component data.

`docs/skeletal2d.md` defines bounded image-driven single-chain preparation and explicit planar bone bindings and weighted Sprite
triangles. Prepare inverse binds from observed authored transforms, never silently
rebind after source edits. Interpolate bone poses before skinning; renderer and
picking share deformed triangles. Sprite retains texture/UV/tint ownership, while
mesh-local meters replace quad size/anchor. Colliders never deform implicitly.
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

`docs/audio.md` defines deterministic cues, quantized pitch/fractional source phase, bus envelopes, ducking and synchronized
music. Explicit listeners, acoustic boxes and versioned completed-physics queries project occlusion read-only; bounded device DSP never supplies simulation state. Game requests run before `features.audio_mixer`; Web Audio only renders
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

`docs/native-player.md` defines `--backend native` and its explicit device bounds.
Keep the selected game's factory, dependency features, locked versions and build
profile intact. CPU content verification must not open devices. Admit complete
candidate UI/audio/GPU state before publishing a load or world transition;
device callbacks never change simulation state. Native changes also require
native-feature Clippy and `scripts/check-native-player.py`; exact Wasm replay
does not establish matching pixels, speaker output or another OS's support.

`docs/mobile-exports.md` and `docs/ios-exports.md` define the shared mobile host.
Keep Android activity paths and UIKit window/safe-area handling in their platform
adapters. Suspension releases device resources, freezes elapsed time and saves;
resume admits devices before ticking. iOS retains its key window. Cross-build the
actual platform, preserve the selected factory and distinguish unsigned device
packages from phone execution. Shared loop changes require the affected target’s
Clippy plus real touch/lifecycle/save checks on both mobile hosts; compare their
complete recorded state with `scripts/check-mobile-replay.mjs`. The iOS XCTest
check owns and removes its temporary DerivedData; never erase a user's Simulator.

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

`docs/controllable-character.md` defines the opt-in local 2D recipe. Discover
installation before preparing; preserve original scene/catalog guards through
apply. Recipe controls write motor intent before physics, presentation reads
completed movement, and pause uses the existing kernel control. Keep respawn
edges in checkpoint state and game-specific health/death policy outside the recipe.

`docs/interaction-recipe.md` adds explicit bounded targets and shared typed
capability calls. Prepare without executing callbacks; preserve original guards.
Selection reads completed movement, target switches while held require release,
and synchronous completion errors quarantine. Restore sampled progress/selection
without re-evaluating conditions or reissuing effects.

`docs/objective-game-flow.md` defines opt-in interaction-source objectives and
in-place run restart. Keep explicit source receipts, acyclic prerequisite wiring,
latched terminal phases and held-input barriers. Reset game-owned effects through
the registered command before physics; the clock and unrelated solver/world state
continue. Restore validates receipts without callbacks or failure resampling;
never repin changed live recipe sources on restart.


## Gameplay and verification

Use `crates/engine_core/examples/support/motion.rs` as the minimal complete custom plugin. Register serializable typed data, validators, named actions and ordered systems. Components/resources participate in snapshots and checkpoints. Legacy system access metadata is advisory; opt-in checked callbacks use the restricted typed view described in `docs/system-access.md`. Plugins remain trusted Rust code. Returned system errors quarantine the runtime rather than rolling arbitrary writes back.

Scenario assertions address generic state by JSON pointer. Check `result.passed`, not just transport `ok`. See `examples/physics.scenario.json` and `scripts/check-agent-workflow.py` for complete public-interface examples.

Choose checks from [the task-based code map](docs/code-map.md#where-to-make-a-change).
Run the affected crate/test target first, then the relevant public workflow or
native/Wasm comparison. The broad workspace checks remain:

```sh
cargo fmt --all -- --check
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
```

| Change                                 | Additional verification route                                                                                  |
| -------------------------------------- | -------------------------------------------------------------------------------------------------------------- |
| Simulation, registry or checkpoints    | Matching native/Wasm builds and the subsystem's exact conformance helper                                       |
| Public authoring, transactions or jobs | Relevant CLI tests and public-interface workflow, including conflicts/retries/recovery                         |
| Terrain, sprites or platforms          | Feature/physics tests, CLI preparation tests when affected, and the relevant Engine Lab proof                  |
| Browser/renderer/device behavior       | Host tests; renderer changes also need Wasm Clippy, shader tests and a real browser check of affected backends |
| Desktop runtime                        | Native shell Clippy and actual OS acceptance described above                                                   |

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

## Build storage discipline

Before a large proof, check free disk and `du -sh target test-results`; do not
start disposable native/Wasm builds with less than 12 GiB free. Reuse the same
project's warm cache while iterating; never copy `target` into evidence or share
one Cargo target across independent games. Use focused crate/target checks before
broad workspace checks, and iteration verification before full export acceptance.

Disposable proof owners must stop their child processes and call
`scripts/build_storage.py::finish_proof` from `finally`, on success and failure.
Keep authored fixtures, logs, reports, saves and exports. Cache retention requires
an explicit `--keep-build-cache` for a specific ongoing investigation. Report
cleanup failures; do not silently claim artifacts were removed. Do not perform
this teardown on the user's actively developed project.

After a completed task, inspect offline fixtures with
`python3 scripts/clean-build-artifacts.py --project PROJECT`; apply the bounded
plan with `--apply`. Keep selected publications and the latest two per profile;
debug/change history pins preserve all publications until explicitly retired.
Do not delete evidence/export trees wholesale. Treat 8 GiB of SDK `target` output
as a maintenance trigger: once Cargo/services are idle, inventory generated files
and prune only identified unused artifacts. Preserve the current CLI and reusable
dependencies; do not use broad `cargo clean` for routine maintenance. Verify the
retained CLI instead of rebuilding every target just to verify cleanup. The
[storage guide](docs/build-storage.md) defines scope, limitations and commands.

`docs/multiplayer.md` defines authoritative peer input, ownership epochs and predictive reconciliation. Keep tickets outside scenes/checkpoints, reject obsolete generations and simulation identities, and use host transfer for ownership changes. Missing input is neutral; only the server advances authority. Connected Wasm clients cannot also use ordinary local stepping.

`docs/atlas-packing.md` defines read-only generated atlas preparation. Preserve original scene/catalog guards through immutable PNG import and scene apply. Keep frame names, source image bounds, trim/pivot offsets and packed pixel/UV rectangles distinct. Do not rotate, resize, repin recipes or silently create extra pages.

`docs/rig-mapping.md` defines conservative selected-skin mapping proposals. Keep source node indices distinct from palette slots and UUIDs, reject greedy ambiguity resolution, and preserve left/right and mapped-parent consistency. Proposals do not transfer animation or publish scenes; use explicit reviewed retarget and original destination guards.

Private multiplayer uses explicit `ReplicationViewPolicy` and server-selected
interest. Never ship full checkpoints/source to a private-view client. Default
entities remain server-only; reviewed presentation and public asset allowlists are
explicit disclosures. Keep the public client bundle free of server-linked game
defaults. `ViewClient` consumes observations and never restores server authority.

Network world travel uses private views and the composed continuous clock. Keep
prepared projections separate from live client acknowledgement, retain original
world epochs, and activate only after all connected peers admit the destination.
Lease clocks continue while simulation is frozen. Preserve source authority on
failed admission; campaign saves never include tickets or readiness state.

`docs/mesh-lod.md` defines bounded static simplification and streamed immutable
mesh levels. Preserve source frames/materials and explicit reduction receipts.
The base mesh is the always-resident final level; background detail never pauses
or steps simulation. Dither/picking use resident representations, while physics
remains independent. Validate all dormant levels and preserve original scene guards.

`docs/background-regions.md` defines pure typed reduced offscreen models. WorldSession
pins the root policy; only unloaded regions advance on real simulation ticks.
Flush pending time inside candidate entry, preserve session state across archives,
and use explicit revision-guarded loaded handoffs. Never step dormant physics or
perform I/O in model callbacks.

Physical-character expansion uses explicit `engine.character_frame@1` gravity
frames and bounded virtual-mass pushing. Existing world-Y displacement adapters
reject nonidentity frames. Ragdoll balance samples completed external contacts
before physics and applies capped external assistance; it is not joint-muscle
control. Automatic recovery selects authored clips from a saved body orientation;
game policy owns the trigger and root relocation. Preserve pending choices,
sampled inputs and solver continuation. Read-only ragdoll fitting returns a complete
closed group; publish it with original guards, never partial generated entities.

`docs/area-transparency.md` defines four-sample rectangular lighting and weighted transparency. Preserve complete shadow/target capacity checks and prior targets on failed admission. Weighted passes require float blending, bound total submitted transparent triangles and fragment radiance, and never change depth/picking/simulation authority. Additive and XY passes retain their documented order.

`docs/cloud-progress.md` defines authenticated per-account/game progress CAS and explicit two-sided review. Keep credentials outside saves/scenes, preserve original local and remote guards, retain exact pending request IDs after uncertain outcomes, and never load a runtime as a synchronization side effect.

`docs/runtime-tweens.md` defines bounded runtime property tickets over registered
sequence targets. Preserve captured endpoints, clock progress and incarnation
owners; enforce shared property authority and release on completion/cancellation.
`docs/procedural-geometry.md` defines bounded component-owned triangle meshes.
GPU caches are derived; complete candidate geometry validates before publication.
`docs/vertex-programs.md` defines presentation-only local displacement with an
enforced radius. Color/depth/shadows share the hook; picking/collision retain
original geometry and unsupported animation combinations reject explicitly.
`docs/render-textures.md` defines one-way secondary-camera material textures.
Exclude consumers from producer views and release draw bindings before retiring
target allocations. `docs/gpu-particles.md` defines compute-only visual effects:
saved source/phase inputs are authoritative, GPU buffers never enter saves and
unsupported devices reject rather than choosing a silent fallback.
