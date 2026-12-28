# Performance Architecture & Verified Benchmarks

Kiln is engineered in safe, dependency-disciplined Rust (`#![forbid(unsafe_code)]` across all simulation, render, asset, and runtime crates, with production `unsafe` limited to the `engine_parallel` pool and the OS/FFI code in `engine_desktop`, `engine_ios_scene`, `engine_cli` and, through a macro on Android only, `engine_android`, and zero external threadpool or networking crates) around **data-oriented layouts**, **zero-alloc scratch reuse**, and **deterministic multithreading** that compiles identically to native CPUs and `wasm32`.

For benchmark methodology and flagship-game results recorded with their commit, machine and command, see [Flagship full-stack performance benchmarks](../guides/performance-benchmarks.md).

---

## Verified Release Benchmarks (8-core x86_64)

The table below was recorded on an 8-core x86_64 machine. The CPU model, OS and commit were not recorded with it, so it cannot be reproduced exactly.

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

---

## Performance Architecture Highlights

- **Unified deterministic multithreading (`engine_parallel`, re-exported via `engine_model::parallel` & `engine_assets::parallel`)**: One zero-dependency cache-line-padded (`#[repr(align(64))]`) persistent worker pool with lockless non-panic completion powers 8 engine crates (`engine_assets`, `engine_model`, `engine_core`, `engine_render`, `engine_physics`, `engine_physics2d`, `engine_features`, `engine_desktop`) with automatic `wasm32` fallback and 100% bit-exact parity.
- **Live parallel ECS waves (`StagePlan`)**: Conflict-free read-only and disjoint-write systems run concurrently across CPU cores using precomputed wave schedules and pooled command/write buffers while committing writes, commands, and events in strict deterministic order.
- **Zero-alloc steady-state hot paths**:
  - *ECS, hashing & validation*: O(1) `FastMap` entity lookup, contiguous L1-resident dirty scan, single-copy in-place dirty-row presentation, zero-alloc `query_into`/`ids_into`, pooled `WorldValidationScratch`, scratch-reusing `canonical_hash` (`-99.98%` alloc bytes), zero-alloc `asset_references` & trail validation, and bit-exact IEEE-754 integer `BigNum` math (`exp10`/`checked_div`/`checked_add`).
  - *Spatial, physics & navigation*: Cached flat AABB BVH broadphase (`100×+` faster 2D/3D spatial queries), stack-allocated 3D `QueryShape` & incremental `CharacterQueryCache`, zero-alloc 2D perception rays, bounded physics 2D/3D `reconcile`/`publish` scratch reuse, pooled character motion & shared Nav2D memo, and zero-alloc 2D/3D A*/funnel, avoidance & parallel crowd steering.
  - *Scripting, animation, UI & audio*: Live-validated zero-alloc Script VM (`ScriptComponent`) with in-place `WorldScriptHost` mutations, `SpriteAnimationState`, indexed contiguous-slice animation blending & parallel skinning, pooled stack-framed UI layout with vectorized masked-scanline rasterization, and zero-alloc multi-emitter particle & audio mixer runtime scratch (`ParticleRuntimeScratch`, `AudioMixerRuntimeScratch`).
  - *Rendering & culling*: Fused single-pass parallel `SpriteBatches2d` interpolation, bounded GPU staging (`reserve_bounded`) & tail mip coalescing, and hoisted `FrustumPlanes` + ortho `ViewClip` culling across 3D meshes, shadows, 2D sprites, decals, trails & particles (with `Inside` batch skips and pooled world AABBs).
- **Lean, modular `opt-level = 3` builds**: Native exports default to `opt-level = 3`, thin LTO, single codegen unit, and stripped debuginfo (`kiln new --template game|3d-action|2d-horde|2d-tactics` & `kiln export --backend native`). Disable unused physics solvers in `engine.toml` (`physics2d = false` / `physics3d = false`) and strip unused decoders via Cargo features — `./scripts/build-web.sh --2d-webgpu` cuts `engine_web.wasm` by **`-37.0%`** raw (`29.49 → 18.58 MiB`) and **`-36.2%`** gzipped (`8.09 → 5.16 MiB`).
- **Low-latency native desktop playback**: Automatic discrete GPU selection (`PowerPreference::HighPerformance`), 1-frame `Mailbox`/`Immediate` swapchain pacing with zero-sleep adaptive polling, 128-frame voice-outer block audio mixer & zero-alloc in-place Freeverb DSP, vectorized convex-mask scanline UI rasterization + bounded LRU glyph alpha-coverage cache (`<= 2 MiB`), full-width contiguous single-pass dirty-rect UI uploads, span-stamped zero-alloc F3 telemetry HUD (P50/P95/P99 & 1% low FPS), and parallel startup asset decoding.

---

## Automated Perf & Agent-Ergonomics Gates

- **Release perf smoke gate**: `python3 scripts/verify/check-perf-smoke.py --check-all-showcases --check-script-vm --check-canonical-hash --check-agent-ergonomics` gates core simulation, Script VM, canonical hashing, 2D/3D showcases, and zero-compile agent payload budgets.
- **Zero-compile profile audits & auto-fix**: `kiln doctor --perf-only`, guarded `kiln perf-fix`, MCP `kiln_perf_audit`, and Kiln Studio's live Perf/Health popover (`POST /api/perf-fix`) audit and patch release profiles without compiling.
- **Export measurement**: `node scripts/performance-player.mjs --export dist --name my-game --backend webgpu --output test-results/my-game-webgpu.json` (plus `--backend webgl`). See [`docs/guides/performance-api.md`](../guides/performance-api.md) for in-project native profiling.
