# Web packaging and performance evidence

Production export is a standalone player. It copies an explicit allowlist: player HTML/CSS/JavaScript, shared input/UI/audio host, the matching Wasm application, selected scene, content-addressed assets, and an export manifest. Studio source (`app.js`, `debug-panel.js`, editor CSS), HTTP/MCP services and project editing routes are absent. The common Wasm module still exports inspection/checkpoint bindings; this is package separation, not a sandbox or a promise that every development binding is dead-stripped.

The player uses fixed simulation steps, follows authored 2D cameras, loads missing render assets, verifies their SHA256 IDs, and keeps audio opt-in. A runtime fault stops simulation; Restart creates a new simulation and resumes the existing frame loop. HTTPS or localhost is required for asset integrity checks with Web Crypto.

## Measured local baseline — 2026-10-05

Machine: Apple M5 Pro, 18 logical CPUs, 48 GiB RAM, macOS 26.6.2, Chrome 154.0.8037.93. Power mode and thermal state were not controlled. These are headless hardware-backend runs with the methodology below. Browser viewport is 1280×720; the game canvas is 1280×670 after player controls. Each row contains three 600-frame windows after 120-frame warm-up. First draw shows median / maximum across three starts; frame columns show the range of per-run p95 values.

| Idle workload | Backend | First draw median / max | Requested bodies | CPU frame p95 | RAF interval p95 | Wasm linear memory |
|---|---|---:|---:|---:|---:|---:|
| Kinetic Workshop | WebGPU | 126.0 / 133.6 ms | 2.00 MiB | 3.0–3.3 ms | 16.7–16.8 ms | 2.31–2.31 MiB |
| Kinetic Workshop | WebGL2 | 184.3 / 194.7 ms | 2.00 MiB | 3.2–3.4 ms | 16.7–16.7 ms | 2.62–2.62 MiB |
| Lumen Tactics | WebGPU | 131.0 / 131.4 ms | 2.04 MiB | 2.8–3.3 ms | 16.7–16.8 ms | 2.38–2.38 MiB |
| Lumen Tactics | WebGL2 | 198.7 / 208.2 ms | 2.04 MiB | 2.9–3.1 ms | 16.7–16.8 ms | 2.56–2.69 MiB |

All 12 runs advanced simulation with zero reported dropped time and made no Studio/API requests. Lumen Tactics presented 110 quads in one sprite batch. The tracked scene-color framebuffer is 3,430,400 bytes; complete GPU memory is not measured. Package sizes include duplicate asset aliases; requested-body totals include only fetched payloads. Shader/driver and OS caches were not cleared, so first-draw figures must not be interpreted as cold-device or internet load times.

| Native operation, 7 samples | Kinetic Workshop median / p95 | Lumen Tactics median / p95 |
|---|---:|---:|
| Full CLI inspection | 85.95 / 88.86 ms | 124.94 / 132.66 ms |
| Bounded CLI query | 11.01 / 11.68 ms | 8.84 / 9.08 ms |
| 600 idle ticks through CLI | 409.23 / 418.48 ms | 361.68 / 399.40 ms |
| Persistent MCP bounded query | 6.16 / 10.74 ms | 4.74 / 5.38 ms |

The bounded query returns `/tick` and up to 10 entity headers: 5,379 bytes for Workshop and 4,643 bytes for Tactics as complete MCP responses. Full inspection includes considerably more work and data. These are seven observations, so nearest-rank p95 equals the largest sample; the native run was not isolated from all integration activity.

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

```sh
python3 scripts/performance-native.py --project examples/tactics-game \
  --scene scenes/main.scene.json --name 'Lumen Tactics: native idle' \
  --output test-results/performance/tactics-native.json --samples 7 --ticks 600
python3 scripts/performance-build.py \
  --output test-results/performance/build-feedback.json
```

Native timings include an entire CLI process. Full inspection includes project/build resolution, validation, catalog construction and JSON output. Bounded debugger queries request `/tick` and a page of up to 10 entity headers from a pinned session; their response byte count is measured. The same bounded query is also measured over a persistent initialized MCP stdio session, with startup and full JSON-RPC response bytes recorded separately. Scenario timings include initial world creation, fixed idle ticks, final state and assertions. They are not in-process ECS microbenchmarks.

A generated-starter build trial on this development machine measured a fresh private Cargo target at **194.52s**, unchanged-source reuse at **0.364s**, and a one-line gameplay speed change rebuilt into native plus release Wasm at **14.13s**. A scenario verified the changed behavior. This is one observation per condition. Cargo registry, OS and SDK caches were warm; other integration work overlapped the fresh build. It does not substantiate a universal compiler latency target. Every application uses a private Cargo target because mixed `cdylib`/`rlib` output names can collide across workspaces. The warm edit observation already exceeds the design’s provisional 10-second feedback target before interactive startup is counted; that target has not passed.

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

`.github/workflows/ci.yml` verifies formatting, Clippy, native tests, host/player recovery, debugger fault isolation, MCP authoring, default and custom native/Wasm parity, generated-project rebuild/recovery, and both independent games. Game jobs export the standalone player, run software-WebGL browser measurements and capture tampering checks, and upload evidence. Deterministic package, correctness and integrity checks fail CI; shared-runner timing numbers remain informational. Cargo caches preserve the separation between SDK and each application target. Action revisions and wasm-bindgen are pinned.
