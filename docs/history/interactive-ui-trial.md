# Fresh-agent interactive UI trial

On October 29, 2026, a fresh Sol agent extended the existing Kinetic Workshop
fixture without inherited conversation context or supplied API shapes. The task
was a state-changing button, cooldown visuals, an animated modal, input blocking
and save restoration. No new game was created.

## Result and implementation

The agent reused Workshop's Focus ability and saved timers. It added ready,
active and recharge button presentation, a Focus Guide modal with explicit Close,
and saved entry/exit motion. Game policy lives in `game/src/panel.rs`; the engine's
existing actions, themes, UI motion, runtime tweens and focus scopes supply the
behavior. The scene was published through native-authoring `scene.replace` with
the original scene, catalog and native context guards.

The first native scenario passed seven state assertions, all eleven requested
live UI observations and exact checkpoint continuation. It saves during panel
entry while Focus recharges, holds gameplay inputs through the modal and exit,
and verifies readiness and reactivation afterward. The complete restored UI
reports match the original continuation. No missing runtime primitive was found
during authoring. Device verification subsequently exposed integration defects
in modal overlap diagnostics and the native paused-load resume path; those are
tracked separately from the successful authoring result below.

See [interactive UI composition](../guides/interactive-ui.md) for the reusable pattern and
the [Workshop README](../../examples/workshop-game/README.md) for commands.

## Friction and fixes

| Finding                                                                                 | Change or interpretation                                                                                                                                                                                                                                                         |
| --------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| A valid modal reported overlaps with covered gameplay buttons                           | Shared layout computed overlap diagnostics before modal routing resolved control eligibility. Move diagnostics after routing; retain a negative control for overlapping eligible buttons inside the modal.                                                                       |
| Native load pauses while an open modal consumes the advertised Escape resume key        | Give the paused host's Escape resume control precedence over modal input, preserving the open panel. Running modal input retains its existing routing.                                                                                                                           |
| Existing verification helpers assumed exactly eleven Workshop scenarios                 | Require the named regression cases, accept suite growth, select every declared UI-observation case and retain exact complete-suite evidence checks. New negative controls reject missing cases, duplicate declarations and incomplete save comparisons.                          |
| The proof's command deadline was not forwarded into `engine verify`                     | A cold Wasm build hit the verifier's independent 1,800-second default despite a longer outer deadline. All three native-authoring/UI proof helpers now forward their explicit timeout. The failed run is retained; the retry uses the same cache and a fresh evidence directory. |
| Actions, style state, tween ordering and modal lifetime required reading several guides | Added one composition guide linked from the quickstart, UI guide and README. It explains game-owned eligibility, exit-animation input ownership and transient focus on load.                                                                                                     |
| Easing guides omitted implemented overshoot/spring variants                             | Corrected both sequence and runtime-tween guides, including their object-shaped JSON form.                                                                                                                                                                                       |
| Stale fixture lockfile blocked native authoring                                         | Updated only the required SDK dependency entries; retained existing registry versions. Documented explicit offline metadata repair before compilation.                                                                                                                           |
| Decimal color assertions differed from typed live reports                               | Derived exact `f32` expectations from authored constants. Both native and Wasm UI reports use the same widening path; observed reports and complete comparisons remain unchanged.                                                                                                |
| Default ten-second feedback worker timed out on the long scenario                       | Retried the read-only scenario with the supported explicit 120-second deadline. No assertion result was claimed from the timed-out run.                                                                                                                                          |

The agent also made ordinary navigation/request mistakes: the wrong initial
crate path, treating a UUID map as a list, a missing Python import, and using
system Python 3.9 instead of the generator's documented Python 3.11 requirement.
These were corrected and are not engine failures.

Changing a project-owned verification helper during a paired run correctly
invalidated that publication. Subsequent helper debugging used an external
scratch copy against explicitly historical binaries, then froze the strict
helper before rebuilding. Those diagnostic runs cannot substitute for final
current-build acceptance.

Browser helper debugging also found assumptions about separate styled-button
paint nodes, a background click that actually hit the modal's Close button, and
automation latency missing a short opening tween. These are verification-helper
errors, not runtime defects. The final check must retain strict routing, layout
and complete save-state assertions; diagnostic-only runs against historical
binaries are not acceptance evidence.

## Timing and build limitations

The recorded interval from initial task notes to the first fully passing native
scenario was **3,928.36 seconds (65 minutes 28 seconds)**. Initial documentation
reads were not individually instrumented. The machine was heavily contended by
unrelated apps, simulations and builds; this is not a controlled benchmark.

Two build intervals dominate that measurement:

- **1,277.42 seconds:** an obsolete build, deliberately stopped after the agent
  discovered it had started compilation before finalizing a minimal lock repair.
  The initial lock regeneration had upgraded unrelated dependencies. This was an
  avoidable agent sequencing error, not an engine delay to hide or attribute to
  UI authoring. Its processes were stopped before restarting.
- **2,237.69 seconds:** the successful cold native build against the final lock,
  with unchanged source and two Cargo jobs.

The remaining wall time includes authoring, source observation, public requests,
feedback and coordination. Work also occurred during compilation, so subtracting
build time does not produce an isolated authoring duration. No overall speedup is
claimed from the documentation or verifier fixes.

## Evidence

Detailed local evidence is retained under
`test-results/interactive-ui-trial-20261029/` and
`test-results/interactive-ui-verification-20261029/`. It includes command timings,
original guards, the publication receipt, failed attempts, final scenario results
and the full/compact UI checks with failure controls.

The final paired publication is
`364de34e56bbc6f72a25981be66ad44af2168cd58c71b0a120a366b03f7cbb1b`.
Its Rust tests and all twelve declared scenarios passed, with exact native/Wasm
state, native and Wasm save continuation, and native saves loaded in Wasm.
Eight scenarios supplied 77 live UI observations. Full/compact response checks,
three failing controls and read-only state/save checks passed.

The outer proof coordinator was interrupted after launching iteration verification;
its partial `report.json` is not a completed pass. The child produced complete
passing receipts. Independent validation of those retained results is recorded in
`test-results/interactive-ui-verification-final-20261029/recovered-evidence.json`;
the original partial report remains unchanged. No lost outcome was rerun.

Strict browser acceptance passed WebGL2 and WebGPU in landscape (844×390) and
portrait (390×844), with no page errors. Eight opening/recharge save restorations
preserved complete state and UI/routing reports. Real browser mouse/keyboard
input checked focus trapping, covered gameplay controls, disabled/rearmed Focus,
modal exit and held-input barriers. Captures were visually inspected. Evidence:
`test-results/interactive-ui-browser-final-20261029/report.json`.

Shared SDK checks passed 27 UI integration tests, 140 native desktop library tests,
native and shell Clippy, and native player GPU/audio-callback, disk save/relaunch
and modal input checks. Exact native/Wasm replay compared 98 complete trace states.
Evidence is under `test-results/interactive-ui-sdk-20261029/` and
`test-results/interactive-ui-sdk-native-20261029/`. Scripted device input and audio
callbacks do not prove physical hardware input or audible speaker output.

Workshop-specific native Metal acceptance passed 59 scripted steps in each of
landscape (1280×720) and portrait (390×844), presenting 267 and 285 frames.
Checks covered Focus activation and disabled repeats, modal input blocking through
exit, exact mid-animation save restoration/relaunch and Escape resume preserving
the modal. Evidence:
`test-results/interactive-ui-native-dev-20261029/scripted-acceptance.json`.
The retained development app is independent of its disposable compiler cache.
This used native adapter tapes in real OS windows; physical keyboard/mouse input
was unavailable. It is not public release-export or mobile acceptance.

The completed fixture compiler cache was removed with the bounded cleanup helper
after all owned processes stopped. Selected/latest publications, the native app,
saves and evidence were preserved. The accompanying SDK/fixture cleanup removed
32.7 GiB of inventoried generated output; see [build storage](../guides/build-storage.md).
