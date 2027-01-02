# Kiln Architecture

Kiln is a deterministic, safe-Rust 2D & 3D game engine built around a single authoring and verification loop:
**`discover → inspect → see → guarded-edit → verify → playtest → why → ship`**.

Every transport — CLI (`kiln`), MCP (`kiln mcp`), HTTP (`kiln serve`), and browser **Kiln Studio** — delegates to one shared Rust `Project` service and live component registry. Gameplay runs in fixed 60 Hz CPU ticks. The simulation contract requires the same scene, seed and inputs to yield bit-identical state across worker counts and platforms.

[Cross-platform replay CI](docs/guides/testing-and-ci.md#cross-platform-determinism-replays) compares eight fixed runs with one committed set of `Engine::state_hash()` values at ticks 0, 12 and 24. The selected jobs cover native Linux x86-64 and ARM64, Windows x86-64, macOS ARM64 and Wasm under Node. Results establish agreement for those samples on the jobs that ran. Browser engines, physical phones and presentation output remain outside that evidence.

Machine-readable crate dependency policy lives in [`docs/architecture.json`](docs/architecture.json) and is enforced offline in CI by `python3 scripts/check-architecture.py`.

---

## Data Flow

```mermaid
flowchart LR
    A["engine.toml + Scene JSON<br/>(Authored Source)"] --> B["engine_model + engine_assets<br/>(Schemas, Validation, Parallel Decode)"]
    B --> C["engine_core (EngineWorld)<br/>Fixed 60 Hz · Parallel ECS Waves"]
    C --> D["Domain Plugins<br/>(features, script, physics 2D/3D, ui, audio, anim)"]
    D --> C
    C --> E["Read-Only Presentation Snapshot<br/>(Dirty-Row & Interpolated Buffers)"]
    E --> F["engine_render (wgpu)<br/>DX12 · Metal · Vulkan · WebGPU · WebGL2"]
    E --> G["Headless & Verification<br/>kiln feedback · see · playtest · why"]
    F --> I["Native frame + HUD<br/>kiln loop · visual checks and review"]
    F --> H["Hosts<br/>engine_desktop · engine_web · engine_android · engine_ios"]
```

```text
engine.toml + scenes/*.scene.json
        │
        ▼
  engine_model / engine_assets   (bounded decoding, canonical schema & hashing)
        │
        ▼
  engine_core::EngineWorld       (fixed 60 Hz ticks, StagePlan parallel ECS waves,
        │                         exact checkpoints & causal provenance recording)
        ├──► Domain plugins      (engine_features, engine_script, engine_ui, engine_audio,
        │                         engine_animation, engine_physics, engine_physics2d, engine_platform)
        │
        ▼  read-only boundary (presentation never mutates simulation)
  Presentation State             (dirty-row transforms, sprite batches, UI layout, audio cues)
        ├──► engine_render       (shared wgpu renderer: 2D/3D PBR, sky, shadows, SSAO, post-FX)
        │       └──► Hosts       (engine_desktop, engine_web, engine_android, engine_ios)
        └──► engine_cli          (kiln CLI, Core/All MCP stdio, Studio HTTP API, export, verify)
```

---

## Workspace Crates by Layer (24 Crates)

Every workspace crate has an explicit architectural role in [`docs/architecture.json`](docs/architecture.json). Dependencies flow strictly downward; forbidden cross-layer edges fail `scripts/check-architecture.py`.

### 1. Foundation (`role: foundation`)
| Crate | Ownership |
| --- | --- |
| `crates/engine_parallel` | Zero-dependency cache-line-padded persistent worker pool (`wasm32` sequential fallback; the **only** simulation-adjacent crate allowed `unsafe`). |
| `crates/engine_numeric` | Deterministic IEEE-754 `BigNum` arithmetic and cross-platform `libm` numeric primitives. |
| `crates/engine_model` | Scene data model, UUID entity graph, canonical JSON/SHA-256 hashing, `ComponentRegistry`, presentation snapshots, and re-exported `parallel` pool. |
| `crates/engine_assets` | Bounded, parallel asset decoding (GLB/glTF, PNG, audio, fonts, sprite atlases) with strict size/dimension caps. |

### 2. Kernel (`role: kernel`)
| Crate | Ownership |
| --- | --- |
| `crates/engine_core` | ECS/plugin kernel (`Engine`, `EngineWorld`), `StagePlan` conflict-free parallel ECS wave scheduler, entity lifecycle/pools/reservations, bit-exact checkpoints, validation policies, and opt-in single-tick causal provenance (`step_causal`). |

### 3. Domain (`role: domain`)
| Crate | Ownership |
| --- | --- |
| `crates/engine_ui` | Responsive authored UI layout engine, typed widgets, focus/modal routing, drag-and-drop, text shaping, and theme styling. |
| `crates/engine_audio` | Deterministic audio cue mixer, adaptive music routing, occlusion, and zero-alloc DSP (filters, Freeverb reverb, Hermite pitch resampling). |
| `crates/engine_animation` | Skeletal animation state machines, blend graphs, pose modifiers, morph targets, two-bone IK, retargeting, and root motion. |
| `crates/engine_script` | Fuel-bounded deterministic `engine.script@1` scripting VM and hot-reloadable `RulesPlugin` (with per-entity causal attribution). |
| `crates/engine_features` | High-level gameplay primitives: cameras, behaviors, spatial hashes/overlaps, 2D/3D navigation & crowd steering, perception, particles, trails, tweens, sequences, tiles, and prefabs. |
| `crates/engine_physics` | Optional 3D Rapier physics plugin, cached flat AABB BVH broadphase queries, joints, characters, and bit-exact solver checkpoints. |
| `crates/engine_physics2d` | Optional XY 2D Rapier physics plugin, platforms, top-down/platformer character motors, joints, and checkpoints. |
| `crates/engine_platform` | Platform service channel contracts (saves, consent, analytics, cloud progress, achievements) and deterministic commit barriers. |

### 4. Presentation (`role: presentation`)
| Crate | Ownership |
| --- | --- |
| `crates/engine_render` | Read-only shared `wgpu` 2D/3D renderer (PBR/toon/unlit materials, procedural sky, 2-cascade + local shadow atlas, bilateral SSAO, 2D lighting, 65k sprite batches, `naga`-validated custom WGSL shaders, and automatic software adapter fallback). |

### 5. Composition (`role: composition`)
| Crate | Ownership |
| --- | --- |
| `crates/engine_runtime` | Application/session composition (`Simulation`), `builder_for_scene` zero-compile plugin/input auto-wiring, frame pacer, and reusable game recipes (`controllable-character`, `interaction`, `game-flow`). |

### 6. Hosts (`role: host`)
| Crate | Ownership |
| --- | --- |
| `crates/engine_platform_host` | Host-side platform adapters, deterministic mock platform life, crash-safe journals, and zero-SDK-dep Steamworks boundary. |
| `crates/engine_desktop` | Native desktop `wgpu` player (DX12/Metal/Vulkan, `--hot-reload`, co-op, parallel UI raster, offscreen capture, structured `screen_report`), WebView host, and shared mobile host core. |
| `crates/engine_web` | Wasm (`wasm32-unknown-unknown`) browser runtime, WebGPU/WebGL2 presentation host, and `ENGF` v1 WebSocket bridge powering `web/`. |
| `crates/engine_android` | Android `NativeActivity` / JNI entry point over the shared mobile host core (`hosts/native-android`). |
| `crates/engine_ios` | iOS Metal main-thread C ABI entry point over the shared mobile host core (`hosts/abi`). |
| `crates/engine_ios_scene` | iOS scene packaging/fixture entry point for Simulator and device verification. |

### 7. Authoring & Compatibility (`role: authoring`, `compatibility`, `game`)
| Crate | Ownership |
| --- | --- |
| `crates/engine_cli` | Unified `kiln` CLI (`engine` alias), Core/All MCP stdio server, Studio HTTP service, zero-compile `runtime = "scripted"` runner, `see`, `playtest`, `why`, `set`, `health`, `scene-diff`, `image-diff`, `script-check`, guarded transactions, packaging, and target verification. |
| `crates/engine_legacy` | Isolated legacy sample/compatibility schemas (`arena-schema` disabled by default). |
| `crates/game_arena` | Bundled compatibility game kept strictly out of production game graphs (enforced by `scripts/check-arena-isolation.py`). |

---

## Determinism & Safety Invariants

Every PR is gated by automated offline policy checks in CI:

| Invariant | Policy & Enforcement |
| --- | --- |
| **Bit-exact cross-platform math** | Simulation crates use `libm` and `glam` (`scalar-math` + `libm`). The offline guard `python3 scripts/check-determinism-math.py` checks for platform-dependent transcendental calls such as `f32::sin` and `f32::cos`. |
| **Deterministic parallelism** | Multi-core passes use `engine_parallel` with chunked deterministic reduction and registration-order commits. Parity tests check simulation hashes across worker counts. The replay matrix separately checks sampled state across targets. |
| **Strict `#![forbid(unsafe_code)]`** | Every simulation, model, asset, physics, render, and runtime crate forbids `unsafe`. Only 5 explicitly allowlisted OS/FFI/pool crates (`engine_parallel`, `engine_desktop`, `engine_ios_scene`, `engine_cli`, and `engine_android` only for its C ABI macro) may use audited `unsafe`. Enforced by `python3 scripts/check-unsafe-policy.py`. |
| **Layer & arena isolation** | Crate dependency directions are verified against [`docs/architecture.json`](docs/architecture.json) (`scripts/check-architecture.py`), and `game_arena` is kept out of production dependency graphs (`scripts/check-arena-isolation.py`). |
| **Vendored physics patches** | `crates/vendor/` holds minimal audited patches on Rapier/Parry/tiny_http and an unmodified copy of `mold-runtime` (excluded from workspace; see [`crates/vendor/README.md`](crates/vendor/README.md)). |
| **Read-only presentation** | `engine_render` and host players only read snapshots/presentation state; graphics settings, frame pacing, and GPU backends never alter simulation ticks or saves. |

---

## Where to Look First

| Task | Start Here |
| --- | --- |
| Understand project mission & non-negotiables | [`CONSTITUTION.md`](CONSTITUTION.md) · [`AGENTS.md`](AGENTS.md) |
| Design and verify a gameplay rule | [Article IX](CONSTITUTION.md#article-ix--verifiable-gameplay-and-continuous-correctness) · [Checked system access](docs/architecture/system-access.md) · [Scenario inputs](docs/guides/scenario-inputs.md) |
| Build or edit a game (zero-compile or Rust) | [`README.md`](README.md) · [`docs/guides/agent-quickstart.md`](docs/guides/agent-quickstart.md) |
| Verify a player-facing change | [Article X](CONSTITUTION.md#article-x--verify-what-players-see) · [Visual verification](docs/guides/visual-verification.md) · `crates/engine_cli/src/verification/gameplay/visual/` |
| Add or inspect a CLI command / MCP tool | `crates/engine_cli/src/{lib.rs, entry.rs, mcp.rs, self_teach.rs}` |
| Work on ECS scheduling, checkpoints, or `kiln why` | `crates/engine_core/src/` · [`docs/architecture/system-access.md`](docs/architecture/system-access.md) |
| Work on `engine.script@1` or `runtime = "scripted"` | `crates/engine_script/src/script_vm/` · `crates/engine_cli/src/scripted_runtime.rs` · [`docs/reference/scripting.md`](docs/reference/scripting.md) |
| Work on 2D/3D rendering or `kiln see` | `crates/engine_render/src/` · `crates/engine_desktop/src/screen_report.rs` · [`docs/architecture/render-capabilities.md`](docs/architecture/render-capabilities.md) |
| Work on Studio UI or browser player | `web/` · `crates/engine_web/src/` · [`web/AGENTS.md`](web/AGENTS.md) |
| Look up any subsystem contract or benchmark | [`docs/README.md`](docs/README.md) · [`docs/reference/benchmarks.md`](docs/reference/benchmarks.md) |
