# Rust Web Game Engine

A Rust game engine built around a complete game-development loop: a coding agent
can understand a project, implement gameplay, inspect the running game, reproduce
failures, and ship a playable build. A human supplies creative direction, edits
the same project in a browser Studio, and judges how the game feels.

Build independent 2D and 3D games with a fixed-tick simulation, typed gameplay
plugins and WebGPU/WebGL2 rendering. Export to the web or an optional
Windows/macOS player shell.

Agents author through structured CLI, MCP and HTTP operations: discover a
contract, prepare an edit, test it, and publish with the original revision guards.
Studio uses those same operations. Game rules live in game crates, separate from
the engine.

| Start here | Guide |
| --- | --- |
| Try the editor | [Run the bundled Studio](#run-the-bundled-studio) |
| Build your own game | [Create an independent game](#create-an-independent-game) |
| Connect a coding agent | [Agent interface](#build-games-through-the-agent-interface) · [Quickstart](docs/agent-quickstart.md) |
| Change engine code | [AGENTS.md](AGENTS.md) · [Task-based code map](docs/code-map.md#where-to-make-a-change) |
| Check what exists | [Capabilities below](#capabilities) · [Implementation status and limits](docs/implementation-status.md) |

This is an actively developed engine. The [design](docs/design.md) describes the
larger direction; [implementation status](docs/implementation-status.md) is the
reference for shipped contracts and their verification scope.

## What we are building

The core product is an engine whose authoring and verification tools are usable
directly by coding agents, with the same operations available to human creators.
Rendering, physics and content tools support that complete workflow.

- **One project, shared tools.** CLI, MCP, HTTP and Studio use the same Rust
  project operations. Scenes and assets have stable identities; edits carry
  revision guards so concurrent work cannot silently overwrite newer changes.
- **Inspectable, reproducible gameplay.** Typed contracts, controlled stepping,
  scenarios, traces and checkpoints let an agent test a claim and reproduce a
  failure before publishing a change. Native/Wasm comparisons and real browser
  checks cover different parts of that evidence.
- **Reusable engine, independent games.** The engine owns generic systems and
  authoring contracts. Each game owns its rules in a separate Rust crate, compiled
  from the same application factory for native tests and browser play.
- **Self-contained delivery.** Exported games run without Studio, an engine
  service, an agent or model credentials. The web is the primary runtime;
  optional desktop shells wrap the same player.

The [design](docs/design.md) sets the broader goals and delivery gates. The
[agent-first architecture](docs/agent-first-architecture.md) explains the tooling
choices and evaluation approach. The reference games below exercise the engine;
the full public-preview gates and broader agent-productivity evaluation remain open.

## Run the bundled Studio

Install [Rust through rustup](https://rustup.rs/) and a native linker for your
platform. The repository pins Rust in `rust-toolchain.toml`. Clone the repository,
then run the build in a Bash-compatible shell:

```sh
git clone https://github.com/alexmeckes/game-engine.git
cd game-engine
cargo build -p engine_cli --locked
./scripts/build-web.sh
target/debug/engine serve --project . --port 4180 --web web
```

The web build installs the matching `wasm-bindgen` CLI into `.tools/` on first use
and generates `web/pkg`. First builds download dependencies and can take time.
Use `./scripts/build-web.sh --dev` for a faster development build with a larger
Wasm payload.

Open [localhost:4180](http://127.0.0.1:4180). The bundled Physics Workshop includes
rigid bodies, imported meshes, materials and shadows. Studio can inspect and edit
entities, import assets, create prefabs and undo persistent edits. Play starts a
separate runtime; Stop returns to the authored scene.

- Right-drag orbits, middle-drag pans, scroll zooms, and **F** frames selection.
- **W** activates the translation gizmo; **Shift** snaps its movement.
- `?backend=webgl` requests WebGL2; `?backend=webgpu` requests WebGPU.
- `?play=1&scene=examples/physics.scene.json` hides the editor for the selected scene.

Use an unused port if another service is running. After changing runtime source,
rebuild both the native CLI and Wasm, then restart the service.

## Create an independent game

With the CLI built, create a game in a fresh directory outside this checkout:

```sh
target/debug/engine new ../my-game --template game
target/debug/engine build --project ../my-game --profile dev
target/debug/engine test --project ../my-game
target/debug/engine dev --project ../my-game --port 4180
```

`dev` stays running; use another terminal for authoring commands. `engine.toml`
selects the entry scene, SDK and game crate. Edit `game/src/lib.rs` to register
components, resources, actions and systems. The build compiles the same game
factory for native and Wasm; scenarios, Studio, discovery and export use that
game's registry.

Successful code rebuilds reload Studio with a fresh runtime. Failed builds retain
the previous working application and report structured compiler diagnostics.
`engine build-status --project ../my-game` explains build freshness without
compiling. Development and release builds remain separate; export packages a
release build while preserving the selected development preview.

For acceptance from source through a real exported browser player, run:

```sh
./target/debug/engine verify --project ../my-game \
  --output ../my-game/.engine/evidence/acceptance-01
```

This sequences build, declared tests, UI layout checks, native/Wasm save comparisons,
release export and WebGL/WebGPU checks,
rejects changed inputs, and retains logs behind a compact report. See the
[verification guide](docs/game-verification.md) for browser prerequisites,
gameplay hooks and the limits of smoke checks.

During development, add `--mode iteration` to run the dev build, tests, authored
UI and native/Wasm parity/save checks without release export or browser checks.
Reports mark those stages skipped and return `full_acceptance:false`. Full mode
remains the default; full acceptance requires both browser backends.

For completed proof projects, inspect generated storage with
`python3 scripts/clean-build-artifacts.py --project PROJECT`; add `--apply` after
stopping project processes. The [storage guide](docs/build-storage.md) covers
automatic proof cleanup, retained builds and local cache budgets.

See [build identities](docs/build-identities.md) for artifact reuse and save
compatibility. Exact checkpoints require compatible simulation and content;
[durable progress saves](docs/progress-saves.md) provide explicit, game-owned
schema migrations across updates.

New projects share one [pause/resume/save flow](docs/player-controls.md) across
keyboard and player controls. The verifier checks declared native/Wasm final-state
parity and save continuation before exporting and checking the browser player.

## Build games through the agent interface

Start with the [agent quickstart](docs/agent-quickstart.md). The authoring loop is:

1. **Discover** registered components, actions and operation contracts with
   [focused discovery](docs/discovery.md).
2. **Observe** a scene or [query authored entities and asset consumers](docs/project-query.md).
3. **Prepare** a candidate using those original document/catalog guards.
4. **Verify** scenarios or a [declared change-plan suite](docs/changes.md); check
   `result.passed`, not just transport success.
5. **Publish** the exact candidate through guarded scene or
   [project transactions](docs/project-transactions.md).

Stable UUIDs identify entities. A stale revision is a conflict to reconsider;
an uncertain mutation is retried with the same request ID and payload. Typed
schemas, bounded observations, inspectable runtime state, and deterministic
checkpoint replay give agents explicit evidence for their changes.

For the bundled project:

```sh
target/debug/engine project --project .
target/debug/engine inspect examples/physics.scene.json
target/debug/engine scenario --project . --request examples/physics.scenario.json
```

An MCP client can launch the engine with absolute paths:

```sh
/absolute/engine/target/debug/engine mcp \
  --project /absolute/my-game \
  --web /absolute/engine/web
```

MCP uses newline-delimited JSON-RPC on stdio. Discover tools with `tools/list`;
stdout is reserved for protocol responses. CLI, MCP and HTTP delegate to the
same `Project` operations. No model credentials are required by the engine or
exported games.

For a local top-down player, the [controllable character recipe](docs/controllable-character.md)
wires input, a swept motor, sprite clips, camera, respawn HUD and existing pause
controls. Discover `kind:"recipe"` to check installation, then use
`engine character` to prepare and validate the guarded scene edit. Attach the
[interaction recipe](docs/interaction-recipe.md) for explicit targets, typed
completion actions and prompt/progress UI.
[Runtime entity lifecycle](docs/entity-lifecycle.md) covers prefab spawning, atomic
reference repair and subtree destruction, and exact save continuation across respawns.

The [objective and game-flow recipe](docs/objective-game-flow.md) adds explicit
objective counters/prerequisites, result HUD and saved run restart.

Use the [isolated debugger](docs/debugger.md) for step/assert/trace, replay and
checkpoint experiments, and [profiling operations](docs/performance-api.md) for
named system timings. Keep drafts in `.engine/scratch/`, project reports in
`.engine/evidence/`, and reusable game code/scenarios in their source directories.

## Capabilities

Each guide documents the actual contract, bounds and verification route.

| Area | Available engine features | Guides |
| --- | --- | --- |
| Gameplay | Typed Rust plugins, hierarchical state machines, reactive/parallel behavior trees, vision/hearing memory, navigation requests, contact/sensor conditions, animation controls/events, timers, signals and checkpoints | [Behaviors](docs/behaviors.md) · [Perception](docs/perception.md) · [Plugin example](#extend-the-engine-in-rust) |
| 2D | Sprites and clips, animated semantic tilemaps, streamed chunks, connected terrain, capsule and top-down motors, weighted XY navigation with physical followers, one-way platforms, explicit walk/jump/drop/carrier routes, joints, point lights and polygon shadows | [Sprites](docs/sprites.md) · [Tilesets](docs/tilesets.md) · [Animated tiles](docs/animated-tiles.md) · [Physics](docs/physics2d.md) · [Navigation](docs/navigation2d.md) · [Navigation authoring](docs/navigation2d-authoring.md) · [Platformer routes](docs/platformer-navigation2d.md) · [Chunks](docs/chunked-worlds.md) · [Mechanisms](docs/mechanics2d.md) · [Lighting](docs/lighting2d.md) |
| 3D | Rigid bodies, capsule movement, joints, convex/compound/mesh geometry, navigation, camera obstruction, textured paged heightfield terrain with deformation and smooth LOD, ragdoll handoffs/balance/recovery, collider fitting, arbitrary-gravity capsules, mass-aware pushing, geared/differential vehicles with swept tire contacts and filtered queries | [Terrain](docs/terrain3d.md) · [Physical characters](docs/physical-characters.md) · [Geometry](docs/physics3d-geometry.md) · [Joints](docs/physics-joints.md) · [Navigation](docs/navigation.md) |
| Animation | GLB rigs/clips, controllers, blend spaces, override/additive layers, translation/yaw/XYZ root motion, calibrated retargeting, two-bone/shared-body IK, motion warping, moving-surface foot anchors, morphs and property sequences | [Characters](docs/characters.md) · [Blending](docs/animation-blending.md) · [Modifiers](docs/animation-modifiers.md) · [Advanced animation](docs/advanced-animation.md) · [Sequences](docs/sequences.md) |
| Rendering | PBR materials, image lighting, static reflection probes, baked lightmaps, decals, shadows, static mesh simplification, streamed/dithered LOD, picking, named camera targets, HDR/post-processing and portable fragment programs | [Mesh detail](docs/mesh-lod.md) · [Environment lighting](docs/environment-lighting.md) · [Capabilities](docs/render-capabilities.md) · [Materials](docs/materials-lighting.md) · [Extensions](docs/renderer-extensibility.md) |
| UI and input | Responsive layout, measured rich text, focus, virtual controls, typed form values, authored OpenType fonts, bidi/shaping and plural localization | [UI](docs/ui.md) · [Controls/localization](docs/ui-controls.md) · [Fonts/shaping](docs/text-shaping.md) |
| Effects and audio | Pooled particles, physical collisions, mesh particles, soft depth fading, sub-emitters, shaped emission, timed bursts, textured trails/ribbons, atlas flipbooks, overlapping cues, bus fades/ducking, synchronized music, imported impulse/room reverb, MP3/AAC/Opus decoding, short-clip independent speed and bounded streaming | [Effects expansion](docs/effects-expansion.md) · [Particles](docs/particles.md) · [Emission](docs/vfx-expansion.md) · [Trails](docs/trails.md) · [Trail authoring](docs/trails-authoring.md) · [Audio](docs/audio.md) |
| Content and worlds | Automatic atlas packing, reviewed rig mapping, asset reimport, nested prefabs/variants/parameters, additive layers, region streaming, travel, unloaded-world and ordinary-layer retention, explicit offscreen region models, on-demand tile source pages, staged render preparation and campaign saves | [Atlas packing](docs/atlas-packing.md) · [Rig mapping](docs/rig-mapping.md) · [Assets](docs/asset-pipeline.md) · [Prefabs](docs/prefab-composition.md) · [Worlds](docs/worlds.md) · [Offscreen models](docs/background-regions.md) |
| Multiplayer | Eight-peer authoritative sessions, ownership, input admission, exact delta replication, client prediction/reconciliation, remote-pose interpolation, explicit private views/interest, historical hit queries, private-view world travel and HTTP with authenticated HTTPS proxy ingress | [Multiplayer](docs/multiplayer.md) |

These are bounded systems, not a claim of full Godot parity. Current limits
include no dynamic binary plugin loading, arbitrary checkpoint migration,
multithreaded behavior execution or automatic anatomical inference. Reviewed axis/length retarget calibration and bounded image-driven sprite chain preparation are available. See [implementation status](docs/implementation-status.md#current-boundaries)
for precise subsystem limits and [performance evidence](docs/performance.md) for
measured workloads; desktop results do not establish mobile readiness.

The latest additions also expose guarded authoring operations: prepare animated
maps through [tile tools](docs/animated-tiles.md), inspect and prepare routes through
[2D navigation tools](docs/navigation2d-authoring.md), and preview effects through
[particle](docs/particles.md) and [trail tools](docs/trails-authoring.md).
[Top-down motors](docs/top-down2d.md) resolve motion through swept-circle physics;
navigation followers use completed movement receipts. Tile animation changes
presentation without rewriting collision, and trail history is sampled at fixed
ticks and retained in checkpoints. Trails also support typed behavior and
[sequence controls](docs/sequences.md). See the [scripts guide](scripts/README.md)
for their focused proofs.

## Play and debug the reference games

Examples exercise reusable engine systems. Their gameplay policy stays in their
own crates.

| Project | What it exercises |
| --- | --- |
| [Physics Workshop](examples/workshop-game/README.md) | Independent 3D physics game, mechanisms and imported assets |
| [Lumen Tactics](examples/tactics-game/README.md) | 2D movement/combat, enemy turns and a three-mission campaign |
| [Signal Run](examples/action-game/README.md) | Third-person movement/combat, animated characters, hub travel and progression |
| [Engine Lab](examples/engine-lab/README.md) | Focused physics, terrain, animation, root-motion, IK and rendering courses |

For example:

```sh
target/debug/engine build --project examples/tactics-game --profile dev
target/debug/engine test --project examples/tactics-game
target/debug/engine dev --project examples/tactics-game --port 4180
```

## Import and animate characters

Use `engine character` to inspect an asset and prepare a fragment, then publish
through a guarded scene operation. Shared Rust GLB decoding keeps source node
indices, joint UUIDs and skin palettes distinct. The [character guide](docs/characters.md)
covers accepted asset formats, clip sampling and skin limits.

Review [automatic mapping proposals](docs/rig-mapping.md) or supply explicit mappings for [retargeting](docs/retargeting.md), pose targets for
[two-bone IK](docs/ik.md), and the optional [capsule bridge](docs/character-root-motion.md)
to resolve extracted root motion through physics. These systems expose prepared
results and movement receipts for inspection; they do not infer anatomy or game
policy.

## Verify and export

Choose focused checks from the [code map](docs/code-map.md#where-to-make-a-change).
The [scripts guide](scripts/README.md) documents prerequisites and which checks
create temporary projects or evidence. Node.js 22+ and `npm ci` install the pinned
browser tooling; Python 3 is needed for Python acceptance helpers.

```sh
cargo fmt --all -- --check
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
npm ci
npm run format:check
npm run test:host
```

Runtime changes also require matching native/Wasm builds and the affected exact
conformance helper. Renderer changes require shader/Wasm checks and real browser
checks on both backends. Desktop changes require native execution on the affected
OS. Native unit tests and DOM mocks alone do not verify those device paths.

[Acceptance records](docs/implementation-status.md) describe their recorded build
and scope, not a guarantee for later source. The current
[capability expansion record](docs/engine-expansion-acceptance.md) includes broad
regression checks, native/Wasm comparisons, both browser GPU backends and real
macOS save/relaunch acceptance. Older records retain their original deadline and
startup failures rather than rewriting historical evidence.

After building the bundled CLI and Wasm, export the Physics Workshop to a fresh
output directory:

```sh
target/debug/engine export --project . \
  --scene examples/physics.scene.json --web web --output dist
```

For your own game, select its project and scene instead. Web export contains a
standalone player, reachable scenes, referenced assets and payload hashes; it
needs no engine service or Studio. Serve it over HTTPS or localhost with Wasm
MIME support. Browser Save/Load uses IndexedDB. Optional project `CREDITS.md`
attribution ships in the package.

[Desktop export](docs/desktop-exports.md) wraps the same player:
`--target macos` produces an `.app`; `--target windows` produces a portable
executable folder. Supply a stable `--app-id com.example.game` and build on the
matching OS. Saves are app-scoped. Packages use the host architecture and are
unsigned; installers, signing and notarization are separate distribution steps.

## Extend the engine in Rust

[`MotionPlugin`](crates/engine_core/examples/support/motion.rs) is a minimal complete
extension with a typed component, resource, logical action and ordered systems.
It participates in validation, inspection, state hashes and checkpoints:

```sh
cargo run -p engine_core --example motion_plugin
node crates/engine_core/examples/verify_motion.mjs
```

Read [AGENTS.md](AGENTS.md) and the relevant [code-map row](docs/code-map.md#where-to-make-a-change)
before editing. Keep generic engine behavior in engine crates, gameplay in game
crates, transport-independent authoring in `Project`, and authoritative simulation
in Rust. Rust plugins are trusted code.

## Structure and current scope

| Location | Responsibility |
| --- | --- |
| `crates/engine_assets`, `engine_model` | Shared asset decoding, authored scenes, schemas and validation |
| `crates/engine_core`, `engine_features` | ECS/plugin contracts, actions, hierarchy, saves and reusable gameplay features |
| `crates/engine_physics`, `engine_physics2d` | Separate 3D/XY Rapier integrations and complete solver checkpoints |
| `crates/engine_runtime`, `engine_cli` | Application/session composition and shared project/agent operations |
| `crates/engine_render`, `engine_web`, `engine_desktop` | Read-only renderer, Wasm adapter and optional native player shell |
| `crates/game_arena`, `examples/` | Bundled compatibility game and independent example projects |
| `web/` | Studio and standalone player source; `web/pkg/` is generated |
| `docs/`, `scripts/` | Domain contracts, recorded evidence and reusable build/verification tools |

The [code map](docs/code-map.md) links each task to its owning module, contract
and tests. Crate READMEs provide local entry points. Generated `target/`,
`web/pkg/`, `.engine/`, exports and `test-results/` are ignored: fix source and
rebuild rather than editing generated copies. Use `rg --no-ignore` with an
explicit generated path when investigating retained evidence.

The [capability expansion record](docs/engine-expansion-acceptance.md) summarizes
network replication/travel, streamed terrain and mesh detail, physical characters,
area lighting/transparency, animation, expanded audio, vehicles, polygon routes
and cloud progress, with evidence and explicit limits. See
[implementation status](docs/implementation-status.md) for the current inventory.
