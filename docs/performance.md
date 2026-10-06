# Web packaging and performance evidence

Production export is a standalone player. It copies an explicit allowlist: player HTML/CSS/JavaScript, shared input/UI/audio host, the matching Wasm application, selected scene, content-addressed assets, and an export manifest. Studio source (`app.js`, `debug-panel.js`, editor CSS), HTTP/MCP services and project editing routes are absent. The common Wasm module still exports inspection/checkpoint bindings; this is package separation, not a sandbox or a promise that every development binding is dead-stripped.

The player uses fixed simulation steps, follows authored 2D cameras, loads missing render assets, verifies their SHA256 IDs, and keeps audio opt-in. A runtime fault stops simulation; Restart creates a new simulation and resumes the existing frame loop. HTTPS or localhost is required for asset integrity checks with Web Crypto.

## Measured local baseline — 2026-10-05

This baseline was refreshed after pinning `glam 0.30.10` with `scalar-math` and `libm`. CI had exposed an x86 SIMD versus Wasm/ARM scalar difference in transform decomposition. The exact-bit regression and tested game conformance cases cover that fix; this does not claim arbitrary game code is deterministic. Earlier measurements remain in Git history and their original local raw reports.

Machine: Apple M5 Pro, 18 logical CPUs, 48 GiB RAM, macOS 26.6.2, Chrome 154.0.8037.93. Power mode and thermal state were not controlled. These are headless hardware-backend runs with the methodology below. Browser viewport is 1280×720; the game canvas is 1280×670 after player controls. Each row contains three 600-frame windows after 120-frame warm-up. First draw shows median / maximum across three starts; frame columns show the range of per-run p95 values.

| Idle workload | Backend | First draw median / max | Requested bodies | CPU frame p95 | RAF interval p95 | Wasm linear memory |
|---|---|---:|---:|---:|---:|---:|
| Kinetic Workshop | WebGPU | 140.2 / 151.6 ms | 2.00 MiB | 2.6–3.2 ms | 16.7–16.8 ms | 2.31–2.31 MiB |
| Kinetic Workshop | WebGL2 | 190.2 / 218.6 ms | 2.00 MiB | 2.8–3.0 ms | 16.7–16.8 ms | 2.62–2.62 MiB |
| Lumen Tactics | WebGPU | 155.3 / 189.6 ms | 2.04 MiB | 2.6–3.5 ms | 16.7–16.8 ms | 2.38–2.38 MiB |
| Lumen Tactics | WebGL2 | 204.9 / 223.4 ms | 2.04 MiB | 3.3–3.4 ms | 16.7–16.8 ms | 2.56–2.56 MiB |

All 12 runs advanced simulation with zero reported dropped time and made no Studio/API requests. Lumen Tactics presented 110 quads in one sprite batch. The tracked scene-color framebuffer is 3,430,400 bytes; complete GPU memory is not measured. Package sizes include duplicate asset aliases; requested-body totals include only fetched payloads. Shader/driver and OS caches were not cleared, so first-draw figures must not be interpreted as cold-device or internet load times.

| Native operation, 7 samples | Kinetic Workshop median / p95 | Lumen Tactics median / p95 |
|---|---:|---:|
| Full CLI inspection | 100.59 / 103.48 ms | 105.15 / 114.06 ms |
| Bounded CLI query | 10.56 / 11.02 ms | 8.82 / 9.29 ms |
| 600 idle ticks through CLI | 400.10 / 410.95 ms | 329.44 / 334.41 ms |
| Persistent MCP bounded query | 5.86 / 6.62 ms | 4.55 / 5.33 ms |

The bounded query returns `/tick` and up to 10 entity headers: 5,379 bytes for Workshop and 4,643 bytes for Tactics as complete MCP responses. Full inspection includes considerably more work and data. These are seven observations, so nearest-rank p95 equals the largest sample. Native measurements ran after compilation and capture validation finished; shared OS caches remained warm.

The checked-in [baseline JSON](performance-baseline.json) records exact build/scene identities, every native sample, browser method, per-run summaries and capture image hashes. Full per-frame measurements and screenshots are generated in `test-results/performance`; CI uploads the same report format. Both final-game captures passed positive checkpoint rendering and negative wrong-state/changed-asset tests.

## Reproduce browser measurements

Build the SDK CLI once, then select and export a coherent application build:

```sh
cargo build -p engine_cli --locked
target/debug/engine build --project examples/tactics-game
target/debug/engine export --project examples/tactics-game \
  --scene scenes/main.scene.json --output test-results/tactics-player
npm ci
npx playwright install chromium
node scripts/performance-player.mjs --export test-results/tactics-player \
  --name 'Lumen Tactics: first mission idle' --backend webgpu \
  --runs 3 --warmup 120 --frames 600 \
  --output test-results/performance/tactics-webgpu.json
```

Use `--backend webgl` to require the fallback backend. Backend mismatch fails the run. On macOS the harness prefers installed Google Chrome; elsewhere it uses Playwright Chromium. `--executable PATH` overrides that choice. `--software` explicitly selects SwiftShader for reproducible CI smoke tests; its timings do not describe hardware GPU performance.

Each run starts a new browser process and context at 1280×720, DPR 1. A loopback server precompresses text and Wasm with Brotli quality 5 before the browser clock starts. Browser caching is disabled; shared OS and GPU-driver caches are not evicted. Startup ends when the first draw is submitted, not when a display scans it out. After 120 warm-up frames, 600 frame samples record simulation, host query, host presentation, render submission, total CPU and RAF interval durations. Render submission excludes GPU execution. Raw samples, nearest-rank p95/p99, requests, bytes, resource timing, exact build/scene identity, browser/GPU information and a screenshot are saved.

Reports distinguish total package raw/gzip/Brotli sizes from actual requested bodies. Assets have extension and extensionless aliases in the package; only requested bytes count toward transfer. Wasm linear memory and Chromium CDP heap metrics are reported separately: neither is physical process memory or GPU residency. Instrumentation itself adds some CPU work. These local idle-scene workloads do not establish mobile, battery, high-latency-network or worst-case gameplay budgets.

## Native query and Rust feedback

### Incremental development profile — 2026-10-05

`engine dev` and `engine build --profile dev` now compile both applications with an
incremental development profile, without LTO or debug symbols. Dependencies retain
their declared optimization overrides. `engine build` defaults to release; export
selects or builds release while retaining the selected development preview. Profile,
effective compiler settings and applicable Cargo configuration enter build identity.
Cargo's reported artifact paths determine publication, including custom target paths.

On the same M5 Pro/macOS machine, **20 quiet one-line gameplay edits** in a generated
counter game measured **2.59s median, 3.08s p95, 2.34s minimum and 3.86s maximum**.
These timings include native compilation, Wasm compilation, bindgen, source checks and
coherent publication. Every edit changed behavior, matched complete native/Wasm
snapshots and rejected the preceding build's checkpoint. The private target and
dependency caches were warm; no other compiler jobs ran during the timed window.
The source/build identities and individual samples are in
[the development baseline](build-feedback-baseline.json).

This is build-only evidence for one small workload. It excludes watcher detection,
browser restart, download and first interaction, so the design's complete 10-second
feedback gate remains open. Development Wasm is larger and less optimized than the
production payload. Subsequent export/configuration and physics correctness fixes
have separate verification; the recorded timing cohort is not relabeled as a
measurement of later source. Compiler-error recovery, release export isolation and
live watcher recovery were also exercised outside the timing window.

### Earlier release-Wasm baseline

```sh
python3 scripts/performance-native.py --project examples/tactics-game \
  --scene scenes/main.scene.json --name 'Lumen Tactics: native idle' \
  --output test-results/performance/tactics-native.json --samples 7 --ticks 600
python3 scripts/performance-build.py \
  --output test-results/performance/build-feedback.json
```

Native timings include an entire CLI process. Full inspection includes project/build resolution, validation, catalog construction and JSON output. Bounded debugger queries request `/tick` and a page of up to 10 entity headers from a pinned session; their response byte count is measured. The same bounded query is also measured over a persistent initialized MCP stdio session, with startup and full JSON-RPC response bytes recorded separately. Scenario timings include initial world creation, fixed idle ticks, final state and assertions. They are not in-process ECS microbenchmarks.

A generated-starter trial with the same math configuration measured a fresh private Cargo target at **175.45s**, unchanged-source reuse at **0.374s**, and a one-line gameplay speed change rebuilt into native plus release Wasm at **14.10s**. The cold observation overlapped integration validation; registry and OS caches were warm. The final warm figures are one quiet retry each after validation finished: the speed multiplier changed from 2 to 3, and a scenario verified that behavior. The first warm observations remain in the JSON with their possible overlap noted. These are individual observations, not a universal compiler latency target. Every application uses a private Cargo target because mixed `cdylib`/`rlib` output names can collide across workspaces. The warm edit observation exceeds the design’s provisional 10-second feedback target before interactive startup is counted; that target has not passed.

The browser sampling above is an initial baseline, not the design’s desktop/mobile acceptance gate: it does not run the 120-second scripted workload at 1080p, test physical mobile devices, or apply 20 Mbps / 50 ms network conditions. Those gates remain open.

## Exact checkpoint images

```sh
node scripts/capture-debug-session.mjs --bundle /absolute/path/to/debug-bundle.json \
  --output test-results/capture/example --backend webgpu
node scripts/performance-capture-check.mjs --project examples/tactics-game \
  --output test-results/capture/tactics --backend webgl
```

Capture uses the retained matching Wasm build, verifies its provenance and hash, restores the checkpoint, checks the state hash and tick before and after rendering, and validates render asset contents. It advances no simulation ticks and disables audio. `capture.json` records runtime/build/scene/session identity, backend, dimensions, camera and image SHA256. Existing output directories are never overwritten. The acceptance script also proves that a wrong pinned state hash or changed asset bytes produces neither a screenshot nor a success receipt. Legacy native-only experiments without a matching retained browser build cannot produce this evidence.

## Continuous verification

`.github/workflows/ci.yml` verifies formatting, Clippy, native tests, host/player recovery, debugger fault isolation, MCP authoring, default and custom native/Wasm parity, generated-project rebuild/recovery, and all three independent games. Game jobs export the standalone player, run software-WebGL browser measurements and capture tampering checks, and upload evidence. Deterministic package, correctness and integrity checks fail CI; shared-runner timing numbers remain informational. Cargo caches preserve the separation between SDK and each application target. Action revisions and wasm-bindgen are pinned.

## Imported-character allocation diagnostic

On October 6, 2026, a paired Node 24 release-Wasm diagnostic alternated 20 calls
per build after three warmups on the same imported Signal Run scene. Other builds
and browser checks overlapped, and CPU profiling was enabled. This diagnoses
allocation overhead; it does not establish a frame-rate or platform budget.

| Operation | Before median | After median |
| --- | ---: | ---: |
| One simulation tick | 23.35 ms | 14.26 ms |
| Browser host observation | 7.26 ms | 0.59 ms |
| Host JSON parsing | 1.62 ms | 0.15 ms |

Full validation still executes. Borrowed deserialization avoids redundant JSON
tree copies. The additive device projection reduces its payload from 716,264 to
59,518 bytes; complete agent snapshots remain 748,547 bytes. Exact full snapshots,
including state hashes, match after 23 identical ticks across the compared builds.
Optimized tick p95 was 20.34 ms in this busy run, so it does not prove 60 fps.

Raw samples, both retained build identities, reproduction scripts, and the exact
equality supplement are in ignored local `test-results/characters/costs/`. The
original diagnostic report remains retained; its mistaken description of state
hashes as build-dependent was corrected by a separate full-field equality check.
The standalone player and both GPU backends have separate functional acceptance
in [character acceptance](character-acceptance.json).

## Imported-character edit-to-play measurements — 2026-10-06

Twenty complete edits on frozen SDK commit `4459fb3` measured **7.87s median and
10.14s nearest-rank p95**. Eighteen of twenty endpoints were at most 10 seconds;
the provisional p95 target therefore **did not pass**. Ten samples used Fox and
ten used CesiumMan. The [timing evidence](character-edit-to-play.json) retains every
endpoint, source/build identity, raw-report hash and statistical method.

Each sample changed a real Rust movement expression, triggered the development
watcher, published matching native/Wasm applications, reloaded Studio, submitted
a frame, received a trusted keyboard event, observed movement and motor intent,
and submitted another frame. These are observed CPU submission endpoints, not
GPU completion or physical display timing. The machine was an Apple M5 Pro with
48 GiB RAM, headed Chrome 154.0.8037.98 and hardware WebGL2 through ANGLE Metal.
Private compiler and OS caches were warm; these two workloads do not establish
performance for all edits or devices.

All 20 corrected samples completed, and source/build state was restored after
each asset's series. An earlier interrupted harness run produced zero complete
samples and remains retained separately: it queried a render snapshot for motor
state and compared catalogs from different lifecycle stages. The corrected
adapter reads complete state and compares live native/browser catalogs without
dropping fields. Wall/monotonic clock audits found no discontinuity, and the
captured power log showed no sleep/wake event during measurement. The original
failure is not counted as a successful timing sample.
