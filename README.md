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

See [build identities](docs/build-identities.md) for artifact reuse and save
compatibility. Exact checkpoints require compatible simulation and content;
[durable progress saves](docs/progress-saves.md) provide explicit, game-owned
schema migrations across updates.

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

Use the [isolated debugger](docs/debugger.md) for step/assert/trace, replay and
checkpoint experiments, and [profiling operations](docs/performance-api.md) for
named system timings. Keep drafts in `.engine/scratch/`, project reports in
`.engine/evidence/`, and reusable game code/scenarios in their source directories.

## Capabilities

Each guide documents the actual contract, bounds and verification route.

| Area | Available engine features | Guides |
| --- | --- | --- |
| Gameplay | Typed Rust plugins, authored state machines, navigation requests, contact/sensor conditions, animation controls/events, timers, signals and checkpoints | [Behaviors](docs/behaviors.md) · [Plugin example](#extend-the-engine-in-rust) |
| 2D | Sprites and clips, animated semantic tilemaps, connected terrain, capsule and top-down motors, weighted XY navigation with physical followers, one-way platforms, joints, point lights and polygon shadows | [Sprites](docs/sprites.md) · [Tilesets](docs/tilesets.md) · [Animated tiles](docs/animated-tiles.md) · [Physics](docs/physics2d.md) · [Navigation](docs/navigation2d.md) · [Navigation authoring](docs/navigation2d-authoring.md) · [Mechanisms](docs/mechanics2d.md) · [Lighting](docs/lighting2d.md) |
| 3D | Rigid bodies, capsule movement, joints, convex/compound/mesh geometry, navigation, camera obstruction and filtered queries | [Geometry](docs/physics3d-geometry.md) · [Joints](docs/physics-joints.md) · [Navigation](docs/navigation.md) |
| Animation | GLB rigs/clips, controllers, blend spaces, override/additive layers, root motion, retargeting, two-bone IK, morphs and property sequences | [Characters](docs/characters.md) · [Blending](docs/animation-blending.md) · [Modifiers](docs/animation-modifiers.md) · [Sequences](docs/sequences.md) |
| Rendering | PBR materials, shadows, LOD, picking, named camera targets, HDR/post-processing and portable fragment programs | [Capabilities](docs/render-capabilities.md) · [Materials](docs/materials-lighting.md) · [Extensions](docs/renderer-extensibility.md) |
| UI and input | Responsive layout, measured rich text, focus, virtual controls, typed form values and explicit locale catalogs | [UI](docs/ui.md) · [Controls/localization](docs/ui-controls.md) |
| Effects and audio | Pooled particles, shaped emission, timed bursts, textured trails/ribbons, atlas flipbooks, overlapping cues, bus fades/ducking and synchronized music | [Particles](docs/particles.md) · [Emission](docs/vfx-expansion.md) · [Trails](docs/trails.md) · [Trail authoring](docs/trails-authoring.md) · [Audio](docs/audio.md) |
| Content and worlds | Reviewed asset reimport, nested prefabs/variants/parameters, additive layers, region streaming, travel and campaign saves | [Assets](docs/asset-pipeline.md) · [Prefabs](docs/prefab-composition.md) · [Worlds](docs/worlds.md) |

These are bounded systems, not a claim of full Godot parity. Current limits
include no dynamic binary plugin loading, arbitrary checkpoint migration,
hierarchical statecharts or behavior trees, full-body IK, complex-script shaping or soft 2D
shadows. See [implementation status](docs/implementation-status.md#current-boundaries)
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

Use explicit mappings for [retargeting](docs/retargeting.md), pose targets for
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
and scope, not a guarantee for later source. The recorded
[behavior/UI/lighting record](docs/gameplay-ui-lighting-acceptance.json) includes
passing focused, native/Wasm and browser checks, plus unresolved full native-suite
and desktop acceptance due to worker deadline failures and process startup stalls.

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
