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
the engine. Exported games run without Studio, an engine service, an agent or
model credentials. The [architecture guide](docs/agent-first-architecture.md)
explains shared project operations and guarded edits.

| Task | Start here |
| --- | --- |
| Play without the editor | [`engine play`](#play-without-the-editor) |
| Run the editor | [Bundled Studio](#run-the-bundled-studio) |
| Build a game | [Independent project](#create-an-independent-game) → [agent quickstart](docs/agent-quickstart.md) |
| Work in an existing game | [Select the application](docs/agent-quickstart.md#find-the-right-application) → [discover its contracts](docs/discovery.md) |
| Change engine code | [AGENTS.md](AGENTS.md) → [task-based code map](docs/code-map.md#where-to-make-a-change) |
| Find a feature or its limits | [Capabilities](#capabilities) → [implementation status](docs/implementation-status.md) |
| Iterate on gameplay | [Fast feedback](#fast-feedback) → [native feedback and batches](docs/native-feedback.md) |
| Test, debug or ship | [Verify and export](#verify-and-export) → [script prerequisites](scripts/README.md) |
| Investigate performance | [Profiling API](docs/performance-api.md) → [measured evidence](docs/performance.md) |

The [agent quickstart](docs/agent-quickstart.md) is the short entry path; the
[workflow reference](docs/agent-workflows.md) holds complete examples and recovery
rules. Use the selected application's discovered contracts for exact request shapes.
The [design](docs/design.md) describes direction; [implementation status](docs/implementation-status.md)
describes implemented features and limits. Acceptance records identify the source,
workload and host they tested; they do not certify later builds or every game.

## Start an agent task

For an existing project, first read its instructions and inspect `git status` so
unrelated work stays intact. Select the correct `engine.toml` application, then
check freshness with `engine build-status` and inspect authored content with
`engine inspect --source-only`. These operations do not compile or run startup;
[the quickstart](docs/agent-quickstart.md#find-the-right-application) provides the
exact commands and application-selection rules. Build explicitly when needed,
then discover only the contracts relevant to the edit.

For engine changes, use [AGENTS.md](AGENTS.md) and one
[code-map row](docs/code-map.md#where-to-make-a-change) to find the owner,
[domain invariants](docs/engine-contracts.md) and focused checks. Keep game policy
in game crates. Run the smallest relevant fixture first, preserve exact save and
native/Wasm comparisons, and rebuild both runtime artifacts after simulation
changes. Keep one warm build cache per project and retain evidence separately;
[storage discipline](docs/build-storage.md) explains safe cleanup.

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

Use an existing [reference game](#play-and-debug-the-reference-games) or your own
small fixture to reproduce a blocker before adding engine behavior. Verify the
intended target with representative content and explicit gameplay assertions.

## Implemented features and approved designs

Use [Capabilities](#capabilities) to find a subsystem, then read its linked
contract for exact fields, bounds and checks. For an existing game, the selected
application's `discover` output determines which contracts are registered.

| Area | Available now | Separate approved designs |
| --- | --- | --- |
| Presentation | [Stylized UI](docs/ui-stylized.md), [instances/bursts](docs/instance-rendering.md), [toon palettes](docs/toon-materials.md), [material silhouettes](docs/material-outlines.md), [world resolution and compensated camera scrolling](docs/render-resolution.md) | Complete pixel-world pipeline, crease effects and palette-exact LDR |
| Runtime recovery | [Browser and native desktop GPU reconstruction](docs/device-recovery.md), retaining the running session within the host's documented bounds | Replacement mobile embedding hosts |
| Distribution | [Standalone play](#play-without-the-editor), web/desktop exports and bounded Android/iOS development packages | Platform SDK services (ads, purchases and consent), store release automation |

Approved designs and merged design PRs do not establish shipping support. Check
[implementation status](docs/implementation-status.md#recent-integration-and-design-status)
before choosing an API or export target. No single subsystem fixture certifies a
complete game or every device.

## Choose a runtime

These routes run the same Rust game factory. Device support and acceptance
are specific to each host:

| Runtime | Export selection | Device scope |
| --- | --- | --- |
| Browser | Default web export | WebGPU/WebGL2, browser input, UI, audio and IndexedDB saves |
| Desktop WebView | `--target macos` or `--target windows` | The standalone browser player inside an OS window, with native save storage; GPU support depends on the system WebView |
| Native desktop | `--target macos` or `--target windows`, plus `--backend native` | Rust/wgpu rendering, keyboard/mouse/controllers, bounded UI and clip/stream audio, native saves and terrain/tile page loading |
| Android development APK | `--target android --backend native` | arm64/Vulkan, captured touch controls, single-scene playback, suspension saves and native UI/audio; [scope and evidence](docs/mobile-exports.md) |
| iOS native app | `--target ios --backend native`; optional `--ios-platform device` | arm64/Metal, single-scene playback, captured touch, suspension and saves; ad-hoc Simulator app or unsigned device app; [scope and evidence](docs/ios-exports.md) |

Native desktop supports typed widgets, shared image/theme styling and authored-font
shaping. [Controller input](docs/controller-input.md) adds explicit player claims,
guarded rebinding and device-capability-checked feedback. [Segmented streaming audio](docs/audio.md#native-desktop-streaming) uses background
decoding and bounded playback windows. [Native audio DSP](docs/audio.md#native-desktop-dsp)
adds high/low-pass filters, compression and shared resolved occlusion. Touch,
independent audio speed, reverb and acoustic rooms remain unsupported. See the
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

## Run the bundled Studio

Install [Rust through rustup](https://rustup.rs/) and a native linker for your
platform. The repository pins Rust and the Wasm target in `rust-toolchain.toml`.
On a fresh Mac, install Xcode Command Line Tools (`xcode-select --install`).
Install Node 22+ and Python 3.9+ for the verification tools. Browser checks also
need the pinned npm dependencies and Playwright Chromium; install them after
cloning as shown below.
Ensure `~/.cargo/bin` is on `PATH` in the shell running the engine.
Use a Bash-compatible shell and allow at least 12 GiB of free disk for build
headroom. Clone the repository, then run:

```sh
git clone https://github.com/alexmeckes/game-engine.git
cd game-engine
cargo build -p engine_cli --locked -j2
./scripts/build-web.sh
target/debug/engine serve --project . --port 4180 --web web
```

The web build installs the matching `wasm-bindgen` CLI into `.tools/` on first use
and generates `web/pkg`. First builds download dependencies and can take time.
Use `./scripts/build-web.sh --dev` for a faster development build with a larger
Wasm payload.

For browser verification, install the development tools from the checkout in a
second terminal (the service above stays running):

```sh
npm ci
npx playwright install chromium
```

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

Build the CLI as above. Paired native/Wasm project builds also require the pinned
`wasm-bindgen` executable. The web build installs it, or install it without
building the bundled Studio:

```sh
cargo install wasm-bindgen-cli --version 0.2.129 --locked --root .tools
```

`engine build` checks it before compilation. `engine doctor --project GAME`
reports its missing path and installation command without compiling or installing.
Create the game in a fresh directory outside this checkout:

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

Engine commands default to two Cargo jobs. The optional `[build]` table in
`engine.toml` accepts `jobs = 2` (range 1–64); caller `CARGO_BUILD_JOBS` values do
not change freshness. Build status reports the effective setting and named
file/configuration invalidations. See [build settings](docs/build-identities.md#stable-project-build-settings).

`engine dev` watches code and reloads Studio after a successful build; a failed
build retains the previous working application and reports compiler diagnostics.
Use `engine build-status --project ../my-game` to inspect freshness without
compiling. `engine serve` runs a selected build without watching source.

Development and release builds remain separate. Export builds release while
preserving the selected development preview. Keep one warm cache per active
project; [build identities](docs/build-identities.md) define safe reuse and
[build storage](docs/build-storage.md) defines bounded cleanup. Never copy a
compiler cache into evidence or share one Cargo target across independent games.

Exact checkpoints require compatible simulation and content. For progress across
updates, use explicit game-owned [progress migrations](docs/progress-saves.md).
New projects share the [pause/resume/save flow](docs/player-controls.md).

## Play without the editor

For an independent game, launch its `engine.toml` entry scene directly:

```sh
target/debug/engine play --project ../my-game
```

This opens a native Rust/wgpu game window on macOS, without Studio.
Close the window to finish; Escape pauses/resumes, F5 saves and F9 loads paused.
Use `--scene scenes/another.scene.json` to choose a different scene. For the
bundled scene-only project:

```sh
target/debug/engine play --project . --scene examples/physics.scene.json
```

The launcher reuses release export and its application/asset validation. A first
launch or source change may compile release artifacts and the native player;
export preparation also builds the project's Wasm payload. Warm launches reuse
existing compiler caches, and the selected development preview stays selected.
One generated package lives at `.engine/play/native/package` and is replaced on
relaunch; concurrent native play sessions for the same project are rejected.
Saves live outside that package. The default development app ID derives from the
project's absolute path: use `--app-id com.example.mygame` for a stable identity
across moves or to match an exported app. `--data-dir PATH` isolates test saves.
See [native player bounds](docs/native-player.md). The convenience native launcher
currently targets macOS; Windows retains the existing native export/open route.

To use the standalone browser player instead (also available on Linux):

```sh
target/debug/engine play --project ../my-game --target web
```

The web path serves no Studio files or project-editing API. Keep the terminal
running; Ctrl-C stops its server. `--target web --no-open` prints a structured
`play_ready` URL on stderr. Port 4181 is the default; use `--port PORT` if occupied,
or `--port 0` for an available port. Keep the same origin/port to access the same
browser saves; these are separate from native saves. Sound requires a browser
gesture. Temporary web export files are removed before readiness; the server
holds a bounded immutable copy in memory.

Neither launch path watches edits: close/stop and rerun to play a new version.
Use `engine dev` for Studio's watched authoring loop. For distribution, use
[export](#export-a-standalone-player) to retain a package.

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

For the bundled project, after the matching CLI and Wasm build above:

```sh
target/debug/engine project --project .
target/debug/engine inspect examples/physics.scene.json
target/debug/engine scenario --project . --request examples/physics.scenario.json
```

`project` may compile a missing or stale application. For inspection without an
implicit build, use the [first-task commands](#start-an-agent-task).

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

## Fast feedback

Choose a declared scenario and check a gameplay edit without rebuilding Wasm:

```sh
target/debug/engine feedback --project ../my-game \
  --request ../my-game/tests/advance.scenario.json
```

The scenario path is an example; use your project's declared test. Native feedback
checks assertions and requested save continuation, leaves the selected paired
build unchanged and reports `acceptance:false`. Add `--batch` with a
[named batch request](docs/native-feedback.md#check-a-batch-with-one-build) to share
one build and immutable source preparation while creating a fresh runtime per
case. Sources are rechecked before returning; there is no persistent worker or
cross-invocation preparation cache.
Add [`--captures CAPTURES.json`](docs/native-feedback-capture.md) to a single
feedback request for native GPU screenshots at chosen input boundaries, without
packaging or building Wasm. Ordinary feedback remains CPU-only.

To discover and wire newly compiled actions or components before building Wasm,
use [native authoring](docs/native-authoring.md): `native-authoring --project
../my-game --request REQUEST.json`. It shares guarded source inspection and scene
transactions, pins the native catalog, and leaves browser build selection alone.
Its guarded UI layout batch checks several viewports before Wasm compilation.

Follow with `verify --mode iteration` for matching native/Wasm state and saves,
then [full target verification](#verify-and-export) for packaging and devices.
An explicit feedback batch does not claim coverage of the whole declared suite.
Use `result.passed`, not just `ok` or a successful compile.

Choose the smallest tool that answers the question:

| Question | Tool |
| --- | --- |
| Did an authored edit validate? | [Doctor](docs/project-doctor.md), source inspection and the operation's diagnostics |
| Did a gameplay Rust edit work? | [Native feedback](docs/native-feedback.md), or a named batch for several checks |
| Can I wire a new Rust contract before building Wasm? | [Native authoring](docs/native-authoring.md): discovery, validated source inspection, guarded apply and UI layout batches |
| Did gameplay produce the expected state? | [Compact scenarios](docs/scenario-feedback.md) or [isolated debugger experiments](docs/debugger.md) |
| Does gameplay update the HUD correctly? | [Live scenario UI observations](docs/scenario-feedback.md#observe-live-ui-at-input-boundaries): bound text, layout and eligibility assertions, including save restoration |
| Need a screenshot of an engine-only scene fixture? | [Guarded scene capture](docs/scene-capture.md): shared player rendering/UI, exact native/Wasm state checks, no game build or export |
| Need to see a gameplay edit before building Wasm? | [Native feedback screenshots](docs/native-feedback-capture.md): current-state frames with source and unchanged-state evidence |
| Does the UI or effect look right? | [Visual overrides](docs/visual-preview.md), [combined effects preview](docs/effects-preview.md) or [an exact-frame Studio handoff](docs/debugger.md#direct-agent-handoff-to-an-open-studio) |
| Can a reported bug recur? | [Playtest recording → regression](docs/playtest-recording.md) |
| Need many replay frames? | [Headless batch capture](docs/batch-capture.md) or [native offscreen capture](docs/native-offscreen.md) |
| Is the target ready to ship? | [Full target-aware verification](docs/game-verification.md) |

Keep request drafts in `.engine/scratch/`, project reports in `.engine/evidence/`,
and reusable game code/scenarios in their source directories. Scratch and evidence
are excluded from source scans; game source belongs in tracked directories.

## Capabilities

The table lists implemented shared engine systems. Host adapters expose different
subsets: use [Choose a runtime](#choose-a-runtime) and its device contracts before
choosing an export. Domain guides describe operations, bounds and verification;
[implementation status](docs/implementation-status.md) contains the detailed inventory.

| Area | Systems | Entry guides |
| --- | --- | --- |
| Runtime state | Entity incarnations, bounded reusable spawn pools, atomic entity/component/resource/message batches, read-only preconditions, hierarchy, activation and reparenting | [Lifecycle](docs/entity-lifecycle.md) · [Entity pools](docs/entity-pools.md) · [Atomic batches](docs/atomic-commands.md) · [Core](docs/core-primitives.md) |
| Large-number arithmetic | Opt-in non-negative `BigNum`, canonical save encoding, deterministic native/Wasm arithmetic, UI formatting, scenario assertions and focused discovery | [Big numbers](docs/big-numbers.md) |
| Runtime queries | Change journals, typed relationships, stable component queries and retained spatial point/volume queries with enter/exit membership and swept trigger intervals | [Data primitives](docs/core-primitives.md#data-sharing-primitives) · [Typed queries](docs/typed-queries.md) · [Volumes](docs/spatial-volumes.md) · [Overlaps](docs/spatial-overlaps.md) · [Swept triggers](docs/swept-triggers.md) |
| Work and lifetimes | Time domains, owned timers, nested cancellation scopes, FIFO capacity reservations with atomic grant guards, scalar modifiers, budgeted resumable jobs with opt-in native parallel steps and checked serial systems | [Time](docs/time-domains.md) · [Scopes](docs/ownership-scopes.md) · [Reservations](docs/reservations.md) · [Values](docs/value-modifiers.md) · [Jobs](docs/runtime-jobs.md) · [Checked access](docs/system-access.md) |
| Gameplay | Typed Rust plugins, hierarchical state machines with independent regions, behavior trees, sight/hearing memory with opt-in sight budgets and explicit freshness, and reusable character/interaction/objective recipes | [Behaviors](docs/behaviors.md) · [Perception](docs/perception.md) · [Sight budgets](docs/perception-budgeted.md) · [Recipes](#build-games-through-the-agent-interface) |
| 2D | Sprites/clips, skeletal sprite meshes, animated tilemaps, swept motors, joints, moving platforms, weighted navigation with opt-in saved/budgeted searches and shared destination fields, platformer routes and lighting | [Skeletal sprites](docs/skeletal2d.md) · [Tilesets](docs/tilesets.md) · [Physics](docs/physics2d.md) · [Navigation](docs/navigation-expansion.md) · [Budgeted paths](docs/navigation2d-budgeted.md) · [Shared destinations](docs/navigation2d-shared.md) · [Lighting](docs/lighting2d.md) |
| 3D | Rigid bodies, hull/compound colliders, capsule movement, joints/ropes, navigation/carriers, terrain, ragdolls and suspension vehicles | [Geometry](docs/physics3d-geometry.md) · [Joints](docs/physics-joints.md) · [Navigation](docs/navigation.md) · [Terrain](docs/terrain3d.md) · [Physical characters](docs/physical-characters.md) |
| Collision queries | Bounded read-only overlap recovery, hypothetical body motion, sweep-and-slide, relative motion and rotation-aware compound sweeps | [Recovery](docs/recovery-tests.md) · [Motion](docs/motion-tests.md) · [Slide](docs/slide-tests.md) · [Relative motion](docs/relative-motion.md) · [Rotation sweeps](docs/rotation-sweeps.md) |
| Kinematic movement | Queued one-step movement, teleport, contact-aware sliding/turning, collision-aware platform carry/push and coordinated batches with saved receipts | [Commands](docs/kinematic-commands.md) · [Contacts](docs/contact-motion.md) · [Turns](docs/rotation-moves.md) · [Platforms](docs/platform-moves.md) · [Batches](docs/kinematic-batches.md) |
| Body control and collision policy | Owned forces/gravity, impulses, velocity/wake controls, materials, mass/inertia, axis locks, CCD, lifetime-safe pair exceptions and typed contact/impulse notices | [Forces](docs/body-controls.md) · [Influences](docs/body-influences.md) · [Materials](docs/physics-materials.md) · [Mass](docs/body-mass-properties.md) · [Motion settings](docs/body-motion-settings.md) · [Pair policy](docs/collision-exceptions.md) · [Contact reports](docs/physics-contacts.md) |
| Transform constraints | Ordinary-entity aim and weighted world-space position/rotation copying, optional damped position/rotation following, dependency ordering and lifetime-safe saved samples | [Constraints and authority](docs/transform-constraints.md) · [Linear/angular damping](docs/damping.md) |
| Spatial paths | World-space XY/XYZ Bézier curves, cached distance sampling, saved follower intent and opt-in nonphysical translation | [Paths and movement ownership](docs/spatial-paths.md) |
| Runtime animation | Owned property tweens with runtime endpoints, explicit replacement, domain clocks and saved continuation | [Tweens](docs/runtime-tweens.md) |
| Procedural geometry | Bounded runtime triangle meshes with shared materials, bounds, picking and shadows | [Procedural meshes](docs/procedural-geometry.md) |
| Animation | Rigs/clips, controllers with bounded live crossfades, blend spaces/layers, root motion, retargeting, IK, motion warping, foot planting, morphs and sequences | [Characters](docs/characters.md) · [Blending](docs/animation-blending.md) · [Advanced animation](docs/advanced-animation.md) · [Sequences](docs/sequences.md) |
| Rendering | PBR/unlit/toon materials with per-instance palette rows, depth-aware per-object silhouettes, selectable ACES/bypass tone mapping, image lighting, probes/lightmaps, local/area shadows, weighted transparency, mesh LOD, perspective/orthographic follow cameras, owned camera overrides/blends/shake with opt-in final obstruction, camera targets, independent world resolution with sharp UI and opt-in orthographic camera snapping/compensated scrolling, HDR/post-processing with ordered read-only screen-color/depth effects, portable fragment/vertex programs and camera-output material/UI textures with view-local picking | [Capabilities](docs/render-capabilities.md) · [Cameras](docs/cameras.md) · [Composition](docs/camera-composition.md) · [Obstruction](docs/camera-obstruction.md) · [Environment](docs/environment-lighting.md) · [Area lights/transparency](docs/area-transparency.md) · [Extensions](docs/renderer-extensibility.md) · [Screen effects](docs/screen-effects.md) · [Unlit/color semantics](docs/unlit-materials.md) · [Toon palettes](docs/toon-materials.md) · [Outlines](docs/material-outlines.md) · [World resolution](docs/render-resolution.md) · [Vertex programs](docs/vertex-programs.md) · [Render textures](docs/render-textures.md) |
| UI and input | Controller player claims, guarded rebinding, bounded feedback, context stacks, shared action edges/buffering, 3D cursor-plane bindings, responsive layout with intrinsic containers, reusable UI-subtree prefabs, [modal focus scopes](docs/ui-focus.md), [typed drag and drop](docs/ui-drag.md), [anchored popups and delayed tooltips](docs/ui-popups.md) and [virtualized lists/grids with live-price buttons, images, badges, touch scrolling and item drag/drop](docs/ui-collections.md), world-anchored roots, progress fills, images/nine-slice panels, inherited geometric masks, themes, measured text, focus, virtual controls, form widgets, font shaping and localization | [Controllers](docs/controller-input.md) · [Input contexts](docs/input-contexts.md) · [Pointer planes](docs/pointer-input.md) · [UI](docs/ui.md) · [World roots](docs/ui.md#world-space-roots) · [Progress fills](docs/ui.md#progress-fills) · [Visual styling](docs/ui-visuals.md) · [Controls](docs/ui-controls.md) · [Text shaping](docs/text-shaping.md) |
| Effects | Pooled HDR particles, shaped/timed emission, visual collision responses, sub-emitters, mesh particles, standalone and per-particle trails with soft billboard intersections and shared CPU fragment material effects, clipped decals and opt-in textured compute-driven particles with lifetime curves, finite bursts/rates, world-space births, behavior/sequence controls, soft intersections, shared weighted transparency, disk/sphere/cone GPU births, velocity-aligned stretched quads and per-view GPU-effect culling | [Particles](docs/particles.md) · [Expanded effects](docs/effects-expansion.md) · [Trails](docs/trails.md) · [Particle tails](docs/particle-trails.md) · [Soft trails](docs/soft-trails.md) · [Effect materials](docs/effect-materials.md) · [GPU particles](docs/gpu-particles.md) |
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
costs in your own game before choosing an optimization. The
[composition fixture](docs/composition-scaling.md) supplies a repeatable CPU
baseline across 8/32/64 actors, including individual validator costs, allocation
traffic and exact native/Wasm save continuation.

## Play and debug the reference games

Examples exercise reusable engine systems. Their gameplay policy stays in their
own crates.

| Project | What it exercises |
| --- | --- |
| [Kinetic Workshop](examples/workshop-game/README.md) | Independent 3D physics game, imported assets, a [timed ability](docs/timed-ability-trial.md) and [interactive UI composition](docs/interactive-ui.md) with saved modal animation |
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

[Character preparation](docs/characters.md) returns a fragment to apply with the
original scene/catalog guards. [Rig mapping](docs/rig-mapping.md),
[retargeting](docs/retargeting.md), [IK](docs/ik.md) and the
[root-motion capsule bridge](docs/character-root-motion.md) each have explicit
contracts; source nodes, joint UUIDs and skin palette indices are distinct.

## Verify and export

`engine verify --target web` (the default) checks browser exports;
`engine verify --target macos` checks a native package on the current Mac, including
GPU presentation and exact pause/save/relaunch/resume. Both reuse declared tests,
UI checks and native/Wasm save parity. `--mode iteration` skips exports and devices.
Authored UI checks use [bounded batch inspection](docs/ui.md#batch-authored-observations)
to share scene admission across viewports while retaining every diagnostic and source guard.
See [target selection and coverage](docs/game-verification.md#target-selection).

Run a static target check before building or exporting. It reports missing
assets, source errors and prerequisites without compiling or starting gameplay:

```sh
target/debug/engine doctor --project ../my-game --target web
```

A stale build blocks application-dependent checks; follow its remediation, then
rerun. Check `result.passed` and coverage. During development, use iteration mode:

```sh
target/debug/engine verify --project ../my-game --mode iteration \
  --output ../my-game/.engine/evidence/iteration-01
```

Every verification run needs a fresh output directory. Iteration mode reports
`full_acceptance:false` because it skips packaging and devices. For full
acceptance, omit `--mode iteration` and select the intended target; web requires
both WebGL and WebGPU. Inspect `result.passed`, `coverage` and `findings`: a build
or transport success alone does not establish correct gameplay.

The [verification guide](docs/game-verification.md) defines prerequisites, game
hooks, explicit UI allowances and evidence limits. [Playtest recordings](docs/playtest-recording.md)
can seed regression scenarios; add expected assertions before promoting them
into the suite. Run measurements separately from builds.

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
attribution ships in the package. Add `--shell ship` for the shipping player,
which has no development navigation, playtest or progress panels
([web shipping](docs/web-shipping.md)).

Choose desktop or mobile flags from [the runtime table](#choose-a-runtime).
Use a stable `--app-id com.example.game` for native saves and a fresh output
directory. Build desktop packages on the matching OS. The target guides own
platform prerequisites and installation commands:

- [Desktop exports](docs/desktop-exports.md): WebView or [native Rust](docs/native-player.md), unsigned host-architecture packages.
- [Android](docs/mobile-exports.md): SDK/NDK/Java, development-signed arm64 APK.
- [iOS](docs/ios-exports.md): macOS/Xcode, Simulator app or unsigned device app.

Mobile playback currently supports single scenes. Phone execution, signing,
notarization and store distribution have the limits stated in those guides.
Native apps contain no Wasm; matching web artifacts are still needed by the
shared export content-staging operation.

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
performance. For simulation costs, use the [paired release CLI profiler](docs/performance.md#typed-runtime-lookups--2026-10-19)
the [composed actor workload](docs/composition-scaling.md), or the
[atomic staging matrix](docs/atomic-staging-performance.md). Each defines its
fixture, provenance checks, timing scope and reuse limits.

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
cargo test --workspace --locked -j2
cargo clippy --workspace --all-targets --locked -j2 -- -D warnings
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

Before a large proof, check `df -h .` and `du -sh target test-results`.
Use the shared SDK cache for engine work and one private cache per independent
game. At 8 GiB of SDK output, inspect generated artifacts after Cargo/services
stop; prune only identified unused files and preserve the current CLI and warm
dependencies. Do not use broad `cargo clean` for routine maintenance.
[The storage guide](docs/build-storage.md) covers offline proof-project cleanup
and retention of source, reports, saves and exports.

### Repository workflow

`main` is the integration branch. Start engine work from an up-to-date `main` on
a short-lived task branch. Inspect the working tree before switching branches;
keep unrelated edits and local task state intact. Merge completed PRs with their
history preserved, then retire branches only after confirming their tips are
ancestors of `main`.

For an agent handoff, report the commit/branch, changed behavior, exact checks
and evidence paths, remaining limits, and any running services or retained build
caches. A previous acceptance report describes its recorded build; rerun affected
checks after changing the implementation.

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
and tests. Public Rust module docs and the linked domain guide define local
contracts. Generated `target/`,
`web/pkg/`, `.engine/`, exports and `test-results/` are ignored: fix source and
rebuild rather than editing generated copies. Use `rg --no-ignore` with an
explicit generated path when investigating retained evidence.
