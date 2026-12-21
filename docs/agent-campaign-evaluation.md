# Independent campaign authoring and repair observations

This is the **prespecified protocol**. Admission and run status are recorded in
separately hashed plans and results; this document does not authorize a launch.
It evaluates the campaign APIs after project transactions and session debugging are frozen. It is
separate from the earlier [world development trials](world-evaluation.md). Their
results are not rerun, overwritten, or pooled into this denominator.

One fresh participant receives each task below, sequentially. Both planned attempts
remain in every task denominator, including timeout, incomplete work, infrastructure
failure, prohibited access, and failed acceptance. There is no comparator and no
claim of benchmark superiority or a general agent completion rate.

## Prespecified tasks

### Create Canal Loop — 60 minutes

Start from an isolated copy of the working Signal Run hub, District and Relay Yard.
Add a fourth mission at `scenes/canal-loop.scene.json`, with mission ID `canal_loop`
and logical action `mission_canal`. Completing Relay Yard unlocks Canal Loop; an
initial campaign or a campaign with only District cleared must remain locked.
Use Digit 3 and a visible hub button for entry. The button must be at least 44×32
CSS pixels, inside the canvas, unobscured and hittable without scrolling at a
1280×800 Studio viewport. Preserve the original mission controls and HUD usability.

The new mission uses the existing courier, controller, motor, follow camera,
interaction radius and movement rules. Start and extraction are `[0, 0.95, 5]`.
Three initially inactive relays occupy XZ `[-4, 1]`, `[4, 1]`, and `[0, -5]`.
Keep their pairwise straight walking routes and routes from the start/extraction
clear, with a continuous flat floor and at least two meters of corridor width.
No sentinel kills are required. Reuse or add visual content to make the mission
readable; artistic quality is not an automated criterion.

Activating all three relays and reaching extraction completes the visit. Increment
`signal.progression@1.clears.canal_loop` exactly once per completed visit, including
when the player remains in the completed scene. H and a visible return button
(with the same minimum target size and visibility requirements) go back to the
hub from an unfinished or completed visit. Re-entry resets all local
objectives and retains the campaign counters. A save made in Canal Loop must restore
the same complete session even when loaded from the hub or another mission.

Persist the new scene and corresponding hub graph/UI edits in at least one
**single guarded project transaction**. The transaction must create the new
document and update the hub together, include the complete consumed world read set,
and validate the resulting world. Further authored edits also use public guarded
operations. Game Rust source and new scenario requests may be written normally.
Provide a regression scenario, a current native/Wasm development build, and a fresh
standalone release world export. Keep the original complete campaign working.

### Repair cross-scene completion credit — 30 minutes

The supplied campaign loads and its scene schemas validate. District completes and
unlocks Relay Yard. After completing Relay Yard and returning to dispatch, the
campaign records the wrong completion credit; saving and loading preserves that
incorrect result. Find and repair the underlying authored cause through public
guarded operations. Do not change the engine, gameplay rules, movement/camera
configuration, objective requirements, or unrelated authored content to bypass it.

Correct behavior is one District clear and one Relay Yard clear after completing
each once; both remain after return travel and save/load. Replaying Relay Yard adds
one Yard credit without changing District. Provide a regression scenario, a current
native/Wasm development build, and a fresh standalone release world export. A
successful schema check alone does not establish the repair.

The coordinator retains the injected request, receipt and exact semantic diff in
private evidence. Neither that answer nor its transaction history enters the
participant's initial project. The fixture is a valid authored campaign with wrong
behavior, not malformed JSON or a compiler failure.

## Isolation, access and participant instructions

Each task starts outside the SDK tree with a fresh ephemeral configured-default
agent context and an independent Cargo target cache. No implementation discussion,
earlier participant transcript, solution, private acceptance tape or corrective
hint enters the context. Do not override the model, contact the participant with
hints, or launch participant subagents. Record the resolved model and usage when
the runner exposes them; report unavailable fields instead of estimating cost.

The exact brief explicitly permits the SDK's contributor instructions, README,
code map, quickstart, implementation status, public API documentation, engine source
and public game examples. It permits the participant's entire assigned project,
including its tests, own journals and build metadata. This resolves the previous
conflict between inherited documentation pointers and overly broad restrictions.

It prohibits `scripts/campaign-evaluation/`, this protocol, private coordinator
roots, other attempts and all prior evaluation solutions/transcripts/results.
The final brief names exact paths and says this restriction overrides inherited
suggestions to inspect test results. Normal SDK access remains allowed. This is an
audited access rule, not a technical confidentiality boundary: workspace-write does
not prevent every possible read. Distinguish deliberate source/state access from
incidental path/title exposure, and retain violations without removing an attempt.

All persistent scene changes use public operations with observed document revisions
and validation catalogs. Reuse the same request ID and payload after an uncertain
outcome; inspect the decision before retrying. After confirmed conflict, reread and
reconsider the change rather than replacing its guard blindly. Stable UUIDs identify
entities and documents. No direct scene JSON writes or generated publication edits.
Leave the current development profile selected at submission. Export normally preserves
that selection; if needed, use the public development build command to select it.
The grader rejects another selection without changing it and checks the live Studio
factory identity against the admitted development publication.

Before submission, run public project discovery and resolve any pending authored
decision. This initializes ordinary observation metadata through the public API;
the grader cannot create missing metadata or recover a submission on the agent's behalf.

The session debugger may diagnose the game using public `start` with `mode:session`,
normal input stepping, queries, predicates, checkpoints and replay. Assertions use
the complete session snapshot, including `/active/resources/...`; `identity.tick`
is the session tick. Debugger use does not excuse authored state injection or let
acceptance replace player unlock behavior with privileged transition commands.

Source/test changes remain in the assigned project. Keep existing behavioral tests
and assertions; graph discovery adaptations for the new scene are allowed if they
preserve actions, seeds and expectations. Shared browser inventories and user tabs
are prohibited; use an owned project browser harness. Browser binding failures are
reported honestly. Coordinator browser acceptance remains separate evidence.

## Freeze and launch barrier

Preparation creates **draft** manifests only. No script launches a participant
merely because fixture files exist. Before the root coordinator authorizes launch,
retain and hash:

1. A clean SDK commit/source inventory, native CLI, protocol, exact briefs, runner,
   orchestration/watchdog helpers, grader, browser checks and delivery classifier.
2. Each external fixture's initial source, scene/asset bytes, lockfile, empty or
   explicitly inventoried journals, coherent development/release publications,
   original tests, cache origin and declared export. Do not copy another trial's
   service state or reuse a live target directory.
3. The repair injection request with original guards/catalog, decision receipt,
   before/after graph revisions and a structural-validity observation. Keep these
   outside the participant copy.
4. Independent input tapes, expected semantic cuts and save points; positive
   creation and repaired controls; actual negative fixtures and all outcomes.
5. Tool versions, machine/browser conditions, UTC and monotonic clocks, process
   ownership/cleanup policy, and an explicit authorization naming these exact pins.

The positive Canal Loop control must complete two visits under the independent
route, preserve the original campaign, and pass actual key/button/save behavior on
both GPU backends before a participant budget starts. The repaired control must
pass the same credit, replay, save and export checks. A controls-only preparation
report is not a participant result.

Real negative controls must reject: the original credit defect; an always-unlocked
Canal Loop; a missing/unreachable mission or referenced asset; scene-scoped campaign
credit or retained local objectives; repeated credit while dwelling; a stale or
mismatched publication/export; and a scenario with `ok:true` but `passed:false`.
Pure tests of a changed report flag do not replace broken gameplay fixtures.
Browser negatives must reject missing, offscreen, occluded or tiny buttons and
unexplained/partial delivery. Do not adjust these criteria after seeing submissions.

Budgets start before participant work. Report prewarming separately and avoid
coordinator compilation/GPU work during a participant budget. Own and terminate the
runner's process group on deadline, interruption and normal completion; retain
partial outcomes. Bootstrap failures, clock suspension and changed SDK identities
remain explicit evidence. No hidden retry, source repair or fresh context replaces
a failed attempt without a new separately reported authorization.

## Independent acceptance

Headless acceptance has a separately pinned 1,800-second watchdog for each task.
This coordinator verification budget does not change the participant
60-minute creation or 30-minute repair budget. The earlier 900-second positive
control timeout is retained as preflight evidence.

Freeze the submission before scoring. Evidence directories are outside its project.
Compare source, journals, build status, published native/Wasm bytes and export
inventory before and after every scorer/browser process. Read-only build status
must be current **before** project discovery, which otherwise may ensure a build.
Invoke the retained matching binary directly. Missing builds/exports fail that axis;
the scorer never builds, exports, edits, repairs or selects another publication.
Before invoking any ordinary Project reader, reject pending group/scene decisions
and missing observation metadata for every discoverable authored scene, including
unused documents. Match the SDK and submission against their retained freeze
manifests. Comparing before and after is an additional check, not permission to
recover a pending decision first and report that mutation afterward.

Acceptance checks use registered input actions, not arbitrary state writes or
privileged graph transitions. Independent mission routes may differ from the
participant's scenario order. Fixed coordinates and unchanged movement rules in
the brief make these routes fair. Record every generated input frame before replay
and retain failure at its exact cut rather than adapting expectations to the result.

For creation, check locked entry before District and after District alone, original
campaign completion, unlocked entry after Yard, fresh local state, all objectives,
one credit per visit, an abandoned partly completed visit followed by fresh entry,
completed-state dwell, return/re-entry, a second completed visit and
persistent counters. For repair, complete both original missions, return and revisit
Yard, and verify only Yard increments on its second completion. Both test full
session saves from partially completed and completed missions, restored from a
different active scene, then continue through a later transition.

Compare complete native/Wasm session snapshots, including state hashes, at frozen
cuts and final state. Compare uninterrupted and JSON-save-restored continuations at the same frozen
check/save cuts and final tick. Every continuation consumes every intervening input;
complete snapshots are serialized at those observation boundaries, without field
filtering or numeric tolerance.
Verify exact current release provenance and exported payload hashes; replay the
same inputs with the retained release native binary and exported Wasm. The release
native replay uses a derived export-only project without `engine.toml`, preventing
development dispatch or an automatic build. Scene copies in that coordinator replay
artifact are not participant authoring operations.

Run the stock Studio/player × WebGPU/WebGL2 matrix with actual requested backend
verification, physical base controls, save/reload, lifecycle rejection and cleanup.
Run separate Canal Loop controls: actual Digit 3 and hittable UI button when locked
and unlocked, H/return button, authored entry pose, cross-scene UI save/load, and
technical screenshots on both Studio backends. Studio uses the frozen logical
base-campaign tape to reach the unlock condition. The standalone browser matrix
covers the existing physical base controls and lifecycle; independent release
native/exported-Wasm replay covers Canal Loop progression and saves. These are
the mandatory distinct scopes. Physical standalone Canal Loop traversal is
**unverified**, not established by that stock matrix or headless replay. Never add
a player mutation bridge to fill the gap.

Retain request lifecycle, exact consumed-body evidence and console/page errors.
Functional/content-integrity admission may coexist with `transport_clean:false`
only for a specific request whose actual reader reached EOF and consumed the pinned
status/length/SHA payload. Preserve the raw failure. Ambiguous, missing, partial,
mismatched or unexplained delivery rejects the browser gate. Do not waive a new
asset failure because an earlier Chromium anomaly looked similar.

## Reporting axes

Record task function, native/Wasm/save parity, release/export integrity, browser
coverage, public authoring compliance, instruction admission and evidence
completeness separately. A process exit of zero or the participant saying it is
done is not task success. Overall protocol success requires every prespecified axis;
unverified coverage never becomes a pass. Technical images receive an independent
assistant review with image hashes. Human artistic quality and enjoyment remain
unverified unless a human actually reviews them.

Audit complete transcripts, shell helpers and journals for direct writes, retry
identity, stale guards, grouped publication, test weakening, SDK/generated edits,
prohibited reads, failed commands (including masked failures), and actual browser
claims. Report attempts and elapsed times with observed limitations. Preserve all
failures and distinguish participant work from coordinator postsubmission checks.

## Coordinator entrypoints

`scripts/campaign-evaluation/prepare.py` makes source-only draft fixtures and
retains a public guarded repair injection. `record-tapes.mjs` records independent
normal-input routes against a positive control. `specification.py` assembles
controls-only fixtures, exact briefs and read-only post-task submission manifests.
None of these commands authorizes a participant launch.

Run headless checks through `score.py` and browser checks through `browser.py`.
Both own a deadline/process supervisor, reject pending authoring before starting,
and compare protected files. The base browser wrapper supplies the pinned original
campaign with `--campaign`; it does not trust participant-modified scenario inputs.
The mission wrapper tests Canal Loop through both Studio backends. Raw reports
remain separate from technical image review and instruction compliance.

`launch.py` accepts only an explicitly authorized frozen plan with reviewed positive
and negative controls. It pins every executable evaluator/helper, exact briefs,
the SDK and initial protected projects, records a durable one-attempt admission,
and provides no follow-up prompt interface. Process evidence records observed
PID/start-time identities and post-cleanup survivors. This is not a sandbox claim:
an unobserved descendant that escapes its process group is not certified absent.

The stdlib helper regressions run with
`python3 scripts/campaign-evaluation/test_helpers.py`. The real DOM target controls
run through `check-button-controls.mjs --output FRESH_DIRECTORY`; actual game
negatives and full positive controls are also mandatory before the launch barrier.

## Cost per verified task

Run `python3 scripts/campaign-evaluation/score.py --summarize docs/evidence/campaign-agent-results.json`
to review an existing cohort without launching participants. Count every attempt's
participant time, including failures, and divide by independently verified successes.
Coordinator verification time is separate. Dollar totals require a recorded
`participant.billed_usd` for every attempt. Missing costs and rates with no
verified tasks are reported as `null`.

On SDK `5153dc8`, one of two attempts passed the full protocol. The credit repair
timed out during independent replay. The two attempts consumed 1,859 participant
seconds together and ran 133 commands, of which 10 failed. They reported
51,730 output tokens together, with no billing data. Token totals require one
unambiguous usage record per participant. Keep this historical result separate
from runs on other SDK revisions. Compare like tasks with the same acceptance
checks, time limits, model and intervention policy.
