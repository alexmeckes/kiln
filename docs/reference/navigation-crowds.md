# Crowd steering: performance and congestion

Use `NavigationAgent.avoidance` when independent capsule followers should react to
nearby agents. The [navigation contract](navigation.md#dynamic-obstacles-and-crowd-steering)
defines its distance, horizon and margin bounds. Physics owns movement; steering
only submits a candidate displacement. There are at most 128 navigation agents.

The evaluator uses 17 fixed candidate velocities. It now prepares eligible
neighbor offsets, velocities and capsule clearance once per call in bounded
scratch storage sized to the observed neighbors, rather than recomputing them
for each candidate. A fixed candidate array replaces the old candidate allocation;
the neighbor scratch buffer has at most 127 entries. Candidate order,
UUID-ordered penalty addition, floating-point operations and strict score ties
remain unchanged. The complete original neighbor observations stay in saves;
no nearest-neighbor truncation or approximate distance test is used. A frozen
test-only reference checks exact displacement bits and validation errors. Project
saves still obey [simulation build identities](../architecture/build-identities.md); fixture
equivalence does not introduce checkpoint migration across rebuilt games.

This is a CPU optimization, not a new cooperative movement policy. The local
sampler cannot promise deadlock-free crowds, bidirectional doorway throughput,
or fair passage. Increasing `neighbor_distance` can increase both retained save
size and scoring work. It cannot reserve a lane or decide which crowd yields.

## Repeatable measurements

```sh
cargo run --release --locked -j2 -p engine_physics --example navigation_congestion -- --benchmark
cargo run --release --locked -j2 -p engine_physics --example navigation_congestion -- --profile
cargo test --release --locked -j2 -p engine_physics --lib steering_paired_benchmark -- --ignored --nocapture
node scripts/check-navigation-congestion.mjs test-results/navigation-congestion-RUN
```

The benchmark runs opposing groups, four-way crossings and a physical two-meter
opening with 32, 64 and 128 actors for 600 ticks each. Actors use 0.8-meter
capsules, distinct destinations, speed 2 m/s, a 3-meter neighbor radius, a
one-second prediction horizon and 0.1-meter margin. Initial packs use 1.25-meter
spacing; orthogonal packs start farther from the crossing so their corners do not
overlap. Scene construction checks every initial capsule pair. The fixed ten-second
window is a throughput observation, not a deadline at which all actors must arrive
(the deepest opposing rows also have longer free-space paths). The doorway has explicit walls and three capsule-center-safe regions.
These are authored engine fixtures with no game, renderer or device access.

Reports contain arrival counts/ticks, terminal blocked agents, following-agent
ticks with a nonzero physical blocked counter, retained neighbor observations,
a conservative candidate-neighbor test bound, CPU timings and the complete final
checkpoint hash. The blocked counter detects inadequate *physical* movement
relative to submitted intent; zero avoidance intent or motion away from a goal
can leave this counter at zero. Always inspect arrivals as well. The upper bound
is not an instrumented count: candidates outside the corridor skip scoring,
and follow/validation may evaluate the same saved sample more than once.

`--profile` separates engine phases and systems for 128 crossing actors. The
ignored unit benchmark alternates original/optimized evaluators over the same
observations, including validation. Neither benchmark uses timing assertions:
preemption and other work on the host can move the result substantially.

## Exact replay and lifecycle coverage

The verifier builds matching native/Wasm fixtures in the shared SDK target and
compares all 120 checkpoint hashes per case, plus complete snapshots/checkpoints
at seven selected boundaries. Each native and Wasm run independently compares
complete cold-restored checkpoints on every subsequent tick. Saves cross JSON at
boundaries 0, 35, 40, 45 and 75; cancellation at 40 and destruction at 45 must
survive continuation. Destroyed neighbors disappear on resampling. This proof
checks reproducibility and cleanup, not that a congested crowd reaches every goal.

It requires 12 GiB free, an evidence tree within the 8 GiB budget, the pinned
wasm-bindgen and a fresh output directory. It retains compressed native and Wasm
traces and `report.json`, checks source hashes before and after, and invokes
`finish_proof` from `finally`.
No independent game cache is created. This does not establish browser rendering,
audio, device input, mobile performance or a target frame rate.

## Recorded observations — 2026-11-01

The original evaluator and the final implementation produced identical final
checkpoint hashes, arrival ticks/counts, physical stall counts and retained
neighbor totals in all nine workloads across two forward/reverse-order pairs
(21,600 measured native ticks). Both used the same non-overlapping source fixture.
No owned compiler job ran during these measurements; the Mac remained shared.

Isolated steering, including validation, used 12 alternating paired trials of
1,024 calls over 16 observations at each supplied-neighbor count:

| Supplied neighbors | Original median (ms) | Optimized median (ms) |
| --- | ---: | ---: |
| 0 | 0.235 | 0.212 |
| 8 | 1.075 | 0.982 |
| 32 | 4.476 | 3.959 |
| 64 | 7.470 | 7.220 |
| 127 | 15.296 | 12.090 |

The two complete-tick runs per implementation are shown separately rather than
collapsed into a claimed speedup. Load variation is substantial; these results
do **not** establish a reliable whole-tick or FPS improvement. The isolated
evaluator and the removed repeated geometry work are the narrower benefit.

| Workload | Actors | Arrivals at 600 ticks | Original median tick, two runs (ms) | Optimized median tick, two runs (ms) |
| --- | ---: | ---: | ---: | ---: |
| head_on | 32 | 17 | 3.733 / 2.928 | 3.723 / 3.481 |
| head_on | 64 | 3 | 8.091 / 7.466 | 8.509 / 9.452 |
| head_on | 128 | 0 | 18.577 / 17.201 | 17.899 / 19.065 |
| crossing | 32 | 19 | 3.559 / 3.345 | 3.751 / 3.214 |
| crossing | 64 | 6 | 8.280 / 7.830 | 8.945 / 7.269 |
| crossing | 128 | 0 | 17.996 / 16.945 | 18.807 / 16.239 |
| doorway | 32 | 0 | 4.463 / 4.274 | 4.924 / 3.523 |
| doorway | 64 | 0 | 8.048 / 7.112 | 10.126 / 7.447 |
| doorway | 128 | 0 | 18.939 / 16.123 | 20.196 / 16.405 |

Dense opposing/crossing crowds and the doorway still make poor progress. This
change preserves that behavior deliberately; a passing replay test does not mean
a crowd can clear a bottleneck. The optional [reserved passage bridge](navigation-passages.md) now adds explicit
FIFO admission and waiting/blocked observations for authored X/Z walking passages.
It does not change these uncoordinated crowd measurements or guarantee arbitrary
layouts drain.

The 128-actor crossing profile records these totals over 120 measured ticks after
180 warmup ticks. Phase times include preemption; they identify candidate areas
for further investigation, not savings attributable solely to this change.

| Phase/system | Original total (ms) | Optimized total (ms) |
| --- | ---: | ---: |
| `world_validation` | 497.545 | 501.288 |
| `navigation.follow` | 460.935 | 444.653 |
| `restore_validation` | 327.912 | 321.888 |
| `physics.step` | 292.743 | 289.239 |

The [source-pinned acceptance record](../evidence/navigation-crowds-acceptance.json) includes
the native/Wasm proof, 45 focused regressions, 2,304 bitwise evaluator comparisons,
Clippy, current CLI/web builds and the paired timing reports. Raw logs, traces
and the before/after comparison are retained locally under
`test-results/navigation-crowd-performance-20261101/`. GPU/browser rendering and
the pending native-window/iOS checks on the parent PR are outside this CPU proof.
