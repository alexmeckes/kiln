# Flagship Full-Stack Performance Benchmarks

Kiln includes an offline, deterministic full-stack benchmark suite (`flagship_fullstack_bench`) that loads all seven flagship games directly from `examples/` through `engine_runtime` and `engine_core`—with zero third-party benchmark dependencies—to measure real scene cold load, active-input tick latency, exact heap allocations per tick, zero-copy presentation slices, incremental Merkle state hashing, in-memory rollback snapshots, and two-run deterministic reproducibility.

For single-project native profiling via `kiln profile`, see [Native profiling through project operations](performance-api.md). For micro-benchmark architecture and release profile notes, see [Performance Architecture & Verified Benchmarks](../reference/benchmarks.md) and [Release validation policy](../architecture/validation-policy.md).

---

## Quick Start

Run the full seven-game benchmark suite in `--release` with the Python wrapper (which builds the binary, formats a Markdown summary table, and checks absolute release budgets):

```sh
python3 scripts/dev/benchmark-flagship-games.py --check-budgets
```

To build and invoke the Rust binary directly (with lean offline build settings):

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 \
  cargo build --release -p engine_cli_sim --example flagship_fullstack_bench \
  --target-dir /tmp/kiln-bench --locked --offline

/tmp/kiln-bench/release/examples/flagship_fullstack_bench \
  --ticks 240 --warmup 30 --json /tmp/kiln-bench/flagship-report.json
```

### Common Options

- **Subset of games:** `--games ember-vault,scripted-arcade,action-game`
- **Custom tick count & warmup:** `--ticks 240 --warmup 30`
- **Validation policy:** `--validation auto` (default: `ValidationPolicy::for_build()`, which is `periodic:300` in `--release` and `full` in debug), `--validation full`, or `--validation periodic:300`
- **Save a baseline:** `python3 scripts/dev/benchmark-flagship-games.py --save-baseline baselines/flagship.json`
- **Detect regressions against a baseline:**
  ```sh
  python3 scripts/dev/benchmark-flagship-games.py \
    --baseline baselines/flagship.json \
    --max-regression-pct 15.0 \
    --check-budgets
  ```
  The direct Rust binary also supports `--compare <baseline.json> --max-regression-pct <F>` and exits non-zero when any tracked metric regresses beyond both the percentage threshold and its absolute noise floor.
- **Wrapper self-test (zero build, Python stdlib only):**
  ```sh
  python3 scripts/dev/benchmark-flagship-games.py --self-test
  ```

---

## Flagship Coverage & Modes

| Game | Scene | Mode | Subsystems Exercised |
| --- | --- | --- | --- |
| [`ember-vault`](../../examples/ember-vault/README.md) | `examples/ember-vault/scenes/main.scene.json` | `scripted` | 100% verbatim scripted gameplay (`ScriptPlugin`), activation, audio mixer, camera shake, follow camera, lighting, UI |
| [`scripted-arcade`](../../examples/scripted-arcade/README.md) | `examples/scripted-arcade/scenes/main.scene.json` | `scripted` | 100% verbatim scripted arcade gameplay (`ScriptPlugin`), dash/pickup/hazard loop, camera shake, UI |
| [`sky-citadel`](../../examples/sky-citadel/README.md) | `examples/sky-citadel/scenes/citadel.scene.json` | `scripted+scene` | Two live `engine.script@1` entities (Orbiting Sentinel Crystal & Citadel Spire Beacon), 3D lighting, camera shake, UI |
| [`action-game`](../../examples/action-game/README.md) | `examples/action-game/scenes/main.scene.json` | `engine_scene` | 111 entities, 26 engine component kinds: 3D Rapier physics, trimesh colliders, character controller/motor/motion, 3D navmesh + nav agents, hydrated 1.0 MiB Cesium Man skeletal rig & animation controller, particles, audio, UI |
| [`tactics-game`](../../examples/tactics-game/README.md) | `examples/tactics-game/scenes/main.scene.json` | `engine_scene` | 2D camera, grid map + occupants, tilemap, sprites + sprite animation, particles, audio mixer/source, UI layout |
| [`workshop-game`](../../examples/workshop-game/README.md) | `examples/workshop-game/scenes/main.scene.json` | `engine_scene` | 3D Rapier physics rigid bodies/colliders, animation, audio, full UI layout/control/focus scope/motion/style/text/theme, prefab instances |
| [`neon-swarm`](../../examples/neon-swarm/README.md) | `examples/neon-swarm/scenes/arena.scene.json` | `engine_scene` | 2D camera + camera shake, 2D lighting/environment/receivers, sprites, audio mixer, UI |

> **Note on compiled game scenes:** `ember-vault` and `scripted-arcade` run 100% verbatim with zero game-crate compilation. The five compiled Rust example games store small custom game-crate components alongside their `engine.*` components; `flagship_fullstack_bench` strips only those non-`engine.*` custom components (recording `stripped_custom_components` in JSON), hydrates external `.rig` clip assets from `examples/<game>/assets/`, and runs every engine subsystem natively with active inputs.

---

## Live Release Baselines (`main` `9bd8e317`)

Measured in `--release` on **Apple M5 Pro (18 cores, Darwin arm64)** with `warmup = 30`, `ticks = 240`, `engine_version = generic-kernel-v3`.

### Shipping Release Validation (`--validation auto` → `periodic:300`)

The release desktop and standalone browser players use `ValidationPolicy::for_build()` for both scenes and world sessions. Mobile supports scenes only. The results below measure native single scenes. For a campaign use [session profiling](performance-api.md) with `"validation":{"periodic":300}`, verify exact replay against the Full reference and inspect preparation and activation separately. Browser frame and simulation timings require standalone exports measured in Chromium with `scripts/performance-player.mjs`.

| Game | Mode | Entities (`pres_ref`) | Cold Load (ms) | Step P50 (ms) | Step P95 (ms) | Step Mean (ms) | Ticks/s | Allocs/tick | Bytes/tick | Fast Hash (µs) | Full Hash (µs) | Hash Speedup | Snapshot (µs) | Restore (µs) | Deterministic |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :---: |
| `ember-vault` | `scripted` | 50 (56) | 17.783 | 0.0247 | 0.1330 | 0.0486 | 20,576.1 | 381.25 | 46,881.0 | 35.92 | 52.00 | 1.45× | 17.79 | 35.88 | PASS |
| `scripted-arcade` | `scripted` | 14 (16) | 13.421 | 0.0133 | 0.0149 | 0.0141 | 71,037.2 | 207.75 | 21,263.2 | 19.83 | 25.04 | 1.26× | 6.83 | 10.21 | PASS |
| `sky-citadel` | `scripted+scene` | 14 (14) | 11.142 | 0.0119 | 0.0176 | 0.0138 | 72,622.9 | 209.28 | 22,319.9 | 15.38 | 31.21 | 2.03× | 7.54 | 11.58 | PASS |
| `action-game` | `engine_scene` | 111 (111) | 64.286 | 0.2268 | 0.4062 | 0.2547 | 3,926.2 | 1,049.15 | 141,305.3 | 1,912.83 | 2,028.63 | 1.06× | 306.08 | 543.08 | PASS |
| `tactics-game` | `engine_scene` | 31 (31) | 15.207 | 0.0813 | 0.1301 | 0.0893 | 11,200.7 | 693.35 | 58,745.3 | 49.75 | 80.25 | 1.61× | 14.67 | 52.79 | PASS |
| `workshop-game` | `engine_scene` | 61 (61) | 26.792 | 0.0191 | 0.0351 | 0.0219 | 45,574.7 | 217.26 | 23,681.7 | 49.58 | 82.08 | 1.66× | 29.13 | 42.21 | PASS |
| `neon-swarm` | `engine_scene` | 6 (6) | 11.987 | 0.0087 | 0.0091 | 0.0090 | 111,307.0 | 201.08 | 20,426.5 | 10.88 | 14.38 | 1.32× | 3.63 | 4.42 | PASS |

### Full Per-Tick Validation Comparison (`--validation full`)

Measured on the exact same build and input tapes with `ValidationPolicy::Full` enabled on every tick (used by authoring verification, debug builds, and shadow replays):

| Game | Step P50 (ms) | Step P95 (ms) | Ticks/s | Allocs/tick | Bytes/tick | `periodic:300` Speedup (P50) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `ember-vault` | 0.2035 | 0.4078 | 4,173.1 | 3,081.40 | 397,480.7 | 8.2× |
| `scripted-arcade` | 0.0944 | 0.1926 | 9,319.4 | 1,280.83 | 157,252.6 | 7.1× |
| `sky-citadel` | 0.0796 | 0.1346 | 11,221.5 | 1,007.28 | 124,581.9 | 6.7× |
| `action-game` | 6.2021 | 7.2968 | 160.5 | 98,153.15 | 15,677,367.3 | 27.3× |
| `tactics-game` | 0.3603 | 0.5853 | 2,528.4 | 4,281.85 | 490,103.0 | 4.4× |
| `workshop-game` | 0.2900 | 0.4955 | 3,037.9 | 4,022.26 | 549,568.7 | 15.2× |
| `neon-swarm` | 0.0560 | 0.1267 | 14,994.4 | 750.08 | 91,857.4 | 6.4× |

> **Why `action-game` shows a 27.3× delta under `full` validation:** `examples/action-game/scenes/main.scene.json` hydrates a 1.0 MiB external Cesium Man skeletal rig (`7fbd68057aa738ba9e3e65997a387a4bedb8a9b0654e14f98626a2e52230ef6c.rig`). Under `ValidationPolicy::Full`, mutating the active rig causes full wire-JSON projection and validation on every tick; under shipping `periodic:300`, steady-state ticks drop to `0.2268 ms` (`3,926 ticks/s`) and `1,049 allocs/tick` while producing 100% bit-identical state hashes.

### Verified Deterministic Hashes (`tick = 270`, `warmup = 30 + ticks = 240`)

Both `periodic:300` and `full` validation runs produce identical final digests across independent replays:

| Game | Seed | `final_state_hash` (SHA-256) | `final_fast_state_hash` (Merkle SHA-256) |
| --- | ---: | --- | --- |
| `ember-vault` | 19 | `aa2d0bda8a22fdad5de94674c4e6b16d3ed548d9e8a397c1c740b4a14f44dee8` | `ed260a8bde51d15f82e755cb2c41e9f27ce6fa11284ecb3715cb14444543352c` |
| `scripted-arcade` | 42 | `3dc1c9f9af3a13a7ffb830eba864af186723fe047014c9bef6cc6178207694ce` | `3196ae9e6bae05d90cb8210764cc0cfaa8003ba55849ffc9ba10fcf370b887c9` |
| `sky-citadel` | 22 | `358ae91c2fa2d66c43e2751e419c674558cebd5987f8547534ccc85718cc31af` | `42714e1d1504e41760bc6bdc48e440eaae0aa5b509a14fa4b0f35397e5785fb2` |
| `action-game` | 17 | `7a0f27c562b2411b33292b5fd32db12c662c865871a99c14c8ae950f9baf4a20` | `c5e34da85b3da8dde1112f0981da703326b7f6bc02c3b12be17a48d74c7e78a6` |
| `tactics-game` | 17 | `a543ae952f0b873d8e3ad14e4357e17e68dbc792228eff83c47fb1dc411d2fb5` | `5a79b3e3d6fb57626166fd5af72eb1402590d4376c557afb0698fd33782470df` |
| `workshop-game` | 17 | `606124a5fabb8d43624d5b3924fa22cae036ad67fb64500a0947eb399f305060` | `a883d5255ddd745c2b83cad9cba1fdd0bbfe9f462b131b7fc54f3dc8102d5734` |
| `neon-swarm` | 7 | `8f26fb23761e1ab4a2a75d2b27f133db0d81021fb10979675cd1ba8ada0cb7ab` | `de695d254e2984a8e921446cd65dcc2b5ca87a37eeda4376dd55e924a3963349` |

---

## Multi-scene validation comparison

One Windows 11 x86-64 PC (24 threads, RTX 5080), the `action-game` campaign, run
alternately twice per policy. Each cell shows both runs.

| Player | Measurement | Full, every step | `periodic:300` |
| --- | --- | ---: | ---: |
| Native `engine profile`, 1,820 ticks, 4 transitions | Step P50 (ms) | 1.52 / 1.60 | 0.31 / 0.36 |
| | Step P95 (ms) | 1.90 / 2.40 | 0.44 / 0.48 |
| Chrome 159, WebGL2, 600 idle frames in the hub | Simulation P50 (ms) | 2.2 / 2.3 | 1.0 / 1.0 |
| | Simulation P95 (ms) | 2.6 / 2.7 | 1.2 / 1.1 |
| | Total CPU P50 (ms) | 3.6 / 3.7 | 2.4 / 2.5 |

All native runs ended with the same state hash, as did the three browser runs that
stopped on the same tick. The browser rows compare the exports before and after
world sessions adopted the release policy. Both held 60 frames per second, so the
gain is spare frame time. Two runs show direction and rough size, not small
differences. No phone or slower computer was measured. Scene changes still run a
full check, and took about 65–90 ms natively.

## Interpreting Metrics & Guardrails

- **`cold_load_ms`**: End-to-end time to parse the scene JSON, hydrate external rig clip assets, construct `Simulation::new`, apply the validation policy, and execute tick 0 (with the process-wide component registry pre-warmed once so measurements are independent of `--games` ordering).
- **`step_p50_ms`, `step_p95_ms`, `step_mean_ms`, `ticks_per_sec`**: Monotonic per-tick execution times over `--ticks` active-input steps after `--warmup` ticks, using `Engine::step_reusing_input` so benchmark harness input clones do not skew measurements.
- **`allocs_per_tick`, `bytes_per_tick`**: Exact heap allocation calls and bytes measured by a zero-dependency `GlobalAlloc` counting wrapper enabled exclusively around the measured step loop.
- **`presentation_ref_entities`**: Entity count observed via zero-copy `Engine::presentation_ref()` after stepping (includes runtime-spawned scripted entities such as sparks and pickups).
- **`fast_state_hash_us` vs `state_hash_us`**: Median per-tick incremental Merkle `Engine::fast_state_hash()` vs full canonical `Engine::state_hash()`, measured across 24 active ticks on **two separate `Engine` instances** so each path pays its own `StateHashCache` synchronization cleanly without sharing cache state.
- **`fast_snapshot_us` & `fast_restore_us`**: Median latency over 20 typed in-memory `Engine::fast_snapshot()` / `Engine::fast_restore()` cycles, verified for exact post-restore `state_hash()` and `fast_state_hash_hex()` parity.
- **`deterministic_verified`**: Proves a fresh second `Simulation` run with identical seed and input tape produces identical `final_state_hash` and `final_fast_state_hash`. Any mismatch fails the run immediately with a non-zero exit code.

### Default Release Budgets (`--check-budgets`)

`scripts/dev/benchmark-flagship-games.py --check-budgets` enforces conservative, machine-portable upper bounds under shipping `periodic:300` validation:

| Budget | Limit |
| --- | ---: |
| `cold_load_ms` | `<= 250.0 ms` |
| `step_p50_ms` | `<= 2.0 ms` |
| `step_p95_ms` | `<= 6.0 ms` |
| `ticks_per_sec` | `>= 300.0 ticks/s` |
| `fast_state_hash_us` | `<= 5,000.0 µs` |
| `fast_snapshot_us` | `<= 2,000.0 µs` |
| `fast_restore_us` | `<= 2,000.0 µs` |
| `deterministic_verified` | `true` (mandatory) |

## Playtest and replay latency

Build the release CLI and browser bindings from the same checkout. Run the
benchmark on an idle machine with a fixed worker count. It uses the example
scenes directly and runs without a renderer.

```sh
cargo build --locked --release -p engine_cli --bin kiln
./scripts/build-web.sh
node scripts/dev/benchmark-playtest.mjs --samples 5
```

Add `--baseline /path/to/previous/kiln` to alternate CLI builds. The benchmark
rejects a change to **any byte** of a playtest report, including the selected
seed, action history and verification result. Use `--section cli` to time only
the native commands. Each timing includes process startup and JSON parsing.

Use `--section replay` to compare the Studio cursor with fresh replays on the
same Wasm build under Node. Add `--baseline-web /path/to/previous/web` to use
another revision's one-shot replay code and its matching `pkg/` bindings.
Each recording opens at the end, then visits twelve boundaries in both
directions. The benchmark compares every requested snapshot, checkpoint and
frame identity. It reports the first open, individual seeks, total time for
twelve seeks, and the entire review separately. Timings exclude UI rendering.

For scripted batches, Kiln prepares registrations and decodes the scene once
per observed source. It still runs startup and validation in an independent
world for each new seed. Custom application factories, session startup and
checkpoint admission keep their own construction paths. A new command
observes sources again. See [recording and reviewing a playtest](playtest-recording.md).
