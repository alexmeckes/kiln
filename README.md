# Kiln

**A deterministic, safe-Rust 2D & 3D game engine where AI coding agents and human developers work side-by-side—and ship fast, standalone games.**

> *(Primary CLI binary: `kiln`, with canonical `kiln_*` MCP tools. The legacy `engine` binary and `engine_*` MCP aliases remain supported alongside stable `engine.toml` and `engine.*@1` schema identifiers.)*

**Jump to:** [What Kiln Is](#what-kiln-is) · [5-Minute Quickstart](#5-minute-zero-compile-quickstart) · [Core Agent & Human Loop](#core-agent--human-loop) · [Play & Studio](#play-without-the-editor) · [Collaborative Authoring](#collaborative-authoring-2-humans--2-agents) · [Reference Games](#reference-games) · [Capabilities](#capabilities) · [Architecture](ARCHITECTURE.md) · [Benchmarks](docs/reference/benchmarks.md) · [Docs Index](docs/README.md) · [Constitution](CONSTITUTION.md)

---

## What Kiln Is

Most game engines force a choice between opaque GUI editors and frame-rate-dependent runtimes—slowing humans down and making AI agents guess formats or fight flaky playtests.

**Kiln centers everything on one verifiable loop: `discover → inspect → see → guarded-edit → verify → playtest → why → ship`.**

1. **Deterministic, pure-Rust simulation** — Gameplay runs in fixed 60 Hz CPU ticks with **bit-for-bit identical** results across multi-core native desktop and single-threaded browser Wasm (`libm` math + `engine_parallel` deterministic waves). Headless tests run at 100× real-time with no GPU, and every bug replays tick-for-tick via `state_hash()`.
2. **Zero-compile iteration OR full Rust power** — Start with a 4-file `runtime = "scripted"` project (`kiln new --scripted`, zero `Cargo.toml`) for sub-second feedback, or graduate to an independent Rust game crate with custom ECS components, systems, and native/Wasm parity.
3. **One shared service for Agents & Humans** — CLI (`kiln`), MCP (`kiln mcp`, default 18-tool Core surface `<12 KiB`, `--all-tools` for 70+ tools), HTTP (`kiln serve`), and browser **Kiln Studio** share one Rust `Project` service and live schema registry. Single-pass validation reports all missing/unknown/invalid fields together with a copy-paste `working_example`.
4. **Fast, safe, standalone exports** — `#![forbid(unsafe_code)]` across all simulation, asset, model, physics, render, and runtime crates (`unsafe` quarantined to the single audited `engine_parallel` pool and OS/FFI boundaries). Exported games run standalone on Windows DX12, macOS Metal, Linux Vulkan, WebGPU/WebGL2, Android, and iOS with **zero Studio, CLI, or AI runtime dependencies** (`0.079 ms` per 1,000-entity tick; see [Benchmarks](docs/reference/benchmarks.md)).

---

## 5-Minute Zero-Compile Quickstart

Build the `kiln` CLI once (requires only [Rust via rustup](https://rustup.rs/) and a platform C/C++ linker):

```sh
git clone https://github.com/alexmeckes/kiln.git
cd kiln
cargo build -p engine_cli --locked -j2
```

Scaffold a **zero-compile scripted game** (`runtime = "scripted"`, zero `.rs`, zero `Cargo.toml`) and verify it in milliseconds:

```sh
target/debug/kiln new ../my-scripted-game --scripted
target/debug/kiln health --project ../my-scripted-game --compact
target/debug/kiln see --project examples/scripted-arcade --tick 30 --software --compact
target/debug/kiln feedback --project examples/scripted-arcade --request tests/playthrough.scenario.json --compact
```

### Create an independent game

Need custom Rust ECS systems, components, or third-party Rust crates? Scaffold a standalone Rust project (`game`, `3d-action`, `2d-horde`, or `2d-tactics`):

```sh
target/debug/kiln new ../my-game --template 3d-action
target/debug/kiln find --project ../my-game --compact
target/debug/kiln set --project ../my-game --entity "Signal Beacon" --component engine.transform3d@1 --pointer /translation/1 --value 2.0 --compact
target/debug/kiln health --project ../my-game --compact
```

Play natively with live `F6` scene hot-reload or run native scenario tests (no Wasm or Node required):

```sh
target/debug/kiln play --project ../my-game --hot-reload
target/debug/kiln feedback --project ../my-game --request ../my-game/tests/advance.scenario.json
```

For browser Kiln Studio and native/Wasm parity, install pinned `wasm-bindgen-cli` once and build the dev pair:

```sh
cargo install wasm-bindgen-cli --version 0.2.129 --locked --root .tools
target/debug/kiln build --project ../my-game --profile dev
target/debug/kiln test --project ../my-game --compact
target/debug/kiln dev --project ../my-game --port 4180
```

See [build settings](docs/architecture/build-identities.md#stable-project-build-settings), [build storage](docs/guides/build-storage.md), and [progress saves](docs/architecture/progress-saves.md).

---

## Core Agent & Human Loop

Launch Kiln's stdio MCP server (exposes the 18-tool Core MCP surface `<12 KiB` by default; pass `--all-tools` to list all 70+ compact tools or `--full-schemas` for full schemas; every `kiln_*` and legacy `engine_*` tool remains directly callable):

```sh
/absolute/kiln/target/debug/kiln mcp \
  --project /absolute/my-game \
  --web /absolute/kiln/web
```

Or run the exact same self-teaching workflow from the CLI (`kiln --help` lists Core commands first; every command emits structured JSON and single-pass error recovery with a `working_example`):

```sh
target/debug/kiln context --project examples/sky-citadel --compact
target/debug/kiln --compact project --project . --summary
target/debug/kiln inspect examples/physics.scene.json --summary
target/debug/kiln set --project ../my-game --entity "Signal Beacon" --component engine.transform3d@1 --pointer /translation/0 --value 2.0 --dry-run --compact
target/debug/kiln scenario --project . --request examples/physics.scenario.json
target/debug/kiln scene-diff --from examples/physics.scene.json --to modified.scene.json --compact
target/debug/kiln script-check --scene examples/sky-citadel/scenes/citadel.scene.json --dry-run-ticks 60 --compact
target/debug/kiln playtest --project examples/scripted-arcade --runs 8 --max-ticks 120 --policy compare --compact
target/debug/kiln why --project examples/scripted-arcade --scenario tests/playthrough.scenario.json --pointer /resources/engine.script_state@1/globals/score --compact
```

| Core Tool (CLI / MCP) | What It Solves |
| --- | --- |
| `kiln context` / `kiln_project_context` | One-shot zero-compile project snapshot (manifest, scenes, bounded entities, perf readiness; MCP shorthand `kiln_context`). |
| `kiln health` / `kiln_project_health` | 5-pillar zero-compile gate (scene schemas, all-scenes scripts, assets, budgets & perf; MCP shorthand `kiln_health`). |
| `kiln see` / `kiln_see` | Structured 2D/3D framing report, HUD overlap warnings, `image_health` 4×4 grid & PNG capture (with automatic software `wgpu` fallback). |
| `kiln set` / `kiln_set` | Guarded single-field edit via automatic revision inspect + atomic `apply` (supports `--dry-run`). |
| `kiln playtest` / `kiln_playtest` | Compare bots and [record a selected run as a verified scenario](docs/guides/playtest-recording.md#from-a-bot-loss-to-a-regression). |
| `kiln why` / `kiln_why` | [Trace the last writer](docs/guides/playtest-recording.md#inspect-a-recording-in-studio) of a watched value at an input boundary, including pauses and checkpoint starts. |
| `kiln discover` / `kiln_discover` | On-demand lookup of all 70+ domain operations, components, and recipes ([agent quickstart](docs/guides/agent-quickstart.md)). |

---

## Play without the editor

Launch any game directly in the native Rust/`wgpu` player (DX12 / Metal / Vulkan) or standalone browser player—no Studio required:

```sh
target/debug/kiln play --project ../my-game --hot-reload
target/debug/kiln play --project . --scene examples/physics.scene.json
target/debug/kiln play --project ../my-game --target web --profile dev --no-open --port 0
```

Controls: **Escape** pause/resume · **F3** diagnostics/co-op/hot-reload HUD · **F4** cycle per-player co-op camera (`3P`/`1P`/`Scene`) · **F5** save · **F6** live scene hot-reload (`--hot-reload`) · **F9** load paused. See [native player](docs/guides/native-player.md), [desktop hot-reload](docs/guides/desktop-exports.md#live-scene-hot-reload-development), and [multiplayer](docs/architecture/multiplayer.md).

To open browser **Kiln Studio** on the same project (`Ctrl+K` quick-search, gizmos, sky/post-FX presets, live script dry-runs, animation scrubbing):

```sh
./scripts/build-web.sh
target/debug/kiln serve --project . --port 4180 --web web
```

---

## Collaborative Authoring (2 Humans + 2 Agents)

Co-develop a `runtime = "scripted"` game in near-realtime with a friend and both of your AI agents over LAN, Tailscale, or a **zero-port-forwarding internet room-code relay** (`kiln collab relay` or the one-command Cloudflare Workers Durable Object in [`deploy/collab-relay-worker/`](deploy/collab-relay-worker/README.md)). Non-overlapping scene edits auto-rebase cleanly on the host, soft entity claims keep agents from stepping on each other, and newly generated SHA-256 assets hot-swap live into solo or **synchronized native TCP co-op** (`--coop-join --hot-reload`) windows without restarting:

```sh
# 1-command Co-op Jam (host: collab hub + optional relay + live hot-reload co-op server + window)
target/debug/kiln collab jam --project examples/coop-arena --actor host --guests guest --allow-lan

# Friend joins with one command using the shared .engine/collab.ticket (per-peer co-op tickets auto-derived)
target/debug/kiln collab play --url http://<host-ip>:<hub-port> --coop-join <host-ip>:<coop-port> \
  --ticket-file collab.ticket --project ./mirror --actor guest

# Or run the individual collab & agent coordination commands (CLI or MCP `kiln_collab_*` tools):
target/debug/kiln collab status --project .
target/debug/kiln collab claim --project . --scene scenes/arena.scene.json --entities <id> --intent "tuning boss AI"
target/debug/kiln collab apply --project . --path scenes/arena.scene.json --request patch.json --summary "tune dash"
target/debug/kiln collab asset-job --project . --job-id crystal-1 --scene scenes/arena.scene.json \
  --entity <id> --component engine.mesh@1 --pointer /asset --kind mesh --label "Crystal Pillar" \
  --status ready --asset-file crystal.glb --auto-swap
```

See the full [Collaborative Authoring Guide](docs/guides/collaborative-authoring.md) for MCP setup, conflict resolution, placeholder-first async asset swaps, and the ticket/path-confinement security model.

---

## Reference Games

All example projects live under `examples/` and keep gameplay policy cleanly separated from engine crates:

| Project | Dim | Highlights |
| --- | --- | --- |
| [**Co-op Arena**](examples/coop-arena/README.md) | 3D | **2-player zero-compile scripted co-op starter** (`runtime = "scripted"`): dual `engine.network_owner@1` players (`host`/`guest`), moving center bridge, 6 crystal beacons, per-player cameras, and 1-command `kiln collab jam` / `play` live hot-reload. |
| [**Ember Vault**](examples/ember-vault/README.md) | 3D | **Zero-compile 3D scripted flagship** (`runtime = "scripted"`, zero `.rs` / `Cargo.toml`): obsidian vault relic-heist with dash i-frames, 3 hazard archetypes (Sentinel, Pulse Beacon, Stalker), combo scoring, 7 procedural WAV SFX cues + Freeverb mixer, AgX + SSAO + bloom, and standalone web/native export. |
| [**Prism Dash**](examples/scripted-arcade/README.md) | 3D | Compact zero-compile scripted arcade starter (`runtime = "scripted"`, zero `.rs` / `Cargo.toml`): dash-and-collect, patrolling hazards, spark spawns, HUD, instant `feedback`/`see`/`playtest`/`why`. |
| [**Neon Swarm**](examples/neon-swarm/README.md) | 2D | 2,048-unit `SpriteBatches2d` horde-survival showcase with `SpatialHash2d`, 4-wide parallel ECS waves, custom WGSL sprite shaders, camera shake & Freeverb SFX. |
| [**Sky Citadel**](examples/sky-citadel/README.md) | 3D | 3D action vertical slice: `AgX` + LUT presets, sky dome with clouds/stars, 2-cascade PCF shadows, bilateral SSAO, height fog, clearcoat/rim PBR & `engine.script@1` beacons. |
| [**Kinetic Workshop**](examples/workshop-game/README.md) | 3D | Physics sandbox, imported assets, timed Focus ability, and [interactive UI](docs/guides/interactive-ui.md) with saved modal state. |
| [**Lumen Tactics**](examples/tactics-game/README.md) | 2D | Grid movement/combat, enemy turns, and a three-mission campaign. |
| [**Signal Run**](examples/action-game/README.md) | 3D | Third-person movement/combat, animated characters, hub travel, and progression. |
| [**Engine Lab**](examples/engine-lab/README.md) | 2D/3D | Focused physics, terrain, animation, root-motion, IK, and rendering test courses. |

Run a reference game's test suite without compiling Wasm:

```sh
PROJECT="$PWD/examples/workshop-game"
target/debug/kiln test-suite --project "$PROJECT"
target/debug/kiln feedback --project "$PROJECT" --request "$PROJECT/tests/launch.scenario.json"
```

---

## Capabilities

| Area | Highlights | Docs |
| --- | --- | --- |
| **Entities & scheduling** | Stable lifetimes, pools, hierarchy, atomic batches, typed queries, time domains, reservations, conflict-free parallel ECS waves (`StagePlan`), causal provenance (`step_causal`). | [Architecture](ARCHITECTURE.md) · [Lifecycle](docs/architecture/entity-lifecycle.md) · [System Access](docs/architecture/system-access.md) |
| **Scripting & AI** | Fuel-bounded deterministic `engine.script@1` VM (`runtime = "scripted"` zero-compile mode, input/RNG/spawn/blackboard builtins), hot-reloadable `RulesPlugin`, state machines, behavior trees & perception. | [Scripting](docs/reference/scripting.md) · [Behaviors](docs/reference/behaviors.md) · [Perception](docs/reference/perception.md) |
| **Physics, spatial & nav** | Optional 2D/3D Rapier solvers, cached flat AABB BVH broadphase, `SpatialHash2d`/`3d`, characters, joints, 2D/3D routing & parallel crowd steering. | [2D Physics](docs/reference/physics2d.md) · [3D Physics](docs/reference/physics3d-geometry.md) · [Navigation](docs/reference/navigation.md) |
| **3D & 2D rendering** | Shared `wgpu` renderer: PBR (clearcoat/sheen/rim/specular AA), toon/unlit, AgX + LUT presets, bloom/CAS/dither, sky dome + clouds + stars, 2-cascade + local shadow atlas, SSAO, 65k `SpriteBatches2d`, 2D lighting, skeletal anim/IK & custom WGSL shaders. | [Capabilities](docs/architecture/render-capabilities.md) · [Sprites](docs/reference/sprites.md) · [Characters](docs/guides/characters.md) |
| **UI, effects & audio** | Responsive authored UI, styled widgets, font shaping, controllers, CPU/GPU particles, trails, decals, streaming audio & deterministic DSP (Freeverb, 6-wall rooms, Hermite pitch). | [UI](docs/reference/ui.md) · [Effects](docs/reference/effects-expansion.md) · [Audio](docs/reference/audio.md) |
| **Multiplayer & saves** | Bit-exact checkpoints, durable progress migrations, cloud saves, pure-Rust TCP/UDP/WebSocket (`ENGF` v1) co-op, NAT relays, `RollbackSession` & zero-SDK-dep Steamworks. | [Multiplayer](docs/architecture/multiplayer.md) · [Progress](docs/architecture/progress-saves.md) · [Steamworks](docs/guides/steamworks.md) |
| **Targets & verification** | Browser (WebGPU/WebGL2), native desktop (DX12/Metal/Vulkan), desktop WebView, Android APK/AAB, iOS native; `doctor`, `verify`, `verify-package` & `export`. | [Verification](docs/guides/game-verification.md) · [Desktop](docs/guides/desktop-exports.md) · [Web](docs/guides/web-shipping.md) · [Mobile](docs/guides/mobile-exports.md) |

> **Scope note:** Web and native desktop (Windows DX12 & macOS Metal) have the strongest recorded end-to-end verification. Check [ARCHITECTURE.md](ARCHITECTURE.md) and [`docs/README.md`](docs/README.md) before committing to an API or export target.

---

## Verify, Export & Contribute

Check prerequisites, run cross-runtime verification, or export a standalone player:

```sh
target/debug/kiln doctor --project ../my-game --target web
target/debug/kiln verify --project ../my-game --mode iteration --output ../my-game/.engine/evidence/iteration-01
target/debug/kiln export --project . --scene examples/physics.scene.json --web web --output dist
```

Inspect or trim project and shared SDK/OS build caches (active builds stay warm; older `.engine/builds/` are also pruned automatically after builds):

```sh
target/debug/kiln cache status --project . --compact
target/debug/kiln cache prune --project . --shared --max-gb 6 --dry-run --compact
```

### Contributing to Kiln

- Start with **[ARCHITECTURE.md](ARCHITECTURE.md)** (24-crate layer map & invariants), **[CONSTITUTION.md](CONSTITUTION.md)** (mission & non-negotiables), **[AGENTS.md](AGENTS.md)** (contributor rules), and **[docs/README.md](docs/README.md)** (full documentation index).
- Minimal Rust plugin example: [`MotionPlugin`](crates/engine_core/examples/support/motion.rs) (`cargo run -p engine_core --example motion_plugin --locked`).
- Standard verification gates ([scripts guide](scripts/README.md)):

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -j2 -- -D warnings
cargo test --workspace --lib --bins --tests --locked -j2
python3 scripts/check-architecture.py && python3 scripts/check-arena-isolation.py
python3 scripts/check-determinism-math.py && python3 scripts/check-unsafe-policy.py
python3 scripts/check-docs.py && python3 scripts/check-doc-examples.py --kiln target/debug/kiln
npm run format:check && npm run test:host
```
