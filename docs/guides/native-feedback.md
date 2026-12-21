# Native gameplay feedback

After a gameplay Rust edit, use a native headless scenario for the first useful
assertion. This compiles the project's **dev native application only**, then runs
the existing scenario and optional JSON save-continuation checks:

```sh
target/debug/engine feedback --project /absolute/game \
  --request /absolute/game/tests/advance.scenario.json --timeout-ms 10000
```

The request is the ordinary [scenario request](scenario-feedback.md). Check
`result.passed`; failed assertions also give the CLI a nonzero exit status.
`result.scenario` contains the usual result, including the selected response mode
and `continuation` when requested. `scope:"native_feedback"` and
`acceptance:false` distinguish this local check from full verification.

MCP `engine_feedback` and HTTP `POST /api/feedback` call the same `Project` method.
Their request is `{"scenario": SCENARIO_REQUEST, "timeout_ms": 10000}`; the deadline
is optional and accepts 100–1800000 milliseconds. HTTP retains the 10000-tick cap.
The deadline covers game registration, validation, startup and stepping in the
worker, including source rechecks. Cargo compilation is outside this deadline.
The deadline is wall-clock time over the whole worker, and a dev worker slows
several-fold on a loaded host, so budget a long batch or replay for the loaded rate
rather than the unloaded one. While the worker runs it holds the project's build
selection, so a long deadline also delays other builds of the same project.
Game code remains trusted Rust; process supervision is not a security sandbox.

Add [scenario `ui_observations`](scenario-feedback.md#observe-live-ui-at-input-boundaries)
to assert live HUD text, visibility, geometry and interaction eligibility at chosen
input-frame boundaries. These use the same running state and save continuation;
no Wasm build or player window is needed. Authored pre-startup layouts remain
available through [native authoring](native-authoring.md).

For visual feedback, add [`--captures CAPTURES.json`](native-feedback-capture.md)
to a single request. This opts into the shared native offscreen renderer and UI
painter at requested input boundaries. Ordinary feedback opens no GPU devices.

## Smaller workers for Rust gameplay edits

Workshop and new projects created by `engine new PATH --template game` link a smaller native executable for private `feedback` and
`feedback-session` builds. After a gameplay edit, the linker and the OS have
less code to process before the scenario can run. The coordinator still
prefers a verified dev publication when one matches. Authoring, play and
publication use the full application binary.

To enable this in an existing project, add this target to the native wrapper's `Cargo.toml`. If the
wrapper already has a `[features]` table, add the empty feature to that table.

```toml
[features]
engine-feedback-worker = []

[[example]]
name = "engine_project"
path = "src/feedback.rs"
required-features = ["engine-feedback-worker"]
```

In `app_native/src/feedback.rs`, pass the same factory as the full native
wrapper. Both one-shot and session workers use the ordinary supervised
startup, scenario, capture and checkpoint paths.

```rust
fn main() {
    engine_cli::feedback_entry_with_application(game::application);
}
```

The CLI discovers the target from locked Cargo metadata. It uses the full
wrapper when the target is absent, the marker feature enables other features,
or the wrapper declares dev dependencies. Cargo includes dev dependencies
when building examples.

On one Mac, nine matched Workshop Focus-duration edits took 2.166 s median
with the full wrapper and 1.917 s with the compact worker. All nine pairs
compiled two Rust artifacts per edit and returned identical gameplay and save
continuation results. These measurements cover edits after the first build.

With the starter Cargo profile, the same nine Workshop edits took 2.669 s
median with the full wrapper and 2.113 s with the compact worker. All nine
pairs were faster. Two cold comparisons compiled 244 artifacts each time.
The compact and full workers took 257 s and 241 s in the first comparison,
then 244 s and 286 s when the run order was reversed. The cold runs showed
no consistent winner on this shared machine.

To compare the compact and full workers, use a coordinator that predates
compact worker selection for `PREVIOUS_CLI`. The helper alternates the two
coordinators on the same disposable Workshop project. It compiles a neutral
edit before each timed edit and compares the complete scenario and save
continuation for identical inputs.

```sh
python3 scripts/check-workshop-edit-loop.py --cases rust --samples 9 \
  --compare-engine PREVIOUS_CLI --output NEW_DIRECTORY
```

## Check successive scene edits

Start `engine feedback-session --project ROOT` and keep its stdin and stdout pipes
open. After writing each scene edit, send one JSON line containing a
`FeedbackRequest`. Read one reply before making the next edit. For example:

```json
{"scenario":{"path":"scenes/main.scene.json","ticks":1,"checkpoint_at":0,"assertions":[{"path":"/tick","op":"eq","value":1}],"response":{"mode":"compact","paths":["/tick"]}},"timeout_ms":10000}
```

For repeated HUD or scene screenshots, include a `captures` array in the
request line and choose fresh PNG paths for every edit. Each request creates
its own offscreen renderer and a fresh simulation. The first capture after
CPU-only admission checks for a capture-capable dev publication or builds the
GPU worker. Subsequent CPU or screenshot requests can reuse that worker.
See [capture boundaries and output paths](native-feedback-capture.md).

Check `ok` and `result.passed` on **each reply**. A failed gameplay assertion
has `ok: true` and `result.passed: false`. The first request admits a current
retained dev publication when eligible, or runs the ordinary native dev build. A repeat request with verified compiled inputs reports
`build_route: "reused"`, zero Cargo time and `cargo_output: null`. When code,
the dependency graph or build configuration changes, the next request takes
the `"cargo"` route. Projects with conservative dependency fallbacks take that
route on every request. Failed compilation returns an error.

Each request reads the current scene and its dependencies, starts a fresh
simulation, and performs the usual assertion and checkpoint continuation checks.
The coordinator and worker each recheck their own build inputs. A change detected
during execution rejects the result. The worker has a per-request deadline and
dies when the coordinator disappears. Trusted game code can retain Rust globals
in that process. Use the one-shot command for games that need fresh process
globals on every edit.

The worker releases the project lock while the game factory reports its compiled
identities. An edit that finishes during the first check can enter the scenario
about to be prepared. After preparation, an edit to a pinned scene rejects the
request with `feedback_source_changed` in the worker error. Rerun against the
new revision. In a Workshop trial a guarded rename completed in 0.50–0.59 s
during each of the three held identity checks. Previously each writer was still
waiting when the test released the check after three seconds.

Close stdin to finish. The session also exits after 64 requests or two minutes
waiting for the next line. It releases the build lock between requests and uses
the project's existing native build cache. To measure first-request time and 12
matched repeat edits on a disposable Workshop copy, run:

```sh
python3 scripts/check-workshop-feedback-session.py --check-invalidation --output /tmp/workshop-session-proof
```

On a shared Mac, 12 matched Workshop edits took **0.82 s median** through a
warm session and **2.08 s** through one-shot feedback. Each pair alternated
which route ran first and produced identical state and checkpoint continuation.
The first request with an empty project cache took **18 min 52 s**, including
250 compiled artifacts. A second run with the private cache retained took 12.17 s
on its first request (two artifacts recompiled), then 0.72 s median per edit
versus 1.77 s one-shot. Both medians exclude the first request.

### Resume after compiler-cache cleanup

CPU feedback checks the game's retained dev publication before compiling,
including when `.engine/target` already contains Cargo artifacts. On a match,
the first session request, one-shot feedback and batches report
`build_route: "publication"`, the `build_id` and zero
`timings_ms.native_cargo`. Locked Cargo metadata still runs on admission. Later
requests on the same worker report `"reused"` with the pinned build ID.
The game's current scene and inputs are read on every request.

On a shared Mac, an empty Cargo target directory used to trigger a 274-second
rebuild of 244 artifacts for Workshop's Focus scenario. With the same dev
publication and empty directory, feedback returned in 5.03 seconds and left the
directory empty. With a fully warm Cargo cache, one-shot Focus feedback fell
from 1,001 to 825 ms and native authoring discovery from 1,312 to 738 ms
(medians of seven alternating pairs after warmup). A gameplay source edit
still compiled the game and native wrapper.

A warm session checks the compiled inputs and retained publication concurrently
when multiple cores are available. On the same Workshop publication, a one-tick
assertion with checkpoint continuation went from **445 to 401 ms**, and the
30-tick Focus scenario went from **494 to 450 ms**. Each median uses eleven
paired requests after warmup on one Mac. Changing either a Rust source or a
packaged stylesheet while preserving its size and timestamp rejected reuse.

Reuse requires an exact source match and a complete, verified dev bundle. A
missing or damaged bundle, changed build inputs, or conservative dependency
tracking takes the ordinary Cargo path. A change detected during gameplay
rejects that request. GPU captures compile their capture-enabled application.
A brand-new game without a dev publication can use the donor option below.

In one shared-Mac run of Workshop's 30-tick Focus scenario, the first session
request took 9.89 s, the repeat took 2.64 s and one-shot feedback took 2.82 s.
All three and the batch matched the published application's complete scenario
and save continuation. The compiler cache stayed absent throughout. Reproduce
this on an idle disposable copy using `scripts/check-retained-feedback.py`.

### Use an existing build to speed up the first request

If another trusted project has a current dev publication and still has its
compiler cache, pass its project directory when starting feedback:

```sh
ENGINE_BUILD_CACHE_SOURCE=/absolute/compatible-project \
  engine feedback-session --project /absolute/game
```

With an absent destination target, the first request can copy compatible host
dependencies into the game's private cache. Cargo compiles the game's own
packages and checks the copied fingerprints. This also works for one-shot
feedback and native authoring. Read `result.build_cache_seed` for admission,
copied bytes/files, or the reason the hint was skipped. A warm session request
reports `not_needed`. An unavailable donor falls back to the ordinary build.

Both projects must use the same SDK and compatible Cargo manifests, lockfiles
and build configuration. The [seed admission rules](../architecture/build-identities.md#optional-private-dependency-seeding)
also cover donor freshness, locks, compiler identity and storage limits.

To reproduce the comparison, run the following with the pinned Wasm toolchain
installed. The fixture measures matching native first requests on two disposable
Workshop copies. It prepares the dev donor separately, changes the game rules
between the donor and recipient, checks save continuation, and cleans both caches.

```sh
python3 scripts/check-workshop-feedback-seed.py --output /tmp/workshop-feedback-seed
```

In one matched Workshop run on a shared Mac, the first request took **1,066.32 s
cold** (250 compiled artifacts) and **14.86 s with a compatible donor** (2
compiled, 248 fresh). The latter includes 3.65 s for admission and copying
1.01 GiB across 2,005 files. Both paths ran the edited rules and returned the
same scenario result and save continuation. Preparing the donor's dev
publication from its warm native cache took a separate 718.69 s. The benefit
applies when a compatible donor already exists.

## Keep scene and HUD edits fast

Load editable scenes and prefabs as files. A Rust `include_str!` or
`include_bytes!` makes the referenced content a build input, including when
the macro is inside a test module. For unit tests, load the file at test
runtime using a path relative to `env!("CARGO_MANIFEST_DIR")`.
Keep compile-time includes for data you intend to embed in the binary.

For a warm content-only edit, check `result.cargo_output.messages.compiled_artifacts`.
It should be zero when the compiled inputs and native feature set stay the same.
Check the assertion against the new value or compare the requested HUD pixels.
A fresh executable hash by itself cannot show that the edit took effect.

Run the [Workshop edit check](../../scripts/verify/check-workshop-edit-loop.py) on a fresh
output directory to measure the command from writing the edit through receiving
the assertion or PNG.

```sh
python3 scripts/check-workshop-edit-loop.py --output /tmp/workshop-feedback-run
```

The check warms each route, then changes its input three times. It checks the
edited value, save continuation, screenshot receipts, and the identities and
Cargo compilation counts. The JSON report records the worker's build route,
individual wall times and Cargo commands. With `--owned-project`, run the check
in the environment used to build the retained publication. The helper preserves
the caller's `WASM_BINDGEN` setting, which participates in build identity even
for a native request. On one Workshop run after cache cleanup, preserving that
setting reduced first scene feedback from 278.5 s and 244 compilations to 0.92 s
and zero compilations. All four edited scene results and their save continuation
verdicts matched. A fresh project still requires a first build.

Add `--check-invalidation` to change Rust or a literal dependency
after startup admission while preserving file size and timestamp. On macOS it
also checks a freshly compiled worker before a warm launch link exists. It edits
its source and replaces its executable in separate runs, then checks replacements
of both Cargo's executable and the launch link after a successful warmup. Each
mutation must reject the result. The check restores the inputs and removes its
private project cache.

To compare coordinator versions on a busy machine, keep a copy of the previous
CLI and alternate versions on identical edits. Both use the current SDK and
the same worker binary. The report checks executable, source, state and pixel
hashes for each pair and records each command's wall time.

```sh
python3 scripts/check-workshop-edit-loop.py --cases scene hud --samples 5 \
  --compare-engine /path/to/previous/engine --check-invalidation --output /tmp/workshop-comparison
```

On one shared Apple M5 Pro, the following medians used the same private cache
for both revisions. First-time compilation was excluded.

| Workshop edit | Before | After | Rust artifacts compiled per edit |
| --- | ---: | ---: | ---: |
| Carriage roughness to assertion | 5.79 s | 4.21 s | 2 → 0 |
| Focus HUD color to 801 × 450 Metal PNG | 6.04 s | 4.43 s | 2 → 0 |
| Rust Focus duration to behavior assertion | 5.51 s | 5.65 s | 2 → 2 |

For the scene edit, native Cargo fell from 1.49 s to 0.24 s. The remaining
worker round trip took 2.38 s and the coordinator's integrity checks took 1.27 s.
Across 12 observations per implementation on identical source bytes, source
inspection fell from 410 ms to 374 ms with the same identity. Warm content
feedback still exceeds the 1 s assertion and 2 s image targets on this machine.

A follow-up measured command-local dependency resolution on the same Workshop
edits. The old and new CLIs ran in both orders on one warm project cache. Each
column pools six timed edits per row, excluding warmups.

| Workshop edit | Full resolution at each check | Reuse resolution within the command |
| --- | ---: | ---: |
| Carriage roughness to assertion | 3.27 s | 2.74 s |
| Focus HUD color to Metal PNG | 3.87 s | 3.06 s |
| Rust Focus duration to behavior assertion | 4.56 s | 3.92 s |

Host load varied. The first block pair took 3.10 s then 3.22 s for the scene
edit. In the reversed pair the new CLI took 2.40 s and the old CLI took 3.50 s.
All corresponding edits produced identical state hashes and HUD pixels.
On identical source bytes, resolving the graph took 367 ms and rechecking it
took 112 ms (six samples each).

In a subsequent macOS worker trace, serializing the 338 KB request took
5–7 ms and hashing the 79 MB executable took 34–36 ms. Cargo replaced the
output file on each of four fresh builds. Writing the request to the first
worker launched after each build took 1.78–2.42 s. Launching the same file
again brought the write down to about 3 ms.

With verified links, the Workshop scene edit median fell from 3.13 s to
2.46 s and the HUD edit to Metal PNG fell from 2.47 s to 1.93 s. Each route
was faster in all five alternating pairs on the shared Mac. Scene worker
round trips fell from 1.95 s to 1.16 s. All ten pairs matched state hashes
and compiled zero Rust artifacts. Each HUD pair also matched pixel hashes.

A later Workshop run isolated the factory identity check by alternating both
implementations in the same worker binary on 12 matched scene edits. The three
checks together fell from 257 ms to 116 ms (medians). Across nine pairs of
standalone probes, one check fell from 81 ms to 36 ms. Constructing the old
catalogs took only 7 ms per probe. Reading both IDs from one factory registration
also avoids registering the whole game a second time. End-to-end scene feedback
fell from 2.25 s to 2.06 s on the shared Mac, with eight of 12 edits faster.
Every pair returned the same state hash and compiled zero Rust artifacts.

For one-shot feedback from a retained dev build, the worker checks source bytes
and its executable concurrently at admission and again before returning. On one
Mac, ten alternating Workshop scene edits measured 714 ms versus 641 ms median.
Ten HUD edits through Metal screenshot delivery measured 823 ms versus 740 ms.
Both coordinators launched the same worker binary. All 20 pairs produced identical
scenario and save results, and the HUD PNGs matched byte for byte. Replacing
the executable or changing the game source during a run still rejected its result.

To isolate the next delay, five instrumented coordinator runs timed the source
inventory and executable reads separately. The three inventories together took
406 ms median. File reads accounted for 232 ms, source hashing 61 ms, Rust
include checks 53 ms, and traversal and bookkeeping 56 ms (separate medians).
Six executable digests in the coordinator process took 268 ms, including the
supervisor's pre-launch check.

Concurrent SDK source reads alone took scene feedback from 2.68 s to 2.35 s
median. After also overlapping independent build checks, a second set of 12
alternating, matched Workshop edits measured **2.75 s to 1.80 s** on the shared
Mac. All 12 pairs matched state and executable hashes and compiled zero Rust
artifacts. All were faster, and 11 finished under two seconds. To repeat the
current edit measurement and exercise mid-run source and executable replacements:

```sh
python3 scripts/check-workshop-edit-loop.py --cases scene --samples 12 \
  --check-invalidation --output /tmp/workshop-integrity-run
```

## Check a batch with one build

```sh
target/debug/engine feedback --project /absolute/game --batch \
  --request /absolute/game/.engine/scratch/batch.json --timeout-ms 30000
```

The batch file contains explicit, named scenarios:

```json
{
  "cases": [
    {
      "id": "advance-and-restore",
      "scenario": {
        "path": "scenes/main.scene.json",
        "ticks": 60,
        "checkpoint_at": 17,
        "assertions": [{ "path": "/tick", "op": "eq", "value": 60 }],
        "response": { "mode": "compact", "paths": ["/tick", "/fault"] }
      }
    }
  ]
}
```

MCP `engine_feedback_batch` and HTTP `POST /api/feedback/batch` take that object
plus optional `timeout_ms`. CLI `--timeout-ms` takes precedence over a value in
the file. The capability is `feedback.native_batch`.

Each invocation resolves dependencies and builds native dev once. One supervised
worker pins every case's scene or world before any case starts, then creates a
fresh `Simulation` or `WorldSession` for each case. Cases with the same mode and
authored path share the validated immutable source model within that admission.
Each case still validates its own inputs, seed, assertions and checkpoint request.
Runtime entities, resources, input state and save continuations are not carried between cases. Trusted Rust
process-global state is shared, as in the ordinary test suite; this is not
process isolation between cases. No persistent worker, new cache, or paired
publication is created.

The deadline covers the **entire worker**, including registration, admission,
all cases and final source checks. It is not renewed per case. Stopping the
coordinator closes the parent-lifetime pipe and stops the worker, even in a stuck
callback. Timeout, cancellation or invalidation produces no completed batch
result. Compilation is outside the worker deadline.

All original source observations, compiled identities and executable bytes are
rechecked before returning. Admission and final checks reread each distinct
original source observation under the normal project and scene locks. For scene
cases, exact byte hashes avoid reparsing unchanged content; changed bytes, missing
files and pending transactions invalidate the result. Session checks still resolve
the full graph and validate its assets. There is no reuse across invocations.
The ordinary declared test suite uses the same preparation and recheck path.
A change to a later case's scene while an earlier case is running invalidates the
batch; later cases never silently adopt a newer scene. Requests are embedded immutable values read once, not references to live
scenario files. This explicitly selected batch does **not** claim coverage of
`engine.toml.tests`; full verification still pins the declared suite separately.

Bounds: 1–50 cases, unique nonblank IDs of at most 128 UTF-8 bytes, at most 100000
total requested input ticks (10000 over HTTP), a 100–1800000 ms worker deadline and an
optional `validation` policy (`"full"`, or `{"periodic": 1..=600}` for scene scenarios).
Save continuation may execute additional simulation steps. Retained case evidence
is limited to 96 MiB; use compact responses for large batches. Oversized evidence
fails the batch instead of dropping cases or claiming partial success.

The result has `scope:"native_feedback_batch"`, `acceptance:false`, `case_count`
and ordered `cases`. Each case retains its `id`, `elapsed_ms`, `outcome` and either
`result` or `error`. Assertion failures and returned runtime errors allow later
cases to run; panics and stuck callbacks abort the worker. Overall `passed` is
true only when every case passes. The CLI exits nonzero otherwise.

`timings_ms` reports dependency resolution, native Cargo, coordinator integrity
checks and worker round trip. On multicore hosts, the coordinator overlaps Cargo
metadata validation with its initial source observation. Both finish before
compilation, so `dependency_resolution` and `coordinator_integrity` can overlap.
After Cargo exits, the coordinator rechecks the sources while hashing its output.
When macOS uses a launch link, the worker hashes both executable paths at each
verification boundary before calling the factory. Use `total` for elapsed time.
Nested worker timings separate registration,
admission, execution and source rechecks. `preparation` and
`admission_source_recheck` are subregions of admission, allowing repeated-source
work to be measured separately from build/executable integrity checks.
`timings_ms.worker.application_identity` sums the time spent reading and checking
the factory's simulation and authoring IDs before preparation, after preparation
and after execution. It overlaps admission and the final recheck and excludes
executable hashing. Worker
phases are part of round-trip time, not additive to it. The legacy `scenario`
region also includes final coordinator rechecks. These timings describe headless feedback, not frame rate.

Repeat the comparison on the existing owned counter fixture:

```sh
python3 scripts/check-native-feedback-batch.py \
  --owned-project test-results/EXISTING_COUNTER_PROJECT \
  --output test-results/NEW_BATCH_CHECK --controls
```

The helper compares 1, 10 and 50 cases, alternates route order between samples,
checks exact repeated state hashes and save continuation, and reports cold warmup
separately. Add `--mode batch --mixed-scene scenes/stress.scene.json` to alternate
with another existing scene and compare each result with its own single-case
reference, including save continuation. `--controls` temporarily edits the owned fixture to check stale-code
rejection, failed builds, per-case errors, concurrent edits, deadlines and parent
cancellation. It restores source bytes and runs storage cleanup in `finally`.
Use `--keep-build-cache` only for an immediate follow-up. Shared-host measurements
are not isolated performance guarantees. Native/Wasm verification remains the
acceptance gate. See the [recorded comparison and failure checks](../evidence/native-feedback-batch-acceptance.json)
for measured timings, build identities and cleanup. The follow-up
[source-preparation acceptance](../evidence/scene-preparation-acceptance.json) records batch-local
reuse, mixed-scene results, deletion checks and native/Wasm save parity.

## Faster long replays: periodic validation

Most of a dev tick is complete-world validation. A single or batch request may add
`"validation": {"periodic": N}` (N in 1..=600; the CLI flag is `--validation periodic:N`,
`--validation full` is the default) to run the policy of
[validation-policy.md](../architecture/validation-policy.md): full validation at its forced points,
component-local checks of every written value in between. Each scene run, the original
and its `checkpoint_at` continuation, gets one complete-world check before its result is
read. N = 300 is the policy release mobile builds run. On long replays and deep-state
scenarios this is several times faster on the same dev build. The response's top-level
`validation` is the policy the worker applied (`"full"` or `{"periodic": N}`).

Limits, stated exactly:

- Saves and identities are unaffected: the policy never enters a catalog, checkpoint,
  save, `state_hash` or identity.
- Results and digests are identical whenever full validation would not fault.
- A fault full validation would report at step k is reported up to N-1 steps later (at
  the next forced point or the closing check), with that step's message.
- A violation written and repaired between two full points is not reported.
- UI observations, playtest hashes, `checkpoint_at` snapshots and frame captures in the
  middle of a run read worlds that passed only the component-local checks. Captures are
  allowed under periodic validation.
- A violation still present when a run reaches `checkpoint_at` or a playtest pause toggle
  is not reported as the run's fault: the checkpoint (or pause candidate) validates fully
  and returns an error before the closing check runs. A batch case then gets outcome
  `error` instead of `failed`, and a single request returns a top-level error with no
  scenario result, snapshot or assertion evidence. Nothing passes falsely; tracked as
  EI-857.

It applies to scene scenarios only: world sessions and platform scenarios are refused
with `feedback_validation` before any build. An `every` outside 1..=600 is rejected
while the request is parsed, also before any build, with `invalid_request` (MCP:
`invalid_arguments`). `engine test`
and `engine verify` always run full validation; keep final acceptance on them.

## Freshness and cache ownership

The coordinator resolves the locked dependency graph, rejects path dependencies
outside the project/SDK and observes current source and build settings. It uses
the same pinned toolchain, dev profile, factory identities and private
`.engine/target` as ordinary builds. Cargo decides dependency reuse; feedback
never runs a last-good executable after a failed compilation. This route needs
native Rust prerequisites, not wasm-bindgen or an installed Wasm target.

In a single feedback command, the coordinator and worker each resolve the source
dependency graph once. Each later check enumerates the current source trees and
hashes their bytes, including external local crates, literal includes and Cargo
configuration. It also checks the declared build environment, implicit build
scripts and the original path segments for symlinks. This lets each process reuse
its parsing decisions for identical inputs. A changed input invalidates the
original request even when the edit preserves file size and timestamp. The plan
expires when the command ends.

On macOS, a fresh Cargo build can replace its output file with identical bytes.
The first launch of each replacement can take much longer than a repeat launch.
Feedback keeps one hard link beside the private Cargo executable for CPU checks
and one for captures. `result.worker_launch` reports `cargo_artifact` for a
direct Cargo launch, `verified_link` for a matching warm link, or `publication`
for the retained executable. The publication route runs directly from its bundle. In game code, `current_exe()` can report the sibling link's
name during feedback. The worker and coordinator check both executable paths on
linked runs. A changed binary must complete a direct run that confirms its
digest before it can supply a new link. Older workers and filesystems without
usable hard links use the direct path. Project cache cleanup removes the links.

A build-selection guard serializes managed builds through execution. The child
checks the compiled simulation/authoring identities and observes the scenario's
original content. Source locks are released before callbacks. Fresh source,
executable and scenario checks run again after execution; changed inputs invalidate
the result instead of repinning it. File timestamps alone do not establish source
freshness. The hidden worker uses the existing bounded, deadline-supervised
process protocol. A guarded `main_entry_with_application(game::application)`
wrapper arms the parent-lifetime channel before invoking the factory.

Feedback writes Cargo artifacts, but **does not create or select a publication**,
change `build-status.json`, refresh authoring guards, or update a running Studio
service. Existing selected builds may therefore remain stale afterward. Normal
`scenario`, `test`, discovery, export and verification retain their existing
coherent native/Wasm build and freshness contracts. Feedback artifacts live in
the already owned Cargo cache; there is no separate retained build history.

To discover and wire new contracts before Wasm compilation, use the explicit
[native authoring](native-authoring.md) route. It shares the native build path and
existing guarded scene transactions; it does not refresh the selected browser.

Exact saves remain bound to the simulation identity, runtime catalog and initial
content. Dev feedback is not a release-save migration path. The ordinary
`checkpoint_at` scenario check serializes and restores state in the same build;
changing simulation code does not make old checkpoints compatible.

## Acceptance and measurement

After local feedback passes, run the matching-build gate:

```sh
target/debug/engine verify --project /absolute/game --mode iteration \
  --output /absolute/game/.engine/evidence/NEW_DIRECTORY
```

This still builds both runtimes and checks exact native/Wasm state and save
continuation. Use full target verification for rendering, input, audio and device
behavior. Ordinary headless feedback establishes none of those device properties;
optional captures establish only the recorded native GPU images.

The repeatable edit check uses an explicitly owned existing counter fixture:

```sh
python3 scripts/check-native-feedback.py \
  --owned-project test-results/EXISTING_COUNTER_PROJECT \
  --mode native --output test-results/NEW_NATIVE_FEEDBACK
```

It warms one private cache, changes the multiplier before every timed sample
(including same-size/mtime edits), checks gameplay assertions and JSON save
continuation, probes compiler failure, a well-formed stale factory identity, stuck registration,
concurrent code/scene edits and missing wasm-bindgen, then restores the source. It checks that
native feedback leaves the selected publication unchanged. `--mode paired`
measures the ordinary scenario path. Cold warmup and restoration are excluded
from the sample median. Load averages are retained; shared-host wall times are
observations, not isolated performance guarantees. All owned child groups are
reaped and `finish_proof` runs in `finally`. Retain the cache only with explicit
`--keep-build-cache` for an immediate follow-up, and clean it afterward.

The [acceptance record](../evidence/native-feedback-acceptance.json) records the existing
fixture and source hashes. On the recorded shared Mac, three changed-code
samples using the same SDK measured a 5.406-second median through ordinary
paired `scenario` and 3.262 seconds through `feedback` (39.7% lower observed wall
time). Cold cache warmup is excluded. The paths ran sequentially under changing
host load; this is evidence of this fixture's edit loop, not an isolated benchmark
or a claim about runtime frame rate. Each native sample compiled only the game
and native wrapper, with no Wasm or packaging phase. Paired verification remains
mandatory for acceptance.
