# Kiln

**A deterministic, safe-Rust 2D & 3D game engine where AI coding agents and human developers work side-by-side—and ship fast, standalone games.**

> *(Primary CLI binary: `kiln`, with canonical `kiln_*` MCP tools. The legacy `engine` binary and `engine_*` MCP tool names remain supported as backwards-compatible aliases alongside stable `engine.toml` and `engine.*@1` schema identifiers.)*

**Jump to:** [What We're Doing & Why](#what-were-doing--why) · [Constitution](CONSTITUTION.md) · [Build Your First Game in 5 Minutes](#build-your-first-game-in-5-minutes) · [Why Kiln is Fast](#why-kiln-is-fast-rust--performance) · [Why Kiln is AI-Friendly](#why-kiln-is-ai-friendly) · [Quick Start](#quick-start) · [Choose a Runtime](#choose-a-runtime) · [Reference Games](#play-and-debug-the-reference-games) · [Capabilities](#capabilities) · [Verify & Export](#verify-and-export)

---

## What We're Doing & Why

Most game engines were built around **opaque GUI editors** and **frame-rate-dependent simulation loops**. That creates two painful problems:

- **AI coding agents struggle to build and test games reliably**—they have to guess undocumented file formats, fight brittle diffs, and debug flaky playtests where every run behaves slightly differently.
- **Human developers pay a constant tax**—slow manual testing, "worked on desktop, broke on web" physics drift, and bloated editor/runtime stacks.

**Kiln flips the architecture around one core loop: `discover → inspect → guarded-edit → verify → ship`.**

1. **Deterministic, pure Rust simulation** — All gameplay runs in fixed CPU ticks that produce **bit-for-bit identical** results across multi-core native desktop and single-threaded browser Wasm. The same inputs always yield the exact same `state_hash()`—so headless tests run at 100× real-time without a GPU, bugs replay tick-for-tick, graphics settings never affect gameplay, and multithreading can be verified mathematically.
2. **Agent-first tools, human-equal Studio** — CLI (`kiln`), MCP (`kiln mcp`), HTTP (`kiln serve`), and browser **Kiln Studio** all run on the **exact same Rust `Project` service and schema registry**. Agents inspect projects, validate scenes/scripts/assets without compiling, make revision-guarded edits, and diff screenshots—while humans open the exact same project in Studio to tweak art, lighting, and game feel.
3. **Fast, lean, standalone games** — Written in safe Rust (`#![forbid(unsafe_code)]` across all simulation, asset, model, physics, rendering, and runtime crates, with `unsafe` quarantined to the single audited `engine_parallel` worker pool and OS/FFI boundaries) with zero-alloc hot paths, deterministic multithreading, and shared `wgpu` rendering (Windows DX12, macOS Metal, Linux Vulkan, WebGPU/WebGL2). Game logic lives in standalone Rust crates, and exported games ship completely standalone with **zero Studio, CLI, server, or AI runtime dependencies**.
4. **Clear, opinionated boundaries** — Kiln is **not** an LLM-at-runtime black box, a photorealistic AAA monolith, a GUI-only editor, or a bloated crate aggregator. Read our full mission, 8 non-negotiable articles, and decision rubric in **[CONSTITUTION.md](CONSTITUTION.md)**.

---

## Why Kiln is Fast (Rust & Performance)

Kiln is engineered in safe, dependency-disciplined Rust (`#![forbid(unsafe_code)]` on all simulation/render/asset/runtime crates, `unsafe` quarantined to the single audited `engine_parallel` pool and OS/FFI shims, zero external threadpool or networking crates) around **data-oriented layouts**, **zero-alloc scratch reuse**, and **deterministic multithreading** that compiles identically to native CPUs and `wasm32`:

- **Unified deterministic multithreading (`engine_parallel`, re-exported via `engine_model::parallel` & `engine_assets::parallel`)**: One zero-dependency cache-line-padded (`#[repr(align(64))]`) persistent worker pool with lockless non-panic completion powers 8 engine crates (`engine_assets`, `engine_model`, `engine_core`, `engine_render`, `engine_physics`, `engine_physics2d`, `engine_features`, `engine_desktop`) with automatic `wasm32` fallback and 100% bit-exact parity.
- **Live parallel ECS waves (`StagePlan`)**: Conflict-free read-only and disjoint-write systems run concurrently across CPU cores using precomputed wave schedules and pooled command/write buffers while committing writes, commands, and events in strict deterministic order.
- **Zero-alloc steady-state hot paths**:
  - *ECS, hashing & validation*: O(1) `FastMap` entity lookup, contiguous L1-resident dirty scan, single-copy in-place dirty-row presentation, zero-alloc `query_into`/`ids_into`, pooled `WorldValidationScratch`, scratch-reusing `canonical_hash` (`-99.98%` alloc bytes), zero-alloc `asset_references` & trail validation, and bit-exact IEEE-754 integer `BigNum` math (`exp10`/`checked_div`/`checked_add`).
  - *Spatial, physics & navigation*: Cached flat AABB BVH broadphase (`100×+` faster 2D/3D spatial queries), stack-allocated 3D `QueryShape` & incremental `CharacterQueryCache`, zero-alloc 2D perception rays, bounded physics 2D/3D `reconcile`/`publish` scratch reuse, pooled character motion & shared Nav2D memo, and zero-alloc 2D/3D A*/funnel, avoidance & parallel crowd steering.
  - *Scripting, animation, UI & audio*: Live-validated zero-alloc Script VM (`ScriptComponent`) with in-place `WorldScriptHost` mutations, `SpriteAnimationState`, indexed contiguous-slice animation blending & parallel skinning, pooled stack-framed UI layout with vectorized masked-scanline rasterization, and zero-alloc multi-emitter particle & audio mixer runtime scratch (`ParticleRuntimeScratch`, `AudioMixerRuntimeScratch`).
  - *Rendering & culling*: Fused single-pass parallel `SpriteBatches2d` interpolation, bounded GPU staging (`reserve_bounded`) & tail mip coalescing, and hoisted `FrustumPlanes` + ortho `ViewClip` culling across 3D meshes, shadows, 2D sprites, decals, trails & particles (with `Inside` batch skips and pooled world AABBs).
- **Lean, modular `opt-level = 3` builds**: Native exports default to `opt-level = 3`, thin LTO, single codegen unit, and stripped debuginfo (`kiln new --template game|3d-action|2d-horde|2d-tactics` & `kiln export --backend native`). Disable unused physics solvers in `engine.toml` (`physics2d = false` / `physics3d = false`) and strip unused decoders via Cargo features—`./scripts/build-web.sh --2d-webgpu` cuts `engine_web.wasm` by **`-37.0%`** raw (`29.49 → 18.58 MiB`) and **`-36.2%`** gzipped (`8.09 → 5.16 MiB`).
- **Low-latency native desktop playback**: Automatic discrete GPU selection (`PowerPreference::HighPerformance`), 1-frame `Mailbox`/`Immediate` swapchain pacing with zero-sleep adaptive polling, 128-frame voice-outer block audio mixer & zero-alloc in-place Freeverb DSP, vectorized convex-mask scanline UI rasterization + bounded LRU glyph alpha-coverage cache (`<= 2 MiB`), full-width contiguous single-pass dirty-rect UI uploads, span-stamped zero-alloc F3 telemetry HUD (P50/P95/P99 & 1% low FPS), and parallel startup asset decoding.
- **Automated release perf & agent-ergonomics gates**: `python scripts/verify/check-perf-smoke.py --check-all-showcases --check-script-vm --check-canonical-hash --check-agent-ergonomics` gates core simulation, Script VM, canonical hashing, 2D/3D showcases, and zero-compile agent payload budgets (`scripts/verify/check-agent-ergonomics.py`); `kiln doctor --perf-only`, guarded `kiln perf-fix`, MCP `kiln_perf_audit`, and Kiln Studio's live Perf/Health popover (`POST /api/perf-fix`, Scene Tree, Budget & Asset Audit) audit and auto-fix release profiles without compiling (all 5 reference games score `0` advisories).

### Verified Release Benchmarks (8-core x86_64)

| Workload | Measured Time / Impact | Notes |
| --- | --- | --- |
| **1,000-entity simulation tick** | **`0.079 ms`** (`79 µs`) · **`0.112 ms`** hierarchy | `runtime.1000.complete_tick_ms` (`6.3×` headroom) & `1000_hierarchy` (`22.3×` headroom) |
| **65,000 `SpriteBatches2d`** | **`0.60 ms` tick** · **`0.46 ms` interp** | Fused single-pass parallel interpolation (`3.2×` faster) & `0.11 ms` validation |
| **4,000 moving entity sprites** | **`0.10 ms` core / `0.30 ms` runtime** presentation | `0.37 ms` core / `1.86 ms` full-runtime `periodic_300` dirty-row tick |
| **Deterministic `BigNum` math** | **`43.6 ns`** `pow_f64` · **`9.3 ns`** `checked_div` | `8.4×` faster `pow_f64` (`10.3×` headroom) · `5.3 ns` `checked_mul` |
| **2,048-body 3D raycast / 128-overlap** | **`0.4 µs`** ray · **`0.098 ms`** 128-overlap | Cached flat AABB BVH + stack `QueryShape` (`4–5×` faster overlaps) |
| **64 scripted entities (2,000-entity world)** | **`0.53 ms` engine tick** · **`51.9 µs` eval** | Live-validated `ScriptComponent`, flat stack, O(1) AST cache & in-place host (`7–8×` faster tick) |
| **64-actor 2D physics + nav composition** | **`1.69 ms` tick** · **`4.72 ms` restore** | `1.8×` faster tick & `2.5×` faster restore (`composition_scaling_bench`) |
| **Deterministic `canonical_hash`** | **`-99.98%`** allocation bytes | Scratch-reusing canonical hashing |
| **Lean 2D WebGPU `.wasm`** | **`18.58 MiB`** raw · **`5.16 MiB`** gzip | `-37.0%` raw via `./scripts/build-web.sh --2d-webgpu` |

See [docs/performance.md](docs/performance.md) for full methodology, wave-by-wave engineering details, and hardware traces.

---

## Why Kiln is AI-Friendly

Kiln turns game development into a structured, verifiable loop where coding agents never have to guess formats, dump giant files into context, or wait on manual GUI playtests:

| Agent Pain Point | How Kiln Solves It |
| --- | --- |
| **Tool & schema drift** | CLI (`kiln`), MCP (`kiln mcp`), HTTP (`kiln serve`), and Kiln Studio share one Rust `Project` service and live schema registry—queryable without compiling via `kiln schema` / MCP `kiln_component_schema`. |
| **Context-window bloat** | Compact, zero-compile views (`kiln context`, `kiln scene-tree`, `kiln find`, `kiln see`, `kiln budget`, `kiln asset-audit`, `kiln scene-diff --compact`) and a default 18-tool Core MCP surface (`<12 KiB`; `--all-tools` for all 70+ tools) return only the slice needed. |
| **Fragile edits & merge conflicts** | Every entity has a stable UUID; use `kiln set` / MCP `kiln_set` for one-step guarded field edits, or preflight batches via `kiln apply --dry-run` / atomic `kiln transact` with optimistic-concurrency guards, idempotent retry IDs, and gated [change plans](docs/changes.md). |
| **Cryptic validation errors** | Single-pass validation reports all missing required fields, unknown field typos (`did_you_mean`), and type/range errors together with a copy-paste-ready `working_example` in one roundtrip. |
| **Slow GUI-only feedback** | Run zero-compile `runtime = "scripted"` games (`kiln new --scripted`), 5-pillar `kiln health`, visual inspection (`kiln see`), parallel deterministic bot playtests (`kiln playtest`), retroactive causal debugging (`kiln why`), headless scenarios (`kiln feedback`), and screenshot diffs (`kiln image-diff`). |
| **Flaky non-deterministic tests** | Bit-exact fixed-tick simulation and exact `state_hash()` checkpoint replay guarantee identical results across native and Wasm. |

### Start an agent task

| What are you working on? | Start here |
| --- | --- |
| An existing game | [Find its entry scene, build status and declared scenarios](docs/agent-quickstart.md#find-the-right-application), then [make a guarded edit](docs/agent-quickstart.md#discover-edit-check). |
| A new game | [Create an independent project](#create-an-independent-game) and run its first native scenario. |
| Playing or editing by hand | [Launch a standalone player](#play-without-the-editor) or [open Kiln Studio](#run-the-bundled-studio). |
| A gameplay or visual regression | [Run one scenario](#fast-feedback), diff scenes with `kiln scene-diff`, diff screenshots with `kiln image-diff`, then [verify the target](#verify-and-export). |
| Authoring deterministic scripts | Validate syntax, events, and fuel limits with `kiln script-check` ([scripting guide](docs/scripting.md)). |
| Choosing game systems | [Find a primitive](#choose-a-runtime-primitive), check [implementation status](docs/implementation-status.md), and [select plugins](docs/feature-bundles.md). |
| Modifying Kiln itself | Read the [Project Constitution](CONSTITUTION.md) and [AGENTS.md](AGENTS.md), find owners in the [code map](docs/code-map.md#where-to-make-a-change), and follow [architecture](docs/architecture.md). |
| Performance & budgets | [Collect a profile](docs/performance-api.md), run `python scripts/verify/check-perf-smoke.py`, and compare with [published measurements](docs/performance.md). |

---

## Build Your First Game in 5 Minutes

New to Kiln? You only need Rust (`rustup`) and a platform C/C++ linker to scaffold, edit, hot-reload, and test your first native game—no Node, Python, or Wasm required to start:

1. **Build the `kiln` CLI once:**
   ```sh
   git clone https://github.com/alexmeckes/kiln.git
   cd kiln
   cargo build -p engine_cli --locked -j2
   ```
2. **Scaffold a starter game** (portable relative SDK paths by default when created next to `kiln`, or pass `--sdk-path` / `--sdk-git`):
   ```sh
   target/debug/kiln new ../my-game --template 3d-action
   ```
3. **Play natively with live hot-reload** (Windows DX12, macOS Metal, Linux Vulkan):
   ```sh
   target/debug/kiln play --project ../my-game --hot-reload
   ```
4. **Tweak your live scene without touching raw JSON** (in another terminal, then press **F6** in the game window to reload atomically):
   ```sh
   target/debug/kiln find --project ../my-game --compact
   target/debug/kiln set --project ../my-game --entity "Signal Beacon" --component engine.transform3d@1 --pointer /translation/1 --value 2.0 --compact
   ```
5. **Check health & run your first deterministic gameplay test:**
   ```sh
   target/debug/kiln health --project ../my-game --compact
   target/debug/kiln feedback --project ../my-game --request ../my-game/tests/advance.scenario.json
   ```
6. **Add gameplay logic in Rust:** open `../my-game/game/src/lib.rs` to add components, input actions, and fixed-tick systems, or open the visual editor with `target/debug/kiln dev --project ../my-game --port 4180` once Wasm is built below.

---

## Quick Start

Prerequisites: [Rust via rustup](https://rustup.rs/) (toolchain and `wasm32-unknown-unknown` pinned in `rust-toolchain.toml`), a platform C/C++ linker (MSVC Build Tools on Windows; Xcode Command Line Tools on macOS), plus Node 22+, Python 3.9+, and at least 12 GiB of free disk space when running full browser/export verification.

### Build Kiln

```sh
git clone https://github.com/alexmeckes/kiln.git
cd kiln
cargo build -p engine_cli --locked -j2
```

### Create an independent game

Create a standalone project in a fresh directory outside this checkout (uses portable relative SDK paths automatically when adjacent to the checkout, or pass `--sdk-path PATH` / `--sdk-git URL`). Native scenario feedback requires only the Rust toolchain:

```sh
target/debug/kiln new ../my-game --template 3d-action   # or: game | 2d-horde | 2d-tactics
target/debug/kiln feedback --project ../my-game --request ../my-game/tests/advance.scenario.json
```

Play natively right away (Windows DX12, macOS Metal, Linux Vulkan) with live `F6` hot-reload:

```sh
target/debug/kiln play --project ../my-game --hot-reload
```

For browser Kiln Studio and native/Wasm save parity, build Wasm once (`wasm-bindgen-cli` is installed automatically by `./scripts/build-web.sh` or via `cargo install`):

```sh
cargo install wasm-bindgen-cli --version 0.2.129 --locked --root .tools
target/debug/kiln build --project ../my-game --profile dev
target/debug/kiln test --project ../my-game --compact
target/debug/kiln dev --project ../my-game --port 4180
```

- `engine.toml` configures the entry scene, SDK (`engine_path` or `engine_git`), game crate (`game/src/lib.rs`), and optional `[build]` flags (`jobs = 2`, `physics2d = false`, `physics3d = false`; see [build settings](docs/build-identities.md#stable-project-build-settings)).
- `kiln dev` watches Rust code and reloads Studio on green builds while preserving the last-good runtime on compile errors; `kiln build --profile dev --native-only` skips Wasm during native iteration; `kiln doctor --project ../my-game` checks prerequisites without compiling.
- Exact checkpoints bind to compatible simulation builds; use game-owned [progress migrations](docs/progress-saves.md) across updates and the shared [pause/resume/save flow](docs/player-controls.md). Keep one warm Cargo cache per project ([build storage](docs/build-storage.md)).

### Connect an AI agent via MCP or CLI

Launch Kiln's stdio MCP server with absolute paths (the 18-tool Core MCP surface `<12 KiB` and canonical `kiln_*` tool names are active by default; pass `--all-tools` to list all 70+ compact tools or `--full-schemas` for full schemas; every `kiln_*` and legacy `engine_*` tool remains directly callable):

```sh
/absolute/kiln/target/debug/kiln mcp \
  --project /absolute/my-game \
  --web /absolute/kiln/web
```

Or drive the exact same workflow from the CLI:

```sh
target/debug/kiln context --project examples/sky-citadel --compact
target/debug/kiln --compact project --project . --summary
target/debug/kiln inspect examples/physics.scene.json --summary
target/debug/kiln set --project ../my-game --entity "Signal Beacon" --component engine.transform3d@1 --pointer /translation/0 --value 2.0 --dry-run --compact
target/debug/kiln scenario --project . --request examples/physics.scenario.json
target/debug/kiln scene-diff --from examples/physics.scene.json --to modified.scene.json --compact
target/debug/kiln script-check --scene examples/sky-citadel/scenes/citadel.scene.json --dry-run-ticks 60 --compact
target/debug/kiln new ../my-scripted-game --scripted
target/debug/kiln see --project examples/scripted-arcade --tick 30 --software --compact
target/debug/kiln playtest --project examples/scripted-arcade --runs 8 --max-ticks 120 --policy compare --compact
target/debug/kiln why --project examples/scripted-arcade --scenario tests/playthrough.scenario.json --pointer /resources/engine.script_state@1/globals/score --compact
target/debug/kiln feedback --project examples/scripted-arcade --request examples/scripted-arcade/tests/playthrough.scenario.json
```

For local top-down games, discover `kind:"recipe"` and use `kiln character` to compose guarded edits from reusable engine systems:

| Recipe | Wiring supplied |
| --- | --- |
| [Controllable character](docs/controllable-character.md) | Input, swept motor, sprite clips, camera, respawn HUD, and pause controls |
| [Interaction](docs/interaction-recipe.md) | Explicit targets, typed completion actions, and prompt/progress UI |
| [Objectives and game flow](docs/objective-game-flow.md) | Objective counters/prerequisites, result HUD, and saved run restart |

---

## Run the bundled Studio

```sh
./scripts/build-web.sh
target/debug/kiln serve --project . --port 4180 --web web
```

`./scripts/build-web.sh` installs pinned `wasm-bindgen` into `.tools/` and generates `web/pkg` (flags: `--dev`, `--2d`, `--2d-webgpu`). For browser verification harnesses, install pinned npm tools and Playwright Chromium:

```sh
npm ci
npx playwright install chromium
```

Open [http://127.0.0.1:4180](http://127.0.0.1:4180) to inspect/edit scenes, jump across scenes with `Ctrl+K` Quick-Search (`GET /api/find`), author prefabs, tune 3D sky/atmosphere/post-FX presets, run live `POST /api/script-check` dry-runs, and scrub animation timelines. Play runs an isolated runtime; Stop restores the authored scene.

- Right-drag orbits, middle-drag pans, scroll zooms, **F** frames selection, **W** enables the translation gizmo (**Shift** snaps).
- `?backend=webgl` or `?backend=webgpu` selects a GPU backend; `?play=1&scene=examples/physics.scene.json` hides Studio chrome.
- After changing runtime Rust source, rebuild both the native CLI and Wasm, then restart `kiln serve`.

---

## Play without the editor

Launch any game directly in the native Rust/`wgpu` player (Windows DX12, macOS Metal, Linux Vulkan) without Studio or Wasm compilation:

```sh
target/debug/kiln play --project ../my-game
target/debug/kiln play --project . --scene examples/physics.scene.json
```

Controls: **Escape** pauses/resumes, **F3** toggles the diagnostics/co-op/hot-reload HUD, **F5** saves, **F9** loads paused.

- **Profiles, pacing & saves**: `--profile release` (default, `opt-level = 3` + thin LTO) matches `kiln export` optimization and save identity; `--profile dev` reuses the warm dev cache with a `<release default>.dev` app ID. Tune swapchain pacing with `--present-mode auto|fifo|mailbox|immediate` (`auto` prefers low-latency `Mailbox` → `Fifo`) and launch with `--fps-overlay` to open the sub-rect F3 telemetry HUD. Use `--app-id com.example.mygame` for stable saves across directory moves, or `--data-dir PATH` for isolated test saves ([native player bounds](docs/native-player.md#desktop-performance-and-frame-pacing)).
- **Live scene hot-reload (dev)**: Pass `--hot-reload` to watch the authored scene and press **F6** (or auto-watch) to validate and swap edits atomically, rolling back cleanly on validation failure while reporting status on the `F3` HUD ([desktop hot-reload](docs/desktop-exports.md#live-scene-hot-reload-development)). Incompatible with `--target web`, `--coop-join`, and `--offscreen`.
- **Native TCP/UDP/WebSocket multiplayer, rollback & relays**: Host an authoritative session with `kiln network-serve --native-bind 0.0.0.0:7777` (TCP), `--udp-bind 0.0.0.0:7778` (MTU-safe UDP), `--ws-bind 0.0.0.0:7779` (zero-dep RFC 6455 WebSocket `ENGF` v1 for browser/native clients), or `--relay <IP:PORT> --room <CODE>` (NAT room-code relay). Join natively with `--coop-join <IP:PORT>`, `--udp-join <IP:PORT>`, or `--udp-relay <IP:PORT> --room <CODE> --rollback-window 8` (deterministic `RollbackSession`, live `F3` telemetry, offline-save guards). See [multiplayer](docs/multiplayer.md).
- **Standalone browser player** (also works on Linux):

```sh
target/debug/kiln play --project ../my-game --target web --profile dev --no-open --port 0
```

Web play serves an immutable in-memory player without Studio or editing APIs, prints a structured `play_ready` URL on stderr with `--no-open`, and scopes IndexedDB saves to origin/port.

---

## Fast feedback

Run native scenarios directly without building Wasm:

```sh
PROJECT="$PWD/examples/workshop-game"
target/debug/kiln test-suite --project "$PROJECT"
target/debug/kiln feedback --project "$PROJECT" --request "$PROJECT/tests/launch.scenario.json"
```

- Check `result.passed` and `result.failure_summary` (or failed entries in `result.scenario.assertions[]`).
- Pass `--batch` for a [named batch request](docs/native-feedback.md#check-a-batch-with-one-build) sharing one build, `--capture-ui DIR` / `--captures CAPTURES.json` for [native screenshots](docs/native-feedback-capture.md), or `native-authoring` to wire newly compiled contracts before Wasm ([native authoring](docs/native-authoring.md)).
- Run the full declared native suite with `kiln test --project ../my-game --compact` (or `--rust-target NAME` for one Rust test target), then `kiln verify --mode iteration` for native/Wasm save parity.
- For targeted inspection: `kiln simulate --paths ... --no-checkpoint`, `kiln debug` `operation:"read"`, live Wasm `component_json`/`resource_json`, and `state_hash()` replay comparisons ([quickstart check table](docs/agent-quickstart.md#choose-the-smallest-useful-check), [debugger](docs/debugger.md), [playtest recording](docs/playtest-recording.md), [batch capture](docs/batch-capture.md)).

---

## Choose a runtime

Every target runs the same Rust game factory (`game::application`). Device bounds and acceptance are host-specific:

| Runtime | Export selection | Device scope |
| --- | --- | --- |
| **Browser** | Default web export (`--shell ship` for release player) | WebGPU / WebGL2, browser input/UI/audio, IndexedDB saves, optional `platform.toml` consent/analytics |
| **Desktop WebView** | `--target windows` or `--target macos` | Standalone browser player inside an OS window with native save storage |
| **Native desktop** | `--target windows`, `--target macos`, or `--target linux`, plus `--backend native` | Rust/`wgpu` (DX12 / Metal / Vulkan), keyboard/mouse/controllers, native UI/widgets/shaping, streaming & DSP audio, native saves, terrain/tile paging, TCP/UDP co-op & `--hot-reload` |
| **Android APK / AAB** | `--target android --backend native` (`--package aab` for Gradle) | arm64/Vulkan, touch controls, suspension saves, native UI/audio; [scope and evidence](docs/mobile-exports.md) |
| **iOS native app** | `--target ios --backend native` (optional `--ios-platform device`) | arm64/Metal, touch controls, suspension saves; ad-hoc Simulator or unsigned device app; [scope and evidence](docs/ios-exports.md) |

> **Scope note**: Web and native desktop (Windows DX12 & macOS Metal) have the strongest recorded end-to-end verification. Subsystem fixtures do not certify complete-game balance, long-session stability, or physical-phone shipping—check [implementation status](docs/implementation-status.md#recent-integration-and-design-status) before committing to an API or export target.

Native desktop supports typed widgets, shared image/theme styling, authored-font shaping, [controller input](docs/controller-input.md), [segmented streaming audio](docs/audio.md#native-desktop-streaming), and [native audio DSP](docs/audio.md#native-desktop-dsp) (filters, compressor, shared occlusion, deterministic stereo Freeverb/Schroeder reverb, 6-wall acoustic rooms, and 4-point Hermite pitch/speed resampling). Touch and imported impulse-response audio files remain unsupported on native desktop ([native device contract](docs/native-player.md#runtime-and-devices)). Acceptance records: [native macOS closeout](docs/evidence/native-verification-closeout.json), [mobile evidence](docs/evidence/mobile-acceptance.json), and [iOS evidence](docs/evidence/ios-acceptance.json).

---

## Play and debug the reference games

Examples exercise reusable engine systems while keeping all gameplay policy in their own crates:

| Project | Dimension | What it exercises |
| --- | --- | --- |
| [**Prism Dash**](examples/scripted-arcade/README.md) | 3D | **Zero-compile scripted arcade game** (`runtime = "scripted"`, zero `.rs`, zero `Cargo.toml`): dash-and-collect gameplay, patrolling hazards, dynamic spark spawns, HUD, and instant `kiln feedback` / `kiln see` / `kiln playtest` / `kiln why` loops |
| [**Neon Swarm**](examples/neon-swarm/README.md) | 2D | Playable 2D arcade horde-survival showcase: controllable pilot with `pulse_nova` (Space), `dash` (Shift), `CameraShake2d` impact shake, shields, wave escalation & HUD over a 2,048-unit `SpriteBatches2d` swarm, parallel `SpatialHash2d` batches, live 4-wide parallel ECS wave, custom WGSL sprite shaders, and Freeverb/pitch SFX |
| [**Sky Citadel**](examples/sky-citadel/README.md) | 3D | Playable 3D action vertical slice & atmosphere showcase: controllable Sky Runner with dash/shields & `CameraShake3d` impact shake, 3 attunable clearcoat/rim Crystal Spires (`0/3 → 3/3`), patrolling Sentinel Drone hazard & HUD, cinema `AgX` + built-in `cinematic_warm` LUT preset, sky-matched `hemisphere_ambient` GI & Kaplanyan/Toksvig `specular_aa`, soft-knee HDR bloom, CAS-lite sharpening, 8-bit IGN debanding, drifting FBM sky clouds, 2-cascade 9-tap PCF shadows, bilateral SSAO, height fog with `sun_scatter`, and live `engine.script@1` beacon/sentinel scripts with `set_emissive` glow |
| [**Kinetic Workshop**](examples/workshop-game/README.md) | 3D | Physics sandbox, imported assets, [timed ability](docs/timed-ability-trial.md), [interactive UI composition](docs/interactive-ui.md) with saved modal animation |
| [**Lumen Tactics**](examples/tactics-game/README.md) | 2D | Grid movement/combat, enemy turns, and a three-mission campaign |
| [**Signal Run**](examples/action-game/README.md) | 3D | Third-person movement/combat, animated characters, hub travel, and progression |
| [**Engine Lab**](examples/engine-lab/README.md) | 2D / 3D | Focused physics, terrain, animation, root-motion, IK, and rendering test courses |

```sh
target/debug/kiln build --project examples/tactics-game --profile dev
target/debug/kiln test --project examples/tactics-game --compact
target/debug/kiln dev --project examples/tactics-game --port 4180
```

Character workflows: [character preparation](docs/characters.md), [rig mapping](docs/rig-mapping.md), [retargeting](docs/retargeting.md), [IK](docs/ik.md), and [root-motion capsule bridge](docs/character-root-motion.md).

---

## Capabilities

A game's registered plugins determine which contracts are active; discover the selected application before editing ([implementation status](docs/implementation-status.md)).

| Area | What it provides | Docs |
| --- | --- | --- |
| **Entities & scheduling** | Stable lifetimes, pooled spawning, hierarchy, atomic batches, typed queries, time domains, reservations, live parallel ECS waves (`add_parallel_system`, `add_parallel_write_system`, `StagePlan`) | [Lifecycle](docs/entity-lifecycle.md) · [Pools](docs/entity-pools.md) · [Atomic batches](docs/atomic-commands.md) · [Queries](docs/typed-queries.md) · [Jobs](docs/runtime-jobs.md) |
| **Scripting & behavior** | Fuel-bounded deterministic `ScriptPlugin` (`engine.script@1` VM v13: camera feel `trigger_camera_shake`, visual/HUD/ray builtins `set_color`/`set_emissive`/`set_sprite_tint`/`set_ui_text`/`ray_hits_sphere`/`ray_hits_aabb_2d`, geometry & hit-tests `angle_diff`/`point_in_rect`/`point_in_circle`/`circles_overlap`/`aabb_overlap_2d`/`closest_point_on_segment_2d`, component queries `count_entities_with_component`/`find_nearest_with_component`, vector motion `lerp_vec2`/`lerp_vec3`/`move_toward_vec2`/`move_toward_vec3`, hierarchy & cross-entity reads `get_parent`/`get_children_count`/`has_component`/`get_entity_rotation`/`get_entity_scale`/`is_active`, label lookup, pursuit, tick cooldowns, transforms, `look_at`, radius/nearest queries, easing `ease_in`/`ease_out`/`ease_in_out`, `damp`/`remap`/`inverse_lerp`/`lerp_angle`/`ping_pong`/`fract`, `sign`/`wrap`/`move_toward_angle`, reflection/vector/input math, audio cues, SplitMix64 `rand_int`/`rand_range`, `kiln script-check --all-scenes` & Studio `POST /api/script-check`), hot-reloadable `RulesPlugin`, state machines, behavior trees, parallel sight/hearing perception | [Scripting](docs/scripting.md) · [Behaviors](docs/behaviors.md) · [Perception](docs/perception.md) |
| **Physics, spatial & nav** | Optional 2D/3D Rapier solvers, cached flat AABB BVH parallel batch queries, characters, joints, deterministic zero-alloc & parallel-batch `SpatialHash2d` & `SpatialHash3d` (`query_radius_into`/`query_aabb_into`), 2D/3D routing, parallel crowd steering & A*/funnel rebuilds | [2D](docs/physics2d.md) · [3D](docs/physics3d-geometry.md) · [Overlaps](docs/spatial-overlaps.md) · [3D nav](docs/navigation.md#choose-a-navigation-layer) · [2D nav](docs/navigation2d.md) |
| **3D rendering** | PBR (with dielectric clearcoat `clearcoat`/`clearcoat_roughness`, Charlie fabric sheen `sheen`/`sheen_roughness`, Fresnel rim lighting `rim`, deterministic animated UV scrolling `material.uv_scroll`, sky-matched hemisphere ambient GI `environment.hemisphere_ambient`, opt-in ground contact shadows `environment.contact_shadow`, and Kaplanyan/Toksvig geometric specular AA `environment.specular_aa`)/unlit/toon materials, 8× anisotropic 3D filtering, AgX/ACES/Reinhard/None tone mapping + built-in procedural 16³ color-grading LUT presets (`post.lut_preset`: `cinematic_warm`, `cool_noir`, `vibrant_arcade`, `golden_hour`, `crisp_daylight`) + quadratic soft-knee HDR bloom (`post.bloom.knee`), single-pass 5-tap CAS-lite sharpening (`post.sharpen`), 8-bit IGN triangular-PDF debanding (`post.dither`) & Studio controls, procedural 3D sky dome (`environment.sky`) with sun-scatter halo, FBM procedural clouds (`cloud_coverage`/`cloud_density`/`cloud_speed`), cloud-occluded procedural starfield (`star_intensity`), Studio presets (`Starlit Night`, etc.) & synced analytic IBL specular, deterministic 3D camera shake (`engine.camera_shake3d@1`), front-to-back opaque Early-Z sorting, zero-alloc `GroupListPool` & transparent 3D sort/mesh-particle scratch reuse, main-camera, 3D decal/trail/particle & 2-cascade 9-tap soft PCF directional frustum culling with smooth 3D box edge fade, per-face frustum-culled & scissor-isolated 12-face local spot/point shadow atlas with per-light bias, packed-depth 5-tap joint depth+normal bilateral SSAO, height fog with foreground `start_distance` & sun-aligned aerial in-scattering (`environment.fog.sun_scatter`), LOD, render textures | [Renderer](docs/render-capabilities.md) · [Cameras](docs/camera-composition.md) · [Toon](docs/toon-materials.md) · [Resolution](docs/render-resolution.md) |
| **2D rendering & shaders** | 65k `SpriteBatches2d` with viewport frustum culling (`sprite_culled_quads`), tilemaps, skeletal sprites, parallel multi-rig/IK/root-motion animation, 32-light 2D spot/point lighting with analytical soft-shadow penumbra, normal/specular/emissive maps, HDR bloom, game-feel post FX (vignette, chromatic aberration, grain, CRT), custom `naga`-validated WGSL `Surface`/`Post`/`Sprite` shaders + 11-helper stdlib prelude | [Sprites](docs/sprites.md) · [Tilesets](docs/tilesets.md) · [Characters](docs/characters.md) · [Blending](docs/animation-blending.md) · [Tweens](docs/runtime-tweens.md) |
| **UI, effects & audio** | Responsive layout, styled widgets, optional text shaping, parallel native UI raster, controllers, input contexts, CPU/GPU particles, trails, decals, streaming audio, native DSP (filters, compressor, stereo Freeverb, 6-wall rooms, Hermite pitch/speed) | [UI](docs/ui.md) · [Input](docs/input-contexts.md) · [Controllers](docs/controller-input.md) · [Effects](docs/effects-expansion.md) · [GPU particles](docs/gpu-particles.md) · [Audio](docs/audio.md) |
| **Multiplayer & saves** | Bit-exact checkpoints, durable progress migrations, cloud saves, unified `NetTransport` (pure-`std::net` TCP, MTU-safe UDP, RFC 6455 WebSocket `--ws-bind` + browser `ENGF` v1 bridge), NAT room-code relays, deterministic `RollbackSession`, zero-SDK-dep Steamworks boundary | [Multiplayer](docs/multiplayer.md) · [Checkpoints](docs/build-identities.md) · [Progress](docs/progress-saves.md) · [Cloud](docs/cloud-progress.md) · [Steamworks](docs/steamworks.md) |
| **Assets, worlds & tooling** | Guarded imports, 5-pillar zero-compile `kiln health`, `kiln validate-scenes`, `kiln perf-fix`, `kiln schema`, `kiln budget`, `kiln scene-tree`, & `kiln asset-audit` (missing refs, orphans & byte breakdown), prefabs, additive scenes, terrain/tile paging, deterministic `BigNum` & modifiers, `find`, `scene-diff`, `image-diff`, `script-check`, scenarios, replay, target verification | [Assets](docs/asset-pipeline.md) · [Prefabs](docs/prefab-composition.md) · [Worlds](docs/worlds.md) · [Big numbers](docs/big-numbers.md) · [Quickstart](docs/agent-quickstart.md) |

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

**Key architectural boundaries**: Engine-internal data-parallel passes and conflict-free read-only/disjoint-write ECS waves run deterministically on `engine_model::parallel` with bit-exact sequential/`wasm32` parity and strict registration-order commits; conflicting mutating systems and authored behavior regions run serially in declared order. No dynamic binary plugin loading, arbitrary checkpoint migration, or automatic anatomical inference ([current boundaries](docs/implementation-status.md#current-boundaries)).

---

## Verify and export

Run static checks before compiling, iterate quickly with `--mode iteration`, and run full target verification before shipping:

```sh
target/debug/kiln doctor --project ../my-game --target web
target/debug/kiln verify --project ../my-game --mode iteration \
  --output ../my-game/.engine/evidence/iteration-01
target/debug/kiln verify --project ../my-game --target web \
  --output ../my-game/.engine/evidence/web-01
```

- `kiln verify` runs native gameplay before building Wasm so failures return early, checks native/Wasm save parity and bounded [batch UI observations](docs/ui.md#batch-authored-observations), and supports `--resume OLD/report.json --output NEW` ([verification guide](docs/game-verification.md)).
- `kiln verify --target macos` verifies native macOS packages including GPU presentation and pause/save/relaunch/resume.
- `kiln verify-package` inspects exported web (`--target web`), Android, and Windows/macOS/Linux desktop/Steam packages for hygiene, alignment, SHA-256 payload integrity, permissions, and manifest checks.

### Export a standalone player

Export to a fresh output directory (never overwrites an existing package):

```sh
target/debug/kiln export --project . \
  --scene examples/physics.scene.json --web web --output dist
```

- **Web**: Ships a standalone player, reachable scenes, referenced assets, payload hashes, `manifest.size_summary`, and optional `CREDITS.md` (no Studio or project APIs). Add `--shell ship` for the release shipping shell ([web shipping](docs/web-shipping.md)).
- **Desktop & mobile**: Use flags from [the runtime table](#choose-a-runtime) with a stable `--app-id com.example.game`. Build desktop packages on the matching OS. See [desktop exports](docs/desktop-exports.md), [Steamworks packaging](docs/steamworks.md), [Android](docs/mobile-exports.md), and [iOS](docs/ios-exports.md).
- **Measure exports & release budgets**: Run `python scripts/verify/check-perf-smoke.py --check-neon-swarm --check-sky-citadel` for the engine release regression gate, or measure a web export with `node scripts/performance-player.mjs --export dist --name my-game --backend webgpu --output test-results/my-game-webgpu.json` (plus `--backend webgl`). See [performance evidence](docs/performance.md) and [composition scaling](docs/composition-scaling.md).

---

## Extend the engine in Rust

[`MotionPlugin`](crates/engine_core/examples/support/motion.rs) is a minimal complete extension with a typed component, resource, logical action, and ordered systems participating in validation, inspection, state hashes, and checkpoints:

```sh
cargo run -p engine_core --example motion_plugin --locked
node crates/engine_core/examples/verify_motion.mjs
```

Read [AGENTS.md](AGENTS.md) and the relevant [code-map row](docs/code-map.md#where-to-make-a-change) before editing. Keep generic engine behavior in engine crates, gameplay in game crates, transport-independent authoring in `Project`, and authoritative simulation in Rust.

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

---

## Structure and current scope

| Location | Responsibility |
| --- | --- |
| `crates/engine_assets`, `engine_model` | Bounded asset decoding (`engine_assets::parallel`), authored scenes, schemas, validation, and unified `engine_model::parallel` pool |
| `crates/engine_core`, `engine_features` | ECS/plugin kernel, `StagePlan` DAG analysis, lifecycle, saves, `ScriptPlugin` VM, `SpatialHash2d`, animation, UI, audio, particles, and navigation |
| `crates/engine_physics`, `engine_physics2d` | Optional 3D and XY Rapier plugins, cached BVH parallel batch queries/crowd/nav, and complete solver checkpoints |
| `crates/engine_runtime`, `engine_cli` | Application/session composition, TCP/UDP/WebSocket (`ENGF` v1) co-op & relays, project/agent CLI/MCP/HTTP, `scene-diff`, `script-check`, `image-diff`, export, and `verify-package` |
| `crates/engine_platform`, `engine_platform_host` | Platform service channel contracts, commit barrier driver, mock life, and zero-SDK-dep Steamworks desktop adapter |
| `crates/engine_render`, `engine_web` | Read-only shared `wgpu` renderer (sky dome, 2-cascade + local shadow atlas, SSAO, 2D lighting, custom WGSL) and Wasm runtime/presentation + `ENGF` v1 net bridge |
| `crates/engine_desktop` | Native desktop (`wgpu`, DX12/Metal/Vulkan, `--hot-reload`, co-op, parallel UI raster) and WebView hosts, plus shared mobile host core |
| `crates/engine_android`, `engine_ios` | Android activity and iOS main-thread entry points for the shared mobile host |
| `crates/game_arena`, `examples/` | Bundled compatibility game and independent reference projects (`neon-swarm`, `sky-citadel`, `workshop-game`, `tactics-game`, `action-game`, `engine-lab`) |
| `web/` | Kiln Studio and standalone browser player source (`web/pkg/` is generated) |
| `docs/`, `scripts/` | Domain contracts, recorded evidence, `check-docs.py`, `check-architecture.py`, and `check-perf-smoke.py` |

Generated `target/`, `web/pkg/`, `.engine/`, exports, and `test-results/` are ignored—always edit source and rebuild. Use the [code map](docs/code-map.md) to jump straight to any subsystem's owning module, contract, and tests.
