# Rust Web Game Engine

A Rust engine for browser games, built for coding agents and human collaborators. The engine provides typed components and plugins, ordered systems, 3D rigid-body physics with motorized joints, batched 2D sprites/tilemaps, grid and static 3D surface navigation, a WebGPU/WebGL2 renderer, persistent scene authoring, reusable prefabs, imported skinned characters, authored animation state machines, game UI, mapped input, audio, saves, structured tests, and isolated runtime debugging. Its CLI, MCP server, and browser editor share the same guarded project operations.

**Engine Studio** opens the Physics Workshop: 53 entities, 37 rigid bodies, imported GLB columns, materials, shadows, a collapsing stack, rolling spheres, and dominoes. The arena is a separate gameplay plugin. An independent motion plugin demonstrates adding new Rust components, resources, systems, and actions without changing the kernel.

Particle effects support deterministic bursts and continuous 2D/3D emitters,
atlas animation, curves, complete saves, and shared agent/Studio previews.
See [the particle guide](docs/particles.md), the `Effects` tab, and the two
`examples/particles*.scene.json` galleries.

The [2D content pipeline](docs/tilesets.md) gives agents and Studio shared named
tilesets, collision generation, paint/fill/rectangle edits, and room stamps.
Explicit terrain groups add 16 cardinal or 47 corner-aware variants, with
per-cell mask explanations and complete neighboring-cell change previews.
[Sprite animation](docs/sprites.md) adds named clips, events, pivots/flips and
exact saved playback. Open Studio's `Sprites` and `Level maps` tabs, or use
`engine sprites` / `engine tiles`. The Engine Lab courier course
(`scenes/sprites.scene.json`), connected-terrain courier variant
(`scenes/terrain.scene.json`) and Lumen Tactics units exercise these features.

## Create an independent game

```sh
cargo build -p engine_cli --locked
target/debug/engine new /tmp/my-game --template game
target/debug/engine build --project /tmp/my-game
target/debug/engine dev --project /tmp/my-game --port 4180
target/debug/engine test --project /tmp/my-game
```

`engine.toml` names the entry scene, trusted engine SDK and game crate. Edit `game/src/lib.rs` to register your game's typed components, resources, actions and systems. The build creates native and Wasm applications with the same factory and simulation identity. Studio, scenarios, CLI/MCP discovery and exports use that project's registry automatically. `dev` rebuilds changed Rust code, publishes only successful builds, and restarts the local service; Studio reloads a successful new version. Compiler failures retain the last working build and expose JSON diagnostics with source spans. Code reload starts a fresh runtime; it does not migrate live state.

[Dependency-aware builds](docs/build-identities.md) separate simulation, authoring,
renderer and Studio inputs. A Studio-only edit republishes the browser package
without compiling Rust; a renderer edit rebuilds Wasm while retaining native
code and compatible saves. `engine build-status` explains stale domains, affected
artifacts and compatibility. Shared runtime or gameplay changes remain strict
save boundaries; this is not checkpoint migration.

[`examples/workshop-game`](examples/workshop-game) is a separate kinetic workshop game that combines the new systems without adding game rules to the engine. Run `target/debug/engine build --project examples/workshop-game`, then `target/debug/engine dev --project examples/workshop-game --port 4180`.

## Play and debug the reference games

`examples/workshop-game` is a 3D physics game. `examples/tactics-game` is a complete 2D tactics campaign with movement, combat, enemy turns and three missions. `examples/action-game` is Signal Run, a hub-and-missions third-person action game with persistent progression, capsule movement, ramps/stairs, jumping, combat, relay checkpoints and a character integration pipeline built on reusable rig, skinning and camera systems. All three compile as independent game projects using the same SDK. [`examples/engine-lab`](examples/engine-lab/README.md) adds interactive 2D physics, capsule movement over tile collision and translating one-way platforms, 1D/2D animation blending, masked/additive layers, translation/yaw root motion with swept capsule integration, retargeting/two-bone IK and a material/light gallery with executable scenarios.

```sh
cargo engine build --project examples/tactics-game
cargo engine dev --project examples/tactics-game --port 4180
cargo engine test --project examples/tactics-game
node examples/tactics-game/tools/check_conformance.mjs
```

[Durable progress saves](docs/progress-saves.md) let a game declare portable data,
versioned migrations and typed resources to seed before startup. `engine progress`,
MCP `engine_progress`, HTTP and the shared Studio/player panel expose inspection,
migration receipts and guarded loading. Signal Run resumes at dispatch; Lumen
Tactics resumes a fresh mission by stable ID. Existing full checkpoints still
require compatible simulation/catalog identity and their original content. Progress slots survive compatible
updates and use compare-and-swap guards; loading never overwrites the original.

The [world guide](docs/worlds.md) covers scene graphs, persistent session resources, prepared transitions, campaign saves and multi-scene export. Agents use `engine_world` discovery and [guarded project transactions](docs/project-transactions.md) to change a world root and its member scenes together, with one recovery decision and grouped undo.

The [debugger guide](docs/debugger.md) covers isolated scene and campaign experiments, bounded queries, step/assert/trace, checkpoint restore, replay and matching-state browser captures. Campaign experiments pin the complete world and retain progression across transitions; restoring a checkpoint does not rerun startup. The [performance report](docs/performance.md) separates measured desktop/browser/build evidence from unverified platform targets. `engine dev` selects incremental development builds; `engine build --profile dev` requests the same profile explicitly. The default `engine build` and exports use optimized release builds. Export retains the selected development preview; exact checkpoint saves remain specific to compatible simulation/catalog identity, content and profile. `engine build-status` checks freshness for both the selected build and each retained dev/release profile without selecting or rewriting a publication.

[Production audio](docs/audio.md) adds named overlapping cues, priority receipts,
bus fades/ducking and synchronized adaptive music. `engine audio`, MCP
`engine_audio` and Studio's Audio mixer share guarded isolated previews. Signal
Run, Lumen Tactics and the Courier course include original synthesized soundtracks
and gameplay cues. Run `node crates/engine_features/examples/verify_audio_mixer.mjs`,
`node scripts/check-audio-browser.mjs --output NEW_DIRECTORY`, and
`node scripts/check-audio-games.mjs --game lab --output NEW_DIRECTORY` after fresh
SDK/project builds; use `signal` and `tactics` for the other game workloads.

[Campaign tooling acceptance](docs/campaign-tools-acceptance.json) records grouped recovery, cross-scene debugger faults, exact native/Wasm replay and both desktop GPU backends. The [fresh-agent campaign results](docs/campaign-agent-results.json) separately record creation and repair outcomes, including incomplete repair replay and instruction limits, against the [prespecified protocol](docs/agent-campaign-evaluation.md).

Agents can measure named simulation systems and validation phases with `engine profile --project ROOT --request REQUEST.json`, MCP `engine_profile`, or HTTP `/api/profile`. The [profiling contract](docs/performance-api.md) covers bounded reports, workload/build identities and exact replay checks. Browser `engineStudio.profile()` and `enginePlayer.profile()` expose bounded runtime, frame and lifecycle observations. Play mode interpolates presentation between fixed ticks; checkpoints and authoritative snapshots remain unchanged.

## Run the bundled Studio

Install [Rust with rustup](https://rustup.rs/). The repository pins Rust and the Wasm target; the build script installs its matching `wasm-bindgen` into `.tools/` on first use.

```sh
./scripts/build-web.sh
cargo engine serve --project . --port 4180 --web web
```

Open <http://127.0.0.1:4180>. Select entities, edit components, create objects, import GLB meshes, PNG/JPEG textures and WAV sounds, create linked prefabs, and undo changes. Edits persist to the project through revision-checked transactions. Play starts a separate runtime; Stop returns to the authored scene. Right-drag orbits, middle-drag pans, scroll zooms, and F frames the selected entity. W activates the translation gizmo; Shift snaps its movement.

- `?backend=webgl` exercises WebGL2; `?backend=webgpu` explicitly requests WebGPU.
- `?play=1&scene=examples/physics.scene.json` runs the selected project scene with the editor hidden.
- An exported build opens its standalone player directly. Serve the package over HTTPS or localhost; it needs no engine service. Its named Save/Load controls use browser-local IndexedDB. Loading validates a separate candidate and pauses after success; a rejected save leaves the current runtime intact. Slots belong to the same origin, player path and scene, and require a compatible build.
- `./scripts/build-web.sh --dev` trades download size for faster builds.

## Build games through the agent interface

```sh
cargo engine project --project .
cargo engine schema
cargo engine inspect examples/physics.scene.json
cargo engine scenario --project . --request examples/physics.scenario.json
cargo engine mcp --project . --web web
```

The MCP server speaks newline-delimited JSON-RPC on stdio. Tools discover schemas and runtime actions, create and inspect scenes, apply structural transactions, undo edits, import assets, simulate, evaluate assertions, and export. Configure your agent client to launch the built `target/debug/engine` with `mcp --project /absolute/project --web /absolute/engine/web`. No model credentials are needed by the engine or exported game.

[Agent quickstart](docs/agent-quickstart.md) describes the operation contracts. [The executable agent workflow](scripts/check-agent-workflow.py) creates a scene through a real MCP connection, authors physics bodies, verifies behavior, exercises conflicts and undo, imports a mesh, and checks an exported build.

The [jointed-mechanism guide](docs/physics-joints.md) covers fixed connections,
hinges, sliders and ball joints, including motor control, limits, coordinate
conventions and inspectable constraint state. Open
`?scene=examples/physics-joints.scene.json` for the mechanism lab, or run
`cargo engine scenario --project . --request examples/physics-joints.scenario.json`
to check its behavior through the agent interface.

The [responsive UI guide](docs/ui.md) covers shared Rust row/column/overlay layout,
scrolling, keyboard/gamepad focus and simultaneous virtual sticks/hold buttons.
Agents inspect rectangles, clipping, focus order and overlap diagnostics with
`engine ui-layout --project ROOT --request REQUEST.json`, MCP `engine_ui_layout`,
or HTTP `/api/ui-layout`. A minimal request is
`{"scene":"scenes/main.scene.json","viewport":[390,844]}`. Authored queries do not
execute startup, rebuild applications or recover pending writes; an independent
project needs a fresh explicitly built application. `WasmSimulation.ui_layout`
observes the current live UI. Layout
and device ownership are presentation state, while resulting logical actions
use the normal fixed-tick simulation and replay contracts.

## Import and animate characters

The [character guide](docs/characters.md) covers public `engine character` inspect/prepare operations, stable node identities and guarded scene application. One shared Rust parser validates GLB nodes, skin palettes, inverse binds, materials and LINEAR/STEP/CUBICSPLINE clips. Clips are sampled at 60 Hz; WebGPU and WebGL2 render four weighted influences per vertex, with at most 64 joints per skin. Studio prepares a complete character fragment and commits it in one revision-checked transaction.

Authored animation machines expose state-to-clip mappings, parameter conditions and transition reasons through ordinary runtime queries. An optional physics camera plugin resolves follow-camera distance with a sphere sweep. These are reusable engine systems; clip selection, character scale and gameplay remain in the game project. Source units are preserved, unsupported features produce diagnostics, and graph-owned rigs support explicit translation and optional Y-axis root-motion extraction; an opt-in [physics bridge](docs/character-root-motion.md) resolves that intent through a capsule controller with inspectable movement receipts; explicit local-rest retargeting and two-bone IK are available through [character preparation](docs/retargeting.md) and [pose modifiers](docs/ik.md). Retargeting requires a reviewed node map and translation policy; it does not infer anatomy.

The imported Signal Run character passes exact native/Wasm gameplay and both desktop GPU backends, including standalone save/reload. The [12-attempt agent cohort](docs/character-cohort-results.json) passed all simulation checks and 47/48 browser runs; conflicting trial instructions prevent a clean protocol-success claim. Twenty complete edit-to-play measurements reached a 7.87s median and 10.14s p95, narrowly missing the 10s target. See [acceptance](docs/character-acceptance.json) and [measurement limits](docs/performance.md).

## Extend the engine in Rust

[`MotionPlugin`](crates/engine_core/examples/support/motion.rs) is a complete independent extension. It registers a typed velocity component, statistics resource, logical input action, and two ordered systems. Registered data participates in validation, inspection, checkpoints, and state hashes. The same plugin executes natively and in Wasm:

```sh
cargo run -p engine_core --example motion_plugin
node crates/engine_core/examples/verify_motion.mjs
```

Game projects compile their plugins into matching native and Wasm applications. A generated `game::application()` wraps the public `build()` factory and binds checkpoints to simulation source and build environment identity. The bundled arena remains available for legacy scenes. Rust plugins are trusted code; dynamic binary plugin loading is not used.

## Verify and export

```sh
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo clippy -p engine_web --target wasm32-unknown-unknown --features webgl --locked -- -D warnings
./scripts/build-web.sh
cargo build -p engine_cli --locked
node scripts/check-conformance.mjs
node scripts/check-physics-conformance.mjs
node scripts/check-ui-conformance.mjs
node scripts/check-character-assets.mjs
node crates/engine_core/examples/verify_motion.mjs
node crates/engine_features/examples/verify_features.mjs
node crates/engine_features/examples/verify_sprite_animation.mjs
node crates/engine_features/examples/verify_rig_camera.mjs
python3 scripts/check-agent-workflow.py
node scripts/check-editor-recovery.mjs
node scripts/check-game-host.mjs
node scripts/check-game-host-view.mjs
node scripts/check-world-bindings.mjs
node scripts/check-world-host.mjs
cargo build -p engine_cli --example debug_faults --locked
python3 scripts/check-debug-workflow.py
python3 scripts/check-debug-world-workflow.py
python3 scripts/check-performance-campaign-summary.py
# Campaign checks require a current Signal Run build and fresh world export; see docs/worlds.md.
node examples/action-game/tools/check_campaign_conformance.mjs
node scripts/check-character-authoring.mjs
node scripts/check-player.mjs
python3 scripts/check-project-workflow.py
node scripts/check-sprites-browser.mjs --output test-results/sprites-browser --backend all
node scripts/check-content2d-studio.mjs --output test-results/content2d-studio --backend all
cargo engine export --project . --scene examples/physics.scene.json --web web --output dist
```

Export requires a fresh output directory. It includes the selected scene or complete reachable world, referenced content-addressed assets, standalone browser runtime, and a manifest of payload hashes. An optional UTF-8 project `CREDITS.md` (at most 64 KiB) is copied and hashed in that manifest. Serve the result on any static host with Wasm MIME support; use HTTPS on public hosts. Studio authoring code is excluded.

Optional [desktop exports](docs/desktop-exports.md) wrap that exact player in a Rust
application: `--target macos` produces an `.app`, and `--target windows` produces
a portable executable folder. Supply a stable `--app-id com.example.game`; build
on the matching OS. Studio offers the same targets. Desktop saves survive
relaunches and moving the app. Exports use the host architecture and are unsigned;
installers and notarization are separate distribution steps.

Tracked source assets now use [reviewed reimport](docs/asset-pipeline.md): stable recipes, dependency inspection, generated baselines and guarded three-way merges publish scenes and recipes together. The [agent-first architecture decision](docs/agent-first-architecture.md) explains why structured plans and executable checks are the primary authoring surface.

[Project queries](docs/project-query.md) let agents select authored entities by
component or field, find declared asset consumers, and inspect prefab ownership
across scenes and templates. CLI, MCP and HTTP return bounded pages tied to the
original inventory. Carry that observation into a transaction or reimport to
reject edits based on stale results, including newly added consumers.

[Executable change plans](docs/changes.md) connect guarded scene edits to fixed
baseline/candidate scenarios. Use `engine change --project ROOT --request REQUEST.json`
(or MCP `engine_change` / HTTP `/api/change`) to prepare, evaluate, inspect and
publish the exact tested candidate with its original read guards.
Start with `{"operation":"suite"}` to discover the project's declared regression
tests. Manifest projects must pin that suite; additional checks supplement it,
and changed test files block publication even when the compiled build is fresh.

[Tested prefab rollouts](docs/prefab-changes.md) use the same workflow to update
all scene instances of an observed template. Supply `prepare_prefab_rebase` with
the source path and original query observation; the engine derives guarded
writes, preserves explicit overrides and rejects conflicting local edits before
running the pinned suite and publishing the group.

## Contributor navigation

Start with [AGENTS.md](AGENTS.md) and the [code map](docs/code-map.md). They identify ownership, state/revision contracts and the relevant verification command for each kind of change. Browser source uses pinned Prettier: `npm ci`, then `npm run format:check` or `npm run format`.

## Structure and current scope

| Crate | Responsibility |
| --- | --- |
| `engine_assets` | Shared bounded GLB node/skin/material parsing and deterministic clip sampling |
| `engine_model` | Versioned scenes, UUID identity, component registry and validation |
| `engine_core` | Generic ECS interface, plugins, ordered systems, actions, hierarchy, snapshots and checkpoints |
| `engine_features` | Prefabs, timeline/joint animation, authored animation machines, follow cameras, audio transport, UI, input maps, grid and static 3D surface navigation |
| `engine_physics2d` | Dedicated XY Rapier solver, box/circle/capsule bodies, sensors, layer filters, ray queries and complete checkpoints |
| `engine_physics` | Rapier bodies, motorized joints, capsule controllers, static mesh collision, camera obstruction, contacts, sensors, queries and complete checkpoints |
| `game_arena` | The example game's movement, combat, pickups and progression |
| `engine_runtime` | Application factories, scene sessions, candidate admission, campaign saves and bundled compatibility façade |
| `engine_cli` | Transactions, project service, scenarios, MCP, asset storage and export |
| `engine_render` | Read-only GPU rendering, geometry, picking and shaders; receives sampled presentation |
| `engine_web` | Wasm runtime bindings and renderer adapter; `web/` contains Studio |
| `engine_desktop` | Optional native player window, verified local payload transport and application-scoped saves |

This is an engine under active development. Its 3D profile includes capsule controllers, motorized jointed mechanisms, static triangle collision, weighted GLB skinning, imported fixed-tick clips, pose crossfades, observable animation machines, obstructed follow cameras, base-color textures and anchored prefabs. Bounded 1D/2D animation blend graphs, masked override/additive layers and translation/yaw root motion, dedicated 2D rigid bodies and swept capsule controllers, fixed tile collision, normal/metallic-roughness/emissive maps, material alpha and point/spot lights are implemented. Unified graph-state controllers add explicit phase synchronization, event ownership and inspectable transition decisions; Signal Run uses them for locomotion and actions. Explicit retargeting and two-bone IK are implemented. [2D character platforms](docs/platforms2d.md) add top-only landing, drop-through requests, translating support carry and checkpointed movement receipts. Constrained/full-body IK, foot planting, one-way tiles, arbitrary full-checkpoint migration and physical-mobile performance gates remain ahead. See [implementation status](docs/implementation-status.md) for precise guarantees and limits, [design](docs/design.md) for the larger architecture, and [adversarial review](docs/adversarial-review.md) for the acceptance gates.

Static 3D navigation provides generated planar walkable surfaces, explicit portal queries, capsule followers and read-only agent/Studio inspection. See [navigation contracts and bounds](docs/navigation.md). The Signal Run navigation course uses keys 1/2/3 for destinations and B for a physical corridor barrier.
