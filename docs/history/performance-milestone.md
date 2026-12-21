# Campaign performance milestone

## Frozen protocol, 2026-10-06

This is an active Signal Run campaign workload, separate from the earlier idle-game
measurements and from agent trial scoring. The baseline uses the retained standalone
release in `test-results/worlds/player-current` (release `81f2dd89…`, world
`d092b4fe…`) before optimization. Every report pins the complete export inventory,
1813-tick campaign tape, harness, protocol, browser and machine conditions.

Targets are fixed before samples: at 1920×1080 CSS canvas pixels, DPR 1, require
nearest-rank p95 foreground RAF interval ≤17 ms (16.67 ms nominal 60 Hz plus 0.33 ms
clock/refresh rounding allowance), every active interval <100 ms, fewer than 1% of
active intervals >33.4 ms, zero discarded active simulation time, and completed
simulation progress within two ticks of 60 Hz times matching active elapsed time
(the final measurement domains are specified below). Report p50,
p95, p99, worst and all raw intervals. The allowance does not excuse missed frames.
A 120 Hz display may produce faster frames; no display-refresh emulation is applied.
RAF measures browser callback opportunities, not confirmed physical display scanout
or GPU completion. CPU submission timings are a separate attribution measure.

The baseline contains one ordinary and one instrumented 120-active-second run on each
required hardware backend (WebGPU and WebGL2). The final cohort contains three
ordinary and one instrumented run per backend. These are deliberately unequal sample
sizes: compare each sample and distribution without presenting paired confidence
claims from one baseline sample. Instrumented runs enable the existing `measure=1`
phase collector; ordinary runs omit it. Both have the same lightweight external RAF,
input-tape and progress observer. Neither is literally zero-overhead measurement.

The benchmark injects only logical inputs through the existing `GameHost.input`
boundary; the retained player owns its unchanged real RAF/fixed-step loop, renderer,
asset admission and campaign transitions. The complete original campaign includes
combat, an imported weighted character and four scene transitions. It repeats using
the player's Restart control. At tick 500 of the first campaign, actual Pause, Save,
Load and Resume controls exercise IndexedDB and candidate admission. No gameplay
state is synthesized, no simulation ticks run faster than the player's own loop,
and enemies, quality, content and validation remain unchanged. Campaign completion
snapshots and progress assertions are retained. A partial last repetition is reported.

Report both inclusive wall-clock intervals and active-play intervals. The inclusive
RAF distribution starts after warmup and retains transition admission, deliberate
save/restore and restart intervals; they cannot disappear into pause filters.
Navigation-to-first-draw startup is reported separately, outside that distribution.
Any unrequested pause, hidden document, runtime fault, incomplete campaign, backend
mismatch or unexplained network delivery error is a failed validity check. Startup
is fresh browser/context navigation to first submitted render, plus first admitted
logical input; this loopback baseline does not claim the design's 30-trial, 20 Mbps / 50 ms
cold internet startup gate. Shared OS/driver caches are not evicted.

Memory reports distinguish Wasm linear memory, Chromium JS heap metrics and renderer
allocation counters. The design's 128 MiB Wasm / 128 MiB tracked-GPU targets apply to
those counters only; neither establishes total GPU residency or browser process
physical memory. Retention is observed at repeated hub/mission boundaries, including
asset/texture caches, audio buffers/voices and input state. Audio is opt-in and stays
disabled in this baseline; zero voices does not prove active-audio retention.

Hardware: Apple M5 Pro, 18 logical CPUs, 48 GiB RAM, macOS; exact OS/browser/GPU/power
metadata is stored per run. No team-owned compilation or competing benchmark is
allowed during samples. Unrelated applications remain untouched. The initial
inspection found active QEMU, iOS simulators and Godot; per-run process snapshots
record that uncontrolled contention. Budgets are still scored from actual measured
values, without a quiet-device or universal hardware claim. Software CI is functional
coverage only and never substitutes for these hardware measurements.

Primary API references: [RAF callback semantics](https://developer.mozilla.org/en-US/docs/Web/API/Window/requestAnimationFrame)
and [Chromium performance metrics](https://chromedevtools.github.io/devtools-protocol/tot/Performance/).

## Retained baseline observations

`test-results/performance-campaign/baseline-01` contains an interrupted observer
attempt with zero completed samples. The observer had retained a prepared rendering
candidate that admission consumes. It is not a game-performance result. The corrected
four-run baseline is retained under `baseline-02`, including original harness/probe/
protocol/tape copies and the complete raw report. Its compact summary SHA256 is
`e4c65955dd6636bb25bc464dadd19394b9c0d194d8005e030c579cfde709b776`.

All four runs completed three full campaigns plus a partial fourth and passed complete
snapshot equality through UI save/load. Chrome 154.0.8037.98 used a roughly 120 Hz
foreground callback cadence on the named M5 Pro. The actual baseline canvas ended at
1920×1081 due a one-pixel sizing error; the final harness fixes the CSS grid at exactly
1920×1080. This baseline therefore does not establish the exact design resolution gate.

| Baseline run        | Active RAF p95 / p99 | Active maximum | Inclusive maximum |
| ------------------- | -------------------: | -------------: | ----------------: |
| WebGPU ordinary     |       10.3 / 16.9 ms |        91.8 ms |          141.4 ms |
| WebGPU instrumented |       10.3 / 16.7 ms |        91.6 ms |          116.5 ms |
| WebGL2 ordinary     |       10.4 / 16.9 ms |        91.9 ms |          116.5 ms |
| WebGL2 instrumented |       10.4 / 16.9 ms |        91.6 ms |          158.3 ms |

Each inclusive interval above 100 ms overlaps the deliberate save/restore operation.
That is temporal attribution, not proof of a particular CPU phase. The legacy CPU
collector retained its first 7,200 frames, about 60 seconds at 120 Hz, so its quantiles are
not whole 120-second quantiles. Within that retained window, simulation p95 was
10.4 ms (WebGPU) / 11.6 ms (WebGL2), versus 0.4 / 0.5 ms render submission. Instrumented runs
reported zero clamp loss. The earlier RAF-endpoint progress estimate misses short
transition suspensions and cannot establish zero total discarded time.

Observed Wasm memory plateaued after the first repeat at 49.625 MiB on WebGPU and
49.9375–50.0625 MiB on WebGL2. Sampled District mesh-cache counts remained 2 and
hub/Yard counts 1 through repeats 1–3; embedded texture storage remained 5,592,404 bytes.
These are observed bounded counters, not a long-duration leak proof or total GPU
residency. Audio remained disabled. JS heap includes benchmark arrays and retained
complete campaign snapshots, which are distinct from engine retention.

The subsequent 40-second `lifecycle-before-01` diagnostic used the new bounded public
profiler before optimization. It preserved one full campaign and exact UI save/load
state. Its clock accepted 40.1272 seconds and completed 2,403 ticks (40.05 seconds), with
0.0779333 seconds lost through resets, zero clamp loss and zero overload loss. This
fails the frozen no-discard/progress gate. The observer now queues deliberate pauses
after the host completes its fixed-step frame; the original baseline observer's
in-step pause boundary must not be used as engine clock-loss evidence.

Candidate construction was observed three times, mean 78.23 ms and maximum 99.1 ms.
One restore took 48.1 ms; save serialization 29.8 ms; asynchronous save storage 18.8 ms;
load storage 6.9 ms. First draw submission averaged 0.25 ms over two calls. These small
samples identify a candidate construction/restore cost; they are not population
latency percentiles. Lifecycle asset/storage spans measure wall time and may overlap
RAF work. The full phase and counter reports remain in the raw artifact.

## Harness controls and final observation contract

`performance-campaign.mjs` accepts `--runs 3 --instrumented-runs 1 --mode both` for the
final cohort, preserving the unequal ordinary/instrumented counts. The harness fixes
canvas layout independently of the player's control-bar height, records scene IDs
from the world session, and labels precise prepared-scene admission spans. Deliberate
pause controls run after the host's fixed-step frame, with any neutral overshoot
recorded, avoiding a reentrant clock reset inside a completed simulation step.

`check-performance-campaign.mjs` retains pure negative controls for a half-rate
simulation, a self-consistent half-speed host clock against independent elapsed time,
a two-second foreground freeze, reset loss and missing accounting. Real-browser
negative controls are explicit `--negative-control half-rate|freeze` runs in separate
outputs; they never modify packaged game bytes. A failed or incomplete observation
must remain visible. Workload validity and budget success are separate report fields.

### Progress-domain correction frozen before final measurements

The original whole-run RAF proxy removed entire intervals overlapping transitions
or UI operations, while its tick numerator still included successful initiating
ticks. Those are different domains. Accumulating that discrepancy across campaign
repetitions can falsely exceed two ticks even when the host advances at 60 Hz. The
raw proxy and its discrepancy remain in every final report as diagnostics; they
are **not** an exact global wall-time progress guarantee.

Final progress acceptance therefore requires all of the following, without changing
the pacing targets or allowing discarded time:

- The host clock conserves accepted time at both measurement endpoints:
  accepted = consumed + accumulator + overload loss + reset loss. Independently
  recomputed and reported residuals must be finite and within one microsecond,
  solely for floating-point summation error.
- The sum of clamp, overload and reset losses during measurement is zero (within
  1 ns numerical tolerance), and host simulated ticks equal the probe's observed
  successful Wasm steps. Actual ticks must be within two of accepted seconds × 60.
- Each uninterrupted active segment lasting at least one second compares tick
  deltas from its exact endpoints with independent browser RAF elapsed time. Every
  such segment must stay within two ticks of 60 Hz. Reports retain each segment's
  duration, endpoints and error; at least one qualifying segment is required.

This is a transparent measurement correction before the final cohort, not a
retrospective change to retained baseline reports. Pure controls reject a
self-consistent half-speed host against the external segment clock, a two-second
foreground freeze, discarded reset time, an unbalanced ledger and missing counters.
Separate browser controls must also demonstrate actual half-rate progress and an
actual foreground freeze before accepting the final harness. The old baseline has
no complete host ledger and cannot receive this stronger progress certification.

### Retained startup-only delivery observation, revision 2

The baseline recorded page errors and server requests, but did not capture browser
request-failure or console events; it cannot certify transport cleanliness. The first
real half-rate control correctly failed the progress gate but also retained a strict
validity failure for a startup `world.json` CDP abort. That original result remains
unchanged. The freeze control was valid and rejected its actual two-second stall.

Before the final cohort, the existing request-bound reader observer was added for
the single startup `world.json` fetch only. It neither clones nor tees the Response,
issues another fetch, nor reads extra chunks. Observation copies and asynchronous
hashing add startup overhead, which is disclosed and included in startup latency.
Chunk copies are released at EOF, the digest must settle before active measurement,
and the report retains capture-wait and fetch-to-EOF wall durations. Those durations
do not isolate the observer's CPU overhead.

Acceptance requires exactly one corresponding request and reader, status 200,
complete EOF, exact pinned byte count and SHA-256, no cancellation/overflow/read
error, and the parsed runtime's admitted world revision matching the export. An
exactly correlated abort may then be classified as delivery-complete, while its
raw CDP failure remains visible and `transport_events_clean` remains false. Other
request failures and console errors still invalidate the run. Later asset/transition
requests receive no byte observer, keeping this added work outside active timing.
Timing evidence survives a failed validity check. Both real negative controls run
again under this final observation protocol; the earlier attempts remain retained.

### Complete pinned-payload observation, revision 3

The revision 2 controls both behaved correctly. Its final cohort, `final-01`, then
retained one invalid WebGPU ordinary run with an unobserved character-asset abort
and two valid WebGPU runs. The cohort was stopped after those three completed runs;
it is incomplete and remains unchanged. The character asset is referenced by the
hub and fetched during startup. The ramp asset can be fetched again after transitions.

For the complete `final-02` cohort, the same reader observer therefore covers exact
pinned manifest, world and asset paths. Its conservative request-instance matching,
EOF, byte-count and SHA requirements are unchanged. Startup observation must settle
before measurement. Later reader copying and asynchronous hashing remain inside the
recorded transition/lifecycle intervals, and reports quantify startup and subsequent
request/byte counts. That extra instrumentation differs from the original baseline;
its CPU overhead is not isolated, and timing comparisons must retain this caveat.
Raw transport failures remain visible, even when exact delivery evidence explains
them. Unexplained failures still invalidate a run. Both empirical controls repeat
before the complete cohort under these same observation conditions.

The overall acceptance summary requires the full requested cohort, workload validity,
all active pacing/clock checks and finite observed memory within the declared limits.
It rejects missing or over-budget samples. The tracked render sum contains reported
mesh CPU/GPU residency, texture storage and scene-color storage; it is a conservative
partial counter, not total GPU residency or a between-sample peak guarantee. Earlier
raw `performance_gate_passed` fields covered only active pacing/clock and are labeled
as such in the offline summary. Inclusive lifecycle stalls remain a separate reported
gate; they do not disappear when active pacing passes.

## Summarizing retained evidence

`scripts/performance-campaign-summary.py` writes a descriptive summary to a fresh
output path. It preserves the report's recorded verdict and gate scope; it does not
recompute acceptance or give older reports stronger certification. Its version 3
format distinguishes complete ledger/segment observations, partial observations and
missing clock evidence. The global boundary proxy remains a diagnostic alongside
the recorded ledger, rather than being described as unmeasured reset loss.

Retention groups use recorded restart completion timestamps, not multiples of the
campaign tape length. Missing restart history is distinct from a retained history
with no completed restarts. Empty, missing or nonfinite resource observations stay
unknown; they do not become zero-byte peaks. These sampled counters still cannot
establish between-sample peaks or long-duration retention. Interrupted runs remain
distinct from completed runs that failed validity checks.

The pure regression checks require only Python's standard library:

```sh
python3 scripts/check-performance-campaign-summary.py
```

This tooling refinement preserves all prior raw reports, their reproduction copies,
their existing summaries and the portable `docs/evidence/performance-campaign.json` evidence.
It does not change the frozen thresholds or retrospectively regrade the cohort.
New summaries use a new output path, record both input and summarizer hashes, and
refuse to overwrite existing files. Use `performance-campaign-acceptance.mjs` for
explicit offline acceptance assessment rather than treating a descriptive summary
as an independent verdict.
