# Rust Game Engine

A Rust game engine built around a complete game-development loop: a coding agent
can understand a project, implement gameplay, inspect the running game, reproduce
failures, and ship a playable build. A human supplies creative direction, edits
the same project in a browser Studio, and judges how the game feels.

Build independent 2D and 3D games with a fixed-tick simulation, typed gameplay
plugins and shared GPU rendering. Export to the web, a Windows/macOS WebView
player, the [native Rust desktop player](docs/native-player.md), an
[Android development APK](docs/mobile-exports.md), or an
[iOS native app](docs/ios-exports.md).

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
| Assess readiness for a game | [Building a complete game](#building-a-complete-game) · [Runtime support](#choose-a-runtime) |
| Test or ship a game | [Verify and export](#verify-and-export) · [Verification modes](docs/game-verification.md) |
| Load resources across scenes | [Shared resource loading and budgets](docs/resource-loading.md) · [World transitions](docs/worlds.md) |
| Stream terrain and tile maps | [Terrain pages](docs/terrain3d.md#immutable-page-streaming) · [Tile pages](docs/chunked-worlds.md#on-demand-source-pages) · [Native delivery](docs/resource-loading.md#native-terrain-and-tile-pages) |
| Get targeted test feedback | [Compact scenario results](docs/scenario-feedback.md): bounded assertions and selected state paths, with full replay output available |
| Tune a live visual preview | [UI/material overrides](docs/visual-preview.md): guarded replace/revert without changing gameplay state or saves |
| Inspect an exact runtime frame | [Direct debugger-to-Studio handoff](docs/debugger.md#direct-agent-handoff-to-an-open-studio): reuse a native experiment for canvas + UI feedback without rerunning it |
| Replay quickly and capture many frames | [Headless batch capture](docs/batch-capture.md): warm workers, unpaced fixed ticks, sparse screenshots and optional exact native endpoint checks |
| Investigate runtime cost | [Profiling API](docs/performance-api.md) · [Measured performance](docs/performance.md) |

This is an actively developed engine. The [design](docs/design.md) describes the
larger direction; [implementation status](docs/implementation-status.md) is the
reference for shipped contracts and their verification scope.

UI authoring includes [tinted images, nine-slice panels, themes and native typed controls](docs/ui-visuals.md).
[UI/VFX acceptance](docs/ui-vfx-acceptance.json) records desktop/browser checks and
explicit pending mobile device coverage. Use the
[combined effects preview and cost check](docs/effects-preview.md) to test
linked particles, trails, decals and sequences without creating a game.

## Building a complete game

The implemented systems cover the foundation for a scoped 2D or modest 3D game:
movement and physics, animation, AI/navigation, interactions and objectives,
multi-scene progression, UI, audio, effects, saves and standalone packaging.
Game crates supply the rules and content; the engine supplies reusable systems
and agent-accessible authoring, inspection and verification.

Web and native macOS have the strongest recorded end-to-end verification in this
repository. Other exports have specific device and distribution limits described
below. Select a target and check its supported features before committing to a
game's scope.

Production readiness still needs to be established for each game. Subsystem
fixtures and reference-game checks do not establish long-session stability,
performance at the game's intended content scale, usability or visual polish.
Full public-preview gates and broader agent-productivity evaluation remain open.

The next useful production proof is to finish an existing reference game with
complete onboarding, menus/settings, progression, an ending and reliable saves;
profile its actual content on a defined minimum device; and test packaged builds
with players unfamiliar with the engine. Engine additions should address concrete
blockers found in that work. See the [reference games](#play-and-debug-the-reference-games)
and [verification workflow](#verify-and-export).

## Choose a runtime

These routes run the same Rust game factory. Device support and acceptance
are specific to each host:

| Runtime | Export selection | Device scope |
| --- | --- | --- |
| Browser | Default web export | WebGPU/WebGL2, browser input, UI, audio and IndexedDB saves |
| Desktop WebView | `--target macos` or `--target windows` | The standalone browser player inside an OS window, with native save storage; GPU support depends on the system WebView |
| Native desktop | `--target macos` or `--target windows`, plus `--backend native` | Rust/wgpu rendering, keyboard/mouse, bounded UI and clip audio, native saves and terrain/tile page loading |
| Android development APK | `--target android --backend native` | arm64/Vulkan, captured touch controls, single-scene playback, suspension saves and native UI/audio; [scope and evidence](docs/mobile-exports.md) |
| iOS native app | `--target ios --backend native`; optional `--ios-platform device` | arm64/Metal, single-scene playback, captured touch, suspension and saves; ad-hoc Simulator app or unsigned device app; [scope and evidence](docs/ios-exports.md) |

Native desktop supports typed widgets, shared image/theme styling and authored-font
shaping. Gamepads/touch, streamed audio and audio DSP/rooms/occlusion remain unsupported. See the
[native device contract](docs/native-player.md#runtime-and-devices) before choosing
that export. Required page loads hold simulation ticks until admission; background
I/O does not imply seamless movement through unloaded geometry.

[Recorded macOS checks](docs/mobile-acceptance.json) cover native Metal playback,
audio callback output, saves/relaunch and exact Wasm state replay. The
[mobile fixture](docs/ios-acceptance.json) covers real touch input, OS
suspension/resume and saves on Android Emulator and iOS Simulator. Physical-phone
execution and store distribution remain unverified. The latest [native macOS
acceptance](docs/native-verification-closeout.json) also covers three-scene resource
ownership, staged uploads, terrain/tile paging and packaged save/relaunch.

## What we are building

The engine owns reusable systems; independent game crates own gameplay policy.
Exported games run without Studio, an engine service, an agent or model credentials.
The [agent-first architecture](docs/agent-first-architecture.md) explains how shared
project operations, guarded edits and reproducible checks support that workflow.
Reference games exercise these contracts; full public-preview gates and broader
agent-productivity evaluation are tracked in [implementation status](docs/implementation-status.md).

## Run the bundled Studio

Install [Rust through rustup](https://rustup.rs/) and a native linker for your
platform. The repository pins Rust and the Wasm target in `rust-toolchain.toml`.
On a fresh Mac, install Xcode Command Line Tools (`xcode-select --install`).
Install Node 22 or newer for browser checks and formatting; run `npm ci` in
this checkout and `npx playwright install chromium` before browser verification.
Ensure `~/.cargo/bin` is on `PATH` in the shell running the engine.
Use a Bash-compatible shell and allow at least 12 GiB of free disk for build
headroom. Clone the repository, then run:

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

Independent builds also require the pinned `wasm-bindgen` executable. The web
build above installs it, or install it without building the bundled Studio:

```sh
cargo install wasm-bindgen-cli --version 0.2.129 --locked --root .tools
```

`engine build` checks it before compilation. `engine doctor --project GAME`
reports its missing path and installation command without compiling or installing.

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
Use `engine serve` for a single selected build, or `engine dev` for automatic
rebuilds. The [serve and reload check](docs/serve-lifecycle.md) verifies launch,
browser reload, compiler-error recovery and watched-service shutdown.
`engine build-status --project ../my-game` explains build freshness without
compiling. Development and release builds remain separate; export packages a
release build while preserving the selected development preview.
Game factories bind both compiled identities; older projects need the
[one-line authoring identity migration](docs/build-identities.md#bind-identities-in-the-application-factory).

Gameplay edits reuse unchanged shared engine crates. Wasm packaging overlaps
native compilation and factory verification, while source guards and complete
package-integrity checks still gate publication. The [build performance evidence](docs/performance.md#packaging-overlap--2026-10-19)
records measured improvements, repeatable checks and their workload limits.
Keep one private build cache per active project; [completed proof cleanup](docs/build-storage.md)
removes disposable caches and obsolete publications while retaining source and evidence.

Use [Verify and export](#verify-and-export) for target checks, acceptance and packaging.

See [build identities](docs/build-identities.md) for artifact reuse and save
compatibility. Exact checkpoints require compatible simulation and content;
[durable progress saves](docs/progress-saves.md) provide explicit, game-owned
schema migrations across updates.

New projects share one [pause/resume/save flow](docs/player-controls.md) across
keyboard and player controls.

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

For a local top-down game, discover `kind:"recipe"` and use `engine character`
to prepare and validate a guarded scene edit. These recipes compose existing
engine systems:

| Recipe | Wiring supplied |
| --- | --- |
| [Controllable character](docs/controllable-character.md) | Input, swept motor, sprite clips, camera, respawn HUD and pause controls |
| [Interaction](docs/interaction-recipe.md) | Explicit targets, typed completion actions and prompt/progress UI |
| [Objectives and game flow](docs/objective-game-flow.md) | Objective counters/prerequisites, result HUD and saved run restart |

[Entity lifecycle](docs/entity-lifecycle.md) covers deferred structural commands
with incarnation-owned cancellation and saved results, prefab spawning, atomic
reference repair, subtree destruction and save continuation across respawns.
[Time domains and timers](docs/time-domains.md) add opt-in scaled clocks, explicit
pause policies, owned cancellation and saved repeating/one-shot results.
[Core primitives](docs/core-primitives.md) add typed message channels, domain-aware
processing during pause, inherited activation, world-preserving reparenting and
composable runtime queries with saved change observations.
[Input contexts](docs/input-contexts.md) provide modal/selective routing, shared
action edges, bounded buffered presses and saved release barriers.

Use the [isolated debugger](docs/debugger.md) for step/assert/trace, replay and
checkpoint experiments, and [profiling operations](docs/performance-api.md) for
named system timings. Keep drafts in `.engine/scratch/`, project reports in
`.engine/evidence/`, and reusable game code/scenarios in their source directories.

## Capabilities

The table lists implemented shared engine systems. Host adapters expose different
subsets: use [Choose a runtime](#choose-a-runtime) and its device contracts before
choosing an export. Domain guides describe operations, bounds and verification;
[implementation status](docs/implementation-status.md) contains the detailed inventory.

| Area | Systems | Entry guides |
| --- | --- | --- |
| Core primitives | Entity generations, deferred commands, atomic entity/component/resource/message batches with read-only preconditions, typed messages, shared hierarchy/activation propagation, reparenting, time domains, owned timers, nested cancellation scopes and scoped scalar modifiers; opt-in change journals, typed relationships, retained spatial point/volume queries with tracked enter/exit membership, typed component queries, budgeted resumable jobs and checked serial systems with deferred structural access | [Lifecycle](docs/entity-lifecycle.md) · [Atomic batches](docs/atomic-commands.md) · [Scopes](docs/ownership-scopes.md) · [Values](docs/value-modifiers.md) · [Core](docs/core-primitives.md#data-sharing-primitives) · [Time](docs/time-domains.md) · [Typed queries](docs/typed-queries.md) · [Jobs](docs/runtime-jobs.md) · [Volumes](docs/spatial-volumes.md) · [Overlaps](docs/spatial-overlaps.md) |
| Gameplay | Typed Rust plugins, hierarchical state machines, behavior trees, sight/hearing memory with opt-in sight budgets and explicit freshness, and reusable character/interaction/objective recipes | [Behaviors](docs/behaviors.md) · [Perception](docs/perception.md) · [Sight budgets](docs/perception-budgeted.md) · [Recipes](#build-games-through-the-agent-interface) |
| 2D | Sprites/clips, skeletal sprite meshes, animated tilemaps, swept motors, joints, moving platforms, weighted navigation with opt-in saved/budgeted searches and shared destination fields, platformer routes and lighting | [Skeletal sprites](docs/skeletal2d.md) · [Tilesets](docs/tilesets.md) · [Physics](docs/physics2d.md) · [Navigation](docs/navigation-expansion.md) · [Budgeted paths](docs/navigation2d-budgeted.md) · [Shared destinations](docs/navigation2d-shared.md) · [Lighting](docs/lighting2d.md) |
| 3D | Rigid bodies, hull/compound colliders, capsule movement, joints/ropes, navigation/carriers, terrain, ragdolls and suspension vehicles | [Geometry](docs/physics3d-geometry.md) · [Joints](docs/physics-joints.md) · [Navigation](docs/navigation.md) · [Terrain](docs/terrain3d.md) · [Physical characters](docs/physical-characters.md) |
| Animation | Rigs/clips, controllers, blend spaces/layers, root motion, retargeting, IK, motion warping, foot planting, morphs and sequences | [Characters](docs/characters.md) · [Blending](docs/animation-blending.md) · [Advanced animation](docs/advanced-animation.md) · [Sequences](docs/sequences.md) |
| Rendering | PBR, image lighting, probes/lightmaps, local/area shadows, weighted transparency, mesh LOD, perspective/orthographic follow cameras, camera targets, HDR/post-processing and fragment programs | [Capabilities](docs/render-capabilities.md) · [Cameras](docs/cameras.md) · [Environment](docs/environment-lighting.md) · [Area lights/transparency](docs/area-transparency.md) · [Extensions](docs/renderer-extensibility.md) |
| UI and input | Context stacks, shared action edges/buffering, 3D cursor-plane bindings, responsive layout, world-anchored roots, progress fills, images/nine-slice panels, themes, measured text, focus, virtual controls, form widgets, font shaping and localization | [Input contexts](docs/input-contexts.md) · [Pointer planes](docs/pointer-input.md) · [UI](docs/ui.md) · [World roots](docs/ui.md#world-space-roots) · [Progress fills](docs/ui.md#progress-fills) · [Visual styling](docs/ui-visuals.md) · [Controls](docs/ui-controls.md) · [Text shaping](docs/text-shaping.md) |
| Effects | Pooled HDR particles, shaped/timed emission, visual collision responses, sub-emitters, mesh particles, trails and clipped decals | [Particles](docs/particles.md) · [Expanded effects](docs/effects-expansion.md) · [Trails](docs/trails.md) |
| Audio | Clip/stream playback, mixing/buses, fades/ducking, synchronized music, spatial audio, room/reverb and occlusion contracts | [Audio and device bounds](docs/audio.md) |
| Assets and prefabs | Guarded import/reimport, declared asset dependencies, atlas packing, rig mapping, nested prefabs, variants and typed instance parameters | [Assets](docs/asset-pipeline.md) · [Dependencies](docs/asset-dependencies.md) · [Atlases](docs/atlas-packing.md) · [Prefabs](docs/prefab-composition.md) |
| Worlds and resources | Additive scenes, persistent groups, region/page streaming, reduced offscreen models, background loading, shared ownership, byte budgets and cancellation | [Worlds](docs/worlds.md) · [Offscreen models](docs/background-regions.md) · [Resource lifetime](docs/resource-loading.md) |
| Saves and progress | Exact checkpoints/solver continuation, campaign saves, explicit durable-progress migrations and authenticated cloud progress with reviewed upload/download | [Save compatibility](docs/build-identities.md) · [Durable progress](docs/progress-saves.md) · [Cloud progress](docs/cloud-progress.md) |
| Multiplayer | Authoritative sessions for up to eight peers, ownership, delta replication, prediction/reconciliation, private views and world travel | [Multiplayer](docs/multiplayer.md) |

Current boundaries include no dynamic binary plugin loading, arbitrary checkpoint
migration, multithreaded behavior execution or automatic anatomical inference.
Reviewed rig mapping and retarget calibration are explicit authoring steps. See
[precise subsystem limits](docs/implementation-status.md#current-boundaries).

[Performance evidence](docs/performance.md) records the measured workload, build
and comparison method for each optimization. Native CPU, browser frame timing and
GPU checks cover different costs; a result from one does not establish the others
or mobile readiness. Use the [profiling API](docs/performance-api.md) to locate
costs in your own game before choosing an optimization.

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

`engine verify --target web` (the default) checks browser exports;
`engine verify --target macos` checks a native package on the current Mac, including
GPU presentation and exact pause/save/relaunch/resume. Both reuse declared tests,
UI checks and native/Wasm save parity. `--mode iteration` skips exports and devices.
See [target selection and coverage](docs/game-verification.md#target-selection).

Before building or exporting, run a read-only [target-aware project check](docs/project-doctor.md):

```sh
./target/debug/engine doctor --project ../my-game --target web
# Native desktop: --target macos --backend native
# Mobile: --target android, or --target ios --ios-platform simulator
```

Doctor reports structured source, asset, target and prerequisite diagnostics without
building or starting the game. A stale build blocks application-dependent checks;
follow its explicit build remediation, then rerun. Check `result.passed` and coverage.
This static check does not replace runtime or export acceptance.

For acceptance from source through an exported browser player, install Python
3.9+, Node.js 22+ and the SDK's `npm ci` dependencies first. Full verification
also needs local Google Chrome or Playwright Chromium; see the
[verification prerequisites](docs/game-verification.md). Then run into a fresh
output directory:

```sh
./target/debug/engine verify --project ../my-game \
  --output ../my-game/.engine/evidence/acceptance-01
```

This sequences build, declared tests, UI layout checks, native/Wasm save comparisons,
release export and WebGL/WebGPU checks. It rejects changed inputs and retains logs
behind a compact report. The [verification guide](docs/game-verification.md) explains
gameplay hooks and the limits of smoke checks.

Browser playtests can become repeatable regressions: open **Playtest recording**
in Studio or the player, choose **Restart & record**, play, and **Report this
moment**. The downloads contain exact replay inputs/state and a scenario request.
Add explicit expected assertions before promoting a recording into your declared
suite. See [playtest recording and regression workflow](docs/playtest-recording.md).

During development, add `--mode iteration` to run the dev build, tests, authored
UI and native/Wasm parity/save checks without release export or browser checks.
Reports mark those stages skipped and return `full_acceptance:false`. Full mode
remains the default; web acceptance requires both browser backends, while native
macOS acceptance requires its package and device checks.

For completed proof projects, inspect generated storage with
`python3 scripts/clean-build-artifacts.py --project PROJECT`; add `--apply` after
stopping project processes. The [storage guide](docs/build-storage.md) covers
automatic proof cleanup, retained builds and local cache budgets.

### Export a standalone player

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

[Desktop export](docs/desktop-exports.md) offers two runtime paths:
`--target macos` produces an `.app`; `--target windows` produces a portable
executable folder. Supply a stable `--app-id com.example.game` and build on the
matching OS. The default wraps the standalone Wasm player in a system WebView.
Add `--backend native` for Rust simulation, the shared GPU renderer and native
input/audio/UI/save adapters; see the [supported native surface and fixture
check](docs/native-player.md). Saves are app-scoped. Packages use the host
architecture and are unsigned; installers, signing and notarization are separate
distribution steps.

Native packages also provide [offscreen PNG capture](docs/native-offscreen.md)
without a window/surface. Game systems can author persistent bounded
[debug lines and circles](docs/debug-draw.md) through typed components.

Mobile exports use the same Rust runtime and renderer. Both currently support
single scenes. Supply a stable app ID and a new output directory:

```sh
# Requires Android SDK/NDK, Java and the Rust Android target.
target/debug/engine export --project ../my-game \
  --scene scenes/main.scene.json --web web --target android --backend native \
  --app-id com.example.game --output ../my-game/exports/android-1

# Requires macOS, Xcode and the Rust iOS Simulator target.
target/debug/engine export --project ../my-game \
  --scene scenes/main.scene.json --web web --target ios --backend native \
  --ios-platform simulator --app-id com.example.game \
  --output ../my-game/exports/ios-simulator-1
```

The [Android guide](docs/mobile-exports.md) specifies toolchain versions and
installation of the development-signed `game.apk`. The [iOS guide](docs/ios-exports.md)
covers the ad-hoc signed `Game.app` and `--ios-platform device` for an unsigned
phone build. Device signing/provisioning, production store packages and submission
remain separate. Native apps contain no Wasm; matching web build artifacts are
still required by the shared content-staging operation during export.

### Measure an exported game

To measure an existing web export with the installed browser tooling:

```sh
node scripts/performance-player.mjs --export dist --name my-game \
  --backend webgl --output test-results/my-game-webgl.json
node scripts/performance-player.mjs --export dist --name my-game \
  --backend webgpu --output test-results/my-game-webgpu.json
```

Use fresh report paths and run measurements separately from builds. These checks
measure idle playback on this machine, including CPU frame cost, startup and
Wasm memory; they do not exercise your game's input or establish native desktop
performance. For a controlled simulation-only comparison, use
[the paired Wasm benchmark](docs/performance.md#identical-animation-decoding--2026-10-16)
or [the paired release CLI profiler](docs/performance.md#typed-runtime-lookups--2026-10-19).
The latter compares retained native executables on a bundled fixture and rejects
manifest projects that would dispatch both versions to the same compiled worker.

## Extend the engine in Rust

[`MotionPlugin`](crates/engine_core/examples/support/motion.rs) is a minimal complete
extension with a typed component, resource, logical action and ordered systems.
It participates in validation, inspection, state hashes and checkpoints:

```sh
cargo run -p engine_core --example motion_plugin --locked
node crates/engine_core/examples/verify_motion.mjs
```

Read [AGENTS.md](AGENTS.md) and the relevant [code-map row](docs/code-map.md#where-to-make-a-change)
before editing. Keep generic engine behavior in engine crates, gameplay in game
crates, transport-independent authoring in `Project`, and authoritative simulation
in Rust. Rust plugins are trusted code.

### Check engine changes

Choose focused checks from the [code map](docs/code-map.md#where-to-make-a-change).
The [scripts guide](scripts/README.md) documents prerequisites and which checks
create temporary projects or evidence. Run affected checks first; the broad
workspace checks below are for a wider regression pass. Browser tooling requires
Node.js 22+ and `npm ci`; acceptance helpers require Python 3.9+.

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
OS. Shared mobile-host changes require the affected cross-builds, real touch and
lifecycle/save checks, and exact replay; see the [Android](docs/mobile-exports.md)
and [iOS](docs/ios-exports.md) fixture commands. Native unit tests and DOM mocks
alone do not verify those device paths.

[Acceptance records](docs/implementation-status.md) describe their recorded build
and scope, not a guarantee for later source. The historical
[capability expansion record](docs/engine-expansion-acceptance.md) includes broad
regression checks, native/Wasm comparisons, both browser GPU backends and real
macOS save/relaunch acceptance. Older records retain their original deadline and
startup failures rather than rewriting historical evidence.

Keep one warm compiler cache per active project. Check `du -sh target test-results`
before large proofs; at 8 GiB of SDK `target` output, stop Cargo/services and clean
unused profiles. Keep reports, saves and exports. The [storage guide](docs/build-storage.md)
explains bounded cleanup and when `cargo clean --profile dev` is appropriate.

## Structure and current scope

| Location | Responsibility |
| --- | --- |
| `crates/engine_assets`, `engine_model` | Shared asset decoding, authored scenes, schemas and validation |
| `crates/engine_core`, `engine_features` | ECS/plugin contracts, actions, hierarchy, saves and reusable gameplay features |
| `crates/engine_physics`, `engine_physics2d` | Separate 3D/XY Rapier integrations and complete solver checkpoints |
| `crates/engine_runtime`, `engine_cli` | Application/session composition and shared project/agent operations |
| `crates/engine_render`, `engine_web` | Read-only shared GPU renderer and Wasm runtime/presentation adapter |
| `crates/engine_desktop` | Native desktop/WebView hosts and shared native/mobile input, UI, audio, resources and saves |
| `crates/engine_android`, `engine_ios` | Android activity and iOS main-thread entry points for the shared mobile host |
| `crates/game_arena`, `examples/` | Bundled compatibility game and independent example projects |
| `web/` | Studio and standalone player source; `web/pkg/` is generated |
| `docs/`, `scripts/` | Domain contracts, recorded evidence and reusable build/verification tools |

The [code map](docs/code-map.md) links each task to its owning module, contract
and tests. Crate READMEs provide local entry points. Generated `target/`,
`web/pkg/`, `.engine/`, exports and `test-results/` are ignored: fix source and
rebuild rather than editing generated copies. Use `rg --no-ignore` with an
explicit generated path when investigating retained evidence.
