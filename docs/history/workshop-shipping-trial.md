# Workshop authoring-to-package trial

October 24, 2026. The existing Kinetic Workshop game was used to repair a responsive
HUD, verify a complete run with saved continuation, and package the result. No new
game or runtime primitive was added. The executing agent already knew the engine;
this is integration evidence, not a fresh-agent evaluation or a Godot benchmark.

**Web acceptance passed on both backends, and native macOS acceptance passed.**
The relocated Workshop package restored an exact paused save in a second process
and resumed in a third. The separate SDK fixture passed GPU/audio, modal/drag,
save/relaunch and exact Wasm replay checks. The [record](../evidence/workshop-shipping-trial.json)
pins source hashes, timings, reports and limits, including the earlier failed attempts.

## Findings and repairs

- At 844×390, the original status column overflowed and clipped the shot counter
  and instructions. A guarded `engine apply` scene replacement uses a compact
  intrinsic-height column and shared measured text. All three authored and live
  viewport checks now pass without diagnostic allowances. The content generator
  uses the same composition, so regeneration preserves the repair.
- The example had no browser gameplay hook or complete-win scenario in its
  declared suite. A 1,000-frame keyboard tape now checks six deliveries, held
  launch semantics and a checkpoint at input frame 450. The browser hook uses
  keyboard/pointer events to complete all six deliveries, save while paused,
  reload the page, compare the entire restored snapshot, continue to victory,
  restart and deliver again.
- The verifier's compact error omitted the three useful UI diagnostics stored
  in its nested report. It now surfaces up to eight bounded causes with entity,
  scene and viewport context. Report/message bounds and explicit truncation are
  preserved. Twenty-two orchestration tests pass, including empty stderr,
  malformed cases, oversized diagnostic lists and failure coverage.
- An unchanged build appeared stale when a read-only command omitted
  `CARGO_BUILD_JOBS=2`. Restoring that environment restored fresh status without a
  build. The example now documents consistent environment setup. Cache identity
  rules were not weakened; separating execution policy from semantic compiler
  inputs needs its own safety analysis.
- The native modal acceptance tape sent presses on capture-reset boundaries and
  compared post-step state against the previous painted UI frame. Named samples
  now settle those boundaries before observing transitions. The original routing,
  focus, blocked-input and replay assertions pass; no runtime behavior changed.

## Measured workflow

| Observation | Seconds |
| --- | ---: |
| First development build, absent project cache | 478.8 |
| Baseline stages through the detected UI failure | 610.6 |
| Repaired development build, warm cache | 7.9 |
| Complete repaired iteration verification | 29.7 |
| First release export, absent release cache | 393.7 |
| Repeated export, verified release reused | 4.4 |
| Final full web verification including both browser hooks | 54.8 |
| Native package build, relocation and save/relaunch acceptance | 368.4 |

Whole-workflow figures sum recorded stage durations. These are individual runs
with different cold/warm conditions and suite scope, not a statistical speedup
claim. The warm repaired build compiled two project artifacts per target and
reused SDK dependencies. The final export reused native, Wasm and web artifacts.

The final scripted continuation retained 391 profiled frames per backend:

| Host CPU elapsed observation | WebGL | WebGPU |
| --- | ---: | ---: |
| Frame p95 | 3.9 ms | 3.7 ms |
| Frame maximum | 4.1 ms | 4.0 ms |
| Simulation p95 | 1.9 ms | 1.9 ms |
| Discarded simulation time | 0 s | 0 s |

This is a short instrumented macOS browser run, including automation and elapsed
CPU submission work. It is not GPU duration, a sustained performance gate,
physical-phone evidence or a comparison with another engine. Screenshot review
confirmed readable HUD text and controls; the landscape playfield is still
visually cramped. Passing layout diagnostics does not establish artistic quality
or comfortable playability.

## Repeat and resume

The [example README](../../examples/workshop-game/README.md#verify-a-change-and-package-it)
documents the public iteration and full verification commands. `verification.json`
selects three viewports and the browser hook; `engine.toml` declares all four
scenarios. Keep new output directories for every run and retain failures.

Raw evidence is in `test-results/workshop-shipping-20261024/`. The original failed
baseline, successful runs, guarded apply request/receipt, screenshots, profiles,
saves and standalone packages are retained. The project compiler cache was removed
through the bounded maintenance command after processes stopped: 10,114,129,920
allocated bytes. Selected publications remain, the SDK CLI still runs, and project
build status remains fresh under the recorded environment. Actual free-space
changes can differ on APFS.

The native package check used a fresh desktop compiler cache. After its processes
stopped, guarded maintenance removed another 1,614,802,944 allocated bytes from
`.engine/desktop-target`. Packages, saves, evidence, selected publications and the
SDK cache remain; build status is still ready and current. The
[native follow-up](../evidence/ui-native-acceptance.json) closes the accumulated UI records'
native gate while preserving their original fixture/browser/mobile scope.

These changes are on [PR #7](https://github.com/alexmeckes/kiln/pull/7).
The trial supports improving diagnosis and integration coverage before adding
another engine feature. Native scripted input and audio callbacks do not establish
physical-device coverage or audible speaker output; exported apps remain unsigned.
