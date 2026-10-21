# First project build measurements

`scripts/check-first-run-builds.py` measures a first development publication of
an existing counter fixture. It copies authored source files only. It does not
scaffold a game, borrow publications or share a Cargo target between projects.

The cold condition means the destination has no `.engine/target` before the
command starts. Cargo registry downloads, the pinned toolchain, OS page caches
and driver caches remain warm. A seeded condition also starts with no target;
the build command copies an explicitly selected compatible donor into a new
private target, then runs Cargo and the ordinary publication checks. The whole
command clock includes seed admission and copying. Neither condition measures
first-time tool installation or network download latency.

Freeze the SDK and fixture while comparing conditions. Run compiler work
sequentially and inspect free disk first. Two approximately 5 GiB targets need
about 12 GiB of task-owned cache headroom, in addition to the required free-space
reserve. Do not clean or copy an active user's target. The first command retains
its specific owned cache only to supply the second command:

```sh
python3 scripts/check-first-run-builds.py \
  --fixture EXISTING_COUNTER_FIXTURE \
  --output test-results/first-run-builds/NEW_COLD \
  --label compile-cold --keep-build-cache
python3 scripts/check-first-run-builds.py \
  --fixture EXISTING_COUNTER_FIXTURE \
  --output test-results/first-run-builds/NEW_SEEDED \
  --label private-seed --multiplier 27 --check-refusals \
  --cache-source test-results/first-run-builds/NEW_COLD/project
```

Use the same current SDK, CLI, source fixture and dev profile for both commands.
`--multiplier 27` changes the existing counter's numeric speed multiplier before
timing. It records the source hashes and expected value bounds, checks the
compiled behavior, and requires a simulation identity distinct from the donor
when its game source differs. This exercises a different factory while
adding no game rules. Record the small source difference when comparing time;
these two conditions are not byte-identical game sources. Omit the option for an
identical-source cache comparison, or use the same multiplier in both conditions.
The donor must remain a current ready project with its private target present.
`--cache-source` requires an actual `seeded` receipt; a refused donor does not
silently count as a successful seeded measurement. The CLI's cache hint remains
optional; see [build identities](build-identities.md).

Each report retains the CLI hash, platform, logical CPU count, load averages,
whole-command and phase clocks, actual Cargo artifact counts, cache and payload
bytes, and unchanged-publication reuse. Load averages include the compiler work;
coordinating these task builders does not control unrelated OS applications.
Cargo `compiled_artifacts` counts emitted target artifacts rather than unique
crates. `bindgen_and_staging` can include waiting for concurrent native Cargo;
use the separate `package_bindgen` phase to attribute packaging time.

After timing, the existing declared-suite verifier checks complete native/Wasm
state without numeric tolerance or removed fields, native and Wasm JSON save
continuation, and native-save import into Wasm. The report also records first
build plus suite/replay elapsed time. Final source freshness is required. These
checks add no game rules. They establish the measured fixture's behavior, not
the safety of arbitrary trusted Cargo build scripts or a broad workload speedup.

The harness stops owned process groups and calls `finish_proof` from `finally`.
The seeded run normally removes its compiler cache. After the investigation,
inspect and clean the retained donor with the bounded offline operation:

```sh
python3 scripts/clean-build-artifacts.py --project test-results/first-run-builds/NEW_COLD/project
python3 scripts/clean-build-artifacts.py --project test-results/first-run-builds/NEW_COLD/project --apply
```

Reports, source fixtures, saves and selected publications remain. Cleanup
failures are failures in the harness report. See [storage policy](build-storage.md).

## First browser submission

The build harness does not include browser launch in its compiler timing. For
an already running local service serving the measured dev publication:

```sh
node scripts/check-first-run-browser.mjs \
  --url http://127.0.0.1:4180 --build-id PUBLISHED_BUILD_ID \
  --output test-results/first-run-builds/NEW_BROWSER
```

This opens fresh contexts on WebGL and WebGPU, verifies the packaged Studio
build stamp, waits for a submitted frame, and retains screenshots and browser
errors. It records browser navigation-to-submission and harness observation
latency separately. A submitted frame does not establish GPU completion,
display latency, physical OS input or audible output. The service and selected
publication must stay unchanged during the run.

## Recorded scope

The October 20 initial probe used the existing packaging-loop counter fixture
at SDK commit `8de8951`. Its first coherent dev build took 212.122 seconds:
native Cargo 124.430 seconds, Wasm Cargo 82.102 seconds, and bindgen 5.024
seconds overlapping native compilation. Native emitted 192 compiled/50 fresh
artifacts; Wasm emitted 238 compiled/0 fresh artifacts. Its private target used
5,211,774,976 allocated bytes. Exact state and serialized-save checks passed.
This initial probe identifies compiler output reuse as the useful next step;
it is not a same-revision cache speedup comparison. Final comparison evidence
is in [the portable acceptance report](first-run-builds-acceptance.json).

The final local macOS pair used the same CLI hash, dev profile and all 1,917
SDK input hashes. The cold fixture retained multiplier 26; the seeded fixture
requested 27 before timing and proved that distinct compiled behavior:

| Work                            | Empty private target | Compatible private seed |
| ------------------------------- | -------------------: | ----------------------: |
| Whole coherent build            |            127.629 s |                12.865 s |
| Native Cargo                    |             67.820 s |                 2.790 s |
| Wasm Cargo                      |             55.332 s |                 3.626 s |
| Cache admission/copy            |        Not requested |                 3.497 s |
| Native compiled/fresh artifacts |             192 / 50 |                 2 / 240 |
| Wasm compiled/fresh artifacts   |              238 / 0 |                 2 / 236 |

Elapsed time fell 89.9% in this one pair with the compatible donor, including
copying 1,809,738,762 bytes across 3,252 independent files. It is not a
general speedup estimate. The first-ever build without a donor still compiles
dependencies. Registry/toolchain/OS caches remained warm, and unrelated OS load
was uncontrolled. Native and Wasm payload sizes were 65,112,208 and 46,684,078
bytes in both conditions.

Both conditions passed complete native/Wasm state and serialized-save checks.
A later 27-to-28 code edit passed exact replay, same-build continuation,
old-checkpoint rejection, bounded game/wrapper recompilation, identity-binding
failures and compiler-failure recovery. Its build took 7.391 seconds, with
verified replay completing in 9.095 seconds. This is also one sample.

The seeded publication submitted first frames in 1.284 seconds on WebGL and
1.067 seconds on WebGPU in fresh Chrome contexts. These navigation clocks exclude
service and browser startup and establish submissions, not GPU/display completion.
The initial observer incorrectly required the asynchronous Studio build poll to
finish before the first draw; its failed report remains beside the corrected
passing retake. Sandbox loopback access was required. The root `engine serve`
wrapper returned child exit 74 in this harness; the accepted proof used the
matching direct compiled service and packaged web directory, then stopped its
owned process group. No wrapper fix is claimed by this historical measurement. The later
[public serve/dev lifecycle proof](serve-lifecycle.md) documents the wrapper fix
and its separate acceptance. The exact launch arguments and
scope are retained in the acceptance report.

Peak observed task-owned compiler storage was 7,284,690,944 bytes. Both final
compiler caches and the earlier reference cache were removed through bounded
cleanup after children stopped. Sources, reports, saves, screenshots and three
selected/recent final publications remain; existing user caches were untouched.

`--check-refusals` additionally exercises a busy donor, synthetic stale donor
metadata, mismatched destination manifest and a self donor through the real CLI.
It forwards Cargo metadata to the real tool and deliberately rejects Cargo build
before compiler jobs start. These bounded POSIX probes check refusal and fallback
control flow; they do not claim successful cold fallback compilation. Their
temporary fixtures also use `finish_proof` cleanup.
