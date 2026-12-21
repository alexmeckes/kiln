# Fast headless replay and capture

Use `scripts/capture-batch.mjs` to replay a retained debugger checkpoint many
times without real-time pacing. Workers reuse Wasm, decoded render assets and the
renderer; simulation state is restored independently for each job. Only requested
ticks are drawn. A job with no capture ticks does not create a GPU renderer.
Audio output is disabled.

This is a Node/Playwright tool using the game's Rust runtime compiled to Wasm
inside headless Chromium. It does not launch native desktop windows. It requires
an existing matching native/Wasm publication, not a running Studio or project
service. No Cargo build runs and no game source is modified.

## Run a batch

Create a native debugger experiment and obtain its `bundle` artifact using the
[debugger operations](../guides/debugger.md#start-and-inspect). That bundle supplies the
initial checkpoint, scene/world, seed and immutable build identity. Paths below
are relative to the request file; absolute paths also work.

```json
{
  "format": "engine-capture-batch",
  "version": 1,
  "bundle": "initial-bundle.json",
  "backend": "webgl",
  "workers": 1,
  "width": 1280,
  "height": 720,
  "jobs": [
    {
      "id": "move",
      "ticks": 1000,
      "actions": [{"actions": {"move_x": 1}}],
      "capture_ticks": [0, 1, 60, 1000],
      "expected_bundle": "native-endpoint-bundle.json"
    },
    {
      "id": "idle",
      "ticks": 10000,
      "capture_ticks": []
    }
  ]
}
```

```sh
node scripts/capture-batch.mjs --request batch.json --output NEW_DIRECTORY
```

Use action names registered by the selected game. `actions[i]` supplies the
complete logical input for the next tick at offset `i`; missing entries are
neutral, not held inputs. Messages are delivered on that tick only. Capture ticks
are strictly increasing offsets from the restored checkpoint, including zero.
The endpoint runs even when it is not captured. Each job starts at the same
checkpoint; jobs do not inherit the previous job's state.

For an exact native endpoint check, advance the native debugger by the same tape
and tick count, obtain another bundle, and pass it as `expected_bundle`. The
worker compares the **complete snapshot and checkpoint** (or session save).
Expected endpoints must belong to the same build, mode and resulting tick.
Without an expected bundle, the report explicitly says
`restored_checkpoint_only`: it verifies the initial restore and unchanged state
during drawing, but does not claim native continuation parity.

Session jobs use the normal WorldSession transition path and admit prepared
simulation candidates before the next tick, like the native debugger. Requested
captures load the active scene's render dependencies. This is offline replay,
not a measurement of interactive world-loading stalls. The current recorded
performance fixture covers single scenes; campaign transition throughput is not
established by it.

## Results, limits and cancellation

The new output directory contains `<job>-<offset>.png` files and a final
`batch.json`. The report records the verified publication, request/bundle/worker
hashes, browser/backend, frame tick/state hash/camera, PNG hashes, timing and Wasm
linear-memory size. It separates publication/browser setup, worker initialization,
replay, capture and total batch time. Replay timing excludes rendering and
screenshots. Batch timing excludes final report writing and teardown.
The Wasm memory value is **not total browser or GPU memory**.

Each job also records `timings`, `finish_timings` and `transport_bytes`. Restore
timing separates input serialization/previous-simulation teardown, runtime
restoration, snapshot export and verification/catalog work. Endpoint timing
separates browser JSON parsing, snapshot export, complete comparison and save
export from the full round trip. `finish_boundary_overhead_ms` is round-trip
wall time minus measured browser function time: it includes protocol encoding,
transfer, decoding and scheduling, not just network I/O.
The Node checkpoint-comparison span includes JSON parsing and receipt bookkeeping.
Parent and child timings overlap; do not add them all together.

Endpoint oracles cross the browser boundary as their original JSON text, and
Wasm saves return as JSON text. This avoids recursive Playwright object encoding
without removing fields or substituting hashes for complete state comparisons.
The original numeric representation is preserved; there is no stringify pass
that could silently normalize a supplied negative zero.

Only successful batches publish `batch.json`. A failed batch can retain already
written PNGs and bounded comparison diagnostics for inspection; those files
alone are not passing evidence. A full-state endpoint check does not assert
intermediate native parity or visual correctness. PNGs include canvas and DOM UI;
pixel equality is checked separately by the small acceptance fixture.

Limits are explicit:

- 1–4 workers (default 1), at most 64 jobs, 10,000 ticks per job and 100,000 ticks
  across a batch.
- At most 256 screenshots, dimensions 320–4096 by 240–2160, device scale 1.
- `max_output_bytes`: total PNG budget, default 256 MiB, maximum 512 MiB.
  Reports and optional mismatch diagnostics are separate; diagnostics can include
  a complete expected and actual save.
- Request JSON at most 16 MiB; each input bundle at most 128 MiB.
- `timeout_ms`: browser-work deadline, default 120 seconds, maximum 600 seconds.
  Publication verification/staging precede that deadline.
- Each worker replaces its context after eight jobs to release accumulated
  Wasm/GPU/browser caches. These are workload bounds, not an OS process-memory cap.

One browser process hosts isolated worker contexts. Start with one worker; extra
workers may contend for the same GPU. Each batch verifies and privately stages
one publication, and removes that temporary copy on success, failure or handled
cancellation. Asset requests verify content hashes. Output directories are never
overwritten. SIGINT/SIGTERM close the owned browser and stop further work. The
exported `runCaptureBatch({requestPath, output, signal})` function also accepts an
`AbortSignal`. Force-killing the Node process cannot run its cleanup.

`--executable PATH` selects Chromium; `--software` explicitly requests SwiftShader
and is recorded in the receipt. Software results do not establish hardware GPU
performance.

## Repeatable check

Unit admission tests run with `node scripts/check-capture-batch.mjs` and through
`npm run test:host`. For real browser evidence, supply 2–8 small jobs, each with a
native endpoint bundle:

```sh
node scripts/check-capture-batch.mjs \
  --request batch.json --output NEW_CHECK_DIRECTORY
```

The check compares separate cold runs, one warm serial batch and a two-worker
batch; requires exact native endpoint state and matching PNG bytes; and rejects
wrong initial state, output-budget exhaustion, deadline expiry and cancellation.
It also rejects altered full snapshots and checkpoints with unchanged endpoint hashes.
It rejects a checkpoint's signed-zero mismatch and checks simulation-only replay
without an oracle. It writes `acceptance.json` with measured throughput, latency,
per-phase distributions and memory.
Use the same request with `backend: "webgpu"` to check that backend separately.
Optionally add `--max-finish-boundary-ms 150` to gate warm serial endpoint
boundary p95. This is a caller-selected budget: calibrate it against the fixture,
hardware and load. The 150 ms value passed the recorded 165-entity dev fixture;
it is not a universal engine guarantee.
This check uses retained builds and never copies compiler caches.
See [recorded measurements](performance.md#headless-replay-and-sparse-capture--2026-10-19)
and the [acceptance record](../evidence/batch-capture-acceptance.json).
