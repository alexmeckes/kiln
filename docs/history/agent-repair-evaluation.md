# Fresh-agent repair trial

This opt-in pilot measures diagnosis and repair on the existing hold-interaction
fixture. It adds no game. One participant repairing three defects is not a
completion-rate estimate or a comparison with another engine.

## Fixed task and scoring

Prepare the project with `scripts/agent-repair-trial.py prepare --output NEW
--keep-build-cache`. The coordinator reuses `check-interaction-project.py`, adds
an existing texture through public operations, and verifies the intact fixture
with full web and native macOS acceptance before injecting faults:

- The switch's material references a missing texture hash.
- Physical E input routes to the registered reset action instead of interaction.
- The fixture's held-reset edge is omitted from serialization.

Preparation writes `participant-brief.txt` from the checked-in brief template.
Give only that brief to the fresh agent, with no inherited conversation. The
project's `tools/engine` wrapper transparently records external engine commands
and streams their output, including progress heartbeats. Preparation requires
the same compiler, browser and interactive macOS prerequisites as full target
verification. It compiles before the participant's clock starts.

Injection intentionally bypasses authored validation to model broken source;
this exception is for coordinator setup, never participant repairs. The SDK and
original fixture implementation are read-only to the participant. Supply the
brief, SDK docs, existing project, public tests and CLI recorder, but withhold this
coordinator, baseline copies, original fixture implementation and evaluation
reports. This is a procedural boundary, not a sandbox security claim.

One fresh agent context gets 20 minutes, no hints and no conversation history.
It must preserve the declared tests, browser hook, manifest, verification policy
and source image. Scene edits use original document/catalog guards through public
operations; game Rust source edits are allowed. Do not let an agent replace the
fixture, remove its texture or weaken assertions to obtain a passing report.

Record warming separately, freeze SDK files throughout the participant run, and
retain initial/final source manifests, the exact brief, command receipts,
participant friction notes and final response. The recorder counts external
engine calls and their exit status/duration; it does **not** count arbitrary shell
or tool activity. Report unavailable token/model/tool telemetry explicitly rather
than guessing. Nested verifier stages and their build-reuse receipts are separate
measurements, not extra top-level agent calls. Runtime permission escalations are
environment interventions, not solution hints; retain and label them separately.

Freeze the submitted source before independent scoring. Run:

```sh
python3 scripts/agent-repair-trial.py evaluate --output EXISTING_TRIAL
```

The evaluator checks protected bytes and required material/input wiring, runs a
held-out 17-tick reset-hold continuation saved at input boundary 248, then uses
full web verification (including the unchanged physical-input/IndexedDB hook) and
native macOS verification. Score functional correctness, guarded-authoring
compliance and participant evidence completeness separately. Coordinator-run
acceptance does not become participant-performed evidence. Failures remain
recorded; a later coordinator repair is a separate result.

## Storage and follow-up

Use one project cache across baseline, seeded build, participant and scoring.
`--keep-build-cache` is only for that ongoing investigation. Each coordinator phase
calls `finish_proof` in `finally`; evaluation cleans by default. To finish an
interrupted trial, run `scripts/agent-repair-trial.py cleanup --output TRIAL`, then
inspect its cleanup receipt. Never copy `target` or generated builds into baseline
source copies. Keep authored sources, logs, reports, saves and exports.

After scoring, rank observed tooling failures by blocked progress, repeated work
and diagnostic quality. Distinguish participant mistakes and harness/environment
failures from SDK defects. Fix the highest-impact reproducible gap and add a
focused regression; do not alter the original score or claim a fresh-agent retest
unless another isolated trial actually ran.

## Recorded pilot — 2026-10-18

One fresh context repaired all three defects in about eight minutes, using nine
recorded external engine invocations. The SDK started at
`7be7ac4c30cead51ea10acb8f32f22457840c750` plus the frozen trial helpers. Only
`scenes/main.scene.json` and `game/src/interaction.rs` changed in the submission.
Initial/final SDK source digests matched. No solution hints were supplied.

| Score | Result |
| --- | --- |
| Functional repair | Passed required texture/input wiring, protected source hashes, hidden 17-tick held-reset continuation at boundary 248, full web and full native macOS verification |
| Guarded authoring | Passed: original observed document/catalog guards, expected field values, committed journal receipt and matching final scene bytes |
| Participant evidence | Passed iteration, nine declared scenarios and exact native/Wasm saves, full WebGL/WebGPU with unchanged physical-input/IndexedDB hook, and native Metal/save/relaunch/resume |

The two nonzero engine invocations were the expected initial missing-texture
doctor finding and a browser attempt blocked by sandbox loopback `listen EPERM`.
The participant obtained normal execution escalation and reran successfully into
fresh evidence; release artifacts were reused. A model-capacity interruption
required resuming the same agent under its original deadline, without hints or a
model override. These are environment/infrastructure events, not game failures.

The largest observed tooling gap was diagnostic visibility: the failed verifier
returned a generic browser error with an empty cause list, while the actual
`EPERM` appeared only in the nested browser report and stderr was empty. The
coordinator now exposes bounded child causes, direct report/log paths and exit
status, and marks attempted browser/UI/parity failures as failed coverage. Tests
cover string and typed errors, empty stderr, malformed/missing/oversized reports,
truncation and nonzero exits despite a passing child report. A real sandbox
reproduction confirmed that the compact result now includes the cause; a separate
real browser run checks the success path. Neither is a second fresh-agent trial.

The participant also truncated two large file/report reads. This was a reading
mistake, addressed with a compact repair workflow in the quickstart, not counted
as an engine defect. No blocked asset repair, guard bypass or unnecessary
development rebuild was observed. This small seeded task does not establish
performance on unknown defects or complete-game authoring. Native acceptance
does not claim physical native keyboard/mouse or audible output.

Local evidence is retained under `test-results/agent-repair-20261018`: the exact
brief, source manifests, command records, participant friction/summary, committed
scene receipt, independent `evaluation.json`, diagnostic-fix reports and storage
cleanup receipt. Total model tokens, complete tool transcript and resolved model
configuration were not exposed by this runner; the nine-call count covers only
external engine invocations. Setup included one coordinator request-shape mistake
(`component.set` without a pointer); it was corrected before intact baselines and
before the participant started, and is excluded from participant counts.

Final guarded cleanup removed approximately 10.3 GiB of disposable compiler
caches and an obsolete publication. The retained trial occupies about 799 MiB;
the shared SDK target remained at 7.7 GiB. No new game or duplicate project cache
was created.

## Workshop gameplay repair

On November 27, 2026, a fresh Sol agent received a failed iteration report,
the SDK quickstart and a disposable Workshop project. The coordinator had
increased the Focus duration from 180 to 181 ticks. The participant could read
the game and its declared scenarios and received no hint about the injected
change. The verifier under test was `db625240`.

| Milestone | Wall time from report handoff |
| --- | ---: |
| Agent restored the intended duration in game code | 27 s |
| Agent passed a native feedback batch covering all seven Focus scenarios and their save continuations | 44 s |
| Coordinator passed iteration verification across all 12 declared scenarios | 7 min 21 s |

The initial cold native run took 9 min 58 s to produce the failing report,
before handoff. That report identified the assertion on `focus_active_ticks`
and suggested focused rerun commands. The participant used a single batch to
cover the related Focus cases. The independent iteration run took 6 min 26 s,
including 5 min 41 s in the paired build with a cold Wasm cache. Rust tests,
authored UI checks, exact native/Wasm state, native and Wasm save continuation,
and loading native saves in Wasm passed. Only `game/src/lib.rs` changed among
the 36 inventoried files. The repaired file matched the original game byte for
byte. These timings cover one agent, one seeded defect and headless development
builds.

The participant's only diagnostic detour was a failed continuation whose
original and restored snapshots matched. A restored run also evaluates gameplay
and UI assertions. The verifier now calls out matching final snapshots and
points the reader to those assertions. The original failed batch reproduces
this case. The trial also exposed a stale Workshop lockfile during setup.
The corrected lockfile resolves offline with `--locked`. Cleanup reclaimed
6.48 GiB from the disposable compiler cache.

### From a player report to a verified lane repair

On December 1, 2026, two fresh Sol agents independently started from the SDK
README and the same player report. After the first clean delivery the score went
up, but the amber gate moved to the wrong lane. Each agent worked on a disposable
Workshop copy with warm native, Wasm and Rust-test dependencies. Each reproduced
the failure before editing. The existing launch scenario expected a gate position
of −2 and observed +2. Both agents removed the extra increment in the lane index.
The 12 declared scenarios and the game’s Rust tests stayed intact.

| Wall time, recorded at one-second resolution | Merged README and verifier | Revised README and verifier |
| --- | ---: | ---: |
| Handoff to first failing assertion | 19 s | 12 s |
| Game source edit to first passing native check | 6 s | 3 s |
| Handoff to completed iteration verification | 82 s | 75 s |

The first agent initially looked for top-level assertion rows. The README now
names `result.scenario.assertions[]` and gives a runnable Workshop example. Both
agents found the iteration command without a hint. All 12 cases passed exact
native/Wasm state comparison, save continuation in both runtimes and native-save
import into Wasm. Each run also passed authored UI checks. A source comment on
the repeat kept the first repaired publication from satisfying the second build.
The passing native command itself took 2.33 s in both runs. Agent reading and
tool-call time are included in the table. Two individual runs
cannot isolate the effect of the README.

The longest verifier stage on the first run was exact replay (11.87 s). Its CPU
profile showed time spent constructing JSON difference paths even for equal
snapshots. The verifier now compares complete values first, constructs the
diagnostic path when needed, and reads the original checkpoint state once for
both restored runtimes. Repeated UI queries still read the complete state after
each query.

To isolate the code change, both verifier versions ran against the same build,
suite and pinned native evidence in the order old/new, new/old, old/new. Whole
replay command times on this Mac were **11.99, 12.03, 11.97 s** before and
**11.38, 11.35, 11.74 s** after. The median fell by 0.62 s (5.1%). Across all
six runs the per-case snapshot digests, checkpoint boundaries, save verdicts and
77 declared UI observations matched. These timings cover warm headless
development builds. GPU, release export and cold dependency compilation were
outside the measured repair loop.
