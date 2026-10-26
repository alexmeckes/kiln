# Runtime composition and scaling

The `engine_physics2d` composition fixture exercises existing engine primitives
together, without adding a game or changing their contracts. It runs 8, 32 and
64 actors in separate XY lanes on one shared navigation grid. Every actor is
spawned at runtime, navigates through the real circle motor and Rapier, reaches
destinations, switches destination through the public request API, plays a
looping sprite animation and owns repeating and lifetime timers.

At tick 33, half the actors queue destruction; the next boundary applies it and
cancels their owned repeating timers. The fixture acknowledges terminal timers
and deferred receipts. Surviving actors continue through tick 72. Assertions
check each actor's movement, arrival, animation and request activity, destroyed
state absence, and surviving timers and navigation. This deliberately avoids
dense-crowd collision policy; it is not a crowd or rendering benchmark.

## Correctness

```sh
node scripts/check-composition-scaling.mjs test-results/NEW_COMPOSITION_PROOF
```

The helper requires 12 GiB free, pinned Rust/wasm-bindgen and Node. It uses the
shared SDK Cargo target and creates no game project or private build cache.
Native release and Node-Wasm release results must match at every tick, including
complete snapshots and solver checkpoints. Saves at ticks 1, 12, 33, 34 and 60
cover runtime spawn, timers, pending destruction, cleanup and surviving work.
Every remaining tick after each JSON checkpoint restore must match the original
execution exactly. Reports and compressed complete traces remain in the fresh
output directory; the active SDK cache is retained under the storage policy.
The Wasm export runs in a child Node process bounded to 600 seconds and 256 MiB
of stdout; the report distinguishes completion, timeout and worker failure.

The sprite texture is a CPU-only placeholder. No renderer, browser input,
window, audio or physical-device behavior is established by this proof.

## Native performance

```sh
cargo build --release --locked -p engine_physics2d \
  --example composition_scaling_bench -j2
target/release/examples/composition_scaling_bench --runs 3 > REPORT.json
```

One complete warmup per count precedes retained samples. Each round separately
executes ordinary elapsed-time measurement, allocation counting and the existing
`Engine::step_profiled` phase/system instrumentation. With multiple rounds, mode
order rotates. All executions compare every complete snapshot and checkpoint to
the warmup, outside tick timing. Startup, final checkpoint creation and final
restoration are reported separately. Allocation counters record requested bytes
and allocation/reallocation calls, **not** retained heap, leaks or process RSS.

Tick samples retain their lifecycle stage: spawn, all actors, queue destruction,
destruction, or survivors. Do not hide the structural spikes in a steady-state
median, sum overlapping profile totals, or interpret these CPU costs as FPS.
Observation and comparison between ticks also affect caches; keep the protocol
identical when comparing versions.

For an optimization, build and retain the baseline executable before changing
production code. Build the candidate with the **same fixture and benchmark
source** and retain that executable too. Stop compilation and competing proofs
before running:

```sh
python3 scripts/compare-composition-scaling.py \
  --baseline /absolute/retained-baseline \
  --candidate /absolute/retained-candidate \
  --output test-results/NEW_COMPOSITION_COMPARISON
```

The default is three alternating binary pairs. Each process uses one warmup and
one measured round per actor count, with elapsed/allocation/profile mode order
fixed for that round. The helper rejects failed/debug workloads, incomplete
samples, invalid clocks, missing attribution and changed authoritative state.
It compares every tick's complete-state digest and the complete final state,
checks executable hashes before and after execution, and retains raw reports.
Summary values are medians of per-process statistics, not confidence intervals.
`passed` means valid comparable evidence; it does not assert a speedup.

The native fixture lives in
[`examples/support/composition_scaling.rs`](../crates/engine_physics2d/examples/support/composition_scaling.rs).
The navigation scene validator's immutable-call grid decode reuse is covered by
`cargo test -p engine_physics2d --lib scene_validation_tests --locked -j2`, which
compares complete ordered diagnostics against the former loop, including
malformed, missing, shared and subsequently changed sources.

To isolate that validator from the rest of the engine and compare the old loop
and memo in the same process, run the ignored release diagnostic with no other
builds or proofs active:

```sh
cargo test -p engine_physics2d --lib scene_validation_benchmark \
  --release --locked -j2 -- --ignored --nocapture --test-threads=1
```

Its `NAVIGATION2D_SCENE_BENCHMARK` JSON line retains seven alternating pairs of
100 calls per arm after one warmup pair, complete diagnostic equality, and
separate results for 8/32/64 followers sharing a 528-cell grid. This isolates
reference validation; it does not measure complete engine ticks.

## Recorded result — 2026-10-26

On the local Apple M5 Pro, validation was the largest profiled phase in the
initial 64-actor workload: about 1.56 ms, versus 0.36 ms for the physics system.
Navigation scene validation decoded the same 528-cell grid separately for every
follower. A call-local memo now shares that decode, including failed decodes;
it retains no data across validation calls and changes no registered contracts.

Seven same-process alternating pairs reduced the isolated 64-follower reference
validator from 0.2006 to 0.0336 ms per call. The final four-pair composed repeat
recorded these medians of process statistics during ticks 2–32:

| Actors | Complete tick before → after | Requested allocation bytes/tick before → after |
| --- | ---: | ---: |
| 8 | 0.6630 → 0.6541 ms | 1,394,245 → 1,264,965 |
| 32 | 2.4586 → 2.3400 ms | 4,818,231 → 4,243,687 |
| 64 | 4.8716 → 4.7689 ms | 9,367,167 → 8,197,439 |

The 64-actor allocation reduction is about 12.5%; it is allocation traffic,
not a 12.5% reduction in live memory. Full-tick benefits are modest and noisy:
the initial three-pair comparison instead recorded 4.9590 → 5.5798 ms at 64
actors. An unrelated CPU-heavy geometry workload was observed during that run.
The repeat began after it ended and all owned builds/proofs stopped, but GUI and
audio applications remained active. Both comparisons are retained; neither
establishes a general engine or frame-rate speedup. Validation and restore
checking remain substantial costs; these results do not justify a parallel ECS
scheduler by themselves.

All 216 complete sampled states and 660 restored continuation comparisons per
host passed on native and Wasm. Seven ordered-diagnostic differential tests,
37 existing navigation regression tests, the composition test, Clippy and format
checks passed. The [acceptance record](composition-scaling-acceptance.json)
retains executable/source identities, both timing comparisons, isolated samples,
proof scope and storage outcomes. Raw reports, complete compressed traces and
the retained executables live under `test-results/composition-scaling-20261026/`.
