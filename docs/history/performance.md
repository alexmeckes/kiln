# Web packaging and performance evidence

## Authored animation sampling

A public seek on a dense translation track used to copy every keyframe. The
player now borrows the clip to sample its tracks. Its temporary values scale
with the number of tracks sampled. The tick system also skips paused clips
before reading their tracks and copies marker names only when they fire.

In a native debug run, 64 seeks on the same linear motion produced these
allocation counts. The counter covers the public seek and sampled pose lookup.
Setup, checkpoint creation and world validation happen outside that interval.

| Authored keys | Previous calls | Current calls | Previous bytes requested | Current bytes requested |
| ---: | ---: | ---: | ---: | ---: |
| 2 | 704 | 512 | 52,736 | 47,104 |
| 2,048 | 131,648 | 512 | 5,814,272 | 47,104 |

Run `cargo run --locked -j2 -p engine_features --example animation_sampling_allocations`.
The check verifies every sampled translation and requires identical allocation
counts and bytes for the sparse and dense versions. Use the existing
[animation fixture](../architecture/feature-bundles.md#authored-keyframe-animation) to check
native/Wasm playback and checkpoint continuation.

## Returning large test reports

Workshop's 12-case `engine test` took **9.17 s** with buffered JSON output,
down from **9.46 s**, and peak resident memory fell from **201 to 153 MiB**.
These are medians of five alternating warm pairs after one warmup pair on
one Mac. The selected worker sent 8.66 MB to the coordinator, down from
23.84 MB. All twelve case results matched, including save continuation.
Public output kept its indentation. A smaller scene inspection produced the
same 568,729 bytes and took 364 ms versus 332 ms in this trial.

The Workshop native scenario worker also reuses owned snapshot and UI evidence
when assembling checkpoint results. Across five alternating warm pairs on one Mac,
its complete 12-case suite took 4.78 s before and 4.73 s after. Compact output took
4.73 s before and 4.67 s after. The single Focus case stayed at about 0.85 s.
Both implementations returned identical full and compact evidence, including
failed assertions, a reordered UI request and save continuation. These timings
cover the scenario worker and exclude Cargo tests.

Moving completed case results directly into the suite report reduced peak
resident memory for the full public Workshop test from **152.5 to 100.9 MiB**.
Elapsed time was essentially flat at 9.20 s before and 9.19 s after. The full
scenario worker alone went from 152.2 to 100.2 MiB. The compact worker used
about 51 MiB in both versions. These are medians of five alternating warm pairs
on one Mac, measured with `/usr/bin/time -l`. All 12 case results matched. A
declaration edit during the second case invalidated the run and returned the
same 12 completed case results under the original suite ID.

## Rebuilding after a CLI-only SDK edit

A warm Workshop dev build after an edit confined to CLI code took **5.53 s**,
down from **7.71 s**. Cargo compiled one native wrapper and the build reused
the published Wasm byte for byte. The previous SDK compiled both wrappers
and rejected the original save. With the narrower dependency classification,
the original save continued to the same state on native and Wasm. An old
authoring query still failed its guard, and a fresh query succeeded.

These are single rebuilds on one Mac. A second candidate run took 5.83 s.
With the Cargo cache removed, a native rebuild took 280 s and still reused
the published Wasm. Reading build status became more expensive on this
fixture, from 203 to 223 ms across seven warm paired observations. Edits to
the actual game, to desktop code consumed by mobile, and to CLI code after
adding it as a game dependency each changed the simulation identity.
See the [build identity contract](../architecture/build-identities.md) for the upgrade boundary.

Tightening the Rust include scan brought warm Workshop `build-status` from
**223 to 204 ms** across eleven paired observations on identical sources.
The source observation itself fell from **192 to 172 ms**. Ordinary identifiers
such as `include_runtime` can skip tokenization. Literal macros, conditional
module paths and ambiguous syntax still go through the dependency scanner.
Both implementations returned identical build status and input digests.

In a second paired Workshop trial, skipping conditional derives that cannot
assign a module path reduced warm status from **205 to 195 ms** and source
observation from **174 to 164 ms**. Both SDKs produced identical dev and
release input digests. Conditional module paths with comments or nested
attributes still received full parsing.

Parsing short SDK include lists during the parallel source scan reduced
Workshop status from **190 to 153 ms** in eleven further warm pairs. Source
observation fell from **160 to 122 ms**. Seven separate resource measurements
gave median peak memory of 25.9 and 26.2 MiB respectively. The index lasts
one observation. Relative paths resolve at each consuming file, and a pinned
read still rejects a change between scanning and dependency resolution.

## Native authoring after compiler-cache cleanup

With Workshop's dev publication intact and its compiler cache absent, discovering
the Focus action took **1.67 s** through the retained worker. The previous SDK
took **275.75 s** to return the same result from the same starting publication
and rebuilt about 3 GiB of Cargo output. These were single command-to-result
observations on one Mac. A separate cold control took 276.34 s.

On the retained worker, scene inspection took 1.03 s, a two-viewport UI check
1.21 s and a guarded scene edit 1.20 s. With broken Rust source, retrying the
committed edit returned its original receipt in 8 ms. None of these operations
created a compiler cache. A changed Rust source took the normal Cargo path.
Changing a packaged asset during an edit or a same-size Rust source during
inspection rejected the in-flight operation. The original scene and build
selection were restored and the native/Wasm save continuation passed.
See the [native authoring contract](../guides/native-authoring.md) for reuse conditions.

For repeated authoring commands on the same retained Workshop worker, the SDK
now rechecks the dependency graph it resolved on entry. Median Focus discovery
fell from **950 to 812 ms**, and scene inspection from **944 to 808 ms**. These
were six warm measurements per command and SDK after one warmup, alternating
order on one Mac. Both SDKs returned identical results and authoring contexts.
The worker independently resolves the graph on entry and rechecks source bytes,
file membership, path lookups, environment and executable identity before
returning a read or committing an edit. A Rust edit that preserved size and
mtime after worker admission rejected both operations and left the scene intact.

## Checking and listing authored scenes

Checking Workshop's entry scene with `engine check` took **353 ms** after
skipping game startup, down from **392 ms**. Each median uses six warm
invocations after one warmup, alternating both SDKs on the same compiled
game. A counter in the fixture's native startup system recorded one call
per check before the change and zero afterward. Both versions returned
identical edit guards and rejected the same invalid game component. Full
inspection still invoked startup and returned its runtime catalog.

Studio's validated scene request took **54 ms** and returned **33,015 bytes**
on the same Workshop fixture. Full inspection took **85 ms** and returned
**291,029 bytes**. These are nine warm alternating requests per route on one
service. Both returned the same authored scene and original edit guards.
On WebGL and WebGPU, Studio used those guards to save and undo an edit,
loaded an external edit after Play stopped, and preserved a local draft when
an older response arrived.

On Workshop, the median warm `GET /api/project` request fell from **179 to
156 ms** for one scene and from **943 to 551 ms** for 16 scenes. Each median
uses five requests after one warmup on one Mac. The larger fixture contained
15 Workshop scenes and one invalid JSON file. Discovery still validates each
scene with the selected application and reports individual errors. It skips
building a full inspection response and hashing a validation catalog for each
scene row. The project capabilities still report the current catalog once.

Both versions returned the same scene rows, project revision, assets and invalid
scene diagnostic. The build record and its corresponding capabilities catalog
identified each version's publication. Workshop's native/Wasm state and save
continuation passed.

## Idle Studio watcher CPU

On Workshop, the dev watcher used **1.33 CPU seconds per ten wall seconds**
after reusing dependency resolution across unchanged polls. The previous watcher
used 2.87 CPU seconds. Each median comes from three ten-second samples on one
Mac using the same game publication, with no browser connected. These numbers
measure the supervisor process alone.

A same-size Rust edit with its original mtime triggered a rebuild and served a
new application stamp. An invalid manifest produced a diagnostic while the
last-good player stayed available. A compiler failure preserved that player,
and restoring the original source returned the service to ready. When its child
was terminated during a separate invalid manifest edit, the supervisor reported
the exit. Workshop's native/Wasm state and save continuation also passed.

The Studio service also checks for changes when the browser calls `/api/reload`.
In a separate Workshop comparison, the median warm HTTP request fell from
**107.4 ms to 48.8 ms**. Median service CPU for nine requests fell from 1.53 s
to 0.92 s. Each worker served the same publication on the same Mac for three
groups of nine requests. Timings exclude the interval between browser polls.
Full responses matched the uncached build-status operation after scene edits,
a same-size Rust edit with its mtime restored, and manifest repair. Chromium
observed two automatic polls on the rendered Workshop scene. Native/Wasm state
and save continuation passed on the same publication.

## Rechecking a warm build before play

Seven alternating Workshop pairs compared the same in-memory launcher before
and after reusing source dependency resolution during the final warm-build
check. Each run rehashed the source inventory and verified the same immutable
game publication. Median command-to-ready time on one Mac fell from 968 to
845 ms, and command-to-playable-frame in Chromium/WebGL fell from 1,565 to
1,442 ms. Command to observed delivery fell from 4,486 to 4,366 ms. All 14 runs
reached the same lane with real keyboard input and both launchers served the
same bytes. The native/Wasm conformance and save continuation check passed.

Four additional public build runs edited a source with unchanged size and
mtime, added a source, removed a source, or changed the manifest build settings
after artifact verification began. Each returned `build_inputs_changed` and
preserved both selected and dev publication records. The check used a retained
publication after its private compiler cache was retired.

## Warm standalone dev launch

Five alternating launcher pairs on one Mac used the same Workshop dev publication
and Chromium 158/WebGL. The baseline launcher requested the worker's durable
directory export. The updated launcher requested the same admitted game as
in-memory documents and content hashes. Both served identical bytes at all 37
advertised URLs, including the Wasm and both asset aliases. Real keyboard input
reproduced the seeded wrong delivery lane in all ten runs.

| Median elapsed time | Directory handoff | Direct handoff |
| --- | ---: | ---: |
| Command to ready URL | 1,301 ms | 986 ms |
| Command to first observed playable frame | 1,889 ms | 1,573 ms |
| Playable frame to delivery result | 2,925 ms | 2,924 ms |
| Command to delivery result | 4,812 ms | 4,496 ms |

In three preliminary launches, watching the original export directory showed
356–367 ms from its creation to package publication and another 18–19 ms to URL
readiness. The direct handoff saves the per-file durable writes and readback.
Source and build verification, game admission and hash checks still run before
the URL appears. The 316 ms improvement to a playable frame measures a warm
launcher with Chromium already running and a fresh browser context per run.

Use the [Workshop comparison](../../scripts/README.md#manual-play-comparison) with
`--baseline-engine` to repeat the same-publication check.

## Workshop standalone dev play and Studio

Three paired Chromium/WebGL runs on one Mac used the same warm Workshop dev
publication and a fresh browser context per launch. The order alternated by pair.
Each run held A, launched and missed, returned to center with D and delivered
with Space. With the seeded shot-count regression, both players moved the gate
to lane `+2`. A separate control pair restored Workshop's score-based rule and
both players moved the gate to `−2`.

| Median elapsed time | Studio (`engine dev`) | Standalone (`engine play --target web --profile dev`) |
| --- | ---: | ---: |
| Command to ready URL | 622 ms | 1,274 ms |
| URL to first observed playable frame | 1,173 ms | 590 ms |
| Playable frame to delivery result | 2,918 ms | 2,918 ms |
| Command to delivery result | 4,715 ms | 4,781 ms |

Standalone loaded sooner once it advertised a URL. Preparing the standalone
package took longer before readiness, leaving end-to-end time within 66 ms in
this sample. The frame observation requires a submitted frame and an advancing
simulation. Studio's measurement includes clicking Play. Chromium was already
running and the build was warm. The logs confirmed reuse of all three artifacts
(native, Wasm and web) on every measured launch.

Run the [Workshop launch comparison](../../scripts/README.md#manual-play-comparison)
to repeat the timings on another host.

## Workshop validation profile and rejected theme cache — 2026-11-13

**The runtime optimization from this pass was rejected.** Eight alternating
Node-Wasm comparisons did not establish a speedup. The baseline implementation
is retained; this section records the bottleneck and the unsuccessful experiment.

Profiling the existing Workshop game found world validation accounted for about
60% of tick time and restore validation another 23–24% in native dev runs.
The idle and completion scenarios had median ticks of 0.918 and 0.894 ms.
Physics accounted for about 4–5% and the UI system under 2%. These are instrumented
CPU timings on a busy machine; do not add the profiler's `outside_tick` series
to tick totals or interpret these figures as rendered frame times.

A CPU sample located repeated shared-theme decoding within scene validation.
The prototype decoded each referenced theme once per immutable authored layout
read instead of once per consumer, and borrowed JSON instead of cloning it.
It retained every rule validation and discarded the cache after the read.
The two added tests covered edits/deletion and invalid unused rules. Correctness
passed, but the resulting whole-suite measurements did not justify retaining it:

| Comparison | Baseline median | Prototype median |
| --- | --- | --- |
| First three pairs | 12.166 s | 14.491 s |
| Five-pair confirmation | 14.055 s | 13.805 s |
| All eight pairs | 12.937 s | 13.986 s |

The prototype was slower in six of eight pairs; the combined median was 8.1%
higher. Host variation is substantial (one baseline run took 18.6 s), so this is
not a universal regression estimate. It is sufficient reason not to ship the
prototype as a performance improvement. Its patch and both sets of measurements
are preserved in the [acceptance record](../evidence/workshop-theme-performance.json).

Both builds passed all 12 declared Workshop native/Wasm scenarios: exact
snapshots, native and Wasm JSON save continuation, native saves loaded in Wasm,
and declared live UI observations. Cross-build comparisons also matched complete
native snapshots and UI reports. The prototype passed 71 focused UI tests,
native/Wasm feature Clippy, formatting and 54 host checks. No GPU, browser-pixel,
shipping-release or FPS improvement is claimed.

The strict native profile comparison correctly rejected these project builds:
their application and catalog identities change with SDK source changes. Its
guards remain intact. Separate native profiles provide attribution, not a paired
speedup claim. Use the retained-build replay helper for this case; it checks
same-build saves and complete cross-build state, not cross-build save migration.

To reproduce, retain fresh dev builds of Workshop before/after a change and the
same `engine test-suite --project examples/workshop-game` result. Run
`scripts/verify-simulation.mjs` for each build, retaining its build JSON and output
folder. After compilation stops:

```sh
node scripts/compare-runtime-replay.mjs --project examples/workshop-game \
  --baseline BASELINE_BUILD.json --candidate CANDIDATE_BUILD.json \
  --baseline-evidence BASELINE_SIMULATION --candidate-evidence CANDIDATE_SIMULATION \
  --output NEW_DIRECTORY --pairs 3
```

For native attribution use `engine profile` with the idle/completion scenario,
three measured runs and one warmup; omit `checkpoint_at` and `ui_observations`
from that profiling request only. Keep the original save/UI assertions in the
separate full-suite verification. The owned proof removed 8.24 GiB of compiler
cache and obsolete publications through `finish_proof`, preserving both measured
builds, sources, reports and saves. Cleanup happened before the keep/revert
decision in this trial, so the rollback incurred a cold build. Future trials
should keep one project-private cache through the decision and any restoration,
then call `finish_proof` from the overall trial's `finally` block. Do not create
extra caches for each comparison or leave the investigation cache indefinitely.

The restored baseline has the same source hash, publication ID, native bytes and
Wasm bytes as the original. Despite that, rollback compiled Wasm for 297.8 s and
native code for 373.3 s: build reuse currently checks the saved publication for
that profile, not an older matching publication. A concrete edit-loop follow-up
is verified historical-publication reuse, with complete input/target/profile
identity, payload verification and a final source recheck before selection.
The final cleanup removed the regenerated 6.19 GiB private cache and 519 MiB of
completed SDK test executables. Reports, saves and measured publications remain;
total evidence usage is under its 8 GiB budget.

## Component validation in the full tick — 2026-12-11

On the direct live-validation path, each pass resolves validators and escapes
component names once per type. Entities sharing an archetype reuse the same
missing-component checks. Validation still runs every tick in diagnostic order.

Run `scripts/compare-runtime-performance.py` with `--runtime-only` and the
[paired executable procedure](#validation-lookup-and-diagnostic-allocation--2026-10-16).
On arm64 macOS, three alternating release pairs produced these medians for
the flat 1,000-entity fixture. Complete recorded states matched in every pair.

| CPU measure | Before | After |
| --- | ---: | ---: |
| Full tick, median | 0.290 ms | 0.177 ms |
| Full tick, p95 | 0.375 ms | 0.219 ms |
| World validation, median | 0.234 ms | 0.107 ms |
| Ticks per second across measured intervals | 3,216 | 5,490 |

The one-entity median stayed near 0.048 ms. These figures cover a synthetic
CPU workload. Games with physics or other validators can take a different
path. Measure rendering and host work separately.

For a game workload, build Signal Run with the desired profile and run
`node scripts/check-animation-controller-browser.mjs --output NEW_DIRECTORY --backend all`.
The report breaks `frame_work_ms` into input, one Wasm simulation step and
presentation (camera, UI and draw submission) in `frame_phases_ms` for each
backend. `wasm_linear_memory_bytes` records final capacity. Timings exclude
animation-frame waits, GPU completion, save probes and screenshots. Compare
matching build profiles and machine load before drawing conclusions about
release performance.

## Compare retained releases

Run [the selected release check](../guides/game-verification.md#replay-the-selected-release)
when each build is current. Set `$BEFORE` and `$AFTER` to the two replay
output directories. Keep both complete publications at their original
`$PROJECT/.engine/builds/<build_id>/` paths recorded in `build.json`.
The comparison accepts up to 100,000 total input frames per side across
the entire suite. The game manifest, scenario files and
referenced scenes must still match the captured inputs. Use a trusted checkout
and trusted builds. This comparison loads both sets of generated bindings.

```sh
node scripts/compare-runtime-replay.mjs --project "$PROJECT" \
  --baseline "$BEFORE/build.json" --baseline-evidence "$BEFORE" \
  --candidate "$AFTER/build.json" --candidate-evidence "$AFTER" \
  --output test-results/replay-pairs --pairs 3
```

The comparison checks both complete release publications and uses their
verified bytes. It reads the original native replies and world bundles in
plain or gzip form, validates session members and replays the resolved input
tape for scenarios with a platform mock. Each side must reproduce its own
accepted snapshot, live UI observations and save continuation. Both sides
must agree on the input tape, complete native final snapshot and UI evidence.
Previously captured development evidence still supports single-scene cases
with directly executed native scenarios.

Follow `runtime_replay` events on stderr to see which build and scenario are
loading, profiling or replaying. Case indices start at one. The `pair` field
starts at zero and matches the completed timings on stdout. Replay timing
starts after the progress event.

The report separates Wasm profiling from paired Node replay times. Each run
includes runtime construction, stepping, observations, checkpoint checks and
the restored runs. Check `same_wasm` before interpreting the numbers. An
identical pair can exercise the harness but cannot establish an optimization.
This check uses historical publications and leaves today's selection alone.
Rerun the selected release check to establish current gameplay results.

## Signal Run simulation

Use two trusted release publications of `examples/action-game` on the same
machine. Run the first command on each revision and retain the complete
parent directory of `result.web` under its original build ID. Keep the
mission and scene unchanged.

```sh
target/debug/engine --compact build --project examples/action-game --profile release
node scripts/benchmark-signal-wasm.mjs BEFORE_BUILD_DIR AFTER_BUILD_DIR NEW_REPORT.json --phases --chromium --reads
```

The benchmark verifies both complete publications before executing either
factory, then checks their integrity again after the run. It requires the
same build configuration (except job count), Cargo configuration files,
profile overrides and native capture setting. An editor edit can reuse the existing executables under a
new build ID. The comparison rejects identical Wasm payloads and, with
`--native`, identical native binaries.

Node loads verified copies of the bindings and checks the simulation
identity. It warms each build for 120 inputs, then times one
`action_step` per frame of the District mission. Three paired runs switch the
leading build every 12 frames and reverse the starting order between runs.
The report takes the median of the three per-run medians and p95s. Startup,
snapshots, save probes and rendering are outside the timed section.

The optional `--phases` flag runs a fourth, instrumented pair after timing.
`profiled_mean_ms` reports cumulative means across the entire mission for
ticks, world validation, restore validation and animation blending. This
uses the full observation count because the profiler keeps only the latest
240 samples for percentiles. The instrumented run must reach the same
checkpoint and final state as the timing runs.

Add `--chromium` to repeat the three uninstrumented pairs in one headless
Chromium tab. This uses the same release bytes and mission loop as Node.
The browser runs its own warmup and save continuations. All checkpoint and
final state hashes must match Node. Read `summary_ms` for Node and
`chromium.summary_ms` for the browser. The full mission flags work independently.
The browser option requires the [local browser tools](../../scripts/README.md).

Use `--reads` to measure the cost of observing the candidate in Node. It
compares [one mixer component](../guides/game-verification.md#reading-one-live-component),
a digest and a full snapshot. It also reads the mission resource when the
candidate exposes `resource_json`. The candidate needs `component_json`.
A fresh runtime replays 32 warmup and 128 measured inputs. At each tick it
reverses the read order, compares each result to the full state and discards
the snapshot. `reads.ms`
includes Wasm calls and JS decoding. `reads.bytes` counts UTF-8 payloads
over the 128 measured ticks. These numbers exclude the simulation step.

Both builds must produce identical full snapshots at the checkpoint and
mission completion. On the first pair each build also loads its own save,
checks the restored state before advancing and replays the remaining inputs
to the same final snapshot. A passing report
establishes valid comparisons. Inspect the timings separately and confirm
browser performance with the controller check above.

### Timing replay digests

Recorded playtests can check an exact state hash after every input. To
isolate that cost, pass two complete [Signal Run release directories](#signal-run-simulation)
(each the parent of `result.web`) with `--digests`. Add
`--chromium` for a second Wasm host and `--native` to execute both
published binaries on this machine. These options do not build anything.
Use `--reads` and `--phases` in a separate full mission run.

```sh
node scripts/benchmark-signal-wasm.mjs BEFORE_BUILD_DIR AFTER_BUILD_DIR NEW_REPORT.json --digests --chromium --native
```

Each Wasm host runs one pair over the first 160 District inputs. The leading
build alternates every tick. Only the first `state_hash()` after each step
is timed, with 32 warmup ticks and 128 samples per build. Every digest,
including tick zero, must match its own complete snapshot and the other
build. Each release restores its own tick-80 save, checks it before the
next input and matches every replayed digest through tick 160. Complete
snapshots at ticks 80 and 160 and the digest sequence must agree across hosts.

Read the medians and p95s in `summary_ms` and `chromium.summary_ms`.
Both hosts load the same workload bytes. Compare `workload_sha256`,
`scenario_sha256` and `scene_sha256` across runs.
`runs[0].initial_state_hash` covers tick zero separately.
`runs[0].state_hashes_sha256` covers the concatenated lowercase digests for
ticks 1 through 160, including warmup. This short comparison excludes
stepping, rendering, snapshot checks and save processing. Use the full
mission check above for completion and simulation timing.

The optional native check replays the same 160 inputs with all 161 hashes,
including the initial state. It stages only the scene in a temporary directory
outside manifest projects. Each native release must reproduce the full Wasm
endpoint and detect a deliberately changed hash at boundary 11. The native
scenario round-trips its own JSON save and compares the final state after
continuation. A separate native process restores the checkpoint extracted
from that save. It checks tick 80 and all 80 remaining inputs against the
Wasm hashes. The six timed pairs alternate execution order.
`native.summary.median_ms` includes process startup, simulation, replay
checks and output. The extra save and corruption checks run outside the
timed pairs. Compare the two native releases with each other. The Wasm
read timings measure a different operation.

### Comparing retained native releases

Use `--release-builds` to compare two trusted release publication directories.
Use builds from the Wasm benchmark or run `build --profile release --native-only`.
The profiler verifies the publication ID for each build and measures its native
worker. Stage just the mission and scene outside a manifest project so the
selected project worker cannot intercept both invocations.
For Signal Run, these commands create a fresh local evidence directory and
reuse the existing binaries. Run them from the repository root after builds
and competing benchmarks finish.

```sh
mkdir -p test-results
run=$(mktemp -d test-results/signal-profile.XXXXXX)
mkdir -p "$run/fixture/scenes" "$run/fixture/tests"
cp examples/action-game/scenes/main.scene.json "$run/fixture/scenes/"
cp examples/action-game/tests/mission.scenario.json "$run/fixture/tests/"
echo '{"scenario":"tests/mission.scenario.json","runs":1,"warmup_runs":0,"world_validation_stages":true,"restore_validators":true}' > "$run/request.json"
python3 scripts/compare-profile-performance.py --release-builds \
  --baseline BEFORE_BUILD_DIR --candidate AFTER_BUILD_DIR \
  --project "$run/fixture" --request "$run/request.json" --output "$run/native"
```

The helper checks the release input index, publication identity, distinct
native binary hashes, matching application and build options, and direct
execution with full step validation. It compares compiler settings and Cargo
configuration files separately from source edits. It reads only the native
binary and publication metadata. Use the Wasm benchmark to check web payloads.
Simulation hashes can change across builds. Each side must match its own
publication and retain its exact catalog digest throughout all pairs.
The complete runtime catalogs must agree after removing just the verified
`application_identity`. Source revisions, input digests, schedules, profiler
contracts, reference snapshots and sample counts must agree across both sides.

Read `report.json` and the raw profiles in the output directory. Positive
`median_paired_reduction_percent` means less elapsed time. Compare the
individual pairs when machine load varies. These profiles measure elapsed
native simulation time with instrumentation. They exclude rendering and
window presentation. Run `python3 scripts/check-profile-performance.py` to
check the comparison rules without compiling or opening devices.

Full world validation and Signal Run's drone restoration check both used to
serialize the player's animation tracks on every tick. Eligible rigs now lend
their tracks directly to the rig, controller, machine and blend validators.
The overlay check validates replacements from their incoming definitions and
borrows only unchanged components. Opaque validators, declared JSON reads and
out-of-range numbers retain the full serialization path. The engine still
runs semantic checks and emits complete snapshots and saves.

### Shared validation and live reads on 2026-12-12

On a busy Apple Silicon Mac, releases `513ed90ff137` and `c4922ccfd8c9`
replayed the same 1,067 District inputs. Both reached identical full snapshots
at ticks 533 and 1,067, including after save restoration. This comparison
starts with the earlier rig validation and restore overlay improvements
already in place. Treat the historical measurements below as a separate trial.

| Elapsed time per step | Median before → after (ms) | p95 before → after (ms) |
| --- | ---: | ---: |
| Native, six instrumented pairs | 3.43 → 2.77 | 4.45 → 3.66 |
| Wasm in Node, three pairs | 5.28 → 4.48 | 7.18 → 6.09 |
| Wasm in headless Chromium, three pairs | 4.90 → 4.10 | 5.80 → 5.00 |

The table takes the median of each side's per-run measurements. All paired
medians improved. The median of the six paired native percentage reductions
was 18.5%. Native p95 got worse in two of six pairs, so tail latency needs
more samples on an idle machine. The instrumented Node run attributed most
of its change to world validation (mean 2.06 → 1.64 ms) and restore
validation (2.26 → 1.85 ms). The timings include the engine's presentation
update and exclude rendering and display time.

For 128 candidate observations, Node spent a median 26.23 ms to read and
decode a complete snapshot, 0.094 ms to read the mixer component and
0.041 ms to read the mission resource. Total payloads were respectively
226,127,656, 326,475 and 67,366 bytes. Use targeted reads for a specific
predicate. Keep exact full-state comparisons at the verification boundaries.

The [digest trial](#timing-replay-digests) uses a later baseline,
`31a98ac2dddd`, that already has shared scene validation. It compares that
release with `c4922ccfd8c9` on the first 160 inputs. Three paired Wasm runs
reversed the starting release in the middle run. The native check alternated
order over six pairs.

| Replay work | Median before → after | Median paired reduction |
| --- | ---: | ---: |
| Node, one digest read | 19.13 → 12.74 ms | 33.4% |
| Headless Chromium, one digest read | 17.2 → 11.3 ms | 33.0% |
| Native, complete prefix including process startup | 1,912 → 983 ms | 48.6% |

All 161 boundary hashes agreed with the full snapshots. Both native workers
also detected a deliberately wrong hash at input 11. The restored runs
matched at all 81 boundaries starting at tick 80. A single digest is still
substantially more expensive than a targeted read on this scene. Prefer it
for replay divergence checks and use component or resource reads for polling.

### Signal Run measurements on 2026-12-12

On one busy Apple Silicon Mac, the median District mission step was **2.55×
faster** in Node 24.15.0. Individual pairs varied with machine load
but all three reduced median step time by 61–62%. Both builds reached the same
state at frames 533 and 1,067 and after resuming their respective saves.

| Release workload | Median before → after (ms) | p95 before → after (ms) |
| --- | ---: | ---: |
| Node, one Wasm step (three paired missions) | 15.57 → 6.10 | 16.92 → 6.55 |
| Chromium WebGPU, simulation | 20.2 → 7.5 | 21.7 → 9.1 |
| Chromium WebGL, simulation | 21.1 → 6.5 | 23.3 → 7.7 |
| Chromium WebGPU, browser thread frame work | 22.1 → 9.5 | 23.7 → 11.5 |
| Chromium WebGL, browser thread frame work | 23.3 → 8.6 | 25.7 → 10.2 |

The browser rows cover a separate controller input sequence in Chromium 158
at 1280×800 with 121 samples per backend per build. The baseline overlapped
other compilation, so use the
paired Node runs to estimate the improvement. All nine captured states and PNGs
per backend and both save continuations per backend matched across builds.
Browser thread timings exclude GPU completion and cannot establish displayed FPS.

### Reusing checks within a controller operation

A second run on December 12 used the optimized release above (`1986c5a5`)
as its baseline. Controller playback now checks each definition once per
operation, shares its joint lookup through fades and still validates each
sample's clocks. Controller scene validation can reuse a successful live rig
check from that same scene pass. HUD and particle data can stay borrowed when
the active animation, camera and audio validators do not read those payloads.
Popup validation still needs the raw UI element to check tooltip actions.

| District mission, release Wasm | Before (ms) | After (ms) |
| --- | ---: | ---: |
| Median step, three pairs | 8.76 | 7.44 |
| p95 step, three pairs | 11.61 | 9.53 |
| World validation, instrumented mean | 3.63 | 3.17 |
| Restore validation, instrumented mean | 4.33 | 3.74 |
| Animation blending, instrumented mean | 0.87 | 0.44 |

Machine load varied substantially. The baseline's per-run medians ranged
from 5.42 to 11.24 ms. Compare within each pair, where median step time fell
by 15–16%, and avoid comparing absolute times from separate runs. The fourth
pair collected phase timings over 1,067 ticks per build. Both builds matched
at the checkpoint, at mission completion and after same-build save replay.

A separate test loaded both releases in one headless Chromium 158 tab, using
the same warmup, input tape, 12-frame alternation and three pairs. Median
simulation time fell from 13.4 to 11.1 ms and p95 from 14.8 to 12.3 ms. All
checkpoint and final state hashes matched the Node runs. This test excluded
rendering. Separate WebGPU and WebGL input runs overlapped different machine
loads and took longer than the previous session, so they establish visual and
save parity only. All 18 PNGs and four save continuations matched.

### Reusing a projected scene during restore validation

The next comparison used `0fff9012` as the baseline. Signal Run now opts in
to [one read-only projection reuse](../architecture/engine-contracts.md) on full steps. The
drone check replaces entities by ID and validates the resulting scene again.
Only scene construction is shared. The release benchmark above alternated
the same District mission in three pairs on December 12.

| Simulation only, milliseconds per step | Median before → after | p95 before → after |
| --- | ---: | ---: |
| Node 24.15, release Wasm | 6.35 → 5.91 | 8.91 → 8.22 |
| Headless Chromium 158, release Wasm | 6.1 → 5.7 | 7.8 → 7.1 |
| Native, reuse disabled → enabled in one process | 3.72 → 3.35 | 5.26 → 4.71 |

Every pair improved its median. The instrumented Node pair measured mean
restore validation at 2.80 → 2.51 ms and mean total step time at 6.49 →
6.01 ms. The Chromium comparison loaded both builds in one tab and used
the same warmup and input order. Checkpoint and final hashes matched across
both hosts. These timings exclude rendering and do not measure displayed FPS.

Separate native CLI profiles had different machine loads and gave a slower
median overall (2.20 → 2.39 ms). To isolate the effect, a local native probe
linked the same release libraries for both sides, installed the same plugins
as `game::build` and toggled only `enable_restore_overlay_reuse`. It alternated
the two engines every 12 inputs and compared complete snapshots and checkpoints
at ticks 533 and 1,067. The three paired medians fell by 9–10%. A fourth
instrumented pair measured the mean `signal.spawn_definitions` callback at
1.03 → 0.84 ms. Compare within pairs because absolute times varied widely.

All seven scenarios matched native and Wasm state and the prior release's
final snapshot hashes. Each run checked same-build save continuation and
loading a native save in Wasm. Separate WebGPU and WebGL input checks matched
all 18 captured states and PNGs and four save continuations across releases.

### Sharing validator work within a scene

The December 12 comparison used `d79d3517` and `095e3848`. Validators now
share decoded audio and effects data within one immutable pass. UI checks
skip absent components. Eligible live navigation meshes can be borrowed,
and checking valid geometry avoids allocating a second mesh. The benchmark
above replayed all 1,067 inputs using the same warmup and alternation on
each host.

| Release simulation, milliseconds per step | Median before → after | p95 before → after |
| --- | ---: | ---: |
| Node 24.15, Wasm | 8.81 → 7.36 | 10.45 → 8.66 |
| Headless Chromium 158, Wasm | 9.4 → 7.9 | 10.7 → 9.1 |

All six Wasm pairs improved their medians. The additional instrumented
Node pair measured mean world validation at 3.74 → 2.95 ms and restore
validation at 4.32 → 3.56 ms. Checkpoint and final snapshots and same-build
save replays matched. Rendering was outside the timing window.

Six paired native release profiles on the same busy machine improved
median step time by 15–37% per pair, with a median reduction of 22%.
Native p95 was inconclusive. Four pairs improved and two slowed sharply.
Use within-pair comparisons and repeat under the intended load before
setting frame budgets.

### Cost of reading a live simulation

The `--reads` check on the December 12 release with `component_json`
(`45d623ca`) ran in Node 24.15. It compared the District audio mixer and
the authoritative digest against the same full snapshot on all 160 ticks.
The mixer sequence also matched the previous release.

| Observation | Median | p95 | Returned bytes over 128 timed ticks |
| --- | ---: | ---: | ---: |
| Full `state_json()` | 41.79 ms | 46.64 ms | 226,127,656 |
| `component_json()` for the mixer | 0.144 ms | 0.240 ms | 326,475 |
| `state_hash()` | 25.75 ms | 28.92 ms | 8,192 |

Use the component read while waiting for a specific event. The digest is
useful for checking a recorded tick but still processes the complete
authoritative state. Keep full snapshots for comparisons. These figures
measure reads only, and larger components cost more to encode and parse.

Against `d79d3517`, the same release improved median simulation step time
by 15.9–16.4% in each of six Wasm pairs. The median of pair medians was
11.89 → 9.94 ms in Node and 8.8 → 7.4 ms in Chromium. Absolute timings varied
with machine load. All pairs reached the same mission checkpoint and outcome.
The six native pairs improved median step time by 16.6–25.0%, with a median
reduction of 17.1%. Native p95 varied too much between sessions to use as a
performance target.

## Borrowed layout traversal — 2026-11-13

Child sorting compares borrowed IDs instead of constructing owned sort keys.
Overlay, grid and flow rectangle lists borrow IDs from the current tree, and
wrapped flow lines borrow contiguous child slices. Grid/flow output reserves
space for the known child count. Public reports retain owned IDs; ordering,
wrap boundaries and floating-point calculations are unchanged.

Five alternating pairs on the existing four-node grid/text fixture passed the
default strict allocation gates and complete report/checkpoint comparison:

| Operation | Allocation calls before → after | Requested bytes before → after |
| --- | --- | --- |
| World validation | 457 → 453 | 79,253 → 79,109 |
| Complete layout query | 170 → 164 | 83,739 → 83,427 |
| Ordinary tick | 2,461 → 2,457 | 273,358 → 273,214 |

This is a small allocation reduction. Median validation/layout times fell about
0.3% (0.246250 to 0.245459 ms and 0.126083 to 0.125750 ms); tick time rose 2.4%
(0.479708 to 0.491292 ms). Busy-host native dev timings do not establish a CPU or
FPS improvement. The benchmark exercises grid/overlay placement; native regression
tests additionally cover empty, exact-fit and wrapped row/column placement.

The [acceptance record](../evidence/ui-traversal-acceptance.json) preserves source/binary
identities, every paired measurement, complete native/Wasm fixture output and
save continuation. Reproduce with the paired build procedure below and
`scripts/compare-ui-text-work.py` without a stage override.

## Move measured text into layout reports — 2026-11-13

Layout resolution transfers the temporary geometry's text report into its final
element instead of cloning strings, fragments and shaped/bitmap glyph arrays.
Padding, alignment and scroll translation run on the transferred report in their
original order. Popup placement rebuilds its geometry before publication; every
new observation has fresh temporary geometry. No scene or checkpoint is consumed.

Five alternating pairs on the unchanged four-node UI fixture passed the complete
output and allocation gates:

| Operation | Allocation calls before → after | Requested bytes before → after |
| --- | --- | --- |
| World validation | 457 → 457 | 79,253 → 79,253 |
| Complete layout query | 191 → 170 | 85,033 → 83,739 |
| Ordinary tick | 2,461 → 2,461 | 273,358 → 273,358 |

Layout makes 11.0% fewer allocations and requests 1.5% fewer bytes. Median layout
time rose 0.7% (0.170375 to 0.171500 ms), improving in three of five pairs.
Validation and tick medians rose 27.3% and 9.5%, despite unchanged allocation
work in those paths. These busy-host native dev timings do not establish a CPU
speedup; the demonstrated gain is avoiding report-copy allocations.

Use `scripts/compare-ui-text-work.py --improve-stage layout` with the same paired
build procedure below. Both layout allocation metrics must strictly improve;
validation and tick metrics must not regress. Omitting this flag retains the
original strict improvement requirement for all three stages. Negative controls
run with `python3 scripts/test_compare_ui_text_work.py`.

The [acceptance record](../evidence/ui-report-transfer-acceptance.json) retains every pair and
source/binary identities, with complete scalar native/Wasm reports and saved
continuation, shaped text conformance, and popup/bitmap repeated-query tests.

## Text measurement scratch buffers — 2026-11-13

Bundled scalar measurement now borrows plain fallback text, reserves glyph slots
from each normalized span's Unicode scalar count and reserves style slots from
the selected span count. This avoids per-character vector growth and unnecessary
fallback copies. Buffers remain local to each call; validation, line breaking,
floating-point ordering and public reports are unchanged.

Five alternating pairs of the existing four-node UI fixture, using
`scripts/compare-ui-text-work.py`, passed complete-output and allocation gates:

| Operation | Allocation calls before → after | Requested bytes before → after |
| --- | --- | --- |
| World validation | 469 → 457 | 85,652 → 79,253 |
| Complete layout query | 224 → 191 | 103,796 → 85,033 |
| Ordinary tick | 2,473 → 2,461 | 279,757 → 273,358 |

Layout requested 18.1% fewer bytes. Elapsed results were mixed: median validation
time rose 10.2% (0.322583 to 0.355334 ms), layout fell 0.1% (0.161375 to 0.161167 ms)
and tick time fell 5.0% (0.821000 to 0.779584 ms). Each operation regressed in at
least one pair. This is an allocation-work improvement on a busy native dev host,
not an established CPU, live-memory, GPU or frame-rate improvement.

The [acceptance record](../evidence/ui-scratch-acceptance.json) records every pair, source and
binary hashes, complete native/Wasm reports and save-continuation checks. The
comparison uses identical fixture sources and separate allocation/timing samples;
the dimensions-only section below documents the repeatable build procedure.

## Borrowed text normalization — 2026-11-13

Bundled scalar text no longer creates three intermediate normalization strings
for every measured span. Text without CR or tabs borrows its original bytes;
changed text runs only the required replacements. CRLF/CR, tabs, Unicode and
validation order retain the original behavior. The optimization applies to full reports and
internal dimensions-only measurement, without adding retained state.

The comparison reuses the same four-node UI fixture and
`scripts/compare-ui-text-work.py` protocol described below. Baseline and candidate
binaries use identical fixture sources. Allocation instrumentation is separate
from timing; complete reports and initial/final checkpoints must match. Native
and Wasm conformance also compares all 12 layout reports, 12 text measurements
and six saved-continuation checkpoints. The normalization oracle compares the
original three replacements against all 19,608 short strings over ASCII,
Unicode, CR/LF, tab and control characters, plus long and expanded-byte boundaries.

Five alternating pairs with the final standard-library search path measured:

| Operation | Allocation calls before → after | Requested bytes before → after |
| --- | --- | --- |
| World validation | 481 → 469 | 86,096 → 85,652 |
| Complete layout query | 257 → 224 | 105,086 → 103,796 |
| Ordinary tick | 2,485 → 2,473 | 280,201 → 279,757 |

Layout's median elapsed time fell 4.9% (0.109791 to 0.104417 ms), improving in four
of five pairs. Validation's median rose 3.0%; the tick median fell 0.4%, with
individual regressions in both. These busy-host results establish lower allocation
work and exact output, not a general frame-time improvement. Ordinary unchanged
spans are the fast path; CR/tab-heavy text is not promised a speedup.

The [acceptance record](../evidence/ui-normalization-acceptance.json) identifies the final
sources and executable pair, summarizes every pair and points to full retained
samples. The isolated normalization probe is diagnostic only; it does not measure
whole-frame or GPU performance.

## Dimensions-only text sizing — 2026-11-13

Intrinsic UI sizing and automatic height now request only dimensions for bundled
scalar text. They use the same validation, glyph metrics, line breaking and
floating-point operations as full measurement, while omitting paint fragments,
plain-text output and font identity strings. Public layout/text reports remain
complete. Shaped and bitmap text retain their original full-measurement path.
There is no new cache or retained scene state.

The existing four-node `ui_text` fixture measures world validation, a complete
layout query and an ordinary tick. Build the example on each revision with
`cargo build -p engine_features --example ui_text --locked -j2`, retain the two
executables, then use `scripts/compare-ui-text-work.py` as described in the
[scripts guide](../../scripts/README.md). Both executables must include the same
fixture/benchmark source. Stop competing builds before the comparison.

The comparison runs three alternating pairs, each with five warmups and 50 timing
samples per operation. A separate single call measures requested allocations;
allocation instrumentation is disabled during timing. Complete initial/final
checkpoints, full final layout and all ordinary fixture output must match across
runs. Allocation calls and requested bytes must decrease in all three operations;
elapsed timings are informational on a busy host. This is a native dev CPU
measurement, not a release-player, GPU, live-memory or FPS claim.


Measured allocation counts and requested bytes were identical across all three
pairs:

| Operation | Allocation calls before → after | Requested bytes before → after |
| --- | --- | --- |
| World validation | 497 → 481 | 87,475 → 86,096 |
| Complete layout query | 294 → 257 | 107,960 → 105,086 |
| Ordinary tick | 2,501 → 2,485 | 281,580 → 280,201 |

Median elapsed time fell 6.1% for validation, 11.4% for layout and 2.7% for the
tick. Validation and tick timings regressed in individual pairs; only layout
improved in every pair. The firm result is reduced allocation work with exact
outputs, not a general frame-time improvement. The
[acceptance record](../evidence/ui-text-dimensions-acceptance.json) retains every sample,
source/executable hashes, complete-output comparison scope and cleanup details.

Verification covers 1,620 dimensions/full-report combinations, invalid inputs,
43 UI integration tests, 54 host checks and native/Wasm Clippy. Both native
versions and Wasm agree on all 12 layout reports, 12 measurement reports and six
complete saved-continuation checkpoints. Reverse-performance and changed-state
controls are rejected by the comparison command.

## Bundled UI font metrics — 2026-11-07

Workshop attribution put roughly 60% of sampled Wasm tick time in world
validation. Native sampling identified repeated font parsing and variable-font
advance lookup inside UI layout validation. The engine now retains four immutable
bundled-font faces and 128 unscaled ASCII glyph metrics per face. Other Unicode
lookup remains direct. Text/layout results, world state and validation outcomes
are not cached; every original validation pass still executes.

Three alternating pairs on the same existing Workshop fixture measured:

| Check | Baseline → candidate median | Reduction |
| --- | --- | --- |
| Native idle tick | 0.7241 → 0.6941 ms | 4.1% |
| Native completion tick | 0.7213 → 0.6972 ms | 3.4% |
| Full 12-case Node-Wasm replay with save/UI comparisons | 10.796 → 10.601 s | 1.8% |

All three Wasm pairs improved, ranging from 1.1% to 7.4%. These are busy-host
elapsed measurements, not process CPU accounting or an FPS/GPU claim. Native
measurements use the dev-profile workers, not release desktop packages. The
separate instrumented Wasm pass reduced world-validation time from 7.679 to
6.931 seconds; instrumentation is excluded from ordinary replay timing.

Both builds passed all 12 declared native/Wasm scenarios, same-build save
continuation, native-save import into Wasm and live UI observations. Complete
snapshots and UI reports also match across builds. Bundled text conformance
preserves all 12 layout reports, 12 measurement reports and the complete
checkpoint; direct metric tests cover four styles, ASCII, Unicode, missing glyphs
and scaled float bits. Checkpoint compatibility across changed simulation builds
is not implied. Browser painting was not measured by this CPU-only change.

See the [acceptance record](../evidence/ui-font-metrics-acceptance.json) for identities, every
paired sample and evidence scope. To repeat on retained accepted builds, use
`scripts/compare-runtime-replay.mjs` with the arguments in the
[scripts guide](../../scripts/README.md). It reuses the complete shared save/UI replay
checks, separates profiling from timing and never compiles or copies caches.


## 2D navigation cache lookup — 2026-11-01

[Private preparation keys](navigation-cache-work.md) now stream typed inputs into
a fixed-size digest, removing temporary JSON and duplicate refresh hashing.
Saved source/route hashes, validation, physics and cache capacity are unchanged.

Four alternating release pairs preserve every recorded state. Ordinary-tick
requested allocation bytes fall 4.11–5.28% at 8/32/64 actors; allocation calls fall
3.31–4.20%. The navigation-following profile improves 15–18% and the 64-actor tick
median improves 6.32% on this busy host. Survivor timings are mixed, including
small regressions; this is not a general FPS claim. Every paired ordinary and
survivor allocation comparison improves. See the [acceptance record](../evidence/navigation-cache-work-acceptance.json)
for all stages and verification scope.


## Runtime hashing and sprite validation — 2026-11-01

[Ordered hashing and eligible sprite projection](runtime-validation-work.md)
reduce temporary work without retaining another cache or changing semantic hashes.
Four alternating pairs of the existing composition fixture preserve complete
state at every tick. Ordinary-tick requested allocations fall 7.81%, 8.80% and
9.02% at 8/32/64 actors; survivor stages also improve.

At 64 actors, the complete invariant pass falls from 1,435,194 to 1,052,570
requested bytes (26.66%) and from 13,334 to 10,438 calls (21.72%). Public scene
encoding remains unchanged. The isolated nested-object hash control requests
28.50% fewer bytes; empty/scalar controls are unchanged.

Timings are mixed: the eight-actor median/p95 rise 2.14%/16.28%, while 32/64-actor
medians improve and their p95 values rise 2.12%/1.24%. Allocation reduction and
exact state were the gates; this is not an FPS or latency improvement claim.
The [acceptance record](../evidence/runtime-validation-work-acceptance.json) retains every
stage, complete native/Wasm continuation, default/insertion-order hash tests,
source identities and bounded cleanup. World validation and navigation following
remain the largest measured phases in this fixture.


## Stable draw sorting — 2026-10-31

[Ordered-stream checks and one combined sprite sort](sorting-work.md) remove
106,496 requested allocation bytes from the existing mixed draw without retaining
another cache. Eight warm samples used the same opt-in instrumentation and SDK
profile on both sides; this busy-host check gates allocations and work, not time.

| Native fixture | Requested bytes before → after | Allocation calls before → after |
| --- | --- | --- |
| Mixed | 393,510 → 287,014 (27.1% reduction) | 578 → 575 |
| Three views | 1,166,862 → 847,374 | 1,661 → 1,652 |
| Overlapping alpha sprites + XY/billboard particles | 815,894 → 762,646 | 591 → 589 |
| Overlap, three views | 2,434,014 → 2,274,270 | 1,700 → 1,694 |

Mixed sprite comparisons fall from 254 to 127 per view; overlapping sprite
comparisons fall from 2,046 to 1,921. Small and empty draws retain their allocation
counts/bytes. Already ordered sprite and transparency lists allocate nothing for
sorting; unordered sprite lists still use the standard adaptive stable sort.
All 178 native case pixels, projected scenes, diagnostics and saved pixels match.
The [source-pinned acceptance](../evidence/sorting-work-acceptance.json) records native and
real browser checks. This does not establish FPS, frame time or a universal
comparison reduction on arbitrary unordered inputs.


## Scoped particle expansion reuse — 2026-10-31

[Preparation attribution](particle-scratch-work.md) identified billboard-array
growth as the largest remaining preparation allocation source: nine calls and
474,208 requested bytes per mixed view. A scoped lease now reuses its empty storage,
clearing all borrowed records on return and dropping capacity above 2 MiB.

Across eight warm native samples, mixed draws fall from 867,718 to 393,510 requested
bytes (54.7%) and 587 to 578 calls. Three-view draws fall from 2,589,486 to 1,166,862
bytes and 1,688 to 1,661 calls. Small draws save 928 bytes / one call; empty draws
are unchanged. Warm billboard expansion allocates nothing. The fixture retains
232 KiB of empty scratch; no live scene references survive between leases.

All 176 native images, environment reports, projected scenes and saved pixels
match the baseline. See the [acceptance record](../evidence/particle-scratch-work-acceptance.json)
for browser checks, lifetime/error tests and source identity. These are caller-thread
Rust allocation totals, not live memory, GPU costs or FPS measurements.

## Deferred environment report JSON — 2026-10-31

[Environment receipt capture](diagnostic-work.md) accounted for 1,280 of 1,288
mesh-grouping allocation calls in the existing mixed fixture. Typed owned records
remove per-draw JSON map/key construction while preserving exact report values.
The capture block falls to 256 calls / 9,216 requested bytes from 1,280 / 177,408.
JSON is constructed when readers request capabilities; owned ID copies remain.

Across eight warmed native draws, whole-draw calls fall from 1,611 to 587 (63.6%)
and requested bytes from 1,036,726 to 868,054 (16.3%). Three views fall from 4,760
to 1,688 calls and 3,095,694 to 2,590,158 bytes. Small draws improve; empty draws
keep 263 calls, with requested bytes decreasing by 480 in this build. These are
caller-thread allocation totals, not live-memory or FPS measurements.

All 176 native images, environment reports, full projected scenes and saved pixels
match the baseline. See the [source-pinned acceptance](../evidence/diagnostic-work-acceptance.json)
for browser checks, error recovery, retention bounds and evidence scope.

## Borrowed draw-list selection — 2026-10-31

[Stage attribution](draw-selection-work.md) found mesh selection was the largest
allocation contributor in the existing mixed fixture: 2,351 calls and 3,836,703
requested bytes per draw. Borrowing unchanged entities removes that entire stage's
allocation traffic in ordinary scenes, while owning only mesh-LOD replacements.
No retained cache or shader change was needed.

Across eight warm native samples, mixed draws fall from 3,962 to 1,611 calls and
4,872,613 to 1,035,910 requested bytes (59.3% fewer calls, 78.7% fewer bytes).
Three-view draws fall from 11,822 to 4,760 calls and 14,604,825 to 3,094,062 bytes.
Small and empty cases also improve. These figures include remaining renderer and
wgpu caller-thread allocations; they are neither live memory nor FPS measurements.
See the [source-pinned acceptance](../evidence/draw-selection-work-acceptance.json) for exact
pixels, state/save comparisons, stage breakdowns and LOD checks.

## Bounded CPU upload reuse — 2026-10-31

[Mesh, sprite and particle staging](staging-work.md) now retains at most 2 MiB per
array (6 MiB per renderer), shared across views and cleared after success or error.
The warmed mixed fixture requests 202,728 fewer Rust allocation bytes per draw
(5,075,365 → 4,872,637); three views save 608,208 bytes. Calls fall by three per
view. The smaller fixture saves 984 bytes; the empty control keeps 269 calls but
requests 24 extra bytes. These are caller-thread allocation totals, not live memory
or FPS measurements. The fixture retains 239,616 bytes across its three arrays.

All 176 native baseline images and full projected states match. WebGPU passes 176
cases; WebGL passes 114 with 62 expected compute rejections. Previous browser
outcomes remain unchanged; warm reuse, rejection recovery and saved pixels pass.
See the [recorded acceptance](../evidence/staging-work-acceptance.json) for build identity,
tradeoffs and repeatable checks.

## Decal scratch and receiver scans — 2026-10-31

A [structural follow-up](decal-work.md) removes per-triangle clipping allocations
and repeated per-decal entity scans. A bit-exact 10,006-case oracle reduces 54,795
temporary allocations to zero. In the complete 64-decal fixture, receiver visits
fall from 34,848 to 576 and visible-frame Rust allocation calls fall 15–18%, with
identical native images. Hidden decals pay 13 extra bounded index allocations.
Acceptance uses geometry, state, pixels and work counts; no timing profile or FPS
claim is involved. See the [acceptance record](../evidence/decal-work-acceptance.json).

## Renderer material reuse and borrowed views — 2026-10-31

A [small offscreen fixture](render-hotpaths.md) compares frozen baseline/candidate
release executables while unrelated applications remain active. The renderer now
recycles compatible retired material bindings, uploads only changed uniform blocks,
short-circuits unchanged material sets and borrows entity projections when no mesh
particles need appending. It preserves transparent order and bounded cache lifetime.

Four alternating pairs matched every captured frame and complete checkpoint hash.
For each 24-frame animated workload, material bindings created fell from 764 to 0,
uniform buffers created from 3,056 to 0, and logical uniform upload traffic from
660,096 to 195,584 bytes (70.4% less). All unnecessary view entity copies disappeared.

| Workload | Requested Rust allocation bytes | Paired CPU-submit median change | Faster timing pairs |
| --- | ---: | ---: | ---: |
| 512 mostly culled shapes | −22.5% | +15.8% | 2/4 |
| 1,024 static particles / 32 materials | −7.6% | −7.0% | 3/4 |
| Animated parameters | −25.7% | −51.4% | 4/4 |
| Animated parameters / three views | −15.4% | −36.2% | 4/4 |

These are 96×96 CPU submission measurements, not game FPS or GPU execution times.
The mostly culled workload has a reliable allocation reduction but no established
latency improvement. Its timing changed direction between rounds under external
load. The initial round's static-effect slowdown prompted the unchanged-set fast
path; both rounds are retained. Allocation/work reductions and exact pixels/state
are acceptance gates; timings are diagnostics. See the
[acceptance record](../evidence/render-hotpaths-acceptance.json) and
[protocol and limits](render-hotpaths.md).


## Scene construction in Signal Run

`EngineBuilder::build_composed` checks that the base components can be
serialized before it admits the supplied entities. Skipping the temporary
JSON entity map at this step saves about 77,100 allocation calls and
14.4 MB of requested allocations per construction of Signal Run's main scene.

| Construction path | Allocation calls before → after | Requested bytes before → after |
| --- | ---: | ---: |
| Ordinary startup | 899,524 → 822,380–822,381 | 169,707,247 → 155,267,044–155,267,588 |
| Composed startup at tick 42 | 823,137–823,138 → 745,995 | 155,351,375–155,351,919 → 140,912,260 |

These are medians from two five-sample release runs per version on macOS
arm64, in baseline/candidate/candidate/baseline order against `f6b9e57c`.
Ordinary startup medians were 47.8–48.7 ms before and 43.6–46.6 ms after.
Composed startup timing ranges overlapped. Each sample checked the initial
checkpoint and exact continuation for two ticks after restoration. The
`composition_checks_discarded_base_components_before_startup` core test
also covers a discarded component whose serializer rejects the value.

## Composed runtime primitives — 2026-10-26

The [composition scaling fixture](composition-scaling.md) combines runtime spawn,
physical navigation, sprite animation, owned timers, deferred destruction and
save restoration at 8/32/64 actors. Reusing a shared grid decode within one scene
validation call reduced 64-actor requested allocation traffic by about 12.5%.
The balanced release repeat measured 4.8716 → 4.7689 ms per ordinary tick, while
an earlier comparison under other CPU load regressed. Both runs and the much
larger isolated validator improvement are retained with their limits; no general
FPS or parallel-scheduler claim follows. See the
[acceptance record](../evidence/composition-scaling-acceptance.json) for complete-state
equivalence, negative controls, raw evidence locations and storage discipline.

The [validation follow-up](composition-scaling.md#validation-follow-up--2026-10-26)
separates scene encoding from model and inclusive world validation. Removing
JSON clones in raw physics2d/navigation validators reduced the 64-actor model
validation median by 17.7% and complete-tick allocation traffic by 5.2%. Full-tick
latency was mixed: median improved 1.3% while p95 worsened 1.8%. Encoding remains
a major cost. See the [follow-up record](../evidence/composition-validation-acceptance.json)
for unchanged-state checks and the limits of these local CPU measurements.

The subsequent [serialization audit](composition-scaling.md#serialization-audit--2026-10-26)
attributes component encoding allocations without changing the runtime. A smaller
numeric-check experiment improved isolated encoding slightly but failed the
complete-tick median/p95 gate and was reverted. The per-component diagnostic,
serialization contract tests and [rejected-experiment evidence](../evidence/composition-encoding-audit.json)
remain; no speedup is claimed for that pass.

The [live-validation follow-up](composition-scaling.md#live-validation-projection--2026-10-26)
borrows eligible navigation state only when every scene consumer has an audited
read contract. Four alternating native release pairs improved the 64-actor tick
median/p95 by about 4.9% and requested allocation bytes by 7.8%; inclusive world
validation improved 21.3%. One median pair regressed, and factory/build startup
rose about 2.7 ms. Custom callbacks and unsafe values retain complete JSON
validation; public scenes and saves remain complete. See the
[acceptance record](../evidence/composition-live-validation-acceptance.json) for scope and limits.

The [invariant-check follow-up](composition-scaling.md#complete-world-invariant-checks--2026-10-26)
measures individual registered restore callbacks and avoids an unused scene
allocation when tween state is empty. Four alternating pairs improved the
64-actor tick median by 9.0%, p95 by 6.3% and requested bytes by 9.6%; the isolated
invariant pass improved 32.7%. Custom serializer order/errors, active tween
validation and complete public scene/save projections remain intact. The
[acceptance record](../evidence/composition-invariants-acceptance.json) retains every pair,
smaller-workload results and exact native/Wasm save continuation.

## First project dependency reuse — 2026-10-20

One local macOS counter-fixture pair measured an empty private target at 127.629
seconds and an explicitly seeded private target at 12.865 seconds, including
3.497 seconds for donor admission and independent dependency copies. Native
Cargo changed from 67.820 to 2.790 seconds and Wasm Cargo from 55.332 to 3.626
seconds; each seeded target compiled only the game and wrapper. The CLI, dev
profile and all 1,917 SDK input hashes matched. The seeded copy changed the
existing counter multiplier from 26 to 27 before timing and verified that output,
complete native/Wasm state and JSON save continuation. No new game was added.

This is one warm-registry/OS-cache pair with uncontrolled unrelated OS load,
not a general speedup estimate. A compatible completed donor is required; a
first-ever build still compiles its dependencies. Both task-owned compiler caches
were removed afterward. The [repeatable protocol](first-run-builds.md) and
[portable acceptance](../evidence/first-run-builds-acceptance.json) retain phase/artifact/byte
counts, refusal probes, a subsequent edit and save-rejection proof, real browser
first submissions on both backends, launch limitations and cleanup receipts.

## Lifecycle and completed-query scaling — 2026-10-20

The dev-profile `lifecycle_scaling_bench` fixture measures commands separately
from candidate admission, restoration and checkpoint serialization. Two warmups
and seven samples cover 64/512/2,048 entities, flat/broad/reverse-UUID chain
hierarchies, direct and checked batch removal, empty batches and 32 insertions.
Both removal paths now share one ephemeral parent-to-children traversal instead
of repeatedly scanning every entity for each chain level. UUID-sorted removal,
original hierarchy observation and reference validation remain intact. No cached
hierarchy index requires invalidation.

At 2,048 entities, the first quiet comparison measured reverse-chain direct
removal at 1,533.958 versus 2.607 ms and checked batch removal at 1,133.360 versus
5.452 ms. Broad removals measured 4.844 versus 1.344 ms directly and 5.909 versus
3.964 ms through the checked batch. Flat checked removal remained about 15.4 ms;
validation and world reconciliation still apply. All 27 overlapping baseline
and candidate cases have byte-identical **complete** checkpoint JSON, including
catalog and application identities; every measured candidate also restores
exactly. Reversed-order repeats retain all 27 full checkpoint matches again
(54 comparisons total), with 2,048-chain medians 1,149.104 versus 3.415 ms
directly and 1,133.902 versus 7.272 ms through the checked batch. These are local command costs, not full-tick or release-frame budgets.

The `query_scaling_bench` fixture separately measures completed-pose ray, sphere
cast and overlap batches at 64/512/2,048 fixed colliders and 1/16/128 requests.
Three warmups and seven samples include argument/result projection, but exclude
startup, ticks, serialization and GPU work. At 128 requests, medians were:

| Colliders | Rays | Sphere casts | Overlaps |
| --- | ---: | ---: | ---: |
| 64 | 0.572 ms | 0.817 ms | 0.698 ms |
| 512 | 2.845 ms | 4.103 ms | 4.043 ms |
| 2,048 | 11.954 ms | 16.466 ms | 16.501 ms |

These APIs deliberately traverse the bounded completed collider set for each
request. This confirms approximately linear collider/request scaling, rather
than constant-time queries. Default sensor exclusion, explicit sensor opt-in and
entity exclusion are checked; all query types replay identically after restore,
and complete checkpoints remain unchanged. A separate repeat matched all 27
complete query result batches and all three full checkpoint files. Character
query-frame copies retain immutable per-character observations; this measurement does not justify changing
that ownership contract. Large query batches remain a budget authors must measure.

```sh
cargo run -p engine_core --example lifecycle_scaling_bench --locked -- --output NEW_DIRECTORY
cargo run -p engine_physics --example query_scaling_bench --locked -- --output NEW_DIRECTORY
```

Raw reports, full states, source hashes and comparison JSON are retained under
`test-results/loot-goblins-repairs/`. Run timing binaries sequentially with no
concurrent compilation or GPU acceptance. Deep-chain candidate validation and
restore can dominate fixture duration and are intentionally outside command timing.

## Loot Goblins validation and body scaling — 2026-10-20

The repair fixtures use the SDK dev profile on the local Apple Silicon Mac,
without GPU work or game startup in the timed section. Each body case warms
150 ticks, measures 30 complete ticks, then restores and checks exact continuation.
Two pairs ran old/new and new/old binaries, without concurrent Cargo jobs.
All six body cases (64/512/2,048 fixed or sleeping dynamic bodies) retained the
same complete checkpoint hash before and after skipping bit-identical writeback.

For 2,048 sleeping dynamic bodies, median full-tick CPU time changed from
69.16 to 61.74 ms and from 69.85 to 62.75 ms. Smaller cases and fixed bodies were
noisier; these results do not establish a universal speedup or a release-frame
budget. Changed transforms/body settings still pass insertion validation, and
the complete kernel invariant check runs every tick.

Surface admission now borrows ordinary JSON fields instead of allocating a typed
copy. Malformed object shapes retain the original serde decoder and diagnostics.
A same-process alternating comparison, including typed asset-reference checks,
measured 3.145 to 2.481 µs per admission (12 samples of 10,000 calls). The
260/1,000-entity full-tick fixture retained identical checkpoints but did not show
a consistent overall improvement. Whole-world serialization, invariant checking
and presentation remain substantial costs; this change does not lower their
cadence or omit validation.

Repeat with:

```sh
cargo run -p engine_physics --example body_scaling_bench --locked
cargo run -p engine_core --example surface_validation_bench --locked
cargo run -p engine_core --example surface_validation_bench --locked -- --component
```

These are bounded CPU fixtures, not a new game. Keep native/Wasm conformance
separate from timing and do not compile other targets during measurements.
Local raw paired reports are under `test-results/loot-goblins-repairs/`.

Production export is a standalone player. It copies an explicit allowlist: player HTML/CSS/JavaScript, shared input/UI/audio host, the matching Wasm application, selected scene, content-addressed assets, and an export manifest. Studio source (`app.js`, `debug-panel.js`, editor CSS), HTTP/MCP services and project editing routes are absent. The common Wasm module still exports inspection/checkpoint bindings; this is package separation, not a sandbox or a promise that every development binding is dead-stripped.

The player uses fixed simulation steps, follows authored 2D cameras, loads missing render assets, verifies their SHA256 IDs, and keeps audio opt-in. A runtime fault stops simulation; Restart creates a new simulation and resumes the existing frame loop. HTTPS or localhost is required for asset integrity checks with Web Crypto.

## Particle command admission — 2026-10-20

The repeatable `particle_commands_bench` example isolates twelve burst commands
against 1,024 live particles (32 samples, same debug profile and fixture).
Replacing full pool cloning/serialization with a borrowed bounded queue update
reduced median command time from 29.687 ms to 0.673 ms and p95 from 33.395 ms to
0.745 ms. Final checkpoint SHA256 was identical:
`e56cc64ed22115349a6cd87e514415caf9156e039f5a5b16d565acedf16a8a0e`.
Full state validation remains enabled. This single before/after cohort excludes
whole ticks, restoration and GPU work; it is not a release FPS or cross-machine
claim. Repeat with `cargo run -p engine_features --example particle_commands_bench --locked`.

Historical measurements below are dated cohorts, not interchangeable estimates.
In particular, the October 5 2.59 s counter edit build and the later 12.95 s
packaging cohort used different source revisions and workload conditions. Use
current phase receipts and an alternating same-fixture baseline for regressions;
do not compare those two medians as a controlled regression measurement.

## Batch endpoint transport — 2026-10-19

Phase attribution on the existing 165-entity stress scene identified endpoint
browser transport as the largest avoidable job cost. The scene contains animated
sprites, rigid bodies, particles and a follow camera. It was admitted through
public project operations into the existing counter project's compatible retained
dev build. No game, runtime build or compiler cache was created.

The initial instrumented run spent roughly 600 ms per warm job outside the
endpoint browser function, versus about 33 ms inside it. Complete endpoint
bundles were 2.27 MB and returned saves about 413 KB. Playwright's recursive
object encoding dominated this boundary. Passing original oracle JSON text and
returning the runtime's save JSON text preserves full comparisons while avoiding
that encoding; no checks or simulation work are skipped.

Five alternating baseline/candidate pairs used the same frozen publication,
four independent 60-tick jobs per batch and captures at offsets 0, 30 and 60:

| Measurement | Object transport | JSON text transport |
| --- | ---: | ---: |
| Median complete batch | 7.14 s | 4.83 s |
| Median endpoint boundary overhead per job | 613.7 ms | 54.8 ms |
| Median restore round trip per job | 149.7 ms | 149.9 ms |

Batch time fell 32.4%; endpoint boundary overhead fell 91.1%. Every pair improved
and retained identical complete native endpoint snapshots/checkpoints and PNG
hashes. Both sides included the same phase instrumentation. The measurements are
local dev-build WebGL cohorts on the M5 Pro, not general gameplay FPS or a
release-runtime speed claim. Boundary overhead includes scheduling as well as
encoding/transfer/decoding; restore timing did not improve.

The [acceptance record](../evidence/capture-transport-acceptance.json) retains all five pairs,
source/publication hashes, and separate WebGL/WebGPU functional checks. The
[batch check](batch-capture.md#repeatable-check) now reports phase distributions
and accepts an explicit endpoint boundary budget. Corruption controls preserve
the correct reported state hash while altering full state/save values, including
a checkpoint zero's sign.

## Headless replay and sparse capture — 2026-10-19

[Batch capture](batch-capture.md) reuses a verified browser publication, Wasm
workers and renderers. Replay has no wall-clock pacing; drawing occurs only at
requested ticks. Loopback serving also avoids compressing the Wasm payload.
The existing dev counter fixture supplied native checkpoint oracles; no new game
or compiler cache was created.

Four independent runs of 1,000 ticks, with four screenshots per run at 640×360,
produced these local Chrome results on an M5 Pro:

| Measurement | WebGL | WebGPU |
| --- | ---: | ---: |
| Separate cold runs, total | 6.60 s | 6.35 s |
| One warm batch, total | 2.98 s | 2.80 s |
| Two-worker batch, total | 2.71 s | 3.16 s |
| Simulation replay throughput, excluding capture | 11,501 ticks/s | 11,245 ticks/s |
| Capture median, including the first capture | 15.7 ms | 15.3 ms |

Every endpoint matched its complete native snapshot and checkpoint. PNG bytes
matched between cold, warm and parallel runs within each backend. A separate
10,000-tick replay took 0.807 s (about 206× real time at 60 Hz), followed by eight
exact independent restores, including context recycling. Wasm linear memory
stabilized around 16 MiB for warm WebGL and 11.4 MiB for warm WebGPU in the
four-job test; these figures exclude browser, JavaScript and GPU memory.

The original one-shot capture script also produced identical PNGs and state for
four repeated checkpoint captures: 11.34 s total versus 1.37 s in a batch. Its
first sample was much slower (5.62 s; later samples around 1.9 s). That sequential
comparison includes process teardown only in the original timings, so it is
supporting evidence rather than a controlled speedup estimate.

These are small, CPU-light local cohorts, not a general game-speed or p95 claim.
Batch timings exclude final report writing and teardown. More workers did not
help the WebGPU fixture; start with one. The [acceptance record](../evidence/batch-capture-acceptance.json)
retains timings, publication identity and failure controls. Repeat with
`scripts/check-capture-batch.mjs --request FILE --output NEW_DIRECTORY`; use the
game's real scenes and screenshot density before choosing concurrency.

## Packaging overlap — 2026-10-19

Profiling the existing counter fixture identified bindgen as the largest packaging
cost: 3.16 s median within a 5.46 s staging phase. Copying web source took 0.006 s.
Trying 1, 4 and 8 bindgen workers did not improve its default; all generated files
were byte-identical, and the default remains unchanged.

The build now compiles Wasm first, then runs bindgen alongside native compilation
and the factory identity probe. Cargo builds remain serial in one private cache.
Both paths must settle before source guards or publication; failures join the
worker before staging cleanup. Package hashes, bindgen options, debug names and
final integrity verification are unchanged.

Five adjacent edit pairs alternated the baseline and optimized CLIs against the
same current SDK source and warm fixture cache on the M5 Pro Mac:

| Endpoint | Serial baseline median | Overlapped median |
| --- | ---: | ---: |
| Coherent native/Wasm development build | 16.38 s | 12.95 s |
| Code write through verified native/Wasm replay | 19.83 s | 17.25 s |

Build time fell 21% by the cohort medians, and every adjacent pair improved
(3–41%). Bindgen/native overlap was observed in all five optimized samples;
median residual waiting for bindgen after native work was below 0.2 ms. The inclusive
staging interval now contains native work, so it cannot be added to native Cargo
time or directly compared with the old staging interval.

Unrelated CPU workloads varied during measurement. Alternating pairs reduces
ordering bias but does not establish a quiet-machine benchmark or a representative
p95 gate. Three sequential browser samples per side passed automatic reload,
trusted ArrowRight input, movement and a subsequent submitted frame on headed
hardware WebGL/ANGLE Metal. Their observed medians were 24.71 s and 18.19 s;
these small, contended cohorts are functional evidence, not an isolated browser
speedup estimate. This work does not measure production release/export time,
game FPS, WebGPU or native/mobile devices.

Every paired edit passed complete native/Wasm snapshot comparison, same-build save
continuation and preceding-build save rejection. Fault injection additionally
checked partial bindgen output, native-only compile failure, concurrent source
mutation and recovery: none replaced the last good publication or left staging.
The 64 toolchain tests, CLI all-target Clippy and formatting passed. See the
[samples, source hashes and acceptance record](../evidence/packaging-performance-acceptance.json).

Repeat on an existing counter fixture, with an optional retained baseline CLI:

```sh
python3 scripts/performance-build.py --fixture EXISTING_COUNTER_PROJECT \
  --output test-results/NEW_PACKAGING_CHECK/build.json --samples 5 \
  --require-packaging-overlap --baseline-engine BASELINE_CLI
```

Omit `--baseline-engine` for a single-condition regression check. It gates actual
phase overlap and bounded recompilation alongside replay/save correctness; it
does not enforce a universal wall-time threshold. The fixture cache is cleaned
by default. This proof reused one private cache and removed 7.02 GiB of cache/old
publications afterward, plus its 157 MiB baseline CLI. Source, evidence and three
recent/selected publications remain; the SDK cache finished at 7.57 GiB.

## Gameplay-code edit loop — 2026-10-19

The existing counter fixture from target verification was copied without its
build cache. A single private development cache was warmed and reused for both
conditions on an M5 Pro Mac with 48 GiB RAM. No new game was authored.

Each gameplay edit previously recompiled `engine_runtime` because that shared
crate embedded `ENGINE_PROJECT_AUTHORING_ID`; this also invalidated the CLI and
Wasm host. Cargo timing attribution showed the game itself taking 0.38 s, versus
2.06 s for runtime and 3.58 s for CLI (overlapping compiler units, not additive).
Moving both compiled identity bindings into the game factory leaves shared
crates cached. A native factory probe with bounded output rejects missing/wrong identities
before publication; it adds measured work and preserves authoring guards.

| Measured endpoint or phase | Before median | After median | Samples per side |
| --- | ---: | ---: | ---: |
| Coherent native/Wasm build | 18.97 s | 12.75 s | 5 |
| Code write through verified native/Wasm replay | 22.09 s | 16.01 s | 5 |
| Native Cargo phase | 6.39 s | 1.63 s | 5 |
| Wasm Cargo phase | 4.63 s | 1.50 s | 5 |
| Browser reload, trusted keyboard movement and subsequent submitted frame | 25.36 s | 19.66 s | 3 |

Build time fell 33%; the browser endpoint fell 22%. Both targets now compile two
artifacts per gameplay edit (game and wrapper), down from four. The repeatable
check gates that count, compares complete native/Wasm snapshots after every edit,
restores a mid-run save, rejects the preceding simulation build's checkpoint,
and checks missing/wrong authoring bindings plus compiler-error recovery without
replacing the last good publication. Existing projects need the
[one-line factory migration](../architecture/build-identities.md#bind-identities-in-the-application-factory);
templates and checked-in examples have been updated.

These are small sequential cohorts, not a representative p95 gate. Browser proof
used headed Chrome with hardware WebGL/ANGLE Metal. It measures draw submission,
not GPU completion or physical display latency. Initial cache warm-up, startup,
negative controls and source restoration are excluded from the measured cohorts.
The complete browser loop still exceeds ten seconds. Packaging was the largest
build phase at about 5.5 s; the subsequent [packaging pass](#packaging-overlap--2026-10-19)
overlaps bindgen with native work. The service/reload path remains a measurement
target. [Recorded samples and checks](../evidence/gameplay-edit-loop-acceptance.json)
retain source/publication hashes and the method's limits.

Repeat against an existing **current** counter fixture:

```sh
python3 scripts/performance-build.py --fixture EXISTING_COUNTER_PROJECT \
  --output test-results/NEW_EDIT_LOOP/build.json --samples 5 --keep-build-cache
```

For a browser follow-up, use that owned `NEW_EDIT_LOOP/project` with
`scripts/measure-edit-to-play.mjs`, its counter entity UUID, `--key ArrowRight`,
`--movement-vector 1,0,0`, and the current/next Rust speed expressions as
`--before`/`--after`. Run a quiet cohort with `--runs 3 --backend webgl --headed`;
the harness restores source and stops its watcher/browser in `finally`.
The build check defaults to clearing the owned fixture cache; when explicitly
retained for the browser run, finish with:

```sh
python3 scripts/clean-build-artifacts.py \
  --project test-results/NEW_EDIT_LOOP/project --apply
```

This acceptance removed 6.75 GiB of proof cache/old publications and an idle SDK
iOS Simulator cache after SDK storage crossed its maintenance threshold. Reports,
fixture source, selected/recent publications and current native/Wasm builds remain;
the SDK target finished at 7.57 GiB.

## Individual validator cost audit — 2026-10-19

Five native release runs of the existing 165-entity fixture used 120 warmup and
120 measured neutral-input ticks each. Temporary timers surrounded registered
component/scene/resource validators and projection phases. They were removed
after measurement; production Rust sources match `31c53d3` exactly. No runtime
optimization or validation scheduling change ships from this audit.

| Observation | Median ms per measured tick | Calls per tick |
| --- | ---: | ---: |
| Complete instrumented tick | 2.162 | 1 |
| Scene validation, inclusive | 0.856 | 1 |
| Runtime-to-scene projection | 0.477 | 1 |
| Sprite animation component validation | 0.075 | 128 |
| Sprite animation scene validation | 0.049 | 1 |
| Declared asset-reference checks | 0.038 | 165 |
| Bundled arena scene rules | 0.026 | 1 |
| 3D geometry scene validation | 0.024 | 1 |
| UI layout scene validation | 0.022 | 1 |

Scene validation includes its child callback measurements and their timer/map
overhead: these rows are not additive. This is local CPU attribution, not an
uninstrumented latency result, a speedup comparison, browser/GPU performance or
evidence that a callback may safely be skipped. All five complete final snapshots
match the retained CLI baseline exactly. Each run also restores its tick-120
checkpoint and reaches the identical final snapshot and checkpoint with timing
collection disabled. The [audit record](../evidence/validator-cost-audit.json) contains every
callback, per-run ranges, source/artifact hashes and the retained temporary patch.

The dependency review explains why a timing ranking alone cannot change cadence:

- Sprite source validation reads frames/clips that remain mutable typed data.
  Scene validation additionally checks source/state identity, sprite membership,
  clip clocks and whole-scene capacity; it already shares decoded sources and
  source hashes within a pass.
- Geometry validation reads bodies, collider variants and composed ancestor
  transforms, plus aggregate geometry capacity.
- UI layout validation constructs and checks the complete UI tree. Raw custom
  callbacks may inspect any part of the scene and still require the full view.

Projection is larger than any individual callback on this workload. A redesign
must establish explicit dependencies and mutation tracking before skipping work;
untracked typed writes and raw custom callbacks must retain full validation.
Merely adding a typed read path while still building the complete scene was
already rejected by the earlier measurements below.

Native device closeout is separate: [the completed checks](../evidence/native-verification-closeout.json)
pass resource/page presentation, scripted input/UI/audio, exact Wasm continuation
and packaged save/relaunch on macOS. An ambient-input failure exposed and fixed
scripted-input contamination. These functional checks do not establish a native
performance improvement.

## Reused projection buffer experiment — 2026-10-19

The follow-up against `11b4779` reused a private scene projection buffer while
refreshing every component value and topology entry, checking every wire value,
and rerunning all validators. It retained the existing raw callback APIs and
discarded partially refreshed projections after codec errors. No validation result
or unchanged-value shortcut was cached. Source inspection found 68 raw validator
registration/declaration sites across the bundled crates; a lazy view alone would
still need to construct a full scene for those callbacks.

**This experiment was also reverted.** Five alternating Wasm pairs on the same
165-entity fixture all regressed: median complete-tick time increased **11.3%**
and world-validation time increased **15.6%**. Native timing was not run after
this failed gate. Complete states matched in all pairs, and candidate Wasm passed
saved continuation against the unchanged native baseline. These local results
do not establish a universal cost model for allocation reuse.

The retained tests warm validation between required/sparse component insertion,
mutation, removal and world replacement, and verify ordered codec failures and
recovery after a failed projection. The [evidence record](../evidence/projection-buffer-audit.json)
retains every pair and the rejected patch hash. No runtime buffer or public API
from either prototype remains. The next investigation should measure individual
validator costs and establish their dependencies before changing validation
scheduling; custom callbacks and untracked mutation must keep their full checks.

## Borrowed runtime validation prototype — 2026-10-19

A bounded prototype against `13af922` let opted-in sprite animation validators
borrow runtime components while preserving complete JSON projection, raw custom
callbacks and owned decode fallback. Nonfinite sprite values used the original
JSON decoder to preserve its errors. This was a compatibility-first experiment;
it did **not** remove scene serialization or wire-number validation.

**The prototype was reverted.** On the existing 165-entity stress fixture, five
alternating Wasm pairs showed a 1.7% median complete-tick reduction and 2.5%
validation reduction. Native release showed a **4.5% median tick regression** and
2.0% p95 regression; four of five native tick medians regressed. The modest Wasm
result does not justify adopting this additional runtime path.

All paired state comparisons passed. The candidate also passed exact 240-tick
native/Wasm replay and continuation from tick 120 against both candidate and
baseline Wasm, plus complete sprite native/Wasm conformance. Focused tests checked
callback order, owned decode fallback, mutable invalid-state rejection and
checkpoint recovery. The retained regression compares exact sprite diagnostics
for finite mutations, signed zero, NaN and both infinities; no runtime API from
the prototype remains.

These are instrumented local CPU measurements with uncontrolled external
workstation load, not browser/GPU measurements or universal performance claims.
Builds and agent-owned benchmarks ran separately. The
[evidence record](../evidence/runtime-validation-audit.json) retains paired results, artifact
hashes and the rejected patch hash. Sources, exports and saves remain in ignored
local evidence; no new game was created.

The next design question is how to avoid unconditional full scene projection
while keeping raw custom validators compatible. Borrowing typed values after
constructing the whole JSON scene did not meet the performance bar. Any follow-up
should measure projection removal itself before expanding component migrations.

## Validation and projection audit — 2026-10-19

Three experiments against `8cd61c9` reused the existing 165-entity stress fixture.
**None met the performance acceptance bar; all runtime changes were reverted.**
The prior typed-lookup optimization below remains the accepted implementation.

A fresh exploratory Node/V8 CPU profile contained 5,633 samples. World validation
appeared on 3,383 stacks, including 1,025 through temporary scene projection and
1,787 through scene validation. These are inclusive, overlapping samples, not
additive phase timings. JSON construction/destruction and repeated lookups remain
visible costs. The instrumented sample is excluded from the comparisons below.

| Experiment | Wasm complete tick reduction | Native tick median reduction | Decision |
| --- | ---: | ---: | --- |
| Bulk-build projected entity/component maps | −0.9% | Not run | Reverted; all five Wasm pairs regressed |
| Hash-based registry and component-presence lookups | 1.8% | −0.7% | Reverted; native p95 also regressed 8.2% |
| Reuse presence index to avoid empty animation-validation scans | −0.8% | Not run | Reverted; three of five Wasm pairs regressed |

Positive reductions mean faster; negative reductions mean slower. Each result
is the median of five within-pair reductions. Wasm uses the existing alternating
12-tick batch helper with 240 warmup and 240 measured ticks per side. Native uses
the public profiler comparison with 480 ticks, one warmup and three measured
executions per side. Agent-owned compilation and benchmarks ran separately;
external workstation load was not controlled. The variation does not establish
that these techniques are universally slower, but it does not justify shipping
them as improvements on the tested targets.

Complete final states matched in every Wasm comparison. The hash-lookup native
comparison also passed complete reference, catalog, schedule and workload checks.
Patches, executable/Wasm hashes and all paired results are retained in the
[audit evidence](../evidence/validation-projection-audit.json). The final changes add
regressions for mutable invalid-state rejection and checkpoint recovery, orphan
joint diagnostics without any rig, and callback ordering independent of
registration order. No validation rules were removed or results cached across
ticks, and no game was added.

After reverting, all 30 focused model/core/rig tests pass, as do the affected
Clippy targets and workspace formatting. The rebuilt CLI and baseline-identical
Wasm pass exact 240-tick replay and continuation from a tick-120 save, including
loading the native save in Wasm. Removing the idle host release cache reclaimed
1.2 GiB; SDK `target` ends at about 6.5 GiB. Local audit evidence occupies about
162 MiB; benchmark exports, executables, reports and saves remain available.

The next larger hypothesis is reducing the runtime-to-JSON conversion needed by
scene validators. That requires a design for shared read-only validation access
across authored scenes and live runtime data, with exact diagnostics and full
custom-validator compatibility. It is not an implemented or measured speedup.

## Typed runtime lookups — 2026-10-19

The existing 165-entity sprite/physics/particle stress fixture was measured with
fresh release CLI and Wasm builds. Native profiling placed world validation at
roughly 67% of complete tick time. An exploratory Wasm CPU profile also exposed
repeated typed component/resource lookups. A first validation-cache experiment
produced only a 1.0% median paired Wasm gain with two regressing pairs, so it was
reverted before the retained change was built.

The retained optimization indexes registered Rust types once instead of scanning
the complete component/resource registry on each access. Dormant component reads
check Bevy's type membership before looking up an entity UUID. These are derived
lookup indexes: ordered catalogs, validation callbacks, system order, snapshots
and checkpoint formats remain unchanged. No validation result or entity membership
is cached by the engine.

| Same-fixture comparison | Median within-pair reduction | Pair range |
| --- | ---: | ---: |
| Native release complete tick median | 3.3% | −2.0% to 10.4% |
| Native release complete tick p95 | 3.5% | −8.9% to 8.9% |
| Wasm complete tick wall time | 5.7% | 3.1% to 6.0% |

Each native side uses the public profiler with 480 ticks, one warmup execution
and three measured executions, across five alternating pairs. The Wasm check
uses five pairs of 240 warmup and 240 measured ticks in alternating 12-tick
batches. Builds and competing benchmarks were stopped during measurement.
Complete reference state matches across every pair. These are instrumented,
local workload measurements, not confidence intervals or universal frame-rate
gains. Native presentation time improved by 19.0% at the median of paired
medians; world validation did not improve consistently and remains the largest
measured cost.

Three fresh Chromium runs per backend, at 960 × 640 with 120 warmup and 240
measured frames, give current CPU frame p95 medians of **7.9 ms on WebGL2** and
**7.5 ms on WebGPU**, with no dropped simulation time. RAF p95 is 16.7 ms for
both. These browser samples were not alternating version pairs and therefore
serve as current acceptance evidence, not an isolated browser speedup claim.
CPU render submission excludes GPU completion; no mobile or sustained thermal
performance was measured.

Exact 240-tick native/Wasm state and 120-tick saved continuation pass against
both retained Wasm versions. Motion and sprite conformance also match complete
native/Wasm results. The current native Metal package presents frames and passes
three-process save/relaunch/restore/resume acceptance, retaining the original
save unchanged. That device check establishes functionality, not native frame
timing or physical input/audio evidence.

Build and retain the baseline release CLI before editing, then build and retain
the candidate. Compare these executables without compiling during timing:

```sh
python3 scripts/compare-profile-performance.py \
  --baseline BASELINE_RELEASE_ENGINE --candidate CANDIDATE_RELEASE_ENGINE \
  --project BUNDLED_FIXTURE --request PROFILE_REQUEST.json \
  --output NEW_EVIDENCE_DIRECTORY
```

The request uses the [public profiling contract](../guides/performance-api.md). This helper
rejects manifest projects, which would dispatch both CLIs to the same selected
worker. It checks actual executable hashes, workload/catalog/schedule identity,
complete reference snapshot digests and all profiler validation results. A
passing report establishes equivalent execution and valid samples; inspect the
individual paired results before claiming an improvement. For compiled games
use the [release comparison](#comparing-retained-native-releases).

After idle-cache cleanup and rebuilding the normal CLI, SDK `target` is 6.3 GiB,
down from 7.7 GiB at the start. Task evidence occupies about 282 MiB; reports,
exports and saves remain. The [evidence record](../evidence/runtime-lookup-performance.json)
retains individual paired measurements, artifact hashes, checks and storage
accounting. The next measured
opportunity remains validation/projection; any further change must retain complete
validation and exact save continuation.

## Direct typed validation — 2026-10-18

The component validation loop already borrows each component's name and JSON
value. Typed callbacks now decode that value directly through the existing
per-validation cache, avoiding a component-presence search and redundant entity
and component lookups. Public scene-validator lookups keep their missing-value
behavior and use the same cache. Every semantic callback still runs in its
original order; malformed-value errors, identical-value sharing and typed cache
isolation are unchanged. No state persists across validation calls.

Five alternating release-Wasm pairs against the preserved `8c124d4` export
improve on the same 165-entity stress fixture: the median within-pair reduction
is **2.1% in world validation** and **1.5% in complete tick time**. Whole-tick
reductions range from 1.0% to 2.4%. Both sides warm 240 ticks and measure 240 in
alternating 12-tick batches. This small improvement is specific to the measured
workload; it does not establish native CPU or browser frame-rate gains.

All complete final snapshots match. Current native saves restore and continue
exactly in baseline and candidate Wasm. The 43 focused model/animation tests,
model all-target Clippy, formatting and 13-frame sprite conformance pass.
Three current headless Chromium runs per backend pass with zero dropped
simulation time. These candidate-only checks establish no browser speedup.
SDK cache reuse kept `target` at 4.6 GiB (3.9 GiB before the checks), below the
8 GiB maintenance trigger; the offline fixture cleanup plan has no removals.
The [evidence record](../evidence/validation-direct-decode-performance.json) binds the source,
artifacts, individual timing pairs, browser checks and storage scope. No new
game, public API, catalog identity or checkpoint format was introduced.

## Validation decode lookup — 2026-10-18

An exploratory Wasm CPU sample identified repeated UUID/component-name
comparisons in the typed-validation decode cache. After resolving a component
from the immutable scene, the cache now keys its decoded result by that value's
stable address and the requested Rust type. The address is private to this one
borrowed validation context: it is never dereferenced through the key, serialized,
used as entity identity or used to order validator callbacks. Every validator
still runs; explicit identical-value sharing and exact numeric comparisons retain
their existing behavior. No cache survives into another validation call.

Five alternating Node/V8 pairs compare the preserved pre-change export against
the optimized release Wasm on the same 165-entity fixture. Each side warms 240
ticks and measures 240 in alternating 12-tick batches. All five pairs improve:
the median within-pair reduction is **4.6% in world validation** and **3.7% in
complete tick time**. Whole-tick reductions range from 0.6% to 4.4%; this is a
modest workload-specific gain, not a universal engine or native frame-rate claim.
The exploratory CPU-profile run is excluded from these timings.

Complete final snapshots match in every pair. Current native state and saves
also restore and continue exactly in both baseline and candidate Wasm. Focused
model and active animation tests cover diagnostic order, malformed values,
per-entity/type isolation, explicit sharing, signed zero and changed sources.
All 43 focused tests and the 13-frame sprite conformance check pass. Three current
browser runs per backend report zero dropped simulation time; these candidate-only
checks do not establish a paired browser frame-rate gain. SDK cache maintenance
removed the unused host release and accumulated dev profiles, then rebuilt only
the CLI: final `target` is 3.9 GiB, down from 7.5 GiB at the start.
The [evidence record](../evidence/validation-decode-lookup-performance.json) retains individual
pairs, conformance results, current browser checks and storage cleanup. No game,
checkpoint format, catalog identity or validation rule was changed.

## Current stress check — 2026-10-18

The existing 165-entity fixture was exported again with the current CLI and
release Wasm. Exact native/Wasm state, checkpoint restore and saved continuation
pass. A README build-command check found an unconditional re-export of a
native-only API that broke the default CLI build; the re-export now carries the
same feature guard as its implementation. Default and native/shell Clippy pass,
along with all 19 default desktop tests. No simulation optimization was made.

Ten current-build Node/V8 samples, each warming 240 ticks and measuring 240,
give a median **4.58 ms per tick** (4.55–4.64 ms across samples). World validation
accounts for **3.05 ms**, roughly 67% of the profiled tick; restore validation adds
0.48 ms. Validation remains the largest measured optimization opportunity. The
same-build runs establish repeatability, not improvement over another version.

Real headless Chromium runs use a 960 × 640 viewport, three fresh browser
processes per backend, 120 warmup frames and 240 measured frames per run:

| Observation, median across runs | WebGL2 | WebGPU |
| --- | ---: | ---: |
| CPU frame median | 7.0 ms | 6.9 ms |
| CPU frame p95 | 7.7 ms | 7.6 ms |
| Render submission p95 | 1.0 ms | 0.9 ms |
| Animation-frame interval p95 | 16.7 ms | 16.7 ms |
| Navigation to first submission | 434.5 ms | 217.8 ms |
| Final Wasm linear memory, each run | 17,104,896 bytes | 12,779,520 bytes |

All six browser runs report zero dropped simulation time and no runtime/browser
errors. Submission timing excludes GPU completion. Startup uses precompressed
loopback content and shared OS/driver caches; memory is Wasm linear capacity,
not total process/GPU residency. The mostly settled physics workload does not
measure sustained collision, streaming, gameplay input or physical display latency.
No builds or other task-owned benchmarks ran alongside these measurements.

The attempted comparison with the October 16 validation-allocation export was
rejected by exact-state checks: the old package records physics checkpoint
version 13 while current state records version 14 with activation support.
That failure is retained without stripping identity fields or asserting a
cross-version speedup. That run did not obtain native window acceptance; later
[macOS functional checks](../evidence/native-verification-closeout.json) pass without adding
a native timing comparison.
The [evidence record](../evidence/readme-performance-check.json) binds current artifacts,
individual samples, commands, the rejected comparison and storage scope.

## Validation allocation — 2026-10-16

Component validation remained the largest measured part of the stress fixture's
world validation after decode sharing. This pass removes two sources of temporary
allocation. Sprite animation frames use the same borrowed geometry validator as
Sprite, without constructing a Sprite with a dummy texture and filter for each
frame. Texture, tint, layer and filter validation still runs on the owning Sprite;
frame size, pivot and UV bounds retain their error precedence and messages.

Scene validation also reuses one component-path buffer per call. Ordinary JSON
pointer segments borrow their source text; names containing `~` or `/` still
escape correctly. Raw callbacks receive the same complete paths, and diagnostics
own their strings before the buffer is reused. No result persists between calls,
and all registered validators still run in their original order.

Five controlled Node/V8 pairs compare the exported Wasm against `faa2d7d`, using
the existing 165-entity fixture and alternating 12-tick batches. Every pair was
faster: validation time fell **4.2%** and complete simulation time **2.4%** (median
within-pair changes). This is a modest further gain on top of decode sharing,
not a cumulative percentage or a universal game speedup. Each side warms 240 ticks
and measures 240; complete final snapshots match across all runs.

Exact native/packaged-Wasm snapshots and save continuation pass, as does the
13-frame sprite conformance check. Thirty focused model/feature tests, library
Clippy and formatting pass; the CLI and Wasm were rebuilt together.

Four candidate macOS WKWebView runs passed across two attempts, but both full
comparisons remain incomplete: the baseline stalled once during module startup
and once during frame warmup. The cause is not established. Both failures remain
in the evidence; no macOS frame-time improvement or passing native regression
gate is claimed. Shell sources and the packaged native executable are unchanged.

Use the controlled measurement command below to repeat the comparison.
[The evidence record](../evidence/validation-allocation-performance.json) contains all five
pairs, source/package/report hashes and both native attempt outcomes. Owned shell
caches were removed in `finally` on both attempts; offline fixture inspection
found no remaining cleanup candidates. SDK `target` is 7.3 GiB, below the 8 GiB
maintenance threshold, and retained `test-results` is 3.9 GiB. No new game or CI
run was needed. These measurements establish neither memory nor startup gains.

## Identical animation decoding — 2026-10-16

This pass reduces repeated decoding of identical animation data. `ComponentRegistry::share_identical_component_decode` explicitly opts a
registered Rust type into reuse of its last identical JSON value during one
immutable scene validation. Sprite animation sources, playback state and producer
observation frames use this path. Observation dependency checks also reuse the component decode instead of
cloning and parsing its JSON again. Every entity's semantic validator, dependency checks and source/state checks still execute in
order; ordinary registrations keep their previous per-entity behavior.

The contract requires deterministic deserialization and immutable decoded values.
The memo stores at most one borrowed JSON value and decoded result per opted-in
component/type, alongside the existing per-entity cache. Recursive equality retains
numeric representation and signed-zero bits. It shares neither values nor errors
across validation invocations, and changes no catalog or checkpoint format.

The same 165-entity stress fixture was compared against `c47c70c`. Three real
macOS WKWebView pairs passed the existing regression gate: median frame CPU
**16 → 15 ms**, p95 **27 → 26 ms**. Per-tick validation medians were effectively
unchanged in that cohort, with substantial timing variation between runs. These
frame numbers alone do not isolate the optimization's CPU benefit.

A separate Node/V8 comparison runs the exact exported Wasm modules in alternating
12-tick batches, with 240 warmup and 240 measured ticks per side. Across five pairs,
validation fell **5.1%** and complete simulation time **3.6%** (median within-pair
changes); every pair improved. An earlier interleaved cohort measured **5.3%** and
**3.8%**, respectively. This is simulation-only evidence, not a browser/GPU timing.
The initial long sequential Node cohort was noisy and is also retained.

All complete final snapshots match. The package check also verifies exact native
and both packaged-Wasm saves and continuation; the separate behavior integration
proof covers sprite, rig and controller events, navigation and physics observations.
Forty focused model/feature tests and library Clippy pass. Signed zeros, numeric
representation, malformed data, per-owner dependencies and changed sources are
covered. No memory or startup improvement is claimed. Repeated identical data
benefits from reuse; this fixture does not measure diverse unique animations.

Repeat the controlled measurement after exporting and verifying both packages:

```sh
node --expose-gc scripts/benchmark-packaged-simulation.mjs \
  BASELINE_PACKAGE CANDIDATE_PACKAGE NEW_REPORT.json
```

The report's parent directory must exist. Existing reports are refused. A passing
report confirms matching state and valid samples; inspect all paired timings for
the performance decision. Both standalone web exports and desktop WebView export
directories are accepted; a native Rust package has no Wasm to measure here.
It compiles nothing and creates no build cache.
[The evidence record](../evidence/animation-decode-performance.json) retains all pairs,
source/package hashes and limits. The owned shell cache was removed in `finally`;
offline inspection found no remaining cleanup candidates. SDK `target` is 7.2 GiB,
below its 8 GiB maintenance threshold. No new game or CI run was needed.

## Packaged macOS stress fixture — 2026-10-16

A real exported macOS application now has a repeatable performance check, using
WKWebView and Apple GPU/WebGL2 at a fixed 960 × 640 logical window size. The
165-entity scene contains 128 animated sprites, 32 falling physics boxes, a floor,
two particle emitters and a camera. It uses existing components, with no game
project. Each fresh process warms 60 rendered frames and measures at least 180.
Three baseline/candidate pairs alternate launch order; no builds run during timing.

Simulation validation dominated frame work. Terrain restore validation serialized
the complete world every tick even when no streamed terrain existed. It now
avoids that projection when both terrain owners and generated chunks are absent.
The ordinary world validation still executes, active terrain keeps its complete
checks, and orphan chunks and forbidden children still fail validation.

The final cohort's median of three per-run results is:

| Observation | Before | After |
| --- | ---: | ---: |
| Frame CPU p50 | 16 ms | 14 ms |
| Frame CPU p95 | 31 ms | 15 ms |
| Animation-frame interval p50 / p95 | 19 / 33 ms | 17 / 18 ms |
| Complete tick mean | 10.97 ms | 9.06 ms |
| Restore-validation mean | 3.11 ms | 0.95 ms |
| Render submission p50 | 2 ms | 2 ms |

An earlier three-pair cohort measured frame CPU p50 **17 → 15 ms** and p95
**28 → 26 ms**; restore validation fell from **3.20 → 1.05 ms**. Both cohorts
are retained. Tail gains vary with fixed-step catch-up and scheduling; the final
p95 reduction is not a universal speedup. General world validation remains the
largest measured engine phase. CPU spans include preemption and instrumentation;
these are not GPU completion or physical display timings. The WebView's observed
millisecond-scale clock also limits interpretation of short spans.

Wasm linear memory stayed at 17,104,896 bytes during every final interval. Median
navigation-to-first-submission startup was 1,183 ms before and 1,251 ms after;
this pass establishes no startup or memory improvement. Process startup, GPU
memory, cold caches, active sustained collisions, world travel and skinned rigs
need separate measurements.

The command also checks complete native and both packaged-Wasm snapshots at
240 ticks, with native/Wasm save continuation from tick 120 and native saves
loaded in Wasm. All match exactly. Separate native acceptance passed actual
save/relaunch on a new origin, relocation, output collision and payload corruption
rejection. Terrain paging/deformation continuation remains exactly equal between
native and Wasm; focused Rust tests, shell Clippy and the host suite pass.

Run `python3 scripts/check-desktop-performance.py --output NEW_DIRECTORY`.
[The desktop guide](../guides/desktop-exports.md#packaged-performance-on-macos) covers
baseline comparisons, the 10% relative regression gate and automatic cache
teardown. [The evidence record](../evidence/desktop-performance.json) binds source, Wasm,
packages and reports. The owned 274 MiB shell cache was removed; idle SDK dev/test
cleanup removed 5 GiB and rebuilding only the CLI left `target` at 5.4 GiB.
Reports, saves, fixtures and packages remain. No new game or CI run was needed.

## Validation lookup and diagnostic allocation — 2026-10-16

A third pass reduces successful-validation overhead. Each immutable validation
context indexes the component names present in the source scene, so typed lookups
for entirely absent component types avoid repeated entity searches. Decode cache
keys borrow the source's entity/component names instead of allocating strings.
The index and decoded values expire with that one validation call; every registered
validator still executes in its original order. Unregistered authored values remain
visible to context lookups, and malformed values keep their original serde errors.

Numeric bounds checks and entity asset-reference resolution now construct diagnostic
paths only when reporting an error. The checks, shared asset expansion budgets,
error text, escaping and ordering remain unchanged. No validation result persists
between ticks, and catalog/checkpoint formats are unchanged.

Three alternating native release pairs compare the retained `7ec3396` executables
against this pass, using identical benchmark sources. Values are the median of
three per-run medians, in milliseconds:

| Workload / operation | Before | After | Reduction |
| --- | ---: | ---: | ---: |
| 1,000 flat entities: world validation | 2.674 | 1.909 | 28.6% |
| 1,000 nested entities: world validation | 3.117 | 2.259 | 27.5% |
| 1,000 flat entities: complete tick | 3.796 | 2.997 | 21.1% |
| 1,000 nested entities: complete tick | 5.416 | 4.445 | 17.9% |
| 1,000 flat entities: checkpoint | 5.805 | 5.121 | 11.8% |
| 1,000 flat entities: isolated structural edit | 26.417 | 22.148 | 16.2% |
| 100 static sprites: complete profiled tick | 0.581 | 0.487 | 16.2% |
| 100 animated sprites: complete profiled tick | 3.005 | 2.806 | 6.6% |
| 100 animated sprites with per-tick controls | 7.739 | 7.459 | 3.6% |

Complete snapshots/checkpoints and edited results match byte-for-byte in every
pair. [Portable evidence](../evidence/validation-performance.json) retains all workload arms,
operation samples, phase summaries, source/executable hashes and state hashes.
Full reports, executables and a separate exploratory CPU sample are under
`test-results/validation-performance/`. The sampled run is excluded from the paired
cohorts. The benchmark commands below remain unchanged; no compiler or test suite
ran alongside measurements. These are native CPU fixtures, not browser/GPU or mobile
performance guarantees; desktop scheduling and thermal state were uncontrolled.
Small sprite-control differences are less decisive than the validation improvement.

Regression coverage checks exact numeric diagnostic order/text/paths, escaped asset
error prefixes, absent-to-present-to-absent components, malformed and unregistered
authored values, repeated decoding, typed aliases, and unchanged callback execution.
Model, core and active animation tests cover the callers. Native/Wasm motion,
rig/camera, sprite animation and entity-lifecycle fixtures check complete state and
save continuation. Validation remains a material cost; broader active physics and
behavior workloads and actual browser frame budgets remain useful next measurements.

## Scene hierarchy validation

To measure hierarchy validation, run
`cargo run --locked -p engine_model --example hierarchy_validation_allocations`.
The example keeps Workshop’s 61 entity IDs, labels and eight parent links and
clears the components to isolate hierarchy work. On this native build, complete
scene validation dropped from 21 allocations (3,700 requested bytes) to four
(428 bytes). With the same entities arranged as a branching tree, it dropped
from 73 allocations to 12. The example also checks a flat scene, a chain and a
cycle. It measures allocator requests during validation and excludes frame timing.

## Presentation and hierarchy traversal — 2026-10-16

A second pass resolves each presentation entity once for its component reads,
computes its world matrix once for both decomposition and exact geometry, and
borrows ancestor IDs/transforms during traversal instead of cloning UUIDs and
looking them up again. It preserves root-to-leaf multiplication, transform-less
anchors, finite-value checks, stable entity ordering and presentation modifiers.
There is no persistent transform cache, validation shortcut or checkpoint change.

Three alternating native release pairs compare baseline `5984404` with the new
implementation, using identical updated benchmark sources on both sides. The
median of three per-run medians, in milliseconds:

| Workload / operation | Before | After | Reduction |
| --- | ---: | ---: | ---: |
| 1,000 flat entities: presentation | 1.803 | 0.660 | 63.4% |
| 1,000 flat entities: complete tick | 4.922 | 3.861 | 21.6% |
| 1,000 nested entities: presentation | 3.849 | 1.337 | 65.3% |
| 1,000 nested entities: complete tick | 7.456 | 5.016 | 32.7% |
| 1,000 nested entities: isolated structural edit | 35.953 | 30.695 | 14.6% |
| 100 static sprites: complete profiled tick | 0.644 | 0.554 | 14.0% |
| 100 animated sprites: complete profiled tick | 3.054 | 2.928 | 4.1% |
| 100 animated sprites with per-tick controls | 7.740 | 7.596 | 1.9% |

The updated runtime fixture measures presentation directly (10 warm calls, 100
samples) and adds sixteen-node chains with child UUIDs ordered before parents.
The 1,000-entity hierarchy has 62 full chains and one eight-node chain. All runtime
arms now use rotation and nonuniform scale as well as translation; do not combine
these cohorts with the earlier sparse-transform measurements below. Remaining
workload counts, timers and comparison procedure are unchanged. Complete snapshots,
checkpoints and edited checkpoints match byte-for-byte in all three pairs. The
one-entity and 100-entity arms, plus unaffected scene/checkpoint costs, remain in
[portable evidence](../evidence/presentation-performance.json), including samples, source and
executable hashes, phase summaries and state hashes. Full reports and retained
executables are in `test-results/presentation-performance/`.

These are native CPU fixtures, not browser frame-rate or GPU measurements. No
builds or tests overlapped timing; desktop scheduling and thermal state were
uncontrolled. Small differences in unaffected operations and the heavily controlled
sprite arm should not be treated as established improvements. At the end of this pass, profiled
world validation was about 2.65 ms for 1,000 flat entities and 3.15 ms for the
hierarchy, while presentation is about 0.66 ms and 1.35 ms respectively. Active
physics/behavior workloads and browser frame budgets still need measurement before
choosing broader changes.

Use the commands below with **both binaries rebuilt from the same current benchmark
source**. The comparison script now includes direct presentation and the hierarchy
arm; older retained benchmarks do not contain those measurements. Existing exact
arithmetic, skin, modifier and lifecycle tests cover the changed path, with an added
regression for repeated reads after mutation/removal/reparenting and invalid-transform
diagnostics. Native/Wasm motion, sprite animation and entity-lifecycle fixtures
check complete presentation and save continuation without claiming device evidence.

## Runtime projection and dormant features — 2026-10-16

Scene projection previously tried every registered component codec on every entity.
It now resolves registered ECS component IDs once, then reuses the relevant codec
list for each archetype (entities with the same component membership) within that
one immutable call. Component values and validation results are never cached.
Codec/error ordering stays in registered-name order, including sparse and
implicitly required components. Insertion, removal, restore and atomic ECS swaps
are observed on the next call.

Queries for component types that have never entered the current ECS return empty
without scanning all entity UUIDs. Behavior-machine/tree restore validators only
project a scene when there are actual owners to validate. Pending signal delivery
and orphan tree state are still checked with no owners, and ordinary whole-world
validation remains unchanged. Core/catalog/checkpoint formats remain unchanged;
compiled projects still apply their source-based build identity checks.

Three alternating baseline/candidate pairs used retained native release executables
on arm64 macOS. Both sides used identical benchmark source and workload settings.
The table is the median of three per-run medians, in milliseconds:

| Workload / operation | Before | After | Reduction |
| --- | ---: | ---: | ---: |
| 1,000 sparse entities: complete tick | 12.269 | 4.959 | 59.6% |
| 1,000 sparse entities: scene projection | 1.681 | 0.383 | 77.2% |
| 1,000 sparse entities: checkpoint | 14.552 | 6.129 | 57.9% |
| 1,000 sparse entities: isolated structural edit | 61.568 | 28.799 | 53.2% |
| 100 static sprites: complete profiled tick | 1.465 | 0.648 | 55.7% |
| 100 animated sprites: complete profiled tick | 5.360 | 3.251 | 39.3% |
| 100 animated sprites with per-tick controls | 10.631 | 7.847 | 26.2% |

The sparse fixture installs all 112 FeaturesPlugin component types, with only a
Transform on each of 1, 100 or 1,000 entities. Scene projection and ordinary ticks
warm 10 calls and measure 100; checkpoint and isolated edit warm 3 and measure 20.
The edit includes candidate restoration, a validated entity replacement,
zero-time reconciliation and final validation; it is not CLI transaction latency.
Thirty subsequent profiled ticks locate remaining costs. The sprite fixture warms
30 ticks and measures 240, including eight frames and two clips for animated actors.
Timers exclude report serialization and disk writes. All complete snapshots and
checkpoints, including the edited result, compare byte-for-byte across each pair.

No compiler, test suite or other benchmark ran alongside these cohorts; unrelated
desktop work, scheduling and thermal state were uncontrolled. These are native CPU
fixture timings, not game FPS, browser/GPU measurements or mobile guarantees.
The first exploratory cohort is retained separately and is not mixed into the
three-pair summary. [Portable evidence](../evidence/runtime-performance.json) records all paired
operation samples, phase summaries, source/executable hashes and exact-state hashes.
Local full evidence is under `test-results/runtime-performance/`.

At the end of this first pass, the remaining 1,000-entity profiled cost was mostly
world validation (2.71 ms) and presentation (1.73 ms). The second pass above measures
and reduces presentation overhead; per-actor sprite control validation remains
material.

Build each version separately using the same benchmark source, retain just the
two executables in BASELINE_DIR/CANDIDATE_DIR, and stop compilation before pairing:

```sh
cargo build -p engine_features --release --locked \
  --example runtime_hotpaths_bench --example sprite_animation_bench
python3 scripts/compare-runtime-performance.py --baseline BASELINE_DIR \
  --candidate CANDIDATE_DIR --output NEW_DIRECTORY
```

The comparison runner performs no builds, rejects reused output directories and
requires exact state equality. Keep at least 12 GiB free before release builds and
follow [SDK cache retention](../guides/build-storage.md). No new game, independent target or
export is needed. Regression coverage includes required/sparse components, changing
archetypes, codec error order, resource queues, active behaviors, save continuation
and the existing native/Wasm motion, behavior-composition and lifecycle fixtures.

## Sprite and tile camera culling — 2026-10-11

The renderer already batched the large fixture into one draw. The missing
optimization was camera visibility: it expanded, sorted and uploaded every tile
and sprite, including offscreen geometry. Each view now conservatively rejects
sprite bounds and 16×16 tile chunks before expansion, then tests individual cells
in intersecting chunks. Wholly contained maps/chunks bypass per-tile clipping;
wholly outside maps skip all cells. Painter order and geometric picking are preserved.

The immutable fixture contains three occupied 128×128 maps, 1,000 sprites spread
offscreen and five translucent overlapping edge sprites: 50,157 source quads.
The centered view emits 201 quads, visits 1,024 of 49,152 tile slots and uploads
22,512 instance bytes instead of 5,617,584 (99.6% less). A fully empty view visits
zero tile slots and emits zero quads. Complete source limits and asset admission
still apply; this does not add streaming or unload textures.

| Backend / view | Before CPU median | After CPU median |
| --- | ---: | ---: |
| WebGL / centered | 6.4 ms | 2.3 ms |
| WebGL / panned | 6.4 ms | 2.1 ms |
| WebGL / perspective | 6.5 ms | 2.4 ms |
| WebGL / empty | 6.4 ms | 1.7 ms |
| WebGL / all visible | 6.4 ms | 6.2 ms |
| WebGPU / centered | 6.1 ms | 2.0 ms |
| WebGPU / panned | 6.1 ms | 1.9 ms |
| WebGPU / perspective | 6.1 ms | 1.9 ms |
| WebGPU / empty | 6.0 ms | 1.6 ms |
| WebGPU / all visible | 6.1 ms | 5.7 ms |

These are medians of three local per-run medians on an Apple M5 Pro desktop
running Chromium 155.0.8059.39,
with alternating baseline/candidate order. Each camera warms 15 draws, then
measures 50 draws separated by animation frames. The timer surrounds the public
`ArenaRenderer.draw` call: it includes the Wasm presentation adapter, CPU draw
preparation and command submission, but does not wait for GPU completion or step
simulation. No compilation or other acceptance run overlapped these timings;
desktop scheduling and thermal state remained uncontrolled. These figures are
not game FPS, GPU timings or mobile performance promises.

An initial implementation tested every occupied tile, even inside wholly visible
maps. The overview exposed a regression (about 6.1–6.4 ms to 10.2–10.7 ms), so that
version was replaced with the containment fast path before the final three pairs.
The all-visible result is comparable to baseline; small differences should not be
treated as a general speedup. The focused views reduced CPU submission by 63–73%.

All paired screenshots and complete state/checkpoint hashes match exactly on
each backend. Additional checks cover an independently sized secondary view,
offscreen missing textures/programs, clipping boundaries, composed transforms,
large translations, sparse/partial tile rows, source capacity and unculled picking.
[Portable evidence](../evidence/sprite-culling-performance.json) retains raw samples, binary
hashes, counters and verification scope. Full local captures are under
`test-results/sprite-culling/`; they describe the recorded build only.

Retain a baseline package before rebuilding and use fresh output directories:

```sh
mkdir -p test-results/culling-baseline-web
cp -R web/pkg test-results/culling-baseline-web/pkg
node scripts/check-sprite-culling-browser.mjs --web test-results/culling-baseline-web \
  --output test-results/culling-before
# Make the renderer change, then rebuild outside all timing runs.
./scripts/build-web.sh
node scripts/check-sprite-culling-browser.mjs --output test-results/culling-after \
  --reference test-results/culling-before
```

The harness also includes an all-visible overview to expose culling overhead.
`--cases center,pan,perspective,empty` selects the four focused camera workloads;
`--cases overview` isolates the all-visible case. Reference reports must contain
every selected case. Source snapshots and checkpoints are compared exactly;
the existing sprite color acceptance uses fixed expected ACES display values
at exposure 1 (255→232 and 128→154), retaining its three-byte tolerance.

## Peak memory during focused discovery

On a dev-published Workshop project, streaming publication hashes reduced the
SDK discovery command's median peak resident memory from **150.6 MiB to
39.7 MiB**. The same component search took 502 ms before and 492 ms after.
The compared SDK executables dispatched to the same published game worker,
in a package with a 75.9 MB native executable and a 51.6 MB Wasm module.

On one Mac, eight rounds rotated the previous SDK, changed SDK and the direct
game worker. The measurements above use the last seven rounds and macOS
`/usr/bin/time -l`. The worker alone took 244 ms with a 39.7 MiB peak.
Every response matched. A stale Rust source and a modified package asset
produced the same errors as before, restoring both files preserved the original
selection, and the published game's native/Wasm save continuation passed.

## Agent discovery — 2026-10-09

Discovery now moves owned catalog descriptors instead of cloning them, and hashes
a borrowed catalog identity without an extra JSON tree. Pagination counts each
row's escaped JSON bytes once, then checks the completed response independently.
The 64 KiB boundary, cursor contents, exact descriptors and fresh application
observation remain unchanged. No catalog cache survives a request.

| In-process request | Before median | After median | Reduction |
| --- | ---: | ---: | ---: |
| 100-entry catalog page | 11.66 ms | 9.22 ms | 20.9% |
| Sprite component search | 10.52 ms | 9.76 ms | 7.2% |
| Sprite size field | 10.46 ms | 9.31 ms | 11.0% |

The native release comparison uses the same
[`discovery_bench`](../../crates/engine_cli/examples/discovery_bench.rs) source with
retained baseline and candidate executables. Three pairs alternate execution
order; each workload warms 20 requests and measures 200 more. The table reports
the median of the three per-run medians. Every complete saved reply, including
catalog and descriptor identities, must remain byte-identical before timings are
compared. [Portable evidence](../evidence/discovery-performance.json) retains the measurements,
binary/source hashes, verification scope and rejected experiment.

The timer surrounds `Project::discover` in a fresh temporary project without a
manifest. It includes registration, catalog construction, hashing and projection;
it excludes selected-build freshness, process/transport overhead, outer response
serialization, game startup and simulation. No team builds, tests, other benchmarks
or preview services overlapped the paired runs. Unrelated desktop applications,
OS scheduling and thermal conditions remained uncontrolled. These are local CPU
measurements, not end-to-end MCP latency or browser frame-rate measurements.

A shared runtime-hashing experiment produced inconsistent complete-tick results
across six pairs of sprite workloads and was removed. The retained implementation
changes discovery only; it makes no game-loop speedup claim. Regression tests
compare pagination with the former full-response calculation, including escaped
Unicode, cursor digit changes, an exactly 65,536-byte final page and one extra byte.

Reproduce one cohort with a new output directory whose parent already exists:

```sh
cargo run -p engine_cli --example discovery_bench --release --locked -- \
  --output NEW_DIRECTORY --warmup 20 --iterations 200
```

Build and retain both executables before timing. When comparing against an older
revision, copy the same benchmark source into that checkout first. Compare all
three saved `*.result.json` files exactly and keep every measured cohort.

## Dependency-aware build evidence — 2026-10-08

[Build identities](../architecture/build-identities.md) now separate simulation compatibility from
native authoring, renderer and Studio packaging. The focused protocol is
`python3 scripts/check-build-domains.py --output FRESH_DIRECTORY`. It copies the
SDK and scaffolds a private game before controlled edits; active SDK/game sources
are never edited for this experiment.

A forwarding Cargo shim records actual commands. Reports distinguish metadata
resolution from compiler invocations and retain per-attempt wall time, artifact
actions, source identities and raw output. Compatible changes must continue the
original tick-30 checkpoint to tick 60 and match the full native snapshot. Gameplay
changes must reject that checkpoint without mutating live state. Separate controls
cover stale authoring observations, compiler failure, source mutation during
compilation and two concurrent callers sharing one coherent publication.

The private scaffold proof passed on Apple M5 Pro/macOS using an APFS copy of a
previous project's private Cargo cache. One warmed observation per controlled edit
produced these complete CLI build wall times:

| Edit | Wall time | Native Cargo build calls | Wasm Cargo build calls |
| --- | ---: | ---: | ---: |
| Studio-only | 1.426 s | 0 | 0 |
| Rust renderer shader | 4.102 s | 0 | 1 |
| Native authoring provenance | 3.194 s | 1 | 0 |
| Gameplay movement | 5.232 s | 1 | 1 |

These are individual functional samples, not medians or a before/after speedup
estimate. Cargo can reuse individual crate artifacts within a build phase.
Metadata resolution is separate from Cargo build calls. The Studio/renderer and
authoring samples continued the original exact checkpoint; the gameplay sample
rejected it. Compiler-failure recovery, concurrent source rejection and serialized
publication also passed, with one compile pair for two simultaneous callers.

A separate real Studio check passed on WebGPU and WebGL2: each editor-only
publication reused byte-identical native/Wasm payloads, navigated to the newly
stamped executing script, retained simulation identity, restored full saved state
at tick 24 and matched continuation at tick 31. Sound remained muted. Separate
material and sprite pixel suites passed 44 checks across the two backends after
the renderer extraction, including immutable drawing and sprite save continuation.

[Portable acceptance](../evidence/build-identities-acceptance.json) retains exact report hashes,
source snapshot identity, commands, build IDs, and the first failed fixture setup.
That initial private SDK copy omitted top-level fixture assets; observation rejected
it before compilation. The failed report remains intact; a new complete fixture
passed. Future harness runs perform a read-only source preflight before compiling.

No updated full edit-to-play gate is claimed: these build timings exclude browser
startup and do not measure GPU completion or physical presentation. Earlier
edit-to-play cohorts below remain historical evidence for their recorded builds.

## Responsive UI and device observation — 2026-10-07

Live layout and virtual-control queries now borrow typed components for one
immutable call instead of serializing a UI scene and decoding it again. Both
authored and live adapters use the same solver and validators. Device reports
borrow their components and presentation until one JSON-value projection;
per-frame asset queries also borrow presentation instead of cloning skin palettes.
The browser still queries current layout on every render, but only writes changed
DOM properties. There is no tick-based observation cache or relaxed validation.

A component comparison on the same Apple M5 Pro/macOS machine used retained
release `cf92e87d…` and candidate `4afdce66…`, headed Chrome 154.0.8037.98, and the
same three Signal Run scenes at three viewports. Each case used 100 warmup calls
and 30 batches of 100 calls. The table reports the median across nine case medians
of batch-average milliseconds per call; it is not individual-call tail latency.

| Component operation | Before | After |
| --- | ---: | ---: |
| Rust layout query, including wire output | 0.240 ms | 0.115 ms |
| Device-state query, including wire output | 0.545 ms | 0.439 ms |
| Virtual-control mapping, including wire output | 0.101 ms | 0.006 ms |
| Shared host update, including layout/query parsing and DOM application | 0.358 ms | 0.141 ms |

Layout costs fell 52–58% and host-update costs 59–68% across these cases. A separate
untimed observer saw 2,350–6,650 attribute mutations and 350–800 child-list mutations
per 50 unchanged host updates before, and zero after. Empty control samples can
fall below timer resolution; a measured zero is not zero computation cost. These
component measurements contain no renderer or game frame loop.

All nine cases matched complete state, query/action results and normalized DOM
exactly, including untimed input, resize and scrolling checks. The old and new
exports also produced byte-identical complete snapshots at initialization and
every tick of the 1,813-tick campaign. No fields were omitted. The 356-test Rust
workspace suite, strict native/Wasm Clippy, 48 exact native/Wasm UI cases, three
games' replay/save checks and real WebGPU/WebGL2 touch/focus/scroll checks passed.
All ten UI laboratory screenshots matched the prior images byte-for-byte.

The original sustained comparison ran one ordinary and one instrumented
120-active-second campaign on each backend, per build. Instrumented cumulative
elapsed-time totals divided by all observed frames (including warmup and
boundaries, approximately 14,840 frames per trial) produced:

| Backend / complete enabled interval | Before mean | After mean |
| --- | ---: | ---: |
| WebGPU host update | 0.534 ms | 0.269 ms |
| WebGPU total CPU frame | 5.979 ms | 5.778 ms |
| WebGL2 host update | 0.535 ms | 0.268 ms |
| WebGL2 total CPU frame | 6.218 ms | 5.721 ms |

These paired observations show about half the host-update time and 3–8% lower
total CPU frame time. They are one instrumented trial per backend/build, not a
confidence interval or an isolated causal estimate: for example, WebGPU simulation
time increased from 4.053 to 4.223 ms while WebGL2 decreased from 4.161 to 4.078 ms.
Total CPU overlaps its component spans; do not add them together. The profiler's
240-frame ring does not provide whole-run tail percentiles. Both original cohorts
peaked at 46.94 MiB observed Wasm memory and 13.71 MiB tracked render allocation.

The original campaign reports retain failed independent-pacing gates. Their RAF
observer ran before the player and paired the prior callback's completed ticks
with the current interval; a catch-up burst following a restart could therefore
be charged to the next, shorter interval. Complete host-ledger conservation,
actual-step agreement and zero-discard checks passed. The endpoint diagnosis does
not change those recorded failures. Some runs also retain request-abort events
with exact consumed body/EOF/hash evidence; they are not labeled transport-clean.

The corrected probe records completed ticks immediately after each player RAF
callback and pairs them with the same callback's unmodified browser timestamp.
The original active/inclusive frame observations remain separate and unchanged.
The independent gate still allows at most two ticks of endpoint error, requires
the new paired evidence, and rejects missing data. Registration-order, irregular
catch-up, lifecycle, half-rate and foreground-freeze regression checks passed.

With that correction, four supplemental ordinary 120-active-second runs (one per
backend and retained build) all passed workload, active pacing, clock and observed
memory gates. Active RAF p95 was 10.0 ms in each; independent segment errors ranged
from −0.530 to +0.942 ticks, with zero discarded time. Worst inclusive intervals
were 83.2/83.3 ms before and 92.0/91.6 ms after for WebGPU/WebGL2. The candidate's
longer lifecycle intervals remain visible; this pass does not establish a startup
or lifecycle latency improvement. Peak sampled Wasm and tracked render allocation
were unchanged by backend. The baseline WebGL2 run retained one explained delivery
event; the other three were transport-clean, with no unexplained delivery failures.

The [portable evidence](../evidence/performance-ui.json) records exact builds, workload,
harness and raw-report hashes. Reproduce component measurements with
`node scripts/performance-ui.mjs --export BEFORE --output FRESH_BEFORE`, then
`node scripts/performance-ui.mjs --export AFTER --output FRESH_AFTER --reference FRESH_BEFORE`.
For full-state parity, use `node scripts/check-export-replay.mjs --before BEFORE --after AFTER --scenario examples/action-game/tests/campaign.scenario.json --output FRESH_REPORT.json`.
For supplemental clock verification on each retained export, use
`node scripts/performance-campaign.mjs --export EXPORT --scenario examples/action-game/tests/campaign.scenario.json --backend all --mode ordinary --runs 1 --seconds 120 --output FRESH_DIRECTORY`.
Run these separately from compilation and other benchmarks. Shared OS caches,
unrelated applications and uncontrolled power/thermal conditions remain; these
results do not establish physical-mobile, GPU-completion or internet-loading performance.

## Campaign profiling and interpolation — 2026-10-06

The [profiling API](../guides/performance-api.md) exposes the normal simulation schedule to
CLI, MCP and HTTP callers, with bounded phase/system timings, exact reference replay
and pinned source/build/workload identities. Browser reports separate runtime, frame
and lifecycle timings. The [campaign protocol](performance-milestone.md) defines
active gameplay, save/load, clock accounting, retention checks and negative controls.

Three native measured repetitions of the same 1,813-tick Signal Run campaign,
following one unprofiled reference and one warmup, produced these pooled timings:

| Native tick phase | Before median / p95 | After median / p95 |
| --- | ---: | ---: |
| Complete tick | 7.65 / 9.21 ms | 4.60 / 5.63 ms |
| World validation | 3.63 / 4.50 ms | 2.03 / 2.78 ms |
| Restore-invariant validation | 3.67 / 4.67 ms | 2.06 / 2.86 ms |

Median complete-tick time was 40% lower in this observed comparison. Validation
previously accounted for about 94% of measured tick time. Typed animation components
now reuse decoding within one immutable validation call; every semantic validator
still runs. The [compact evidence](../evidence/performance-native-campaign.json) records the
complete timings, identities and raw-report hashes. The source and input identities,
assertions, clocks and exact reference comparisons passed in both cohorts.

These sequential measurements used an Apple M5 Pro with warm caches and no
team-owned competing benchmark or compilation. Unrelated applications remained
active, and power/thermal conditions were uncontrolled. Unchanged physics timings
also moved, so the overall difference is not an isolated causal estimate or a
universal performance guarantee.

An additional check compared every complete snapshot across all 1,813 ticks and four
transitions between the prior release, optimized ordinary runtime, profiled runtime
and an independently restored save. No fields were removed and no numeric tolerance
was used. This comparison used the optimized build before a final descriptive-only
report/comment correction; retained hashes identify both revisions. Both native/Wasm campaign comparison and real WebGPU/WebGL2 interpolation
checks passed. Physical movement, camera input and jumping exercised interpolated
mesh transforms, skin palettes and camera poses; rendering left complete state
unchanged, while pause, restore and scene activation snapped history. The browser
functional evidence remains in `test-results/performance/interpolation-final-01`;
it ran alongside correctness checks and is not a performance measurement.

The final browser cohort used release `2665f563…` at an exact 1920×1080 canvas,
DPR 1, on the same contended M5 Pro. Each backend ran three ordinary trials and
one profiled trial, with 120 seconds of active play per trial. All eight completed
four campaigns (including the warmup), restored identical complete state through
the player’s Save/Load controls, and passed active pacing, independent clock
progress, zero discarded time and observed memory bounds. Inclusive intervals also
stayed below 100 ms in every trial.

| Backend | Active RAF p95 across all trials | Worst inclusive interval | Largest observed Wasm memory |
| --- | ---: | ---: | ---: |
| WebGPU | 10.0–10.1 ms | 83.0 ms | 45.94 MiB |
| WebGL2 | 10.1 ms | 76.7 ms | 46.25 MiB |

The tracked render-allocation sum peaked at 13.71 MiB on both backends. These are
sampled counters, not complete GPU residency or between-sample peak measurements.
Asset/cache counters stayed bounded, but some runs increased Wasm linear memory
again by about 4 MiB on the third or fourth restart. The observed bounds passed;
a universal plateau or long-duration absence of retention has not been established.
The profiled trials observed saved-candidate restoration at 31.0 ms (WebGPU) and
28.8 ms (WebGL2), one observation each. The earlier diagnostic had measured fresh
candidate construction at 78.23 ms on average plus a 48.1 ms restore; those small,
unequal samples identify removed work rather than establishing latency percentiles.

[Portable campaign evidence](../evidence/performance-campaign.json) records every final verdict,
raw-report and protocol hashes, reproduction commands, counters, and prior failed or
interrupted attempts. The measurement includes a bounded reader observer for pinned
payloads. Some browser abort events occurred after exact bytes and hashes had been
delivered; they remain recorded as transport events, with request-specific evidence,
rather than being relabeled clean. No unexplained delivery failures occurred in the
final cohort. Observer copying/hashing overhead remains included in startup and
lifecycle timings; baseline transport coverage and observation methods were weaker.

This passes the declared local campaign workload on the named desktop. It does not
close physical-mobile, cold internet startup, active-audio retention, GPU-completion
or physical-display gates. Earlier protocol failures and the incomplete first final
cohort remain visible; no unsuccessful attempt was substituted into a success claim.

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

The checked-in [baseline JSON](../evidence/performance-baseline.json) records exact build/scene identities, every native sample, browser method, per-run summaries and capture image hashes. Full per-frame measurements and screenshots are generated in `test-results/performance`; CI uploads the same report format. Both final-game captures passed positive checkpoint rendering and negative wrong-state/changed-asset tests.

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
[the development baseline](../evidence/build-feedback-baseline.json).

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

### Application catalog construction

To measure the cost of exposing the catalog and creating a world on the controls
scene, run:

```sh
cargo run --release --locked -p engine_features --example catalog_build_allocations
```

On macOS arm64 against `f6b9e57c`, building the runtime catalog took 14,865
allocation calls, down from 58,449. Building the complete world, including its
catalog, took 22,935 calls, down from 66,518. The example reports both counts
and allocated bytes. Compare its four contract hashes and the starting and
continued checkpoint checksums across revisions when changing this path.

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
in [character acceptance](../evidence/character-acceptance.json).

## Imported-character edit-to-play measurements — 2026-10-06

Twenty complete edits on frozen SDK commit `4459fb3` measured **7.87s median and
10.14s nearest-rank p95**. Eighteen of twenty endpoints were at most 10 seconds;
the provisional p95 target therefore **did not pass**. Ten samples used Fox and
ten used CesiumMan. The [timing evidence](../evidence/character-edit-to-play.json) retains every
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

## Particle pool milestone (October 8, 2026)

The bounded particle workload reserves and fills 8,192 slots in four emitters.
The native release benchmark warms 30 ticks and measures 120 complete engine
updates. Removing redundant insertion serialization, repeated identical-frame
admission and render-only allocation from validation reduced median update time
from **8.51 to 4.43 ms**, with an identical final authoritative state hash. All
component, wire, scene and restore validators remain enabled.

The final desktop browser fixture warms 10 ticks and measures 60 updates and draw
submissions separately. WebGPU measured **7.3 ms update / 1.7 ms submission** at
the median; WebGL2 measured **7.3 / 1.5 ms**. Both submitted the 8,192 billboards in
one batch with a 786,432-byte instance buffer. Wasm linear memory was flat during
that interval (12,255,232 and 14,352,384 bytes respectively). Subsequent complete
state/checkpoint observations allocated additional memory; the evidence records
that separately. These short CPU measurements do not measure GPU completion,
mobile performance or sustained 60 Hz readiness across devices.

[Particle acceptance](../evidence/particles-acceptance.json) binds the final Wasm, browser,
harness and raw reports, preserves earlier failed fixture runs, and records all
32 final browser gates plus exact pre/post-optimization state comparisons.
Reproduce with `cargo run -p engine_features --example particles_bench --release
--locked` and `node scripts/check-particles-browser.mjs --output NEW_DIRECTORY`.

## Sprite animation workload (October 8, 2026)

A native release diagnostic on Apple M5 Pro, arm64 macOS 26.6.2, measured 100
sprites after 30 warmup ticks over 240 complete engine steps. Animated actors each
use the same eight named frames and two looping clips; the controlled arm also
calls `sprite_set_clip` and `sprite_set_flips` for every actor every tick. Timings
include all systems, source/state validation, and presentation projection.

| Workload | Before median | After median | After p95 |
| --- | ---: | ---: | ---: |
| 100 static sprites | 0.418 ms | 0.452 ms | 0.568 ms |
| 100 animated sprites | 10.595 ms | 1.972 ms | 2.424 ms |
| 100 animated sprites with per-tick controls | 15.126 ms | 8.116 ms | 11.762 ms |

The optimization reuses a validated source and canonical digest only for exactly
equal typed sources within one serial update, validation, or presentation call.
The memo never survives that call or enters checkpoint state. Every actor's clock
and source identity remain validated. Shared validation decoding avoids duplicate
JSON trees, and borrowed helpers avoid source clones. Complete final snapshots
(including presentation and events) and checkpoints remained byte-identical for
all three arms; the comparison does not omit fields or round numbers.

The controlled arm still spends roughly 5.6 ms in individual public helper calls.
Distinct or alternating animation sources do not obtain the same adjacent-source
reuse benefit. Other builds overlapped the measurements and elevated some tails;
the static arm's variation is retained above. These are a single desktop CPU
workload, not browser/GPU measurements, mobile results, or a universal 60 Hz claim.
The in-progress uncached prototype is the baseline; this compares implementations
within the milestone, not a previously published engine release.

[Sprite performance evidence](../evidence/sprite-animation-performance.json) records raw
report hashes, exact state comparisons, and limits. Reproduce the current
workload with:

```sh
cargo run -p engine_features --example sprite_animation_bench --release --locked \
  -- --output .engine/scratch/sprite-benchmark-new
```

The output directory must be new. It contains phase timings and complete final
snapshot/checkpoint pairs for the static, animated, and controlled arms. Asset
loading, texture upload, browser observation and rendering are outside this probe.

## Budgeted resource transfers — 2026-10-18

Native image color/data mip preparation, environment analysis and mesh bounds now
run on decode workers. The shared renderer stages GPU transfers privately and
publishes an entire asset only after completion. The native host caps transfers
at 2 MiB/32 steps per turn and yields between steps after a 2 ms soft target.
Allocation, final binding creation and material compilation are nonpreemptible;
this does not establish a hard frame deadline or eliminate the earlier 28 ms
native admission observation.

The existing three-scene browser helper adds a procedural 1024² image (11,184,808
transfer bytes across both mip encodings) and a 40,401-vertex grid (4,192,080 bytes).
They span six and three bounded turns respectively, with identical staged versus
synchronous pixels on WebGPU and WebGL. Removing either asset changes the image;
partial cancellation preserves prior live resources and simulation checkpoints.
[The acceptance record](../evidence/gpu-upload-acceptance.json) retains per-backend timings,
source hashes and the complete scope. Transfer-only timings compare the same
prepared path drained in one turn against bounded turns; synchronous decode plus
upload is reported separately. These single browser CPU-submission samples are
not a native speedup, GPU-completion benchmark or throughput guarantee. The later
[macOS closeout](../evidence/native-verification-closeout.json) passes native window and
save/relaunch acceptance; it does not establish a native performance improvement.

## Combined UI/VFX fixture — 2026-10-19

The [UI/VFX acceptance record](../evidence/ui-vfx-acceptance.json) measures a complete
engine-only effects scene on this Mac: collision/sub-emission, sequence-driven
trails, decals, audio cue intent and 128/512 overlapping soft particles. Each
browser backend/density retains 120 samples after 30 warmup frames.

| Backend | Live particles | Tick CPU p95 | Draw submission p95 | Frame interval p95 |
| --- | ---: | ---: | ---: | ---: |
| WebGPU | 128 | 3.3 ms | 0.9 ms | 16.7 ms |
| WebGPU | 512 | 3.9 ms | 1.1 ms | 16.7 ms |
| WebGL | 128 | 3.1 ms | 1.6 ms | 16.7 ms |
| WebGL | 512 | 3.3 ms | 1.2 ms | 16.8 ms |

All four passed explicitly selected 6/4/25 ms p95 budgets. An intentionally
impossible tick budget failed with a structured report. The verifier also checks
the actual particle count and nonempty trail geometry; a blank scene cannot
satisfy the timing gate. The complete raw reports retain adapter capabilities,
particle batch counts and trail work counters.

These measurements describe this fixture and machine. Frame cadence includes
browser scheduling; draw submission is CPU work, not completed GPU time. This
run does not measure fragment overdraw, phone performance or thermal stability.
It establishes repeatable reference checks, not a universal 60 FPS promise.

Run `python3 scripts/check-ui-vfx.py --output NEW_DIRECTORY`; add the optional
`--tick-p95-ms`, `--draw-p95-ms`, and `--frame-p95-ms` budgets for a controlled
reference device. See [preview contract and prerequisites](../reference/effects-preview.md).
Native desktop separately passed widgets, images/font admission, audio callbacks,
disk save/relaunch and 17 exact Wasm replay states. Live mobile regression is
pending; both mobile cross-target Clippy checks passed.

## Audio command source admission — 2026-10-20

`cargo run -p engine_features --example audio_commands_bench --locked` reuses the
existing audio fixture with 38 cues. Each of 64 command samples makes six requests,
including cooldown rejection, from the same initial mixer state. A separate
64-tick sample measures a complete idle engine tick. No audio device, GPU, startup
or candidate reconstruction is included in the command timing. Measurements use
the default dev profile on this Mac and are not an FPS or release-build claim.

| CPU measurement | Before | Admitted source reuse |
| --- | ---: | ---: |
| Six commands, median | 6.439 ms | 0.119 ms |
| Six commands, p95 | 7.400 ms | 0.130 ms |
| Complete idle tick, median | 3.670 ms | 1.347 ms |
| Complete idle tick, p95 | 4.612 ms | 1.750 ms |

The complete resulting mixer-state hash is unchanged:
`d8d0169c816865099f38fe59c0ce819605132a47c4d259d96e9191adb3c050a0`.
The private source cache has an empty saved payload and requires fresh admission
after restore; source/state edits still undergo validation.

### Validation-only asset-reference traversal (2026-10-20)

Scene and component validation now share the dependency resolver without allocating
owned reference lists that validation immediately discards. Export, reimport and
queries still collect the complete sorted lists. Both paths visit the same values,
validate hashes and shapes, and enforce the same shared entity limits and errors.
No validator is skipped and no result is cached across ticks.

The dev-profile, same-process alternating comparison measured collection versus
validation-only traversal at 1.016 → 0.922 µs for one reference, 25.045 → 19.867 µs
for 32 references, and 405.336 → 335.098 µs for 512 references. Each median uses
12 samples of 1,000 calls. This isolates reference resolution; it is not a whole
frame or release-build claim. The 260/1,000-entity surface full-tick fixture retained
identical checkpoint checksums in all four cases; its small timing differences
are insufficient to claim an overall tick improvement.

```sh
cargo run -p engine_model --example asset_reference_validation_bench --locked
cargo test -p engine_model --test it --locked -- asset_references::
```

### Character query setup (2026-10-20)

Character movement previously cloned a second complete collider set and built a
second BVH even when the scene contained no moving platforms. Those scenes now
reuse the first query frame for both sweeps. Sequential UUID-ordered character
pose updates are retained. Moving-platform scenes still prepare the separate
predicted frame; solver/checkpoint state is unchanged by the optimization.

The dev-profile `character_scaling_bench` fixture measures 30 complete CPU ticks
after 30 warmup ticks and verifies exact saved continuation. A before/after run
and a reversed-order repeat produced these medians (milliseconds):

| Controllers / total bodies | First before → after | Repeat before → after |
| --- | --- | --- |
| 1 / 128 | 3.396 → 3.323 | 3.281 → 3.333 |
| 1 / 2,048 | 57.803 → 55.808 | 57.274 → 57.046 |
| 64 / 128 | 7.093 → 5.675 | 8.626 → 5.607 |
| 64 / 2,048 | 65.244 → 64.070 | 65.134 → 62.575 |

All four complete checkpoint hashes match across both implementations and repeats.
The strongest repeatable gain is the 64-controller/128-body workload. Single-
controller changes are small/noisy; these are not release FPS or GPU measurements.
The comparison was collected before raising the capacity declaration, because a
catalog change intentionally changes checkpoint identity. Complete body/initial
collider copies still exist; this removes the redundant predicted-frame copy.

```sh
cargo run -p engine_physics --example character_scaling_bench --locked
node crates/engine_physics/examples/verify_navigation_crowd.mjs
```

The crowd fixture also exposed avoidable quadratic saved-data growth: every agent
retained every other agent although steering ignored out-of-range and vertically
separated agents. Sampling now applies that same eligibility predicate before
cloning the observations. UUID order and all potentially influential neighbors
remain; no approximate nearest-neighbor cap was introduced.

With 100/128 agents, 4 warmup ticks and 20 measured complete dev-profile ticks,
medians improved 88.902 → 26.034 ms / 138.818 → 34.751 ms. The reversed-order
repeat measured 88.761 → 26.637 ms / 139.192 → 35.625 ms. Retained neighbor counts
fell from 9,900/16,256 to 684/892 for these spaced fixtures. Dense large-radius
crowds can still retain every neighbor. Both before/after comparisons preserve
every checkpoint field except the intentionally filtered neighbor lists and
catalog/checksum identity fields, including the complete solver state. The new
implementation separately passes exact complete native/Wasm save continuation.
These are dev CPU measurements, not a guarantee of 60 FPS on a target device.

```sh
cargo run -p engine_physics --example navigation_crowd --locked -- --benchmark
```


## Shared hierarchy and retained spatial propagation — 2026-10-21

World matrix and inherited-activation reads now share transient per-world caches.
Committed hierarchy changes maintain parent/child indexes; component writes dirty
only their affected lane and subtree. Retained spatial samples consume new journal
records and refit changed BVH branches. Unchanged samples recompute no points;
structural membership changes rebuild topology while retaining unaffected points.

The release `hierarchy_spatial --bench` fixture runs five alternating paired trials
for each of two 512-entity workloads. Each trial has 40 boundaries, alternating
stationary frames with movement of one root. Depth 1 moves one entity; depth 16
moves one 16-entity tree. The following are medians of trial totals, in milliseconds:

| Depth | Full spatial sample | Retained refresh | Public-API traversal oracle | Cached hierarchy reads |
| --- | ---: | ---: | ---: | ---: |
| 1 | 16.640 | 0.305 | 10.471 | 6.208 |
| 16 | 29.894 | 0.927 | 114.127 | 6.516 |

Both spatial arms use the current shared hierarchy cache. Their measured refresh
cost fell about 98% and 97% respectively in these local workloads. The hierarchy
oracle preserves the old arithmetic but uses public typed/ID lookups in place of
private metadata access; its timings are a reference comparison, not an exact
old-binary speedup. The benchmark excludes stepping, validation, query evaluation,
rendering and initial cache admission. Builds had stopped; other machine load was
not controlled. These measurements do not establish whole-frame or GPU gains.

Deterministic work assertions passed independently of timing: unchanged boundaries
recomputed zero matrices or points; moving a root recomputed exactly 1 or 16,
without activation recomputation or spatial topology rebuild. Across 40 boundaries,
the depth-16 case refreshed 320 points, compared with 20,480 for full sampling.
Queries were compared exactly outside the timers. Separate conformance compares
bitwise matrices, complete native/Wasm state and four continuation ticks at each
of eight JSON save points, including activation, reparenting and UUID reuse.

Reproduce using the commands in [the core contract](../architecture/core-primitives.md), after
compilation finishes. [Recorded acceptance](../evidence/hierarchy-spatial-acceptance.json)
retains all ten timing trials, source/build hashes, limits and storage inventory.
No game or private compiler cache was created; the shared SDK target grew from
about 12.2 to 12.6 GiB and was retained for active engine development.

## Typed component selection — 2026-10-21

The release `query_bench` fixture compares four equivalent read-only selections:
the existing UUID-allocating `query<Velocity>()` path, the existing borrowed
`iter_pair<Velocity, Transform>()` with the sparse component first, a retained typed
query, and a world-cached typed query suitable for ordinary scheduled callbacks.
All compute identical results with required, optional and excluded components.

Five alternating-order trials each query 512 entities for 100 boundaries after
warming the query caches. Counts below are per complete 100-boundary trial:

| Path | Selection candidates | Allocation calls | Requested allocation bytes |
| --- | ---: | ---: | ---: |
| Existing UUID query | 51,200 | 6,900 | 528,000 |
| Existing borrowed iterator | 51,200 | 0 | 0 |
| Retained typed query | 4,800 | 0 | 0 |
| World-cached typed query | 4,800 | 0 | 0 |

The typed paths select 48 matching rows per boundary rather than scanning all 512
UUIDs, a 90.625% reduction in selection candidates. This is not a count of every
internal lookup: selected rows still require sorting and row access. Warm typed
reads retain scratch capacity and borrow UUID strings. Changed-only reads and
mutable queries retain their journal work and are not covered by these allocation
figures. Initial world construction, cache creation, stepping, validation, rendering
and teardown are excluded.

All counts and equality checks passed. This task's builds had stopped before
sampling, but another repository was compiling. Raw timings are retained as
uncontrolled observations, not accepted latency or whole-game/FPS improvements.
The allocator instrumentation also contributes to timed allocation paths.
[Acceptance evidence](../evidence/typed-queries-acceptance.json) includes every trial,
pre-implementation legacy baseline, source/binary hashes, exact native/Wasm save
continuation and storage inventory. Reproduce using [the core contract's commands](../architecture/core-primitives.md#typed-rows-and-checked-structural-commands).

## Native gameplay feedback — 2026-10-25

`engine feedback` removes Wasm compilation and packaging from the first headless
assertion after a gameplay Rust edit. On the existing 60-tick counter fixture,
three same-SDK changed-code samples measured a median **3.262 s**, compared with
**5.406 s** through ordinary paired `scenario` (39.7% lower observed wall time).
Each sample includes native compilation, assertions and JSON save continuation;
cold warmup is excluded. Host load varied, so this is a shared-host observation,
not an isolated speedup guarantee. It does not measure runtime frame rate.

The fast path retains current-source and compiled-identity checks, supervised
callbacks and original scene observations. It never selects a publication. See
[the contract and repeatable check](../guides/native-feedback.md) and
[recorded evidence](../evidence/native-feedback-acceptance.json) for failure controls,
matching native/Wasm acceptance and cleanup.

## Native feedback batches — 2026-10-25

`engine feedback --batch` amortizes one native build check and one supervised
worker across explicit named scenarios. On the existing 60-tick counter fixture,
three warm samples per route measured:

| Cases | Separate feedback commands (median) | One batch (median) | Observed speedup |
| --- | --- | --- | --- |
| 1 | 2.740 s | 2.568 s | 1.07× |
| 10 | 28.219 s | 4.634 s | 6.09× |
| 50 | 143.164 s | 11.583 s | 12.36× |

Route order alternated between samples on the same SDK and project-private cache.
Every timed call compiled zero artifacts; the initial cold native build took
474.7 seconds and is excluded. The repeated scenario isolates setup amortization;
it does not establish diverse-game coverage, isolated host performance or frame
rate. Every case retained exact state-hash equality and JSON save continuation.

The batch pins all sources before callbacks, creates fresh runtime state per case,
continues after assertion/returned runtime errors and rechecks the entire read set
before returning. One deadline covers the worker; cancellation, timeouts and
invalidation return no completed batch. Trusted Rust process-global state is
shared. Full native/Wasm acceptance remains separate.

See [the contract and repeatable comparison](../guides/native-feedback.md#check-a-batch-with-one-build)
and [recorded batch evidence](../evidence/native-feedback-batch-acceptance.json).


## Batch-local source preparation — 2026-10-25

Native feedback and declared test suites now share validated immutable scene or
world preparation for repeated mode/path pairs within one admission. Each case
still constructs a fresh runtime and retains its own inputs, seed, assertions
and checkpoint request. Admission and final checks reread every distinct original
observation; scene byte hashes avoid redundant parsing/registry validation, while
session checks retain full graph and asset validation. Nothing persists across
invocations.

Three warm samples on the same existing counter/stress fixture measured:

| Workload | Cases | Before median | After median |
| --- | --- | --- | --- |
| Repeated counter | 10 | 3.900 s | 2.837 s |
| Repeated counter | 50 | 10.325 s | 5.192 s |
| Alternating counter/stress | 10 | 5.728 s | 7.136 s |
| Alternating counter/stress | 50 | 19.918 s | 27.155 s |

The repeated 50-case batch used 49.7% less observed wall time. Its combined
admission/final-check median fell from 6.226 s to 0.736 s; preparation itself
measured 39.3 ms and the admission scene-byte recheck 0.28 ms. Build/executable
integrity checks remain in admission and final-check timings.

The mixed run establishes correctness, not an end-to-end speedup: the one-minute
host load rose from about 6 before to 38–93 during the 50-case after samples, with
an unrelated compute workload consuming most CPU capacity. Combined admission
and final checks fell from 6.679 s to 1.781 s, but execution slowed and total wall
time increased. All samples are retained; these sequential shared-host results
are not an isolated benchmark or a frame-rate claim. Cold compilation is excluded,
and every timed sample compiled zero artifacts.

Repeat with `scripts/check-native-feedback-batch.py --mode batch`; add
`--mixed-scene scenes/stress.scene.json` for the alternating workload. Each case
must match its own single-case state hash and pass JSON save continuation.
See [the source reuse contract](../guides/native-feedback.md) and
[recorded acceptance](../evidence/scene-preparation-acceptance.json) for source invalidation,
matching native/Wasm checks and storage cleanup.

## GPU-effect per-view culling — 2026-10-31

The existing native `runtime_rendering` fixture measures 32,768 particles across
eight owners at 320×240 on Apple M5 Pro/Metal in the native development profile.
Each case has five warmups and 21
samples of draw plus blocking RGBA readback. Baseline was measured before adding
culling; all benchmark pixel hashes match afterward.

| Visible owners | Workgroups before → after | Median ms before → final | p95 ms before → final |
| --- | --- | --- | --- |
| 8 / 8 | 512 → 512 | 3.150 → 2.451 | 4.340 → 4.495 |
| 1 / 8 | 512 → 64 | 2.430 → 2.973 | 4.573 → 3.638 |
| 0 / 8 | 512 → 0 | 2.501 → 2.161 | 4.884 → 4.516 |

The measured improvement is **87.5% fewer dispatched workgroups** with seven
owners offscreen and **100% fewer** with all offscreen. These counts are asserted
in the repeatable fixture. Uniform uploads and draws for those owners are skipped;
reserved buffers remain unchanged. Whole-owner bounds can conservatively retain
partially visible effects, and legacy bounds span the entire particle lifetime.

Wall-clock timings are mixed and vary across retained runs. The one-visible-owner
median increased despite reduced GPU work; these samples do not establish an FPS
or general frame-time improvement. Readback, submission and uncontrolled machine
load are included. The acceptance record retains the baseline, intermediate and
final measurements rather than selecting the fastest run.

All 51 preceding native/WebGPU fixture cases retain their pixels. Seven additional
cases cover secondary cameras, world-space birth frames after owner movement,
peak-size edge particles, offscreen weighted populations, camera re-entry and saved
continuation. The browser proof now uses live runtimes for GPU continuation:
static editor previews intentionally do not run particle systems. It asserts actual
particle-state advancement and exact initial/continued native/Wasm components.
See [verification](runtime-rendering-verification.md) and
[recorded acceptance](../evidence/gpu-visibility-acceptance.json).

## Crowd scoring and congestion — 2026-11-01

3D avoidance now prepares each eligible neighbor's relative origin, velocity and
capsule clearance once, instead of repeating that work for up to 17 candidates.
Candidate arrays are fixed; the bounded neighbor scratch allocation replaces the
old candidate allocation. UUID accumulation order, strict score ties, complete
observations and physical movement remain unchanged.

The [crowd measurements and commands](../reference/navigation-crowds.md) cover 32/64/128
opposing, crossing and physical-doorway actors; the paired isolated evaluator
benchmark improves, while busy-host complete-tick timings do not establish a
reliable overall speedup. All 36 workload runs preserve exact original final
checkpoint hashes and movement outcomes. Native/Wasm replay covers 360 boundaries,
cancellation, destruction and five cold JSON saves per case. Congestion remains
a movement-policy limitation; arrival counts are reported rather than hidden
behind passing replay checks.

## Release validation policy — 2026-11-09

Complete-world validation and restore validation were about 88% of the game slice's
dev-profile tick (desktop M4 Pro, `tests/advance.scenario.json`, p95 10.06-10.26 ms;
world validation 7.3-7.4 ms, restore validation 1.7 ms). Release builds now run the
[periodic validation policy](../architecture/validation-policy.md): Full at forced points and
component-local checks of each step's writes between them. Full itself is unchanged;
this is not the incremental validation of October (above), which tried to make Full
cheaper and regressed.

Method: `engine profile` on the slice scenario extended to 600 ticks (seed 17, 5 runs,
1 warm-up) on a `--profile release` game build, once on the base engine (Full), and
on the candidate under Full and under `"validation": {"periodic": 300}`; the report's
`validation_policy` object records the Full-step share, the reasons, the changed
values per step and the cost of world-swap steps. The measured table is
`docs/validation-policy-acceptance.json`. Under the policy the skipped phases record
0 ms and `component_validation` is a new phase; Full ticks keep today's cost.


## Dirty-row presentation — 2026-11-09

Presentation was about 3% of the slice's dev-profile tick before the release
validation policy and becomes a visible share after it: the full build decomposed
349 world matrices and rebuilt 349 rows per tick while about 40 joints and their
skinned mesh animate. `engine_core` now recomputes only dirty rows at each step
(CONT-5, [engine contracts](../architecture/engine-contracts.md#presentation)); clean rows are the
rows computed earlier, bit for bit. Nothing is cached across a validation result:
this caches presentation rows only, and debug builds still run the full build after
every step and compare.

Method: `engine profile` on the release-built slice, 600 ticks, seed 17. Desktop, in
three sessions on the same CONT-5 code: three rounds, each
`"validation": {"periodic": 300}` with `"presentation": "per_tick"` (the full
build), the same with the default `dirty_rows`, and
`dirty_rows` under Full; each row records the one-minute load average of a shared
machine. The before rows are the pre-tick-diet engine under Full and PX-18b under
the periodic policy, from PX-18b's own run. AVD: the `hk_pixel8` headless profile
(`device-profile.py --validation`, neutral input), one row under Full and one under
`periodic:300`, beside PX-18c's before and after rows, in four sessions on the same
CONT-5 code; each row records the one-minute load average and the lab threshold
verdict next to the functional pass. Emulator numbers are comparative, not device
acceptance. The report's `presentation` object records the mean dirty rows per step
and every full pass with its reason. The table's `identities` compare the state and
snapshot digests with the before rows, and `target_met` states which sides meet the
target. The measured table is `docs/evidence/presentation-on-demand-acceptance.json`, with
repo-relative sources under the CONT-5 evidence folder (target: tick p95 under 1 ms on
desktop release and on the AVD).

## Core, physics, features, navigation, render and Wasm hot-path passes — 2026-12-04

Two coordinated release-profile optimization rounds (`d96c1070`..`f0131000`) targeted
CPU time and heap allocations across `engine_model`, `engine_core`, `engine_features`,
`engine_physics`, `engine_physics2d`, `engine_render`, and `engine_web`:

- **Core kernel and validation (`d96c1070`, `c42688aa`)**: zero-DOM streaming
  `CanonicalEncoder` for `canonical_hash`; typed direct live validation for registered
  and built-in (`Transform`, `Shape`, `Body`, `BodyMassProperties`, `BodyMotionSettings`,
  `PhysicsMaterial`, `Sprite`) components; fine-grained built-in scene validator read
  contracts (`active_when_present`) and zero-`Scene` `validate_direct_live` fast path;
  cached `ArchetypeCodecCache` with single-pass dirty tracking and galloping cursor
  merge in `on_demand_presentation`; zero-alloc leaf `Hierarchy::invalidate`; zero-alloc
  `CountingWriter` byte checks, `is_canonical_uuid`, borrowed resource decoding, and
  `OnceLock` validation certificates on `messages::Delivery`.
- **2D/3D physics and 2D navigation (`d96c1070`, `826e98d7`, `c2ec4d5f`)**: exact
  `f32::to_bits` write guards in 2D `publish()` (restoring `DirtyRows` and `Periodic`
  validation skipping on static/sleeping 2D bodies); direct primitive shape matching and
  transient `#[serde(skip)]` `Arc::ptr_eq` shape proofs on live 2D/3D bodies; zero-clone
  `world.iter` reconciliation; conservative padded AABB/best-TOI ray culling; single-pass
  2D navigation follower collection, in-place validated state/motor updates, shared
  `ObservedPreparationMemo`, precomputed obstacle AABB arrays, and cached 2D grid hashes.
- **Features and UI (`ffe5ad6b`)**: bounded 4-entry `UiFont` decode cache,
  `measure_shaped_with_face` and linear cluster wrapping; boxed-key `SourceHashCache` for
  behaviors, particles, trails, and tilemaps; removal of per-transition `BehaviorState`
  clones; no-op `UiState` write skipping; O(J) `joints_by_rig` grouping; and removal of
  `Node::clone()` and UUID memo keys in `ui_layout`.
- **Render CPU prep and Wasm/JS (`d878767f`, `d93b3bc6`, `f0131000`)**: persistent
  soft-particle bindings, dirty-tracked shadow passes, and persistent local shadow
  uniform buffers; guarded `scene_bounds` and single-bone zero-alloc `skin::positions_bounds`;
  unified sprite deformation, `TilemapBasis`, emitter-cached billboard math, and
  eliminated whole-scene entity clones; `u32` asset ID interning (`AssetMap` / `Copy`
  `MaterialKey` / `MaterialTable` / pooled `ViewContainers` / `skin_pool` / `morph_pool`);
  streaming `f32`-as-`f64` JSON in `engine_web`, `has_missing_resources`, `is_player_paused`,
  and slim `player_host_state_json()` in `web/player.js`.

Method: sequential quiet-CPU `--release` runs on one Windows x86_64 host comparing
`7511dd0a` (before) against `f0131000` (after). Every benchmark preserved exact
state/checkpoint/oracle/pixel SHA-256 digests (0 mismatches across all checks). These
single-host Windows release numbers are comparative CPU/offscreen benchmarks, not mobile
or multi-machine device acceptance.

| Benchmark (release, Windows x86_64) | Metric | Before (`7511dd0a`) | After (`f0131000`) | Delta |
| --- | --- | ---: | ---: | ---: |
| `canonical_hash_bench` (`nested`) | median / alloc calls | `0.963 ms` / `6,338` | `0.336 ms` / `20` | `-65.1%` / `-99.7%` |
| `runtime_hotpaths_bench` (`1000`) | `complete_tick` / `checkpoint` | `7.357` / `15.278 ms` | `3.690` / `6.547 ms` | `-49.8%` / `-57.1%` |
| `runtime_hotpaths_bench` (`1000_hierarchy`) | `scene_projection` / `checkpoint` | `2.556` / `19.747 ms` | `0.937` / `8.984 ms` | `-63.3%` / `-54.5%` |
| `particles_bench` (8,192 particles, 120 ticks) | `update` median / p95 | `76.60` / `89.06 ms` | `45.37` / `61.52 ms` | `-40.8%` / `-30.9%` |
| `ui_text_tick_bench` (`text_319` / `fonts_319`) | median | `4.17` / `2.52 ms` | `1.84` / `1.19 ms` | `-55.9%` / `-52.8%` |
| `composition_scaling_bench` (64 actors) | all ticks / alloc calls / bytes | `724.1 ms` / `2.96M` / `330 MB` | `362.0 ms` / `1.05M` / `165 MB` | `-50.0%` / `-64.3%` / `-50.1%` |
| `composition_validation_bench` (64 actors) | `world_validation` / `restore_validation` | `3.588` / `1.249 ms` | `2.098` / `0.366 ms` | `-41.5%` / `-70.7%` |
| `body_scaling_bench` (`dynamic 512` / `fixed 2048`) | tick median | `10.574` / `44.364 ms` | `4.248` / `25.570 ms` | `-59.8%` / `-42.4%` |
| `render_hotpath_bench` (`culled_scene`) | submit / alloc calls / bytes | `1.249 ms` / `777` / `245 KB` | `0.462 ms` / `196` / `29 KB` | `-63.0%` / `-74.8%` / `-88.3%` |
| `render_hotpath_bench` (`animated_effects`) | submit / alloc calls / bytes | `1.484 ms` / `738` / `568 KB` | `0.498 ms` / `408` / `87 KB` | `-66.5%` / `-44.7%` / `-84.7%` |
| `render_hotpath_bench` (`animated_multiview`) | submit / alloc calls / bytes | `3.055 ms` / `1,514` / `1.22 MB` | `1.143 ms` / `684` / `189 KB` | `-62.6%` / `-54.8%` / `-84.5%` |

Real-browser ship exports built with `wasm-bindgen 0.2.129` passed
`scripts/check-ship-shell.mjs` and `scripts/check-ship-persistence.mjs` in Chromium 153
(WebGL2) with zero browser or network errors, plus a live `WasmFramePacer` Active (60 Hz)
→ Idle (30 Hz) → pointer-wake (60 Hz) check.

## Authored scene revision and serialization

Run the release allocation probe on authored scenes from the repository root:

```sh
cargo run --release --locked -p engine_model --example scene_revision_allocations -- \
  examples/workshop-game/scenes/main.scene.json examples/action-game/scenes/main.scene.json
```

The probe reports scene revision time, allocation calls and requested bytes, and
the SHA-256 of the pretty-printed scene. On macOS arm64 against `f6b9e57c`,
normalizing the JSON tree in place reduced Workshop revision allocations from
1,124,240 to 388,736 bytes and Action Game's main scene from 48,346,676 to
18,613,932 bytes. Both the scene revisions and the pretty-printed bytes matched
for all 30 checked-in example scenes.

## Authored animation validation allocations

The component validator decodes each authored animation clip once per scene
validation. The target-component check borrows that decoded clip through
`ValidationContext`. A malformed clip produces its component diagnostic. A
decodable clip with a semantic error still receives target checks in their
original order.

Run `cargo run --locked -j2 -p engine_features --example animation_validation_allocations -- --check`
in the shared SDK target. The example counts allocation calls and requested
bytes inside `Scene::validate_with_registry`. It tests sparse and dense clips,
invalid inputs, a scene without a clip, and the two animated entities from
Workshop. The growth check allows one value vector per added key plus a small
fixed allowance for container growth.

| Authoring workload | Allocation calls before → after | Requested bytes before → after |
| --- | ---: | ---: |
| Workshop gate and beacon, focused animation | 130 → 59 | 12,553 → 3,062 |
| Workshop gate and beacon, full features | 141 → 70 | 14,153 → 4,662 |
| 2,048-key translation track, focused animation | 12,314 → 2,065 | 1,757,549 → 91,770 |
| 2,048-key translation track, full features | 12,323 → 2,074 | 1,759,017 → 93,238 |

These native dev measurements cover authoring validation. All 20 cases kept
identical diagnostics, including their order. Both unanimated controls kept
their original allocation counts and bytes.

## Round 3, Round 4 & Wave 5 runtime, live-borrowing validation, Wasm size and agent-loop passes — 2026-12-05

Following the merge of PRs `#121`–`#147`, three additional optimization waves (`09c0b7f3`..`63a36fce`)
eliminated remaining validation, physics, particle, UI, render, Wasm bundle size, and agent-loop bottlenecks:

- **Live-borrowing scene validation & core staging (`a97c00c7`, `d463e43d`, `2cfd8fb2`, `07e154c6`, `ab63c1c9`, `a7615e15`)**:
  fine-grained `declare_builtin_scene_validator_reads_with_blockers` across all 42 feature, 11 3D physics,
  6 2D physics, and 7 UI scene validators (eliminating the global HUD `&all_reads` cliff); `ValidationContext::runtime_component::<T>`
  with cursor-hinted O(1) `get_hinted` allowing `engine.particles.scene@1`, `engine.sprite_animation.scene@1`,
  `engine.animation_observations.scene@1`, `engine.physics2d.scene@1`, `engine.physics2d.navigation@1`,
  `engine.physics.scene@1`, `engine.physics.geometry@1`, and `engine.ui_layout.scene@1` to borrow withheld live
  components with zero JSON round-trips and zero diagnostic caveats; live asset-ref validation on `Sprite`;
  `Entity`-keyed `Hierarchy` caches; single-pass `Engine::checkpoint()` (`validate_and_scene()`); direct live ECS
  cloning in `edited_candidate_with_resources` and `prepare_entity_batch`; single-pass `CheckedComponentEncoder`
  implementations for hot 2D physics and feature components; and `EntityView::generation()` fast-pathing `0`
  when `EntityLifecycle::generations` is empty.
- **Particles, sprite animation & 2D/3D physics (`d463e43d`, `2cfd8fb2`, `ad03ebe1`, `a7615e15`)**: cached
  `birth_frame` `Mat4`, `ParticleSpace::World` identity-multiply bypass, fused billboard kinematics, hoisted
  collision/sub-emitter update loops; pure 1-entry `SpriteAnimation` source-hash memo, stack-struct `frame_events`,
  and in-place `get_mut` sprite playback updates; lazy `pairs_match` reverse map + `EntityView` in 2D physics/nav2d;
  3D `ShapeProof` caching `expected_mass_properties` + `collider_shape` + `scale_bits`, lazy borrowed `reverse` map
  in `step()`, O(1) optional-reconciler short-circuits, and single-lookup `EntityView`.
- **Render, Wasm bundle size & browser steady-state (`df4ed575`, `e9fff480`, `ab63c1c9`)**: `[profile.wasm-release]`
  (`opt-level = "s"`, `lto = true`, `codegen-units = 1`, `strip = "symbols"`, `panic = "abort"`),
  `wasm-bindgen --remove-name-section`, and `parse_static_json` replacing the 14 largest `serde_json::json!`
  schema/capability blocks (WebGPU + WebGL2 `engine_web_bg.wasm`: `48,719,244 B` / `46.46 MiB` → `28,999,121 B` /
  `27.66 MiB`, `-40.5%`, verified live in Chromium 153 WebGL2 with `check-ship-shell.mjs` and
  `check-ship-persistence.mjs`, 0-byte catalog and `capabilities_json()` diffs); zero-alloc
  `material_program::parameter_values()` and `resolve_parameters_validated()`, pooled `ViewContainers`, `AssetMap`
  slot free-list, `skin_pool`/`morph_pool` trim, zero-clone `PresentationHistory::entities_cow`, steady-state
  `GameHostUi` layout memoization, zero-reflow 0-viewport UI checks, sparse `observe_device`, interpolated-frame
  `snapshot` reuse, and epoch-gated mesh streaming checks.
- **Agent-loop ergonomics & latency (`09c0b7f3`, `7e896314`, `8430c594`, `86719398`, `e8a0ae81`, `5aa4aab9`, `c0dc0f2e`, `3f0828cf`)**:
  `mcp --compact-schemas` (`262,903 B` → `29,325 B`, `-88.8%`) + `OnceLock` schema cache; supervised warm
  `OperationSession` + persistent single/batch `feedback::session::Session` worker with `observe_current_native_build`
  (eliminating per-call cold spawns, redundant `cargo metadata --locked`, and ~96 MB `web/` re-hashing on native
  read-only calls); verified historical-publication lookup in `.engine/builds/*/`; `OnceLock` catalog/revision/discovery
  caches; single-parse `load_scene_model`; zero-build `engine project --summary`; preflight `apply --dry-run`;
  `--request -` / `--request-json`, `--compact`, `discover get_many` + near-match `suggestions`, `inspect --summary`,
  scoped `ui_layout` (`entity_ids` / `diagnostics_only`), `doctor --scene --compact`, failure-first `failure_summary`
  + `compact_passing`, and Windows UTF-8 / process-tree verification parity.

Method: sequential quiet-CPU `--release` runs on one Windows x86_64 host comparing original baseline
`7511dd0a` against Round 2 (`f0131000`) and Round 3–Wave 5 (`454bd6ea`/`63a36fce`). Every benchmark
preserved exact state/checkpoint/oracle/pixel SHA-256 digests (0 mismatches across all checks).

| Benchmark (release, Windows x86_64) | Metric | Baseline (`7511dd0a`) | Round 2 (`f0131000`) | Final (`454bd6ea`/`63a36fce`) | Total Delta |
| --- | --- | ---: | ---: | ---: | ---: |
| `canonical_hash_bench` (`nested`) | median / alloc calls | `0.963 ms` / `6,338` | `0.336 ms` / `20` | `0.334 ms` / `20` | `-65.3%` / `-99.7%` |
| `runtime_hotpaths_bench` (`1000`) | `complete_tick` / `checkpoint` | `7.357` / `15.278 ms` | `3.690` / `6.547 ms` | `0.529` / `3.734 ms` | `-92.8%` / `-75.6%` |
| `runtime_hotpaths_bench` (`1000_hierarchy`) | `complete_tick` / `edited_candidate` | `9.598` / `92.338 ms` | `6.542` / `53.088 ms` | `0.912` / `16.127 ms` | `-90.5%` / `-82.5%` |
| `particles_bench` (8,192 particles, 120 ticks) | `update` median / p95 | `76.595` / `89.057 ms` | `45.368` / `61.523 ms` | `1.172` / `1.704 ms` | `-98.5%` / `-98.1%` |
| `ui_text_tick_bench` (`text_319` / `fonts_319`) | median | `4.17` / `2.52 ms` | `1.84` / `1.19 ms` | `1.40` / `0.96 ms` | `-66.4%` / `-61.9%` |
| `composition_scaling_bench` (64 actors) | all ticks / alloc calls / bytes | `724.1 ms` / `2.96M` / `330 MB` | `362.0 ms` / `1.05M` / `165 MB` | `196.2 ms` / `340K` / `82.5 MB` | `-72.9%` / `-88.5%` / `-75.0%` |
| `composition_validation_bench` (64 actors) | `world_validation` / alloc calls | `3.588 ms` / `12,609` | `2.098 ms` / `11,828` | `0.570 ms` / `981` | `-84.1%` / `-92.2%` |
| `composition_validation_bench` (64 actors) | `restore_validation` / alloc calls | `1.249 ms` / `10,054` | `0.366 ms` / `1,835` | `0.265 ms` / `1,478` | `-78.8%` / `-85.3%` |
| `body_scaling_bench` (`dynamic 512` / `fixed 2048`) | tick median | `10.574` / `44.364 ms` | `4.248` / `25.570 ms` | `1.377` / `6.292 ms` | `-87.0%` / `-85.8%` |
| `body_scaling_bench` (`dynamic 2048`) | tick median / p95 | `44.777` / `52.599 ms` | `28.520` / `32.4 ms` | `9.409` / `13.913 ms` | `-79.0%` / `-73.5%` |
| `render_hotpath_bench` (`animated_effects`) | submit / alloc calls / bytes | `1.484 ms` / `738` / `568 KB` | `0.498 ms` / `408` / `87 KB` | `0.534 ms` / `344` / `86 KB` | `-64.0%` / `-53.4%` / `-84.8%` |
| `render_hotpath_bench` (`animated_multiview`) | submit / alloc calls / bytes | `3.055 ms` / `1,514` / `1.22 MB` | `1.143 ms` / `684` / `189 KB` | `1.190 ms` / `620` / `189 KB` | `-61.0%` / `-59.0%` / `-84.6%` |
| `engine_web_bg.wasm` (`wasm-release`, WebGPU+WebGL2) | uncompressed bytes | `48,719,244 B` (`46.46 MiB`) | `48,719,244 B` (`46.46 MiB`) | `28,999,121 B` (`27.66 MiB`) | `-40.5%` (`-19.72 MB`) |

### Editing and restoring a running world

Run the allocation check on the existing controls scene with:

```sh
cargo run --release --locked -p engine_features --example engine_candidate_allocations
```

The fixture measures constructing an edited candidate with an empty edit and
constructing a restored candidate from a prepared checkpoint. It checks that
both preserve the source checkpoint and produce the same state after four more
ticks. The engine shares the immutable application catalog across candidates.
Callers of `Engine::catalog()` still receive an independent JSON value.

In a release comparison on macOS against `f6b9e57c`, editing fell from
20,519 to 6,686 allocation calls and restoration from 17,222 to 3,389.
Each operation requested 1,508,509 fewer bytes. These counts cover candidate
construction on this fixture. Use `runtime_hotpaths_bench` for wall-clock
measurements across entity counts and hierarchy depths.

## Release performance smoke gate

To catch 2×–5×+ CPU or numeric regressions (or accidental breakage of
modifier gating / state-hash parity) without running a multi-hour full-game
comparison, run the zero-dependency cross-platform smoke gate
[check-perf-smoke.py](../../scripts/verify/check-perf-smoke.py) in `[profile.release]`:

```sh
python3 scripts/check-perf-smoke.py
python3 scripts/check-perf-smoke.py --json --check-wasm-size
python3 scripts/check-perf-smoke.py --self-test
```

The script inherits `CARGO_TARGET_DIR` and `RUSTFLAGS` from the caller's
environment, runs three fast release microbenchmarks with `--locked -j2`
(`horde_bench --mode entities --counts 500,4000`, `runtime_hotpaths_bench`, and
`bignum_bench`), and exits non-zero if any timing ceiling or deterministic
structural invariant fails.

### Smoke-gate flags

- `--json`: emit a machine-readable JSON report on stdout (`passed`, `checks`,
  `invariants`, `timings_s`, and optional `wasm_size`).
- `--check-wasm-size`: inspect `target/wasm32-unknown-unknown/wasm-release/engine_web.wasm`
  (respecting `CARGO_TARGET_DIR` or `--wasm-path <PATH>`) for raw and `gzip -9`
  byte sizes against `--wasm-max-raw-bytes` (default `35 MiB`) and
  `--wasm-max-gzip-bytes` (default `10 MiB`). Skips cleanly if the `.wasm`
  artifact has not been built unless `--require-wasm` is passed.
- `--jobs <N>`: Cargo `-j` parallelism (default `2`).
- `--budget-scale <FLOAT>`: uniform multiplier on all timing ceilings for slower
  CI runners (default `1.0`); deterministic structural checks are never relaxed.
- `--self-test`: verify JSON parsing, budget evaluation, and Wasm size checks
  locally without invoking Cargo.

### Default smoke-gate budgets

Timing ceilings are calibrated roughly `2×–8×` above quiet-CPU Wave 8 release
medians so busy hosts do not flake while major regressions fail loudly. For
tighter quiet-host targets on `BigNum`, see [Big numbers](../reference/big-numbers.md).

| Check | Default ceiling | Type |
| --- | ---: | --- |
| `horde.500.full.tick_ms` | `1.00 ms` | Median tick time |
| `horde.500.periodic_300.tick_ms` | `0.60 ms` | Median tick time |
| `horde.4000.full.tick_ms` | `6.00 ms` | Median tick time |
| `horde.4000.periodic_300.tick_ms` | `3.00 ms` | Median tick time |
| `horde.4000.periodic_300.presentation_ms` | `1.50 ms` | Median presentation phase |
| `runtime.1000.complete_tick_ms` | `0.50 ms` | Median tick time (1,000 flat) |
| `runtime.1000.world_validation_ms` | `0.25 ms` | Median world validation (1,000 flat) |
| `runtime.1000_hierarchy.complete_tick_ms` | `2.50 ms` | Median tick time (1,000 16-deep) |
| `bignum.checked_add_ns` | `60.0 ns` | Median ns/op |
| `bignum.checked_mul_ns` | `60.0 ns` | Median ns/op |
| `bignum.checked_div_ns` | `150.0 ns` | Median ns/op |
| `bignum.checked_powi_ns` | `250.0 ns` | Median ns/op (`n = 37`) |
| `bignum.pow_f64_ns` | `450.0 ns` | Median ns/op (quiet target `<= 300 ns`) |
| `horde.hashes_matched` & `horde.*.*.structural` | exact | `matches_full_state == true`, `modifiers_run == 0`, `full_rebuilt == 0` |
| `wasm_size` (`--check-wasm-size`) | `35.0 MiB` raw / `10.0 MiB` `gzip -9` | Optional artifact size ceiling |

## Horde-scale moving sprite entities

To measure CPU tick cost above the 64-actor composition fixture and 1,000-entity
microbenchmarks, run the deterministic horde-scale benchmark in release mode:

```sh
cargo run --release -p engine_features --example horde_bench --locked -j2 -- --mode both --table
```

Omit `--table` for JSON output, or customize `--mode entities|batches|both`,
`--counts 500,2000,4000`, `--batch-counts 500,2000,4000,16000,65000`,
`--warmup 60`, and `--ticks 300`.

### Workload and protocol

- **Entity mode (`--mode entities`)**: `N = 500`, `2,000`, and `4,000` flat
  entities (within `MAX_ENTITIES = 4096`), each carrying `engine.transform3d@1`
  and `engine.sprite@1`, with the full `FeaturesPlugin` registered. One
  deterministic system (`bench.horde_move`) updates every entity's
  `Transform.translation` on every tick. Compares `ValidationPolicy::Full` vs
  `ValidationPolicy::Periodic { every: 300 }` with `PresentationMode::DirtyRows`
  (60 warmup + 300 measured ticks via `Engine::step_profiled`), verifying
  identical `final_state_hash` and reporting `PresentationReceipt` counters
  (`transform_patched_last_step`, `full_rebuilt_last_step`,
  `modifiers_run_last_step`).
- **Batch mode (`--mode batches`)**: `N = 500`, `2,000`, `4,000`, `16,000`, and
  `65,000` moving `SpriteInstance2d` entries inside `engine.sprite_batches@1`
  (`EngineBuilder::enable_sprite_batches()`), updated every tick by
  `bench.horde_move_batches` under `ValidationPolicy::Periodic { every: 300 }`,
  plus per-tick 2-tick interpolation timing via
  `interpolate_sprite_batches_validated_into(&prev, &curr, 0.5, &mut out)`.
- **Spatial mode (`--spatial`)**: rebuilds `SpatialHash2d` over `16,000` moving
  targets each tick and runs 64× `query_radius`, 64× swept `query_segment`, and
  64× `raycast_nearest` queries per tick.
- **Scope**: native CPU simulation, validation, presentation maintenance, and
  2-tick batch interpolation only; excludes GPU submission, windowing, and
  browser frame timing.

### Wave 9 Wasm bundle reduction (`opt-level = "z"` + symmetric `physics3d` feature, 2026-12-15)

Switching `[profile.wasm-release]` from `opt-level = "s"` to `opt-level = "z"`,
updating `scripts/build-web.sh` to invoke `wasm-opt -Oz`, adding a symmetric
optional `physics3d` Cargo feature across `engine_runtime` / `engine_web` (and
downstream hosts), and de-monomorphizing 480+ generic asset/render error
builders reduced `engine_web.wasm` (`wasm32-unknown-unknown`,
`--profile wasm-release`) as follows:

| `engine_web` feature set | Raw `.wasm` | Delta vs Wave 8 | `gzip -9` | Delta vs Wave 8 |
| --- | ---: | ---: | ---: | ---: |
| Wave 8 baseline (`opt-level = "s"`, default) | `30,917,812 B` (`29.49 MiB`) | — | `8,478,396 B` (`8.09 MiB`) | — |
| Default (`opt-level = "z"`, `physics3d,physics2d,webgpu,bundled-arena`) | `26,973,673 B` (`25.72 MiB`) | `-3.76 MiB` (`-12.8%`) | `7,585,858 B` (`7.23 MiB`) | `-872 KiB` (`-10.5%`) |
| 2D-only ship (`--no-default-features --features physics2d,webgpu`) | `22,490,773 B` (`21.45 MiB`) | `-8.04 MiB` (`-27.3%`) | `6,383,249 B` (`6.09 MiB`) | `-2.00 MiB` (`-24.7%`) |
| 3D-only ship (`--no-default-features --features physics3d,webgpu`) | `23,496,067 B` (`22.41 MiB`) | `-7.08 MiB` (`-24.0%`) | `6,621,772 B` (`6.32 MiB`) | `-1.77 MiB` (`-21.9%`) |

### Wave 10 deep 2D Wasm feature gates (`compressed-audio`, `shader-compiler`, `gltf-3d`, `text-shaping`, 2026-12-15)

Gating `compressed-audio` (`symphonia`/`opus-rs`/`claxon`), `shader-compiler`
(`naga`), and `gltf-3d` (`gltf`) in `engine_assets` / `engine_render` and
`text-shaping` (`rustybuzz`/`unicode-bidi`/`unicode-script`) in
`engine_features` (all default-on for full compatibility) removes all 10 heavy
optional crates (`0` hits in `cargo tree`) from lean 2D WebGPU builds
(`scripts/build-web.sh --2d` / `--2d-webgpu`):

| `engine_web` feature set (`--profile wasm-release`, pre-`wasm-opt`) | Raw `.wasm` | Delta vs Wave 8 | `gzip -9` | Delta vs Wave 8 |
| --- | ---: | ---: | ---: | ---: |
| Wave 8 baseline (`opt-level = "s"`, default) | `30,917,812 B` (`29.49 MiB`) | — | `8,478,396 B` (`8.09 MiB`) | — |
| Default (`opt-level = "z"`, all features) | `26,976,876 B` (`25.73 MiB`) | `-3.76 MiB` (`-12.7%`) | `7,585,642 B` (`7.23 MiB`) | `-872 KiB` (`-10.5%`) |
| Lean 2D WebGPU+WebGL (`--no-default-features --features physics2d,webgpu,webgl`) | `21,793,566 B` (`20.78 MiB`) | `-8.70 MiB` (`-29.5%`) | `6,118,916 B` (`5.84 MiB`) | `-2.25 MiB` (`-27.8%`) |
| Ultra-lean 2D WebGPU (`--no-default-features --features physics2d,webgpu`) | `19,478,746 B` (`18.58 MiB`) | `-10.91 MiB` (`-37.0%`) | `5,409,738 B` (`5.16 MiB`) | `-2.93 MiB` (`-36.2%`) |

### Cumulative Wave 1–8 release benchmark sweep and Wasm baseline (`b6b477b3` + Wave 8 physics2d/numeric, 2026-12-15)

Host: Windows x86_64 (AMD Ryzen 7 5700G, 8 cores / 16 threads), `[profile.release]`
(`opt-level = 3`, `lto = "thin"`, `codegen-units = 16`, `strip = "debuginfo"`),
quiet CPU. Commit baseline: `b6b477b3` (Waves 1–7 merged to `main`) plus the
Wave 8 `engine_physics2d` (`navigation2d_validation`, `navigation2d_dynamic`,
`navigation2d_budgeted`, `navigation2d_shared`) and `engine_numeric` (`arith`,
`convert`, `text`, `display`, `transcend`) optimizations. Scope: native CPU
simulation, validation, math, discovery, and offscreen draw submission only;
excludes display vsync, GPU frame completion, and browser FPS claims.

Cumulative Waves 1–8 optimization summary:

- **Waves 1–4**: root-entity presentation fast-path & direct flat `TransformPatch`
  streaming, boxed rare `RenderEntity` fields (`2,928 B → 552 B`), inline
  `FastLiveKind` built-in validators, 4 KiB buffered `CanonicalEncoder` with
  direct lexical built-in hash writers, and cached `Scene::validate_registry_values`.
- **Waves 5–6**: in-place live entity lifecycle (`spawn`, `spawn_batch`, `set_parent`,
  entity pool acquire/return, leaf `despawn`), 3D/2D spatial query AABB culling
  with progressive TOI tightening, 3D/2D physics/ragdoll/character/nav caches &
  bit-exact pose skips, `engine_features` IK/rig/blend/UI/terrain/audio passes,
  `engine_render` culling/trails/particles/sprites/outline passes, `engine_runtime`
  `PresentationHistory`/`SortedPoses` & session layer caches, and `engine_cli`
  `RawValue` IPC + cached schemas.
- **Wave 7**: `engine_core` jobs/presentation/atomic commands/progress/modifiers/spatial
  volumes/swept triggers/kinematic commands; `engine_features` particles,
  sprite/behavior animation, UI widgets/collections/text, camera composition,
  prefab hashing/resolution, transform constraints, and dense navigation Dijkstra;
  `engine_render` + `engine_desktop` typed renderer-host handoffs, zero-`Scene`
  60 Hz native resource ownership, silent audio fast-exits, and bounded streaming
  storage/lab I/O; `engine_cli` `OnceLock` MCP `RawValue` caches, streaming
  stdio/export, single-run scenario feedback, and zero-alloc profiler.
- **Wave 8 (`engine_physics2d`, `engine_numeric`)**:
  - `engine_physics2d`: O(1) `ValidationContext::has_component` early-exits for
    navigation agents and dynamic obstacles, zero-alloc `ValidatedGridMapBounds`
    (no `costs: Vec<u16>` allocation during JSON scene validation), live
    `runtime_component::<GridMap>` borrowing, single-slot `last_grid` cache,
    O(1) `has_component_type` restoration fast-exits, `iter_views_with` in
    `navigation2d_validation::restored`, and skipping steady-state SHA-256
    certificate map rebuilds in `navigation2d_shared::restored`.
  - `engine_numeric`: precomputed 64-bit reciprocal `DIV_POW10` table eliminating
    hardware division from `round_pack`/`checked_add`/`checked_mul`, direct `u64`
    `d == 0` add and `checked_div` final rounding, trailing-zero `checked_powi`
    skipping the initial `ONE * base` multiply, stack-buffered zero-alloc
    `BigNum::from_f64` (removing per-call `format!("{v:e}")` heap allocation),
    and 40-byte stack canonical/display formatting (`Serialize`, `Deserialize`,
    `Display`, `Debug`, `to_f64`, `to_canonical`, `display`).

#### Release `bignum_bench` (`engine_numeric`, before vs after Wave 8)

Run `cargo run --release -p engine_numeric --example bignum_bench --locked -j2`.
Median of 5 trials (1,000 passes × 1,000 pairs per trial), verified bit-exact
against `every_oracle_vector_matches` and all property tests:

| Operation | Target (`docs/reference/big-numbers.md`) | Before Wave 8 (ns) | After Wave 8 (ns) | Speedup |
| --- | ---: | ---: | ---: | ---: |
| `checked_add` | `<= 60` | `21.3` | `14.5` | `1.47×` (`-31.9%`) |
| `checked_mul` | `<= 60` | `22.1` | `7.8` | `2.83×` (`-64.7%`) |
| `checked_div` | `<= 150` | `27.0` | `17.5` | `1.54×` (`-35.2%`) |
| `checked_powi` (`n = 37`) | `<= 300` | `196.1` | `48.2` | `4.07×` (`-75.4%`) |
| `pow_f64` | `<= 300` | `411.7` | `227.3` | `1.81×` (`-44.8%`) |

#### Release `navigation2d::validation::scene_validation_benchmark` (`engine_physics2d`)

Run `cargo test --release -p engine_physics2d --lib --locked -j2 -- navigation2d::validation::scene_validation_tests::scene_validation_benchmark --ignored --nocapture --test-threads=1`.
Seven alternating pairs of 100 calls per arm after 1 warmup pair, sharing one
`8×66` grid; `complete_diagnostics_equal = true` for every sample:

| Followers | Reference median (ms/call) | Candidate median (ms/call) | Speedup |
| ---: | ---: | ---: | ---: |
| 8 | `0.0571` | `0.0033` | `17.2×` |
| 32 | `0.1727` | `0.0064` | `27.1×` |
| 64 | `0.3968` | `0.0184` | `21.6×` |

#### Release `horde_bench --mode both` (`engine_features`, 60 warmup + 300 measured ticks)

Run `cargo run --release -p engine_features --example horde_bench --locked -j2 -- --mode both --table`.
`all_hashes_matched = true` across every count and policy:

| Entities | Validation | Dec 7 `b8310c68` median (ms) | Wave 8 median (ms) | Wave 8 p95 / max (ms) | World val median / max (ms) | Presentation median (ms) | Delta vs Dec 7 |
| ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 500 | `full` | `2.942` | `0.150` | `0.274` / `1.172` | `0.067` / `0.391` | `0.027` | `-94.9%` (`19.6×`) |
| 500 | `periodic_300` | `2.185` | `0.082` | `0.125` / `0.735` | `0.011` / `0.224` | `0.020` | `-96.2%` (`26.6×`, `12,195 Hz`) |
| 2,000 | `full` | `16.147` | `0.620` | `1.319` / `2.375` | `0.272` / `1.293` | `0.137` | `-96.2%` (`26.0×`) |
| 2,000 | `periodic_300` | `13.371` | `0.345` | `0.812` / `1.662` | `0.045` / `0.606` | `0.101` | `-97.4%` (`38.8×`) |
| 4,000 | `full` | `37.073` | `1.631` | `2.866` / `3.845` | `0.804` / `2.297` | `0.345` | `-95.6%` (`22.7×`) |
| 4,000 | `periodic_300` | `29.670` | `0.687` | `1.439` / `2.859` | `0.087` / `1.444` | `0.204` | `-97.7%` (`43.2×`, `1,456 Hz`) |

Game-owned sprite batches (`engine.sprite_batches@1`, `Periodic { every: 300 }`):

| Batch Sprites | Tick median / p95 / max (ms) | Systems median (ms) | Validation median / max (ms) | Presentation median (ms) | `Interp(0.5)` median / p95 (ms) |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 500 | `0.021` / `0.030` / `0.951` | `0.011` | `0.005` / `0.062` | `0.000` | `0.002` / `0.004` |
| 2,000 | `0.037` / `0.051` / `0.130` | `0.015` | `0.016` / `0.069` | `0.000` | `0.009` / `0.017` |
| 4,000 | `0.065` / `0.117` / `0.315` | `0.025` | `0.035` / `0.266` | `0.000` | `0.025` / `0.044` |
| 16,000 | `0.190` / `0.363` / `0.824` | `0.056` | `0.122` / `0.681` | `0.001` | `0.099` / `0.225` |
| 65,000 | `0.891` / `1.532` / `1.977` | `0.317` | `0.516` / `1.213` | `0.004` | `0.867` / `1.401` |

At `N = 65,000` batch sprites, a full simulate (`0.891 ms`) + 2-tick interpolate
(`0.867 ms`) completes in **`1.76 ms` total CPU per frame** (down from `2.89 ms`
on Dec 13, `-39.1%`).

#### Release `runtime_hotpaths_bench` (`engine_features`, `FeaturesPlugin`)

Run `cargo run --release -p engine_features --example runtime_hotpaths_bench --locked -j2 -- --output <dir>`:

| Fixture | `complete_tick` med / p95 (ms) | `world_validation` med (ms) | `presentation` med (ms) | `scene_projection` med (ms) | `checkpoint` med (ms) | `edited_candidate` med (ms) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `1` | `0.0241` / `0.0511` | `0.0111` | `0.0006` | `0.0020` | `0.0289` | `0.1565` |
| `100` | `0.0309` / `0.0885` | `0.0114` | `0.0429` | `0.0677` | `0.1561` | `0.4044` |
| `1000` (flat) | `0.0983` / `0.1891` | `0.0316` | `0.4402` | `1.3412` | `1.9747` | `7.8073` |
| `1000_hierarchy` (16-deep) | `0.5539` / `1.1939` | `0.4096` | `0.4601` | `1.6715` | `2.8511` | `11.4344` |

#### Release `render_hotpath_bench` (`engine_render --features native`)

Run `cargo run --release -p engine_render --features native --example render_hotpath_bench --locked -j2 -- <report.json>`.
96×96 offscreen CPU submission only (readback excluded from timing; Rust
allocations are benchmark-thread-only):

| Case | Entities / Views / Particles | Submit med / p95 (ms) | Rust allocs / bytes (med) | Material bind reuses / creations | Copied view entities |
| --- | --- | ---: | ---: | ---: | ---: |
| `culled_scene` | `512 / 1 / 0` | `0.648` / `1.266` | `139` / `23,143` | `0` / `0` | `0` |
| `static_effects` | `32 / 1 / 1,024` | `0.755` / `1.099` | `165` / `57,009` | `0` / `0` | `0` |
| `animated_effects` | `32 / 1 / 1,024` | `0.854` / `1.222` | `301` / `82,537` | `764` / `0` | `0` |
| `animated_multiview` | `32 / 3 / 1,024` | `1.875` / `2.590` | `508` / `177,235` | `764` / `0` | `0` |

#### Release `discovery_bench` (`engine_cli`, 5 warmups + 30 measured calls)

Run `cargo run --release -p engine_cli --example discovery_bench --locked -j2 -- --output <dir>`:

| Workload | Min (ms) | Median `p50` (ms) | `p95` (ms) |
| --- | ---: | ---: | ---: |
| `list-page-100` | `0.179` | `0.241` | `0.573` |
| `sprite-search` | `0.094` | `0.162` | `0.247` |
| `sprite-size-field` | `0.028` | `0.045` | `0.398` |

#### `[profile.wasm-release]` `engine_web` Wasm bundle size baseline

Built with `RUSTFLAGS="" cargo build --profile wasm-release --target wasm32-unknown-unknown -p engine_web --locked -j2`
(raw rustc output before `wasm-opt` / `wasm-bindgen` post-processing):

| Artifact | Raw size | `gzip -9` size |
| --- | ---: | ---: |
| `target/wasm32-unknown-unknown/wasm-release/engine_web.wasm` | `30,917,812 B` (`29.49 MiB`) | `8,478,396 B` (`8.09 MiB`) |

### Measured results after Wave 5 & Wave 6 physics, lifecycle, and runtime optimizations (`5bd1f9c8` + Wave 6 physics, 2026-12-14)

Host: Windows x86_64 (AMD Ryzen 7 5700G, 8 cores / 16 threads), `[profile.release]`
(`opt-level = 3`, `lto = "thin"`, `codegen-units = 16`, `strip = "debuginfo"`),
quiet CPU. Scope: native CPU simulation, query, and lifecycle execution only;
excludes GPU submission, windowing, and browser frame timing. Because the earlier
October 20 `lifecycle_scaling_bench` and `query_scaling_bench` snapshots in this
document were recorded in the dev profile, the tables below establish the
`[profile.release]` baseline after Wave 5 (`5bd1f9c8`) and Wave 6 physics
optimizations rather than comparing dev against release.

Summary of Wave 5 (`5bd1f9c8`) and Wave 6 physics optimizations:

- **Lifecycle & world operations (Wave 5)**: live `spawn`, `spawn_batch`,
  `set_parent`, and `acquire_entity_pool` paths bypass full `Scene`
  re-materialization; `return_entity_pool` and leaf `despawn()` update indices
  in place.
- **3D & 2D spatial queries (Wave 5)**: `shape_cast`, `overlap`, and
  `ray_intersects` add per-collider AABB culling, progressive TOI tightening on
  hits, and early-break termination in both `engine_physics` and
  `engine_physics2d`.
- **3D & 2D physics simulation, ragdoll, character, and nav (Wave 5 & Wave 6)**:
  - `engine_physics`: O(1) `has_component_type` early exits across ragdoll
    (`controls`, `drive`), `ragdoll_balance` (`initialize`, `apply`,
    `validate_restored`), `ragdoll_recovery`, and `navigation_runtime`
    (`initialize`, `reconcile_layers`, `complete`, `validate_restored`); O(1)
    `collider_entity()` index lookups replacing linear `links` scans in
    `character.rs` plus bit-exact `CharacterMotor` in-place updates; deferred
    `NavigationRouteRequest` construction and avoidance-guarded neighbor maps;
    stack/borrowed bone pose and ragdoll projection updates eliminating per-tick
    `String`/`BTreeMap` churn.
  - `engine_physics2d`: O(1) empty-world `reconcile()` exit, cached
    `no_motor_links` flag eliminating per-tick linear motor scans in `publish()`,
    bit-exact `last_body_pose_bits` cache skipping `atan2f`/`sinf`/`cosf` and
    `Mat4::inverse` for stationary/sleeping 2D bodies, `pairs_match()` reuse of
    the existing `collider_to_entity` index, and unchanged route skip in
    `navigation2d_runtime::sync_route_cache_from_state`.
- **Features, render, and tooling (Wave 5)**: `sequence_runtime` triple-SHA-256
  and clone elimination, 3D/2D `character_motion` fast exits and platform sweep
  hoisting, 3D/2D crowd avoidance `OnceLock` axes and stack edge buffers,
  trails/particles extraction fast exits, render morph/lighting2d/decals/UI
  rasterizer reductions, and `RawValue` IPC + cached schemas in `engine_cli`.

#### Release `query_scaling_bench` (`engine_physics`, 3 warmups / 7 samples)

Run `cargo run --release -p engine_physics --example query_scaling_bench --locked -j2 -- --output <dir>`.
All 27 cases passed with identical deterministic query outputs:

| Colliders | Requests | Ray median (ms) | Ray p95 (ms) | Sphere cast median (ms) | Sphere cast p95 (ms) | Overlap median (ms) | Overlap p95 (ms) |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 64 | 1 | `0.0015` | `0.0023` | `0.0014` | `0.0016` | `0.0012` | `0.0013` |
| 64 | 16 | `0.0250` | `0.0256` | `0.0287` | `0.0408` | `0.0230` | `0.0231` |
| 64 | 128 | `0.1955` | `0.2060` | `0.2327` | `0.3082` | `0.1888` | `0.1908` |
| 512 | 1 | `0.0135` | `0.0137` | `0.0068` | `0.0069` | `0.0116` | `0.0220` |
| 512 | 16 | `0.2102` | `0.2163` | `0.1221` | `0.1329` | `0.1152` | `0.1776` |
| 512 | 128 | `1.2424` | `1.3965` | `1.0703` | `1.9061` | `1.6516` | `2.0886` |
| 2,048 | 1 | `0.0402` | `0.0444` | `0.0535` | `0.0554` | `0.0570` | `0.0578` |
| 2,048 | 16 | `0.7052` | `0.9115` | `0.9082` | `0.9581` | `0.5776` | `0.8879` |
| 2,048 | 128 | `6.9308` | `7.9296` | `6.4245` | `7.3117` | `6.6527` | `7.3143` |

#### Release `lifecycle_scaling_bench` (`engine_core`, 2 warmups / 7 samples)

Run `cargo run --release -p engine_core --example lifecycle_scaling_bench --locked -j2 -- --output <dir>`.
All 36 cases verified `restore_exact = true`:

| Case | 64 entities median (ms) | 512 entities median (ms) | 2,048 entities median (ms) | 2,048 entities p95 (ms) |
| --- | ---: | ---: | ---: | ---: |
| `flat-empty_batch` | `0.0003` | `0.0017` | `0.0018` | `0.0136` |
| `flat-despawn_leaf` | `0.0040` | `0.0099` | `0.0118` | `0.0353` |
| `flat-despawn` | `0.0041` | `0.0107` | `0.0132` | `0.0527` |
| `broad-despawn_leaf` | `0.0045` | `0.0110` | `0.0132` | `0.0253` |
| `chain-despawn_leaf` | `0.0022` | `0.0144` | `0.0193` | `0.0244` |
| `flat-spawn_batch` | `0.1331` | `0.1418` | `0.2921` | `0.5323` |
| `flat-spawn_single` | `0.3603` | `1.1100` | `3.1770` | `4.0008` |
| `broad-despawn` | `0.0376` | `0.5790` | `2.5630` | `3.6583` |
| `broad-batch_despawn` | `0.0831` | `0.3058` | `2.6151` | `3.1572` |
| `chain-batch_despawn` | `0.0970` | `0.5052` | `3.9387` | `4.7931` |
| `chain-despawn` | `0.0464` | `0.6933` | `4.8731` | `5.7729` |
| `flat-batch_despawn` | `0.1666` | `1.0419` | `5.0594` | `7.2165` |

#### Release `horde_bench` sanity check (`--mode entities --counts 500,2000,4000`)

Run `cargo run --release -p engine_runtime --example horde_bench --locked -j2 -- --mode entities --counts 500,2000,4000`.
Identical `final_state_hash` across `full` and `periodic_300` at every count
(`4,000` `periodic_300`: `component_validation` median `0.1076 ms`, max
validation spike `1.0632 ms`):

| Entities | Validation | Median (ms) | p95 (ms) |
| ---: | --- | ---: | ---: |
| 500 | `full` | `0.1727` | `0.2945` |
| 500 | `periodic_300` | `0.0957` | `0.1634` |
| 2,000 | `full` | `0.9129` | `1.6131` |
| 2,000 | `periodic_300` | `0.3653` | `0.6759` |
| 4,000 | `full` | `2.8514` | `3.8349` |
| 4,000 | `periodic_300` | `0.9695` | `1.9060` |

### Measured results after Overnight Wave 3 fast built-in validators and buffered `CanonicalEncoder` (`7fa436c3`, 2026-12-13)

Host: Windows x86_64 (AMD Ryzen 7 5700G, 8 cores / 16 threads), `[profile.release]`
(`opt-level = 3`, `lto = "thin"`, `codegen-units = 16`, `strip = "debuginfo"`),
quiet CPU, commit `7fa436c3` (`FastLiveKind` inline built-in `Transform`/`Sprite`
validators with per-pass `last_valid_texture` cache, `ComponentBinding::read_ref`,
4 KiB buffered `CanonicalEncoder` + direct lexical built-in hash writers, and
branchless hex LUT + cached `Scene::validate_registry_values`).

| Entities | Validation | Dec 7 `b8310c68` median (ms) | Wave 1 `a5f61ec8` median (ms) | Wave 3 `7fa436c3` median (ms) | Delta vs Dec 7 |
| ---: | --- | ---: | ---: | ---: | ---: |
| 500 | `full` | `2.942` | `0.233` | `0.158` | `-94.6%` |
| 500 | `periodic_300` | `2.185` | `0.106` | `0.088` | `-96.0%` (`11,363 Hz`) |
| 2,000 | `full` | `16.147` | `1.177` | `0.633` | `-96.1%` |
| 2,000 | `periodic_300` | `13.371` | `0.415` | `0.321` | `-97.6%` |
| 4,000 | `full` | `37.073` | `2.907` | `1.763` | `-95.2%` (`21.0×` faster) |
| 4,000 | `periodic_300` | `29.670` | `1.189` | `0.706` | `-97.6%` (`42.0×` faster) |

At `N = 4,000` moving sprites on `7fa436c3`:

- **`Full` validation**: `8.360 ms` (Dec 7) → **`0.881 ms`** (`-89.5%`).
- **Periodic max validation spike**: `15.160 ms` (Dec 7) → **`1.025 ms`** (`-93.2%`).

#### Streaming `canonical_hash_bench` (`7fa436c3`, release)

Run `cargo run --release -p engine_core --example canonical_hash_bench --locked -j2`.
On the same host (`7fa436c3`, 8 alternating pairs × 20 samples per case, semantic
hash only; identical SHA-256 digests on every case):

| Case | Reference median (ms) | Streaming median (ms) | Speedup | Alloc calls (ref → streaming) | Bytes requested (ref → streaming) |
| --- | ---: | ---: | ---: | ---: | ---: |
| `small` | `0.0107` | `0.0030` | `3.58×` | `137 → 14` | `17,688 → 6,552` |
| `nested` | `0.6793` | `0.1145` | `5.93×` | `8,642 → 20` | `1,128,000 → 264,600` |
| `reverse` | `0.6407` | `0.1165` | `5.50×` | `8,642 → 20` | `1,128,000 → 264,600` |

### Measured results after Overnight Wave 2 `RenderEntity` boxing (`8c9b4813`, 2026-12-13)

Host: Windows x86_64 (AMD Ryzen 7 5700G, 8 cores / 16 threads), `[profile.release]`
(`opt-level = 3`, `lto = "thin"`, `codegen-units = 16`, `strip = "debuginfo"`),
quiet CPU, commit `8c9b4813` (boxing 27 rare optional fields on `RenderEntity`,
shrinking `std::mem::size_of::<RenderEntity>()` from `2,928 B` → `552 B`,
`-81.1%` / `5.30×` smaller, with 100% wire-identical JSON).

| Entities | Validation | Dec 7 `b8310c68` median (ms) | Wave 1 `a5f61ec8` median (ms) | Wave 2 `8c9b4813` median (ms) | Delta vs Dec 7 |
| ---: | --- | ---: | ---: | ---: | ---: |
| 500 | `periodic_300` | `2.185` | `0.106` | `0.100` | `-95.4%` |
| 2,000 | `full` | `16.147` | `1.177` | `0.867` | `-94.6%` |
| 4,000 | `periodic_300` | `29.670` | `1.189` | `0.871` | `-97.1%` (`34.1×` faster, `>1,148 Hz`) |

At `N = 4,000` moving sprites under `ValidationPolicy::Periodic { every: 300 }`,
shrinking `RenderEntity` stacked another **`-45.6%`** on `phase.presentation`
(`0.399 ms` → **`0.217 ms`**, `-99.2%` / **125× faster** than Dec 7 `27.191 ms`)
by reducing the 4,000-entity presentation slice from `11.7 MB` to `2.2 MB`.

### Measured results after Overnight Wave 1 core hotpaths (`a5f61ec8`, 2026-12-13)

Host: Windows x86_64 (AMD Ryzen 7 5700G, 8 cores / 16 threads), `[profile.release]`
(`opt-level = 3`, `lto = "thin"`, `codegen-units = 16`, `strip = "debuginfo"`),
quiet CPU, commit `a5f61ec8` (root-entity presentation fast-path & direct flat
`TransformPatch` streaming, pre-resolved live component validators, single-pass
`validate_direct_live` with cached `label_valid`, empty-cache hierarchy
short-circuit in `get_mut` / `TypedQuery::visit`).

#### Entity sprites (`engine.sprite@1`, Dec 7 `b8310c68` → prior Dec 13 → `a5f61ec8`)

| Entities | Validation | Dec 7 `b8310c68` median (ms) | Prior Dec 13 median (ms) | `a5f61ec8` median (ms) | Delta vs Dec 7 |
| ---: | --- | ---: | ---: | ---: | ---: |
| 500 | `full` | `2.942` | `0.772` | `0.233` | `-92.1%` |
| 500 | `periodic_300` | `2.185` | `0.541` | `0.106` | `-95.1%` |
| 2,000 | `full` | `16.147` | `4.292` | `1.177` | `-92.7%` |
| 2,000 | `periodic_300` | `13.371` | `1.887` | `0.415` | `-96.9%` |
| 4,000 | `full` | `37.073` | `7.718` | `2.907` | `-92.2%` (`344 Hz`) |
| 4,000 | `periodic_300` | `29.670` | `4.489` | `1.189` | `-96.0%` (`25×` faster) |

At `N = 4,000` moving sprites under `ValidationPolicy::Periodic { every: 300 }`:

- **`phase.presentation`**: `27.191 ms` (Dec 7) → `2.378 ms` → **`0.399 ms`**
  (`-98.5%`, **68× faster**), driven by the root fast-path in
  `EngineWorld::root_presentation_transform` and direct `(entity, position)`
  streaming in `OnDemandPresentation::try_compute_direct_flat`.
- **`systems`**: `1.653 ms` (Dec 7) → `1.275 ms` → **`0.501 ms`** (`-69.7%`),
  driven by hoisting `need_mark` out of `TypedQuery::visit` and short-circuiting
  hierarchy invalidation when the hierarchy cache is empty.
- **`component_validation`**: `0.764 ms` (Dec 7) → `0.765 ms` → **`0.259 ms`**
  (`-66.1%`), driven by pre-resolving `LiveComponentValidation` per codec once
  per tick instead of repeated `BTreeMap<String>` lookups per dirty entity.
- **Periodic max spike**: `15.160 ms` (Dec 7) → `3.327 ms` → **`2.158 ms`**
  (`-85.8%`), driven by merging eligibility and validation in single-pass
  `validate_direct_live`, caching `label_valid`, and skipping empty hierarchy
  validation.

### Measured results after gated modifiers, direct-live sprite validation, and `SpriteBatches2d` (2026-12-13)

Host: Windows x86_64 (AMD Ryzen 7 5700G, 8 cores / 16 threads), `[profile.release]`
(`opt-level = 3`, `lto = "thin"`, `codegen-units = 16`, `strip = "debuginfo"`),
quiet CPU (no concurrent builds active), commit `7c98b8ed` + Wave B modifier gating.

#### Entity sprites (`engine.sprite@1`, before `b8310c68` → after `2026-12-13`)

| Entities | Validation | Tick median before → after (ms) | Tick p95 / max (ms) | Systems median (ms) | Validation median / max (ms) | Presentation before → after (ms) | Patched / Rebuilt / Modifiers |
| ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 500 | `full` | `2.942` → `0.772` (`-73.8%`) | `1.643` / `2.666` | `0.161` | `0.364` / `1.180` | `1.997` → `0.244` (`-87.8%`) | `500 / 0 / 0` |
| 500 | `periodic_300` | `2.185` → `0.541` (`-75.2%`) | `0.900` / `2.719` | `0.152` | `0.155` / `0.514` | `1.900` → `0.219` (`-88.5%`) | `500 / 0 / 0` |
| 2,000 | `full` | `16.147` → `4.292` (`-73.4%`) | `5.807` / `6.529` | `0.793` | `1.744` / `3.207` | `12.207` → `1.664` (`-86.4%`) | `2000 / 0 / 0` |
| 2,000 | `periodic_300` | `13.371` → `1.887` (`-85.9%`) | `4.263` / `6.847` | `0.505` | `0.374` / `2.757` | `12.260` → `0.959` (`-92.2%`) | `2000 / 0 / 0` |
| 4,000 | `full` | `37.073` → `7.718` (`-79.2%`) | `10.681` / `22.566` | `1.397` | `2.900` / `11.010` | `26.991` → `2.977` (`-89.0%`) | `4000 / 0 / 0` |
| 4,000 | `periodic_300` | `29.670` → `4.489` (`-84.9%`) | `7.424` / `9.827` | `1.275` | `0.765` / `3.327` | `27.191` → `2.378` (`-91.3%`) | `4000 / 0 / 0` |

- **Gated presentation modifiers**: gating `FeaturesPlugin`'s three scoped
  modifiers (`engine.sprite_animation.presentation@1` on `engine.sprite_animation@1`,
  `engine.tile_animation.presentation@1` on `engine.level_map@1`, and
  `engine.chunked_level_map.animation@1` on `engine.level_chunk@1`) keeps
  `modifiers_run_last_step = 0` and `full_rebuilt_last_step = 0`, routing all
  500–4,000 moving sprites onto the zero-clone `TransformPatch` path and cutting
  `phase.presentation` by **86%–92%** (`27.191 → 2.378 ms` at 4,000 sprites).
- **Direct-live sprite validation**: unlocking `validate_direct_live` for live
  asset-referencing built-ins (`engine.sprite@1`) cuts `Full` validation at
  4,000 entities from `8.360 → 2.900 ms` (`-65.3%`) and cuts the every-300th-tick
  `Periodic { every: 300 }` validation spike from `15.160 → 3.327 ms` (`-78.1%`).

#### Game-owned sprite batches (`engine.sprite_batches@1`, `Periodic { every: 300 }`, zero-alloc fast-path interpolation)

| Batch Sprites | Validation | Tick median / p95 / max (ms) | Systems median (ms) | Validation median / max (ms) | Presentation median (ms) | `Interp(0.5)` before → after (ms) | `Interp(0.5)` p95 (ms) |
| ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 500 | `periodic_300` | `0.023` / `0.032` / `0.095` | `0.013` | `0.005` / `0.065` | `0.000` | `0.024` → `0.002` (`-91.7%`) | `0.004` |
| 2,000 | `periodic_300` | `0.068` / `0.089` / `0.212` | `0.029` | `0.029` / `0.155` | `0.001` | `0.095` → `0.013` (`-86.3%`) | `0.019` |
| 4,000 | `periodic_300` | `0.115` / `0.147` / `0.404` | `0.042` | `0.060` / `0.350` | `0.001` | `0.217` → `0.028` (`-87.1%`) | `0.047` |
| 16,000 | `periodic_300` | `0.391` / `0.585` / `0.981` | `0.139` | `0.218` / `0.487` | `0.003` | `1.239` → `0.205` (`-83.5%`) | `0.356` |
| 65,000 | `periodic_300` | `1.605` / `2.273` / `4.510` | `0.621` | `0.941` / `2.562` | `0.006` | `13.660` → `1.288` (`-90.6%`) | `2.096` |

At `N = 65,000`, the ascending-ID zero-alloc fast path in
`interpolate_sprite_batches_validated_into` cuts 2-tick interpolation from
`13.660 → 1.288 ms` (**10.6× faster**, `p95` `18.988 → 2.096 ms`), so a full
65,000-sprite horde simulates (`1.605 ms`) and interpolates (`1.288 ms`) in
`2.89 ms` total CPU per frame.

#### Deterministic `SpatialHash2d` (`--spatial`, 16,000 moving horde targets)

| Entries | Queries/tick | Rebuild med / p95 (ms) | `query_radius` (64×) med / p95 (ms) | `query_segment` (64×) med / p95 (ms) | `raycast_nearest` (64×) med / p95 (ms) |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 16,000 | 64 | `0.480` / `0.621` | `0.287` / `0.412` | `0.439` / `0.617` | `0.261` / `0.352` |

### Historical baseline before modifier gating (2026-12-07)

Host: Windows x86_64 (AMD Ryzen 7 5700G, 8 cores / 16 threads), `[profile.release]`
(`opt-level = 3`, `lto = "thin"`, `codegen-units = 16`, `strip = "debuginfo"`),
commit `b8310c68`. Note: concurrent background Cargo builds were active on the
host during this run, so absolute wall times reflect loaded-machine upper bounds
rather than an isolated quiet-CPU floor.

| Entities | Validation | Tick median / p95 / max (ms) | Systems median (ms) | Validation median / max (ms) | Presentation median (ms) | Other median (ms) | Full / partial steps |
| ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 500 | `full` | `2.942` / `3.883` / `4.161` | `0.193` | `0.712` / `1.047` | `1.997` | `0.019` | `360 / 0` |
| 500 | `periodic_300` | `2.185` / `3.195` / `3.567` | `0.170` | `0.086` / `1.049` | `1.900` | `0.016` | `1 / 359` |
| 2,000 | `full` | `16.147` / `17.513` / `21.242` | `0.785` | `3.012` / `4.273` | `12.207` | `0.032` | `360 / 0` |
| 2,000 | `periodic_300` | `13.371` / `19.472` / `37.223` | `0.798` | `0.356` / `5.172` | `12.260` | `0.034` | `1 / 359` |
| 4,000 | `full` | `37.073` / `42.784` / `53.729` | `1.633` | `8.360` / `14.219` | `26.991` | `0.038` | `360 / 0` |
| 4,000 | `periodic_300` | `29.670` / `37.521` / `52.864` | `1.653` | `0.764` / `15.160` | `27.191` | `0.041` | `1 / 359` |

Key phase observations from this split:

- **Validation (`component_validation + world_validation + restore_validation`)**:
  switching from `Full` to `Periodic { every: 300 }` cuts steady-state median
  validation time by **88.0%–90.9%** (`0.712 → 0.086 ms` at 500, `3.012 → 0.356 ms`
  at 2,000, `8.360 → 0.764 ms` at 4,000). On the 299 partial ticks, only
  `component_validation` runs (`0.086` / `0.356` / `0.764 ms` median, with
  `world_validation` and `restore_validation` at `0.000 ms`), while the single
  scheduled full pass per 300 ticks appears directly in validation `max`
  (`1.049` / `5.172` / `15.160 ms`).
- **Presentation (`phase.presentation`)**: under `Periodic { every: 300 }`,
  `presentation` accounts for **87%–92%** of median tick time across 500–4,000
  moving sprites. Even with transform-only dirty-row patching in
  `OnDemandPresentation`, `FeaturesPlugin` registers three scoped presentation
  modifiers (`engine.sprite_animation.presentation@1`,
  `engine.tile_animation.presentation@1`, and
  `engine.chunked_level_map.animation@1`), which require cloning each dirty
  `RenderEntity` before modifier dispatch.
- **Systems & other phases**: `bench.horde_move` scales linearly
  (`0.17` / `0.80` / `1.65 ms` median for 500 / 2,000 / 4,000 `Transform`
  writes), and all remaining engine phases (`input_admission`,
  `deferred_commands`, `runtime_jobs`, `time_domains`) stay under `0.05 ms`.
- **Determinism**: every count produced the exact same `final_state_hash`
  under both `Full` and `Periodic { every: 300 }`. See also
  [Runtime composition and scaling](composition-scaling.md) for the multi-system
  8/32/64-actor benchmark.

## Deterministic multithreading & shared persistent worker pool (2026-12-15)

All runtime crates (`engine_model`, `engine_core`, `engine_render`,
`engine_physics`, `engine_physics2d`, `engine_features`, and `engine_desktop`)
share a single zero-dependency persistent scoped worker pool in
`engine_model::parallel` (`available_parallelism().clamp(1, 8) - 1` background
workers plus the calling thread as worker `0`, atomic epoch + bounded spin +
`Condvar` park, zero per-dispatch heap allocations, thread-local `IN_POOL`
reentrancy guard, and direct inline fallback on `wasm32` or below adaptive work
thresholds). `engine_assets` maintains an isolated leaf pool for offline glTF,
mesh simplification, and embedded texture decode without pulling `engine_model`
into the asset layer.

Every parallel pass guarantees bit-exact deterministic parity with sequential
and `wasm32` execution (identical `final_state_hash`, exact ascending
diagnostic/error priority, and identical pixels/vertices):

- **Core & model (`engine_model`, `engine_core`)**: parallel 65k sprite batch
  interpolation (`N >= 4,096`), parallel `Scene::validate_registry_values` and
  `EngineWorld::validate_direct_live` / `scene_projection_inner` (`>= 512`
  entities), persistent-pool `jobs::execute_steps`, and deterministic
  conflict-free `StagePlan::parallel_waves()` DAG planning in `system_access`.
- **Rendering & assets (`engine_render`, `engine_assets`)**: parallel 65k
  sprite quad generation (`>= 2,048` instances), CPU mesh morphing & skinning
  (`>= 2,048` vertices), sRGB/linear/NPOT mipmap row bands (`>= 65,536` px) and
  multi-image GLB mip pyramids, parallel glTF vertex validation, embedded image
  decode, and mesh simplification pre-filtering.
- **3D & 2D physics & navigation (`engine_physics`, `engine_physics2d`)**:
  `QueryScene` / `QueryScene2d` flat UUID-ordered views with parallel batch
  raycast / shape-cast / overlap (`>= 16` requests), parallel perception
  visibility batches (`>= 16`), parallel 3D & 2D crowd avoidance (`>= 32`
  followers), and parallel multi-agent budgeted A*/funnel route rebuilds
  (`>= 4` dirty agents).
- **Features & native desktop UI (`engine_features`, `engine_desktop`)**:
  parallel particle kinematic integration (`>= 1,024` particles or `>= 4`
  non-colliding emitters, keeping RNG spawns sequential), parallel
  `SpatialHash2d` batch queries (`query_radius_batch`, `query_segment_batch`,
  `raycast_nearest_batch`, `>= 16` queries), parallel multi-rig and blend-graph
  pose evaluation (`>= 8` rigs), and parallel scanline-band `NativeUi` software
  canvas rasterization (`>= 65,536` px).

### Measured `[profile.release]` results on the unified pool (Windows x86_64, 8 cores)

| Benchmark / Case | Pre-Wave 14 median | Wave 14 unified pool median | Speedup | Parity |
| --- | ---: | ---: | ---: | --- |
| `horde_bench` 4,000 entities (`full` tick) | `7.718 ms` | `1.541 ms` | **5.01×** | `all_hashes_matched=true` |
| `horde_bench` 4,000 entities (`full` validation) | `2.900 ms` | `0.370 ms` | **7.84×** | `all_hashes_matched=true` |
| `horde_bench` 65,000 batch sprites (`tick` / `Interp(0.5)`) | `1.605 / 1.288 ms` | `1.017 / 0.619 ms` | **1.58× / 2.08×** | `all_hashes_matched=true` |
| `SpatialHash2d` 16,000 entries × 64 `query_radius` | `0.287 ms` | `0.082 ms` | **3.50×** | bit-exact |
| `SpatialHash2d` 16,000 entries × 64 `query_segment` | `0.439 ms` | `0.105 ms` | **4.18×** | bit-exact |
| `SpatialHash2d` 16,000 entries × 64 `raycast_nearest` | `0.261 ms` | `0.059 ms` | **4.42×** | bit-exact |
| `surface_validation_bench` 1,000 entities (`surfaces=false` val) | `1.464 ms` | `0.176 ms` | **8.31×** | 4/4 exact checkpoints |
| `query_scaling_bench` `2048-overlap-128` | `10.316 ms` | `0.232 ms` | **44.4×** | 27/27 exact |
| `query_scaling_bench` `2048-sphere_cast-128` | `6.780 ms` | `0.365 ms` | **18.6×** | 27/27 exact |
| `query_scaling_bench` `2048-ray-128` | `7.213 ms` | `0.532 ms` | **13.6×** | 27/27 exact |

`python scripts/check-perf-smoke.py` passes all **13/13** release timing
budgets (`1.80×`–`9.43×` headroom) and all **5/5** structural/hash invariants.

## Deep allocation, BVH broadphase & zero-copy pass (Wave 20, 2026-12-16)

Wave 20 eliminated per-tick scratch allocations, redundant clones, and linear
broadphase scans across `engine_core`, `engine_model`, `engine_render`,
`engine_physics`, `engine_physics2d`, `engine_runtime`, `engine_features`, and
`engine_desktop` with zero `unsafe` and 100% bit-exact parity:

- **Core & model (`engine_core`, `engine_model`)**: bounded `thread_local!`
  `CANONICAL_SCRATCH` reuse + zero-copy top-level unsorted map streaming in
  `canonical_hash` (`-99.98%` allocation bytes), persistent `PresentationScratch`
  + direct-slice parallel transform extraction in `OnDemandPresentation`, live
  direct `Surface`/`Shape` validation avoiding per-tick full `Scene` projection,
  and single-pass `SpriteBatches2d` ID classification + parallel batch
  validation (`>= 4,096`).
- **Rendering (`engine_render`)**: persistent per-worker chunk buffers for 65k
  parallel sprite quads (`0` per-frame chunk allocs), 16-byte `QuadSortKey`
  in-place sort, L1-resident `O(1)` bit-exact IEEE-754 sRGB encode LUT +
  chunked 2×2 mip kernels, and zero-output + ortho-frustum 2D light culling.
- **Physics & runtime (`engine_physics`, `engine_physics2d`, `engine_runtime`)**:
  cached flat median-split AABB BVH broadphase (`QueryIndex`, zero-alloc 64-slot
  traversal, exact UUID tie-breaking), epoch-stamped validation & tick-sync
  scratch reuse, and zero-copy rollback/replication/presentation hierarchy paths.
- **Features & native desktop UI (`engine_features`, `engine_desktop`)**:
  L1-resident inlined `SpatialHash2d` + bulk `rebuild`, zero-clone borrowed
  `ui_layout::Tree<'a>`, parallel `extract_particles`, and fast opaque/alpha
  span paths in `native_ui_canvas.rs`.

### Measured `[profile.release]` Wave 20 results (Windows x86_64, 8 cores)

| Benchmark / Case | Pre-Wave 20 median | Wave 20 median | Speedup | Parity |
| --- | ---: | ---: | ---: | --- |
| `query_scaling_bench` `2048-ray-1` | `0.0514 ms` | `0.0004 ms` | **128.5×** | 27/27 exact |
| `query_scaling_bench` `2048-sphere_cast-1` | `0.0605 ms` | `0.0006 ms` | **100.8×** | 27/27 exact |
| `query_scaling_bench` `2048-ray-128` | `0.6940 ms` | `0.0973 ms` | **7.13×** | 27/27 exact |
| `query_scaling_bench` `2048-overlap-128` | `0.2405 ms` | `0.0815 ms` | **2.95×** | 27/27 exact |
| `surface_validation_bench` `N=1000, surfaces=true` tick | `2.2829 ms` | `0.0995 ms` | **22.94×** | exact checkpoint |
| `canonical_hash_bench` `nested` alloc bytes | `264,600 B` | `64 B` | **-99.98% B** | 5/5 exact digests |
| `perception_bench` 2D `dense` (32×64×256) | `28.776 ms` | `10.222 ms` | **2.82×** | exact `seq_sha` |
| `srgb_mip_1024` (1024×1024 full sRGB mip chain) | `4.022 ms` | `1.674 ms` | **2.40×** | bit-exact checksum |
| `sprites_65k_50pct_culled` / `sprites_65k_dense` | `3.449 / 6.305 ms` | `1.685 / 3.270 ms` | **2.05× / 1.93×** | bit-exact (`0` chunk allocs) |
| `ui_text_tick_bench` `fonts_96` / `fonts_319` | `0.701 / 1.136 ms` | `0.369 / 0.673 ms` | **1.90× / 1.69×** | 5/5 exact hashes |
| `body_scaling_bench` 3D `512 dynamic` | `1.371 ms` | `0.714 ms` | **1.92×** | 6/6 exact checkpoints |
| `composition_scaling_bench` 2D `64 actors` | `1.942 ms` | `1.453 ms` | **1.34×** | 72/72 exact hashes |
| `SpatialHash2d` 16,000-entry `rebuild` | `0.557 ms` | `0.445 ms` | **1.25×** | `all_hashes_matched=true` |
| `check-perf-smoke` `runtime.1000.complete_tick_ms` | `0.1323 ms` | `0.0956 ms` | **1.38×** | 13/13 budgets + 5/5 invariants |
| `check-perf-smoke` `horde.4000.periodic_300.presentation_ms` | `0.4892 ms` | `0.2473 ms` | **1.98×** | 13/13 budgets + 5/5 invariants |

`python scripts/check-perf-smoke.py --check-neon-swarm` passes all **13/13**
release timing budgets (`2.74×`–`9.20×` headroom), all **5/5** structural/hash
invariants, and `examples/neon-swarm/game` (`5/5`).

### 3D `Sky Citadel` + Script VM release smoke gate (Wave 23)

`scripts/check-perf-smoke.py` adds an opt-in `--check-sky-citadel` flag (with
optional `--sky-citadel-max-test-s`, default `10.0s`, scaled by
`--budget-scale`) that builds and runs `examples/sky-citadel/game` under
`--release --offline --locked`, parsing Cargo's test execution duration
separately from compile time so 3D atmosphere validation, 60-tick Script VM
execution, and bit-exact Checkpoint parity are continuously guarded alongside
`--check-neon-swarm` and `--self-test`.

## Native desktop GPU, frame pacing & `opt-level = 3` release profiles (Wave 25)

Wave 25 targets native desktop latency, frame pacing, startup decoding, and
compiler codegen across `engine_render`, `engine_desktop`, `engine_cli`, and the
flagship showcases without altering simulation determinism or mobile/Wasm size
budgets:

- **Renderer (`engine_render`)**: windowed native desktop defaults to
  `PowerPreference::HighPerformance` (automatic adapter fallback +
  `KILN_GPU_POWER=low|high` override), swapchain `desired_maximum_frame_latency`
  drops to `1` for `Mailbox`/`Immediate`/`AutoNoVsync` (`2` for `Fifo`),
  redundant `surface.configure` and equal `set_ui_views` updates fast-skip, and
  empty particle/trail frames avoid extra allocations.
- **Native desktop host (`engine_desktop`)**: adaptive `ControlFlow::Poll`
  eliminates Windows 15.6 ms timer quantization during active 60–240 Hz play
  (stepping down to 16 ms paused / 50 ms hidden), per-frame caches eliminate
  redundant particle/trail/input/UI-view/surface-size work on interpolated
  frames, F3 HUD uploads only the small union sub-rect via
  `set_ui_overlay_region`, desktop startup decodes across `2..=8` worker
  threads in deterministic `BTreeMap` order, and `Mixer::render_chunk` hoists
  per-voice resampling invariants bit-exact.
- **Release profiles (`engine_cli`, `examples/neon-swarm/`, `examples/sky-citadel/`)**:
  desktop `[profile.release]` uses `opt-level = 3`, `lto = "thin"`,
  `codegen-units = 1`, `strip = "debuginfo"` while `[profile.wasm-release]`
  retains `opt-level = "s"`, `lto = true`, `strip = "symbols"`. See
  [desktop performance and frame pacing](../guides/native-player.md#desktop-performance-and-frame-pacing).

### Static performance readiness audit & showcase regression gate (Wave 26)

- **`kiln doctor` static performance readiness (`crates/engine_cli/src/doctor/performance.rs`)**:
  every `kiln doctor --project <DIR>` run inspects `Cargo.toml`
  (`[profile.release]` `opt-level = 3`, `lto`, `strip`; `[profile.wasm-release]`
  presence) and `engine.toml` (`[build] physics2d` / `physics3d` unused-solver
  stripping) with zero compilation and reports non-blocking `"ok"` /
  `"advisory"` checks under `observations.performance_readiness`. Wave 28 also
  exposes this audit directly via instant (`<10 ms`) `kiln doctor --perf-only`,
  HTTP `GET /api/perf-audit` (`ProjectApi.perfAudit` in `web/project-api.js`),
  and MCP `engine_perf_audit`.
- **Combined showcase gate (`scripts/check-perf-smoke.py --check-all-showcases`)**:
  convenience shorthand running `--check-neon-swarm` (2D horde + parallel ECS +
  custom WGSL) and `--check-sky-citadel` (3D atmosphere + Script VM +
  checkpoints) together alongside the 13 release microbenchmark budgets and 5
  structural invariants.
- **Desktop P50/P95/P99 & 1% low telemetry + shadow cascade culling**:
  `engine_desktop` tracks a zero-alloc 120-frame percentile & 1% low FPS ring
  buffer surfaced on the sub-rect F3 HUD and native `--report`
  (`frame_time_stats`), while `engine_render` culls off-frustum directional
  shadow casters per cascade (`shadow_culled_draws`) and adds portable `agx`
  and `reinhard` tone mapping alongside `aces` and `none`.
- **Studio Perf Readiness toolbar pill & zero-advisory flagship showcases (Wave 29)**:
  Kiln Studio adds a live Perf Readiness toolbar pill (`web/perf-audit-ui.js`,
  `#perf-audit-pill` / `#perf-audit-popover` wired to `GET /api/perf-audit` via
  `ProjectApi.perfAudit`, verified by `scripts/check-perf-audit-ui.mjs`)
  displaying emerald `Perf: OPT-3`, amber `Perf: N advisories`, or muted
  `Perf: offline` with expandable check cards and a `"Re-check"` trigger without
  blocking scene load. Both flagship showcases strip their unused Rapier physics
  solver in `engine.toml` (`examples/sky-citadel/engine.toml` sets
  `[build] physics2d = false`; `examples/neon-swarm/engine.toml` sets
  `[build] physics3d = false`) so both score `status: "ok", advisory_count: 0`
  on `kiln doctor --perf-only`.
- **Native desktop UI canvas SIMD-friendly span fast paths (Wave 30)**:
  `crates/engine_desktop/src/native_ui_canvas.rs` adds zero-`unsafe`, bit-exact
  opaque horizontal span fills via `chunks.fill(packed_opaque)` (vectorized
  SIMD stores/`memset` for solid panels, backgrounds, cards, buttons, and
  borders), hoists premultiplied `src_255` and `inv_alpha` in
  `blend_span_constant_alpha` so opaque-destination translucent pixels execute
  1 FMA instead of 3 multiplications, and adds early-out zero-area/off-screen
  rect & span bounds checks verified against scalar `blend_pixel_unchecked`
  across all `0..=255` channel and alpha values.
- **Zero-alloc desktop focus/gamepad polling & renderer `group_lists` scratch reuse (Wave 31)**:
  `crates/engine_desktop/src/native/window.rs` and `native_input.rs` eliminate
  per-frame focus `String` clones and idle zero-gamepad `Vec` allocations in
  `HostLoop::advance` (fast-skipping redundant `NativeUi::set_device` updates
  when unchanged), while `crates/engine_render/src/renderer_view_pass.rs`
  recycles dynamic batch `group_lists` scratch vectors inside `ViewContainers`
  (bounded by `staging::PER_BUFFER_LIMIT`) so steady-state frames incur zero
  heap allocations for dynamic draw grouping.
- **2D sprite frustum culling & zero-alloc parallel particle/trail extraction (Wave 36)**:
  `crates/engine_render/src/renderer_sprites.rs` culls off-screen 2D sprite and
  tilemap quads conservatively against view `FrustumPlanes` before GPU instance
  packing (reporting `sprite_culled_quads` while keeping visible painter order
  bit-exact), while `crates/engine_features/src/{particles_presentation.rs, trails_presentation.rs}`
  add reusable `ParticleExtractionScratch`, `extract_particles_into`, and
  `extract_trails_into` eliminating steady-state per-frame heap allocations with
  bit-exact parallel multi-emitter extraction.
- **3D decal/trail frustum culling & zero-alloc Web/Wasm particle/trail extraction (Wave 38)**:
  `crates/engine_render/src/{renderer_decals.rs, renderer_trails.rs, renderer_view_pass.rs}`
  complete conservative viewport frustum culling across 3D decals and trail
  strips (`decal_culled_draws` / `trail_culled_strips` in
  `capabilities_json()["culling"]`, keeping visible output 100% bit-exact),
  while `crates/engine_web/src/{renderer.rs, lib.rs}` wire
  `ParticleExtractionScratch` and `extract_trails_into` into the Web/Wasm
  renderer loop for zero steady-state particle/trail heap allocations.
- **Zero-alloc `SpatialHash2d` / `SpatialHash3d` `_into` & parallel batch queries (Wave 39)**:
  `crates/engine_features/src/{spatial_hash2d.rs, spatial_hash3d.rs}` add
  caller-owned reusable buffer APIs (`query_radius_into`, `query_aabb_into`,
  `query_radius_batch_into`, `query_aabb_batch`, `query_aabb_batch_into`)
  eliminating per-query `Vec` allocations across hot AI, flock, and projectile
  loops, dispatching large batches (`>= 64` queries) across the shared
  deterministic worker pool (`crate::parallel::for_each_chunk_mut`) with
  bit-exact parity across sequential, parallel, native, and `wasm32`.
- **Zero-alloc `engine_core` scene projection & hierarchy traversal hot-path pass (Wave 40)**:
  `crates/engine_core/src/{hierarchy.rs, scene_projection.rs, on_demand_presentation.rs}`
  introduce reusable scratch buffers across world-matrix hierarchy traversal,
  dirty-row presentation synchronization, and scene projection, eliminating
  steady-state per-frame/per-tick temporary allocations while preserving 100%
  bit-exact native == `wasm32` output across deep hierarchies, reparenting,
  and entity spawn/despawn.
- **Conservative particle frustum culling (`culled_particles`, Wave 41)**:
  `crates/engine_render/src/{renderer_particles.rs, renderer_view_pass.rs, renderer.rs}`
  conservatively cull off-screen billboard/mesh particle instances against
  view `FrustumPlanes` before GPU staging (never culling stretched or
  non-finite instances), exposing `SceneRenderer::culled_particles()` and
  `capabilities_json()["culling"]["particle_culled_instances"]` while keeping
  visible particles 100% bit-exact.
- **Wave 42 deep performance pass across Script VM, renderer culling/trails, native desktop audio & perf gates**:
  - **Zero-alloc Script VM evaluator, O(1) AST cache & lazy entity labels (`crates/engine_features/src/script_vm/{eval.rs, host.rs}`)**:
    replaces per-block `Vec<BTreeMap<String, ScriptValue>>` lexical scopes with
    a reusable flat variable stack (`EvalScratch`) and explicit call-frame base,
    replaces linear `Vec` + per-tick SHA-256 cache lookup with O(1) `HashMap`
    direct-source equality + monotonic LRU stamp, makes world-wide entity label
    indexing lazy (avoiding per-tick O(N) rebuilds), adds an empty-tick
    fast path, and provides `crates/engine_features/examples/script_vm_bench.rs`
    (gated via `python scripts/check-perf-smoke.py --check-script-vm` alongside
    `--check-canonical-hash`).
  - **Frustum full-containment fast path, pooled per-instance AABB cache & zero-alloc trail validation (`crates/engine_render/src/{renderer_gpu_bounds.rs, renderer_view_pass.rs, renderer_trails.rs}`)**:
    adds `FrustumPlanes::classify_aabb` (`Outside` / `Intersecting` / `Inside`)
    so fully contained dynamic batches skip per-instance AABB transforms and
    frustum loops across color, soft-depth, outline, and shadow passes, caches
    per-instance world AABBs once per frame in pooled renderer scratch (parallel
    on `>= 1,024` instances), and replaces 4 per-frame `HashMap`/`HashSet`
    allocations in `trails::validate` with a pooled zero-alloc sorted index scan
    in `trails::Scratch`.
  - **Block-specialized native desktop audio mixer & zero-alloc Freeverb DSP (`crates/engine_desktop/src/native_audio/{mixer.rs, reverb.rs, dsp.rs}`)**:
    stores bounded `PreparedReverb` early reflections inline on the stack
    (eliminating per-frame `Vec` allocations), adds in-place Freeverb
    reconfiguration without reallocating 24 delay-line vectors, and refactors
    `Mixer::render_chunk` to render voice-outer in stack-allocated 128-frame
    sub-blocks with hoisted voice invariants and an auto-vectorizable unity-rate
    contiguous slice fast path.
  - **Static Script VM budget advisory (`crates/engine_cli/src/doctor/performance.rs`)**:
    fast byte-prefilters discovered scenes without JSON DOM allocation on
    non-scripted scenes and emits a `scene_script_budget` advisory when any
    scene exceeds `32` active `engine.script@1` entities or `250,000` total
    fuel/tick, while all five workspace examples stay at `advisory_count: 0`.
- **Wave 43–44 zero-alloc animation/UI/physics/desktop-UI passes & measured agent ergonomics**:
  - **Contiguous indexed animation blending & zero-`BTreeMap` rig stepping (`crates/engine_features/src/{animation_blend_eval.rs, animation_blend.rs, rig.rs}`)**:
    replaces per-node `BTreeMap<String, Transform>` evaluation and joint-name
    `String` clones with reusable flat pose arenas (`BlendEvalScratch`,
    `RigPoseScratch`) indexed by canonical sorted joint order and zero-copy
    `interpolate_into`/`additive_into` helpers, preserving `.to_bits()` pose
    parity across 1D/2D/masked/additive graphs and parallel workers.
  - **Pooled stack-framed UI layout scratch (`crates/engine_features/src/{ui_layout.rs, ui_layout_geometry.rs}`)**:
    introduces `UiLayoutScratch` (`resolve_ui_layout_with_scratch` + bounded
    `shrink_to_cap()` thread-local pool) using LIFO stack-framed scratch slices
    across Row/Column/Fill/Wrap/Grid/Scroll/Clip passes with zero steady-state
    container `Vec` allocations and exact layout/diagnostic parity.
  - **Physics 3D & 2D `reconcile`/`publish` zero-alloc sync pass (`crates/engine_physics/src/lib.rs`, `crates/engine_physics2d/src/simulation.rs`)**:
    adds bounded thread-local `SimulationScratch3d` matching `SimulationScratch2d`,
    skips unchanged-body `String`/pose cloning during steady-state `reconcile`
    and `publish`, and prefers zero-alloc `world.iter::<...>()` traversal while
    preserving 100% bit-exact native == `wasm32` physics & checkpoint parity.
  - **Bounded native desktop UI glyph alpha-coverage cache (`crates/engine_desktop/src/{native_ui_canvas.rs, native_ui.rs}`)**:
    caches compact `(offset_x, offset_y, width, height, alpha_bytes)` glyph
    coverage masks under a strict deterministic byte/entry cap (`<= 2 MiB` /
    `1,024` glyphs) and caches active variation weight on `EmbeddedFaces`,
    eliminating per-frame curve re-tessellation and scanline sorting while
    keeping 100% bit-exact RGBA8 pixel parity.
  - **Measured zero-compile AI agent ergonomics (`scripts/check-agent-ergonomics.py` & `scripts/check-perf-smoke.py --check-agent-ergonomics`)**:
    verifies all 8 zero-compile `--compact` CLI commands (`context`, `health`,
    `scene-tree`, `budget`, `asset-audit`, `validate-scenes`, `find`, `schema`)
    against `examples/sky-citadel` (**35.3 KiB** total loop) and
    `examples/neon-swarm` (**33.6 KiB** total loop) well under the `64 KiB`
    full-loop and `16 KiB`/command budgets (with `<0.1s` `--self-test`).
- **Wave 45 pooled parallel ECS wave buffers & zero-alloc multi-emitter particle scratch**:
  - **Pooled parallel ECS wave execution scratch (`crates/engine_core/src/`)**:
    retains bounded reusable per-wave `ParallelCommandBuffer` and
    `ParallelWriteBuffer` slots and temporary wave result vectors across ticks
    so live parallel ECS waves (`add_parallel_system`,
    `add_parallel_write_system`) incur zero steady-state per-tick buffer `Vec`
    allocations while preserving strict ascending registration-order commit
    determinism and native == `wasm32` parity.
  - **Zero-alloc multi-emitter particle update scratch (`crates/engine_features/src/particles_runtime.rs`)**:
    introduces bounded thread-local `ParticleRuntimeScratch` reusing
    `emitter_ids`, `deliveries`, and non-colliding `work` / chunk buffers across
    ticks, preserving ascending-UUID spawn/sub-emitter ordering and bit-exact
    checkpoint parity.
- **Wave 46 navigation scratch, GPU staging tightening & showcase export proof**:
  - **Zero-alloc 3D & 2D navigation scratch (`crates/engine_features/src/{navigation_query.rs, navigation_smoothing.rs}`, `crates/engine_physics2d/src/navigation2d_runtime.rs`)**:
    introduces bounded thread-local scratch reuse (`NavQueryScratch`,
    `NavSmoothScratch`, and 2D navigation scratch) for open-set, g-score/closed
    state, parent pointers, portal corridors, and smoothed waypoints across
    repeated pathfinding and funnel passes while preserving 100% bit-exact
    deterministic paths and checkpoints.
  - **GPU upload/staging tightening & bilateral SSAO (`crates/engine_render/src/{renderer_staging.rs, renderer_upload.rs, tone.wgsl}`)**:
    eliminates remaining per-frame temporary staging allocations under bounded
    pooled caps and pairs packed-depth SSAO with a depth-aware bilateral
    cross-filter (zero-cost bit-exact skip when `post.ssao.enabled == false`).
  - **End-to-end showcase export & package verification (`scripts/check-showcase-exports.py`)**:
    validates zero-issue/zero-advisory `kiln health` plus optional standalone
    ship web exports (`--export-web` with `manifest.size_summary` `.wasm`
    raw/gzip reporting) and Steam-targeted native desktop exports
    (`--export-native` with `kiln verify-package --require-steam`) across
    `examples/sky-citadel` (upgraded with `hemisphere_ambient: 0.65` and
    `specular_aa: 0.75`) and `examples/neon-swarm`, always cleaning temporary
    export directories in `finally` (with `<0.1s` `--self-test`).
- **Wave 47 zero-alloc 3D navigation & audio mixer scratch, animated UV scrolling, 3D camera shake & interactive Studio scene tree**:
  - **Zero-alloc 3D navigation avoidance & budgeted scratch (`crates/engine_physics/src/{navigation_avoidance.rs, navigation_budgeted.rs, navigation_runtime.rs}`)**:
    reuses bounded thread-local scratch buffers across per-tick crowd velocity
    scoring, neighbor sweeps, and budgeted route queue passes so steady-state
    3D navigation ticks avoid per-tick heap churn while preserving 100%
    bit-exact native == `wasm32` paths and checkpoints.
  - **Zero-alloc audio mixer runtime scratch (`crates/engine_features/src/audio_mixer_runtime.rs`)**:
    reuses bounded thread-local per-tick voice/bus update scratch buffers
    across steady-state ticks without altering cue admission, voice stealing,
    or deterministic checkpoint parity.
  - **Zero-shader-change animated UV scrolling (`material.uv_scroll`) & 3D camera shake (`engine.camera_shake3d@1`)**:
    `material.uv_scroll: [f32; 2]` advances UV offsets via `f64` modulo-`1.0`
    presentation-clock wrapping in `engine_render` with zero shader overhead
    and bit-exact bypass at `[0.0, 0.0]`; `CameraShake3d`
    (`crates/engine_features/src/camera_shake3d.rs`, `CameraShake3dPlugin`,
    `trigger_camera_shake3d`) pairs with Script VM v13
    `trigger_camera_shake(intensity)` using `libm` harmonics for native ==
    `wasm32` parity.
  - **Interactive click-to-select Studio Scene Tree (`web/perf-audit-ui.js`, `web/app.js`, `web/style.css`)**:
    upgrades `#perf-audit-tree` into accessible `<button>` rows with indented
    hierarchy depth, active/inactive status indicators, component count badges,
    active selection highlighting (`is-selected`, `aria-pressed`), and
    click-to-select + camera framing wired to `select(entityId); frameSelection();`
    strictly via `createElement` + `textContent` (zero `innerHTML`).
- **Wave 48 `engine_core` query/presentation scratch tuning, ground contact shadow attenuation, showcase camera shake & Studio guarded quick-spawn**:
  - **Zero-alloc `engine_core` query, snapshot & presentation hot-path tuning (`crates/engine_core/src/`)**:
    reuses bounded scratch buffers and zero-alloc query/dirty-row helpers across
    steady-state per-tick world queries, validation, and presentation sync so
    flat and hierarchical scenes avoid per-tick temporary `Vec`/`Set` churn
    while preserving 100% bit-exact `state_hash()` and native == `wasm32`
    checkpoint parity.
  - **Zero-layout-change ground contact shadow attenuation (`environment.contact_shadow`)**:
    packs `contact_shadow` (`0.0..=1.0`, default `0.0`, omitted when zero) into
    the already-reserved `_engine_Camera.env_fx.z` lane in `engine_render`
    (zero extra VRAM, WebGPU + WebGL2 GLSL ES 300 portable, 100% bit-exact
    no-op at `0.0`), paired with Browser Studio's `#fxContactShadow` slider
    (`web/effects-panel.js`).
  - **Showcase camera shake feel (`examples/sky-citadel/`, `examples/neon-swarm/`)**:
    wires deterministic `engine.camera_shake3d@1` (`trigger_camera_shake3d` +
    Script VM v13 `trigger_camera_shake`) into Sky Citadel's dash, crystal
    attunement, victory, and hazard hit beats, and `engine.camera_shake2d@1`
    (`trigger_camera_shake2d`) into Neon Swarm's `pulse_nova` and shield-hit
    beats with bit-exact checkpoint parity and `0`-error / `0`-advisory
    `kiln health`.
  - **Studio guarded Quick-Spawn & Toggle Active (`web/perf-audit-ui.js`, `web/app.js`, `web/index.html`, `web/style.css`)**:
    adds pure schema-compliant `buildQuickSpawnOperation` (`mesh_prop`,
    `point_light`, `sprite`, `script_beacon`) + `buildToggleActiveOperation`
    (`engine.activation@1`), surfacing `#perf-audit-spawn-bar` and inline row
    Toggle Active buttons routed through Studio's guarded `engine.apply`
    revision pipeline (`createElement` + `textContent`, zero `innerHTML`).
- **Wave 49 `engine_numeric` BigNum deep performance pass (`crates/engine_numeric/src/{transcend.rs, arith.rs}`)**:
  - **IEEE-754 `u128` `exp10_unit_f64` (`crates/engine_numeric/src/transcend.rs`)**:
    replaces `BigNum::from_f64(libm::exp10(y - whole))` (which previously
    formatted via `core::fmt` `{v:e}` and re-parsed ASCII digits) with direct
    bit extraction and exact `u128` multiply-shift half-even rounding (plus an
    exact `frac == 0.0` fast path), cutting release `pow_f64` from `365.6 ns`
    (Wave 48 smoke; `612.8 ns` local baseline) down to **`45.4–48.7 ns`**
    (`~7.8×–13.0×` faster, `9.6×` headroom under the `450 ns` budget) while
    preserving `from_f64` shortest-decimal semantics and bit-exact native ==
    `wasm32` parity.
  - **Zero-`__floattidf` Euclidean `div_sig_exact` (`crates/engine_numeric/src/arith.rs`)**:
    specializes `checked_div` to 18-digit scale (`10^17`/`10^18`) with a single
    `f64` reciprocal, signed `i64 <-> f64` refinement (`(diff >> 16) as i64`),
    and exact Euclidean invariant correction (`0 <= r < d`, `2 * r` vs `d`
    half-even rounding), cutting release `checked_div` from `46.2 ns` down to
    **`10.0–11.8 ns`** (`~4.5×` faster) with 100% bit-exact parity across all
    3,000+ oracle vectors and 200,000 randomized `u128` checks.
  - **`u64`-aligned `checked_add`, `div_pow10_le18`, & inlined `mul_nonzero` (`crates/engine_numeric/src/arith.rs`)**:
    eliminates 128-bit scaling/division from `checked_add` (`16.8 ns` →
    **`12.2 ns`**) via `div_pow10_u64` + direct `d == 18` / `d >= 19` paths,
    and replaces 128-bit remainder calculation in `div_pow10_le18` with low-64
    wrapping arithmetic + inlined `mul_nonzero` in `checked_powi` (`112.1 ns` →
    **`31.4–35.9 ns`**, `3.3×` faster; `checked_mul` `9.5 ns` → **`6.2–7.3 ns`**).
- **Wave 50 `engine_model` parallel pool, `SpriteBatches2d`, asset-ref validation & instance-table deep performance pass (`crates/engine_model/src/{asset_references.rs, presentation2d.rs, parallel.rs, instances.rs}`)**:
  - **Zero-alloc validation-only asset-ref traversal (`crates/engine_model/src/asset_references.rs`)**:
    adds `resolve_validate_only` / `walk_validate_only` tracking only exact
    escaped pointer byte lengths and visit/reference budgets (with a leaf-array
    SHA-256 fast path and sorted-map check avoiding temporary `Vec` sorts),
    falling back to full path-building `resolve` only on error for 100%
    byte-identical diagnostics—cutting `asset_reference_validation_bench`
    `validate_median_us` on 512 refs from `19.17 µs` down to **`9.24–10.23 µs`**
    (`~2.0×` faster; 32 refs `1.03 µs` → **`0.53–0.66 µs`**).
  - **Fused single-pass `SpriteBatches2d` interpolation & branchless instance validation (`crates/engine_model/src/presentation2d.rs`)**:
    fuses Fast Path A classification (`all_same_ascending` / `all_zero` with
    exact cross-chunk boundary checks) directly into the optimistic parallel
    and sequential interpolation passes (eliminating the serial pre-scan and
    halving memory bandwidth), lowers `PARALLEL_SPRITE_THRESHOLD` (`4,096` →
    `2,048`, `MIN_CHUNK` `1,024` → `512`), and adds branchless
    `SpriteInstance2d::is_valid_fast()` with exact `validate_slow()` fallback.
    On `horde_bench --mode batches --batch-counts 4000,16000,65000` (100%
    bit-exact `final_state_hash`): `4,000` sprites `interpolate` `0.0340 ms` →
    **`0.0094 ms`** (`3.62×` faster) & `world_validation` `0.0477 ms` →
    **`0.0214 ms`** (`2.23×`); `16,000` sprites `interpolate` `0.2462 ms` →
    **`0.0389 ms`** (`6.33×` faster) & `tick_ms` `0.3029 ms` → **`0.1464 ms`**
    (`2.07×`); `65,000` sprites `interpolate` `1.4758 ms` → **`0.4578 ms`**
    (`3.22×`), `world_validation` `0.3933 ms` → **`0.1095 ms`** (`3.59×`), &
    `tick_ms` `1.2231 ms` → **`0.5980 ms`** (`2.05×`).
  - **Lock-free non-panic dispatch & cache-line alignment (`crates/engine_model/src/parallel.rs`, `instances.rs`)**:
    adds `#[repr(align(64))]` on `WorkerSlot`/`CompletionBarrier`, skips the
    per-dispatch `panic_slot.lock()` via `has_panic: AtomicBool` on 100% of
    non-panicking dispatches, widens bounded `SPIN_ITERATIONS` (`256` → `2,048`)
    for warm back-to-back frame stages (`0` added `unsafe`), and adds a
    `norm_sq` fast-accept guard in `instances.rs` skipping `libm::sqrt` for
    valid unit quaternions with exact `libm::sqrt` boundary fallback.
