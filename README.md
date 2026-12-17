# Kiln

**Kiln** is a deterministic Rust game engine for independent 2D and 3D games featuring fixed-tick simulation, typed gameplay plugins, shared `wgpu` GPU rendering, and an agent-first authoring workflow. Coding agents operate through structured CLI (`kiln`), MCP, and HTTP APIs; humans edit the same projects in browser Kiln Studio. Both share the same guarded transactions, schemas, and validation. Game rules live in game crates.

Play and export to the web (WebGPU / WebGL2), Windows & macOS WebView players, the [native Rust desktop player](docs/native-player.md) (Windows DX12, macOS Metal & Linux Vulkan), bounded [Android APKs / AABs](docs/mobile-exports.md), and [iOS apps](docs/ios-exports.md). Exported games run standalone without Studio, a Kiln service, an agent, or model credentials. See [runtime support](#choose-a-runtime) for host bounds and [architecture](docs/agent-first-architecture.md) for the shared project model. *(The primary CLI binary is `kiln`; `engine` remains built as a backwards-compatible alias alongside stable `engine.toml` and `engine.*@1` schema identifiers.)*

## Highlights

- **Deterministic multithreading & zero-alloc hot paths (`engine_model::parallel`)**: Zero-dependency persistent scoped worker pool shared across `engine_model`, `engine_core`, `engine_render`, `engine_physics`, `engine_physics2d`, `engine_features`, and `engine_desktop` (with automatic `wasm32` inline fallback and 100% bit-exact parity), live zero-`unsafe` parallel ECS waves (`add_parallel_system` + disjoint-write `add_parallel_write_system`), cached flat AABB BVH physics broadphase, and scratch-reusing zero-alloc presentation/hash/sprite passes. Release highlights on 8-core x86_64: **1,000-entity ticks** run in **`0.096 ms`** (`<100 µs`!), **4,000 moving entity sprites** run `periodic_300` presentation in **`0.25 ms`** and full ticks in **`1.51 ms`**, **65,000 `SpriteBatches2d`** simulate + interpolate in **`1.64 ms` CPU/frame**, **2,048-body 3D spatial queries** run single rays in **`0.4 µs`** (`128.5×` faster) and 128-overlap batches in **`0.082 ms`** (`126×` cumulative), and `canonical_hash` cuts nested allocation bytes by **`-99.98%`**. Enforced by `python scripts/check-perf-smoke.py --check-neon-swarm` (`13/13` release budgets at `2.74×–9.20×` headroom + `5/5` invariants). See [performance evidence](docs/performance.md#deep-allocation-bvh-broadphase--zero-copy-pass-wave-20-2026-12-16).
- **Custom WGSL shaders & lean Wasm footprint**: `naga`-validated bounded WGSL shaders across `Surface`, `Post`, and 2D `Sprite` (`ProgramDomain::Sprite`) domains with an 11-function built-in WGSL stdlib prelude (hash, value noise, loop-free FBM, SDFs, HSV, Fresnel, cosine palettes, Bayer dither) and SHA-256 LRU sprite pipeline cache. Toggle `physics3d = false` or `physics2d = false` in `engine.toml` `[build]`, and strip optional heavy decoders via default-on Cargo features (`compressed-audio`, `shader-compiler`, `gltf-3d`, `text-shaping`). `scripts/build-web.sh --2d-webgpu` cuts `engine_web.wasm` by **`-37.0%`** raw (`29.49 → 18.58 MiB`) and **`-36.2%`** gzipped (`8.09 → 5.16 MiB`); web exports record per-category footprints in `manifest.size_summary`.
- **Native desktop, fast-action UDP/rollback/WebSocket netcode, hot-reload & Steamworks**: Native `wgpu` desktop playback on Windows (DX12) and macOS (Metal) with full native audio DSP parity (biquads, compressor, occlusion, deterministic stereo Freeverb/Schroeder reverb, 6-wall acoustic rooms, and 4-point Hermite pitch/speed resampling), opt-in live scene hot-reload (`kiln play --hot-reload`, `F6` atomic swap/rollback, `F3` HUD), pure-`std::net` TCP, MTU-safe UDP, and RFC 6455 WebSocket (`ENGF` v1) transports + NAT room-code relays (`--native-bind`, `--udp-bind`, `--ws-bind`, `--coop-join`, `--relay`/`--room`), built-in deterministic `RollbackSession` checkpoint resimulation, zero-SDK-dep [Steamworks adapter boundary](docs/steamworks.md), and `kiln verify-package` hygiene checks.
- **Agent-first authoring & ergonomics**: Guarded optimistic-concurrency edits with stable UUIDs, `kiln scene-diff` / MCP `engine_scene_diff` compact structural diffs, `kiln script-check` / MCP `engine_script_check` static check & deterministic dry-run fuel verification, zero-dep `kiln image-diff` / MCP `engine_image_diff` PNG regression diffs (PSNR, changed-region bounds, heatmap PNGs), `StagePlan` `schedule_plan` telemetry in `profile`/`inspect`, actionable MCP/CLI recovery hints on typos and unregistered types, compact test/feedback outputs (`--compact`, `--native-only`), and exact native/Wasm checkpoint replay.

## Start an agent task

| What are you working on? | Start here |
| --- | --- |
| An existing game | [Find its entry scene, build status and declared scenarios](docs/agent-quickstart.md#find-the-right-application), then [make a guarded edit](docs/agent-quickstart.md#discover-edit-check). |
| A new game | [Create an independent project](#create-an-independent-game) and run its first native scenario. |
| Playing or editing by hand | [Launch a standalone player](#play-without-the-editor) or [open Studio](#run-the-bundled-studio). |
| A gameplay regression | [Run one scenario](#fast-feedback), [read a failure](docs/agent-quickstart.md#read-failure-evidence), diff scenes with `engine scene-diff`, then [verify the target](#verify-and-export). |
| Choosing game systems | [Find a primitive](#choose-a-runtime-primitive), check [implementation status](docs/implementation-status.md), and [select plugins](docs/feature-bundles.md) for the game's factory. |
| An engine change | Read [AGENTS.md](AGENTS.md), use the [code map](docs/code-map.md#where-to-make-a-change) to find the owner and checks, and follow [architecture](docs/architecture.md). |
| Performance & budgets | [Collect a profile](docs/performance-api.md), run `python scripts/check-perf-smoke.py`, and compare with [published measurements](docs/performance.md). |

> **Scope note**: Web and native desktop (Windows DX12 & macOS Metal) have the strongest recorded end-to-end verification. Subsystem fixtures do not certify complete-game balance, long-session stability, or physical-phone shipping—check [implementation status](docs/implementation-status.md#recent-integration-and-design-status) before committing to an API or export target.

## Choose a runtime

Every target runs the same Rust game factory (`game::application`). Device bounds and acceptance are host-specific:

| Runtime | Export selection | Device scope |
| --- | --- | --- |
| Browser | Default web export (`--shell ship` for release player) | WebGPU / WebGL2, browser input/UI/audio, IndexedDB saves, optional `platform.toml` consent/analytics |
| Desktop WebView | `--target windows` or `--target macos` | Standalone browser player inside an OS window with native save storage |
| Native desktop | `--target windows`, `--target macos`, or `--target linux`, plus `--backend native` | Rust/`wgpu` (DX12 / Metal / Vulkan), keyboard/mouse/controllers, native UI/widgets/shaping, streaming & DSP audio, native saves, terrain/tile paging, TCP/UDP co-op & `--hot-reload` |
| Android APK / AAB | `--target android --backend native` (`--package aab` for Gradle) | arm64/Vulkan, touch controls, suspension saves, native UI/audio; [scope and evidence](docs/mobile-exports.md) |
| iOS native app | `--target ios --backend native` (optional `--ios-platform device`) | arm64/Metal, touch controls, suspension saves; ad-hoc Simulator or unsigned device app; [scope and evidence](docs/ios-exports.md) |

Native desktop supports typed widgets, shared image/theme styling, authored-font shaping, [controller input](docs/controller-input.md), [segmented streaming audio](docs/audio.md#native-desktop-streaming), and [native audio DSP](docs/audio.md#native-desktop-dsp) (filters, compression, shared occlusion, deterministic stereo software reverb, acoustic rooms, and independent playback speed/pitch resampling). Touch and imported impulse-response audio files remain unsupported on native desktop; see the [native device contract](docs/native-player.md#runtime-and-devices). Required page loads hold simulation ticks until admission. Acceptance records: [native macOS closeout](docs/native-verification-closeout.json), [mobile evidence](docs/mobile-acceptance.json), and [iOS evidence](docs/ios-acceptance.json).

## Run the bundled Studio

Prerequisites: [Rust via rustup](https://rustup.rs/) (toolchain and `wasm32-unknown-unknown` pinned in `rust-toolchain.toml`), a platform C/C++ linker (MSVC Build Tools on Windows; Xcode Command Line Tools on macOS), Node 22+, Python 3.9+, and at least 12 GiB of free disk space for build headroom.

```sh
git clone https://github.com/alexmeckes/game-engine.git
cd game-engine
cargo build -p engine_cli --locked -j2
./scripts/build-web.sh
target/debug/kiln serve --project . --port 4180 --web web
```

`./scripts/build-web.sh` installs the pinned `wasm-bindgen` CLI into `.tools/` on first use and generates `web/pkg`. Useful flags: `--dev` (faster unoptimized dev build), `--2d` (lean 2D WebGPU+WebGL), and `--2d-webgpu` (ultra-lean 2D WebGPU, `-37.0%` raw `.wasm`).

For browser verification harnesses, install pinned npm tools and Playwright Chromium in a second terminal:

```sh
npm ci
npx playwright install chromium
```

Open [http://127.0.0.1:4180](http://127.0.0.1:4180). The bundled Physics Workshop lets you inspect/edit entities, import assets, author prefabs, and undo persistent edits. Play runs an isolated runtime; Stop returns to the authored scene.

- Right-drag orbits, middle-drag pans, scroll zooms, **F** frames selection, **W** enables the translation gizmo (**Shift** snaps).
- `?backend=webgl` or `?backend=webgpu` selects a GPU backend; `?play=1&scene=examples/physics.scene.json` hides Studio chrome.

After changing runtime Rust source, rebuild both the native CLI and Wasm, then restart `engine serve`.

## Create an independent game

Create a standalone project in a fresh directory outside this checkout. The first native gameplay check needs only the Rust toolchain:

```sh
target/debug/kiln new ../my-game --template game
target/debug/kiln feedback --project ../my-game --request ../my-game/tests/advance.scenario.json
```

For Studio and cross-runtime parity, install `wasm-bindgen-cli` if you have not already run `./scripts/build-web.sh`:

```sh
cargo install wasm-bindgen-cli --version 0.2.129 --locked --root .tools
target/debug/kiln build --project ../my-game --profile dev
target/debug/kiln test --project ../my-game --compact
```

Then launch a standalone window or watched Studio session:

```sh
target/debug/kiln play --project ../my-game --hot-reload
target/debug/kiln dev --project ../my-game --port 4180
```

- `engine.toml` selects the entry scene, SDK, and game crate (`game/src/lib.rs`). The same Rust factory compiles for native and Wasm.
- Optional `[build]` settings in `engine.toml`: `jobs = 2` (range `1–64`), `physics2d = false` for 3D-only games, or `physics3d = false` for 2D-only games ([build settings](docs/build-identities.md#stable-project-build-settings)).
- `engine dev` watches code and reloads Studio on green builds while preserving the last-good runtime on compile errors; `engine build --profile dev --native-only` skips Wasm during native iteration; `engine doctor --project ../my-game` checks prerequisites without compiling.
- Exact checkpoints bind to compatible simulation builds; use game-owned [progress migrations](docs/progress-saves.md) across updates and the shared [pause/resume/save flow](docs/player-controls.md). Keep one warm Cargo cache per project ([build storage](docs/build-storage.md)).

## Play without the editor

Launch a game's entry scene directly in the native Rust/`wgpu` player (Windows DX12 & macOS Metal), without Studio or Wasm compilation:

```sh
target/debug/kiln play --project ../my-game
target/debug/kiln play --project . --scene examples/physics.scene.json
```

Controls: **Escape** pauses/resumes, **F3** toggles the diagnostics/co-op/hot-reload HUD, **F5** saves, **F9** loads paused.

- **Profiles & saves**: `--profile release` (default) matches `engine export` optimization and save identity; `--profile dev` reuses the warm dev cache with a `<release default>.dev` app ID. Use `--app-id com.example.mygame` for stable saves across directory moves, or `--data-dir PATH` for isolated test saves. See [native player bounds](docs/native-player.md).
- **Live scene hot-reload (dev)**: Pass `--hot-reload` to watch the authored scene and press **F6** (or auto-watch) to validate and swap scene edits atomically, rolling back cleanly on validation failure while reporting status on the `F3` HUD ([desktop hot-reload](docs/desktop-exports.md#live-scene-hot-reload-development)). Incompatible with `--target web`, `--coop-join`, and `--offscreen`.
- **Native TCP/UDP co-op, rollback & room-code relays**: Host an authoritative session with `engine network-serve --native-bind 0.0.0.0:7777` (or fast-action UDP via `--udp-bind 0.0.0.0:7778` / NAT room-code relay via `--relay <IP:PORT> --room <CODE>`) and join from the native window with `--coop-join <IP:PORT>` (TCP) or `--udp-join <IP:PORT>` / `--udp-relay <IP:PORT> --room <CODE> --rollback-window 8` (UDP + deterministic `RollbackSession`, live `F3` rollback/packet telemetry, connected offline-save guards). See [multiplayer](docs/multiplayer.md).
- **Standalone browser player** (also works on Linux):

```sh
target/debug/kiln play --project ../my-game --target web --profile dev --no-open --port 0
```

Web play serves an immutable in-memory player without Studio or editing APIs, prints a structured `play_ready` URL on stderr with `--no-open`, and keeps IndexedDB saves scoped to origin/port.

## Build games through the agent interface

Agents follow a deterministic **discover → inspect → guarded edit → verify** loop:

1. Discover registered contracts (`engine discover`, or `--compact-schemas` on MCP `tools/list`) and read entities by stable UUID.
2. Preflight edits with `engine apply --dry-run` or `engine transact` carrying original document/catalog guards; retry uncertain requests with the same request ID, and reconsider after a confirmed conflict.
3. Inspect structural changes with `engine scene-diff --from A --to B` (MCP `engine_scene_diff`) — bounded `summary`, `entities_added`, `entities_removed`, and `entities_modified` pointer diffs.
4. For gated edits that must pass scenarios before publication, evaluate an immutable [change plan](docs/changes.md). See [authoring walkthrough](docs/agent-quickstart.md#discover-edit-check).

CLI, MCP, and HTTP delegate to the same `Project` operations and return actionable recovery hints (`suggestions`) on typos, unregistered component/action kinds, invalid arguments, and unknown UUIDs:

```sh
target/debug/kiln --compact project --project . --summary
target/debug/kiln inspect examples/physics.scene.json --summary
target/debug/kiln scenario --project . --request examples/physics.scenario.json
target/debug/kiln scene-diff --from examples/physics.scene.json --to modified.scene.json --compact
```

Launch MCP over newline-delimited JSON-RPC on stdio with absolute paths (add `--compact-schemas` to shrink non-discovery tool schemas):

```sh
/absolute/kiln/target/debug/kiln mcp \
  --project /absolute/my-game \
  --web /absolute/kiln/web
```

For local top-down games, discover `kind:"recipe"` and use `engine character` to compose guarded edits from reusable engine systems:

| Recipe | Wiring supplied |
| --- | --- |
| [Controllable character](docs/controllable-character.md) | Input, swept motor, sprite clips, camera, respawn HUD, and pause controls |
| [Interaction](docs/interaction-recipe.md) | Explicit targets, typed completion actions, and prompt/progress UI |
| [Objectives and game flow](docs/objective-game-flow.md) | Objective counters/prerequisites, result HUD, and saved run restart |

## Fast feedback

Run native scenarios directly without building Wasm:

```sh
PROJECT="$PWD/examples/workshop-game"
target/debug/kiln test-suite --project "$PROJECT"
target/debug/kiln feedback --project "$PROJECT" --request "$PROJECT/tests/launch.scenario.json"
```

- Check `result.passed` and `result.failure_summary` (or failed entries in `result.scenario.assertions[]`).
- Pass `--batch` for a [named batch request](docs/native-feedback.md#check-a-batch-with-one-build) sharing one build, `--capture-ui DIR` / `--captures CAPTURES.json` for [native screenshots](docs/native-feedback-capture.md), or `native-authoring` to wire newly compiled contracts before Wasm ([native authoring](docs/native-authoring.md)).
- Run the full declared native suite with `engine test --project ../my-game --compact` (or `--rust-target NAME` for one Rust test target), then `engine verify --mode iteration` for native/Wasm save parity.
- For fast targeted inspection: `engine simulate --paths ... --no-checkpoint`, `engine debug` `operation:"read"`, live Wasm `component_json`/`resource_json`, and `state_hash()` replay comparisons ([quickstart check table](docs/agent-quickstart.md#choose-the-smallest-useful-check), [debugger](docs/debugger.md), [playtest recording](docs/playtest-recording.md), [batch capture](docs/batch-capture.md)).

## Capabilities

A game's registered plugins determine which contracts are active; discover the selected application before editing. See [implementation status](docs/implementation-status.md) for detailed bounds and recorded acceptance.

| Area | What it provides | Start here |
| --- | --- | --- |
| Entities & state | Stable lifetimes, pooled spawning, hierarchy, activation, atomic batches, typed queries, deterministic `engine_model::parallel` passes | [Lifecycle](docs/entity-lifecycle.md) · [Pools](docs/entity-pools.md) · [Atomic batches](docs/atomic-commands.md) · [Queries](docs/typed-queries.md) |
| Work & scheduling | Time domains, timers, cancellation scopes, capacity reservations, persistent-pool budgeted jobs, live parallel ECS wave execution (`add_parallel_system` + `StagePlan`) | [Time](docs/time-domains.md) · [Scopes](docs/ownership-scopes.md) · [Reservations](docs/reservations.md) · [Jobs](docs/runtime-jobs.md) |
| Behavior & perception | Hierarchical state machines, serial authored regions, behavior trees, hot-reloadable deterministic `RulesPlugin` (`engine.rules@1`) & fuel-bounded `ScriptPlugin` (`engine.script@1` VM v4: world/radius queries, transforms, `look_at`, vector/angle/input-axis math, audio cues, SplitMix64 RNG, `kiln script-check` & live Studio `POST /api/script-check` dry-run), sight/hearing (with parallel visibility batches), recipes | [Behaviors](docs/behaviors.md) · [Scripting](docs/scripting.md) · [Perception](docs/perception.md) · [Recipes](#build-games-through-the-agent-interface) |
| Physics & movement | Separate optional 2D/3D Rapier solvers, parallel batch ray/shape/overlap queries, characters, platforms, joints, paths, constraints | [2D](docs/physics2d.md) · [3D](docs/physics3d-geometry.md) · [Motion](docs/motion-tests.md) · [Constraints](docs/transform-constraints.md) |
| Navigation | 3D/2D routes, parallel crowd avoidance and budgeted A*/funnel rebuilds, shared destination fields, passage bindings, entity targets | [3D layers](docs/navigation.md#choose-a-navigation-layer) · [2D routing](docs/navigation2d.md) · [Platformer routes](docs/platformer-navigation2d.md) |
| Spatial indexing | Deterministic `SpatialHash2d` (single + parallel batch queries), tracked overlaps, swept triggers, entity relationships | [Overlaps](docs/spatial-overlaps.md) · [Swept triggers](docs/swept-triggers.md) · [Relationships](docs/entity-relationships.md) |
| 2D content & animation | Sprites, 65k `SpriteBatches2d`, custom 2D sprite WGSL shaders, tilemaps, skeletal sprites, parallel multi-rig/blend-graph evaluation, root motion, IK, sequences, tweens | [Sprites](docs/sprites.md) · [Tilesets](docs/tilesets.md) · [Characters](docs/characters.md) · [Blending](docs/animation-blending.md) · [Tweens](docs/runtime-tweens.md) |
| Rendering & cameras | PBR/unlit/toon materials, 3D procedural sky dome (`environment.sky`) with sun disc, Studio presets & synced analytic IBL specular, packed-depth SSAO, height fog, 2-cascade 9-tap soft PCF directional shadows (`environment.shadow.cascades`) & scissor-isolated 12-face local spot/point shadow atlas with per-light `shadow_bias`/`shadow_normal_bias`, custom WGSL `Surface`/`Post`/`Sprite` shaders + stdlib prelude, 32-light 2D spot/point lighting with analytical soft-shadow penumbra, normal-map relief, Blinn-Phong specular, emissive masks & HDR bloom, game-feel post FX (vignette, chromatic aberration, film grain, CRT scanlines), pixel mode & LUTs, silhouettes, LOD, render textures, parallel skinning/sprites/mips | [Renderer](docs/render-capabilities.md) · [Cameras](docs/camera-composition.md) · [Toon](docs/toon-materials.md) · [Resolution](docs/render-resolution.md) |
| UI & input | Responsive layout, styled widgets, optional text shaping, lists/grids, parallel native software raster, controllers, input contexts | [UI](docs/ui.md) · [Styling](docs/ui-stylized.md) · [Collections](docs/ui-collections.md) · [Input](docs/input-contexts.md) · [Controllers](docs/controller-input.md) |
| Effects & audio | Parallel CPU particles, GPU compute particles, trails, decals, clip/stream playback, mixing, native DSP (filters, compressor, reverb, acoustic rooms, pitch/speed), spatial audio | [Effects](docs/effects-expansion.md) · [GPU particles](docs/gpu-particles.md) · [Audio](docs/audio.md) |
| Assets & worlds | Guarded imports, prefab composition, additive scenes, background loading, terrain/tile paging, Steamworks adapter boundary | [Assets](docs/asset-pipeline.md) · [Prefabs](docs/prefab-composition.md) · [Worlds](docs/worlds.md) · [Steamworks](docs/steamworks.md) |
| Saves & multiplayer | Exact checkpoints, durable progress migrations, cloud progress, unified `NetTransport` (TCP, UDP, loopback, RFC 6455 WebSocket `--ws-bind` + browser `ENGF` v1 bridge), room-code relays, deterministic `RollbackSession` | [Checkpoints](docs/build-identities.md) · [Progress](docs/progress-saves.md) · [Cloud](docs/cloud-progress.md) · [Multiplayer](docs/multiplayer.md) |
| Game data & authoring | Deterministic `BigNum`, scalar modifiers, guarded edits, `scene-diff`, scenarios, replay, screenshots, target verification | [Big numbers](docs/big-numbers.md) · [Modifiers](docs/value-modifiers.md) · [Quickstart](docs/agent-quickstart.md) · [Verification](docs/game-verification.md) |

### Choose a runtime primitive

| Need | Primitive | Key rule |
| --- | --- | --- |
| Reuse a bounded set of projectiles, pickups or enemies | [Entity pools](docs/entity-pools.md) | Acquire a fresh lifetime; return the exact lease. Idle slots are absent from gameplay. |
| Coordinate limited seats, stations or action capacity | [Reservations](docs/reservations.md) | Grants are scoped and FIFO; holding a grant does not execute an effect. |
| Apply several effects only while a grant remains valid | [Atomic reservation guards](docs/atomic-commands.md#live-reservation-preconditions) | Recheck the grant at publication; reject the whole batch if stale. |
| Keep movement, action and status state paths independent | [Behavior regions](docs/behaviors.md#independent-state-machine-regions) | Authored regions run serially in declared order and communicate via next-tick signals. |
| Schedule delayed or repeating work that respects pause | [Time domains and timers](docs/time-domains.md) | Choose the clock explicitly; retain timer ownership and cancellation through saves. |
| Apply lifecycle changes at a safe simulation boundary | [Deferred commands](docs/entity-lifecycle.md#deferred-commands-and-lifetime-ownership) | Bind entity incarnations and inspect completion; queued work is not yet applied. |
| Follow a moving actor or approach a moving anchor | [Entity navigation targets](docs/navigation-targets.md) | Capture its lifetime explicitly; distinguish following, holding, and loss via phase. |
| Coordinate walking through narrow doors | [Passage bindings](docs/navigation-route-passages.md) | Reservations admit entry; physical clearance releases the passage. |

**Key architectural boundaries**: Engine-internal data-parallel passes (validation, dirty-row presentation, interpolation, spatial/physics queries, crowd steering, particles, rigs, skinning/sprites/mips, native UI raster) and conflict-free read-only (`add_parallel_system`) or disjoint-write (`add_parallel_write_system`) ECS waves run deterministically on `engine_model::parallel` with bit-exact sequential/`wasm32` parity and strict ascending registration-order write/command/event commits; conflicting mutating systems and authored behavior regions run serially in deterministic declared order. No dynamic binary plugin loading, arbitrary checkpoint migration, or automatic anatomical inference ([current boundaries](docs/implementation-status.md#current-boundaries)).

## Play and debug the reference games

Examples exercise reusable engine systems while keeping gameplay policy strictly in their own crates:

| Project | What it exercises |
| --- | --- |
| [Kinetic Workshop](examples/workshop-game/README.md) | 3D physics game, imported assets, [timed ability](docs/timed-ability-trial.md), and [interactive UI composition](docs/interactive-ui.md) with saved modal animation |
| [Lumen Tactics](examples/tactics-game/README.md) | 2D movement/combat, enemy turns, and a three-mission campaign |
| [Signal Run](examples/action-game/README.md) | Third-person movement/combat, animated characters, hub travel, and progression |
| [Engine Lab](examples/engine-lab/README.md) | Focused physics, terrain, animation, root-motion, IK, and rendering courses |
| [Neon Swarm](examples/neon-swarm/README.md) | Vertical-slice 2D horde showcase: 2,048-unit `SpriteBatches2d`, `SpatialHash2d` batches, live parallel ECS waves, custom WGSL sprite shaders, and Freeverb/pitch SFX |
| [Sky Citadel](examples/sky-citadel/README.md) | Vertical-slice 3D showcase: procedural sky dome, 2-cascade 9-tap PCF shadows, packed-depth SSAO, height fog, analytic IBL, and two live `engine.script@1` entities exchanging signals with `look_at` orientation |

```sh
target/debug/kiln build --project examples/tactics-game --profile dev
target/debug/kiln test --project examples/tactics-game --compact
target/debug/kiln dev --project examples/tactics-game --port 4180
```

Character workflows: [character preparation](docs/characters.md), [rig mapping](docs/rig-mapping.md), [retargeting](docs/retargeting.md), [IK](docs/ik.md), and [root-motion capsule bridge](docs/character-root-motion.md).

## Verify and export

Run static checks before compiling, iterate quickly with `--mode iteration`, and run target verification before shipping:

```sh
target/debug/kiln doctor --project ../my-game --target web
target/debug/kiln verify --project ../my-game --mode iteration \
  --output ../my-game/.engine/evidence/iteration-01
target/debug/kiln verify --project ../my-game --target web \
  --output ../my-game/.engine/evidence/web-01
```

- `engine verify` runs native gameplay before building Wasm so failures return early, checks native/Wasm save parity and bounded [batch UI observations](docs/ui.md#batch-authored-observations), and supports `--resume OLD/report.json --output NEW` for interrupted runs ([verification guide](docs/game-verification.md)).
- `engine verify --target macos` verifies native macOS packages including GPU presentation and pause/save/relaunch/resume.
- `engine verify-package` inspects exported web (`--target web`), Android, and Windows/macOS/Linux desktop/Steam packages for hygiene, alignment, SHA-256 payload integrity, permissions, and manifest checks.

### Export a standalone player

Export to a fresh output directory (never overwrites an existing package):

```sh
target/debug/kiln export --project . \
  --scene examples/physics.scene.json --web web --output dist
```

- **Web**: Ships a standalone player, reachable scenes, referenced assets, payload hashes, `manifest.size_summary`, and optional `CREDITS.md` (no Studio or project APIs). Add `--shell ship` for the shipping shell ([web shipping](docs/web-shipping.md)).
- **Desktop & mobile**: Use flags from [the runtime table](#choose-a-runtime) with a stable `--app-id com.example.game`. Build desktop packages on the matching OS. See [desktop exports](docs/desktop-exports.md) (WebView or [native Rust](docs/native-player.md)), [Steamworks packaging](docs/steamworks.md), [Android](docs/mobile-exports.md), and [iOS](docs/ios-exports.md).
- **Measure exports & release budgets**: Run `python scripts/check-perf-smoke.py` for the engine release regression gate, or measure a web export with `node scripts/performance-player.mjs --export dist --name my-game --backend webgpu --output test-results/my-game-webgpu.json` (plus `--backend webgl`). See [performance evidence](docs/performance.md) and [composition scaling](docs/composition-scaling.md).

## Extend the engine in Rust

[`MotionPlugin`](crates/engine_core/examples/support/motion.rs) is a minimal complete extension with a typed component, resource, logical action, and ordered systems participating in validation, inspection, state hashes, and checkpoints:

```sh
cargo run -p engine_core --example motion_plugin --locked
node crates/engine_core/examples/verify_motion.mjs
```

Read [AGENTS.md](AGENTS.md) and the relevant [code-map row](docs/code-map.md#where-to-make-a-change) before editing. Keep generic engine behavior in engine crates, gameplay in game crates, transport-independent authoring in `Project`, and authoritative simulation in Rust.

Run focused crate checks first; broad workspace verification commands:

```sh
cargo fmt --all -- --check
cargo test --workspace --lib --bins --tests --locked -j2
cargo test --workspace --doc --locked -j2
cargo check --workspace --examples --locked -j2
cargo clippy --workspace --all-targets --locked -j2 -- -D warnings
python scripts/check-architecture.py
python scripts/check-docs.py
npm ci && npm run format:check && npm run test:host
```

Runtime changes require matching native/Wasm builds and conformance helpers; renderer changes require shader/Wasm checks and real browser checks on both backends; desktop/mobile changes require execution on the target OS ([scripts guide](scripts/README.md), [storage policy](docs/build-storage.md)). `main` is the integration branch—start engine work on a short-lived branch from up-to-date `main`.

## Structure and current scope

| Location | Responsibility |
| --- | --- |
| `crates/engine_assets`, `engine_model` | Bounded asset decoding (`engine_assets::parallel`), authored scenes, schemas, validation, and unified `engine_model::parallel` pool |
| `crates/engine_core`, `engine_features` | ECS/plugin kernel, `StagePlan` DAG analysis, lifecycle, saves, `SpatialHash2d`, animation, UI, audio, particles, and navigation |
| `crates/engine_physics`, `engine_physics2d` | Optional 3D and XY Rapier plugins, parallel batch queries/crowd/nav, and complete solver checkpoints |
| `crates/engine_runtime`, `engine_cli` | Application/session composition, TCP co-op & room-code relay, project/agent CLI/MCP/HTTP, `scene-diff`, export, and `verify-package` |
| `crates/engine_platform`, `engine_platform_host` | Platform service channel contracts, commit barrier driver, mock life, and zero-SDK-dep Steamworks desktop adapter |
| `crates/engine_render`, `engine_web` | Read-only shared `wgpu` renderer (parallel sprites/skinning/mips) and Wasm runtime/presentation adapter |
| `crates/engine_desktop` | Native desktop (`wgpu`, DX12/Metal, `--hot-reload`, co-op, parallel UI raster) and WebView hosts, plus shared mobile host core |
| `crates/engine_android`, `engine_ios` | Android activity and iOS main-thread entry points for the shared mobile host |
| `crates/game_arena`, `examples/` | Bundled compatibility game and independent reference projects |
| `web/` | Studio and standalone browser player source (`web/pkg/` is generated) |
| `docs/`, `scripts/` | Domain contracts, recorded evidence, `check-docs.py`, `check-architecture.py`, and `check-perf-smoke.py` |

Generated `target/`, `web/pkg/`, `.engine/`, exports, and `test-results/` are ignored—always edit source and rebuild. Use the [code map](docs/code-map.md) to jump straight to any subsystem's owning module, contract, and tests.
