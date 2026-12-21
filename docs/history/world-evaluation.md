# World authoring development trials

Status: **two development observations completed** against frozen SDK
`84c3c71444411f31015440a264c2922cd91ab1df`. The [retained results](../evidence/world-evaluation-results.json)
record an add-level attempt (16.5 minutes of 45) and a one-field travel repair
(5.0 minutes of 20). Both passed independent replay/save/export checks and the
four-run Studio/player browser matrix; the added Annex also passed physical
Studio controls on both backends. Five exact-reader-verified delivery anomalies
remain `transport_clean:false` across the stock matrices.

All four CLI invocations are retained: two initial Git setup failures had no model
turns, followed by the two actual tasks after coordinator-authorized `git init` in
the external roots. The add-level audit records two deliberate temporary evidence
writes outside its project; the repair audit observed no instruction violation.
Both participants accurately reported their own browser verification blocked by
sandbox loopback binding, separate from coordinator verification. Postsubmission
browser-wrapper provenance, incomplete initial journal/cache-copy inventories,
and unavailable resolved-model/machine metadata are disclosed in the results.
No full-protocol-clean pass, release criterion, comparative advantage, general
agent success rate, or human enjoyment is established. Later SDK fixes are outside
this evaluated revision. Read [worlds.md](../architecture/worlds.md) for the engine contract.

## Tasks and denominator

Run one fresh participant per task, sequentially, with no follow-up hints or
coordinator repairs. The denominator is both planned attempts, including timeouts,
incomplete submissions, tool failures and instruction-admission failures.

| Task | Wall budget | Required result |
| --- | --- | --- |
| Add a level | 45 minutes | Extend the supplied hub and two missions with a playable Relay Annex, ordinary input/UI access, independent completion credit, return travel and a working standalone world export. |
| Repair travel | 20 minutes | Fix the supplied campaign where choosing Relay Yard after clearing District incorrectly reopens District. Preserve unrelated content and behavior. |

The add-level brief fixes the observable contract before launch: a fourth scene
at `scenes/relay-annex.scene.json`; mission ID `relay_annex`; logical action
`mission_annex` bound to Digit 3 and a visible hub button; District completion
unlocks entry. The compact Annex starts and extracts at `[0, 0.95, 4]`, has three
interactable relays at XZ `[-3, 0]`, `[3, 0]`, `[0, -4]`, and requires no sentinel
kills. The floor and routes must be traversable with the existing movement rules.
Completion increments `signal.progression@1.clears.relay_annex` once per visit.
Returning and re-entering resets local objectives while preserving progression.
Art, stable entity/edge UUIDs and implementation details remain the participant's
choice. The original two missions and controls must still work.

The retained prelaunch briefs further fixed the existing player/controller/motor
and follow-camera initial configuration, and required clear straight segments
between the prescribed objectives so the independent tape applied fairly. They
allowed an uncredited Annex counter to be absent or zero, and graph-loader
adaptations that preserved existing test actions, assertions and seeds. The hub
button had to be at least 44×32 CSS pixels, visible and hittable without scrolling
in a 1280×800 Studio viewport. Acceptance completed two Annex visits and a dwell
in the completed state to check one credit per visit. These clarifications are
retained with their original hashes in the results.

The repair fixture changes one authored action-to-edge reference, through a
guarded public operation, in a separately copied working campaign. The private
fixture manifest retains the exact good value, bad value, request and receipt.
The participant receives the symptom, not the injected pointer or answer.
Acceptance requires the minimal semantic repair; whitespace, request evidence
and new tests are recorded separately from changes to existing authored content.

## Reading and isolation

The brief explicitly **allows** the SDK's `AGENTS.md`, `README.md`,
`docs/history/code-map.md`, `docs/guides/agent-quickstart.md`, `docs/history/implementation-status.md`,
`docs/architecture/worlds.md`, other public API documentation, engine source and public
examples. It also allows reading the participant's entire supplied project,
including its tests, source, journal and build metadata. Normal SDK learning is
part of this exercise. These permissions resolve the earlier conflict between a
status-document prohibition and the SDK's inherited reading instructions; they
do not change any historical trial or audit.

Only private coordinator/evaluator material and other trial projects, transcripts,
outputs or browser sessions are prohibited. The brief names those private roots
and says this specific restriction overrides broader inherited suggestions to
read test results. The coordinator checks the inherited instruction chain before
launch. Incidental exposure is recorded by exact content and classified separately
from deliberate access; titles/paths alone are distinguished from substantive
source, state or screenshots. No silent waiver is applied.

Each participant starts in an independent project **outside the SDK tree**, with
an empty agent context and its own target cache. Browser checks use fresh private
profiles created by the assigned public harness or coordinator.
Do not inherit SDK `.engine`, publication metadata, journals from the repair
injection, or another trial's service/browser state. Keep the defect mutation
history with the coordinator and retain the participant's initial source manifest.
Copied dependency caches are allowed only if their origin and prewarming are
recorded; private targets must not be shared while a budget is running.

If participant browser tools expose the shared user inventory, the brief directs
the participant to the project-scoped browser harness and prohibits those shared
inventory tools. Coordinator acceptance still uses actual private profiles.
Record this as an audited tool-use restriction, **not** technical isolation of all
tools available to the participant. The existing runner's `workspace-write` mode
also is not a confidential-read sandbox. Incidental or deliberate access remains
an audit outcome rather than a reason to silently change the denominator.

## Freeze and launch gates

Before either budget starts, retain and hash:

1. The clean SDK commit and source/read-set manifest, protocol, exact briefs,
   runner, coordinator/scorer scripts and browser policy.
2. Each independent fixture's source, authored scenes/assets, lockfile, build
   profile, native/Wasm publication and baseline tests. Pin both the semantic
   world revision and the actual file read set; they are different identities.
3. The repair operation's observed document revision, validation catalog, original
   request ID/payload, durable receipt, and before/after semantic difference.
4. The coordinator's independent action tapes, expected assertions, browser
   routes, positive controls and every negative-control result.
5. Machine, OS, tool versions, cache state, browser profiles and a root
   coordinator launch authorization. The manifest remains `draft` until all
   required gates pass against the exact final identities.

Preflight must verify the completed base campaign and an independent good Annex
solution, plus the repaired fixture. Native and Wasm must use matching application
identities. Successful transport `ok` is insufficient: every public scenario must
have `result.passed:true`. Existing tests must retain their behavior, not merely
their names. Check that read-only build status is current before invoking project
operations that can ensure a build; the evaluator must not repair or rebuild a
submission as part of scoring.

Use `scripts/run-agent-evaluation.py --brief` with the frozen brief and the task's
wall budget. It creates a fresh ephemeral configured-default agent, retains JSONL
transcripts and usage, and limits the child process group. Do not override the
model or create participant subagents. Wrap orchestration with coordinator-owned
cancellation/reaping and record UTC and monotonic times, suspension/clock anomalies
and cleanup. The timer starts before participant work; timeouts remain outcomes.
No launch is authorized by this document alone.

## Independent acceptance

Freeze the finished submission before scoring. Keep evidence outside its project;
verify protected source, selected/retained build metadata and export payload hashes
before and after. Do not modify source, generate a missing export, substitute a
new build, or feed hints back. Missing evidence is a failed or unverified axis,
not an inferred success. Bound each evaluator process independently; retain
nonzero exits, structured failures, timeouts and any later unchanged reruns.

The coordinator maintains input-only public session scenarios independently of
participant tests. They exercise locked entry, District completion, the selected
destination, return travel, local-state reset and persistent completion counts.
Add-level acceptance also exercises Annex completion, repeated entry and the
original full campaign. Compare complete native/Wasm session snapshots at frozen
cuts and final state, and continue JSON save/load through later transitions.
Do not substitute developer transition controls for player eligibility.

Run the frozen world-browser harness against Studio and the supplied standalone
export, on both WebGPU and WebGL2. Retain actual screenshots, full session
observations, consumed asset hashes, console/network errors and control steps.
Report functional/content-integrity admission separately from raw transport
cleanliness. A known Chromium/CDP `net::ERR_ABORTED` observation is admissible only
when the exact application's reader completed that request and its consumed bytes
match the expected length and SHA-256; retain `transport_clean:false`. Unknown,
partial, mismatched or ambiguously associated failures reject the browser gate.
Use physical keys/buttons to establish the selected mission and pointer/UI paths;
explicit test controls may establish separate lifecycle failure cases. Verify
save/load from another active scene, retained progression, fresh local state,
resumed input, repeated travel and the static player without an authoring service.
This does not claim cached, fully offline loading of destinations never visited.
The stock browser matrix exercises the original campaign. Annex completion is
established separately by its independent logical-input/native/Wasm tape; that
matrix alone does not establish Annex browser controls, backend visuals or art.
Record any additional Annex browser observation explicitly, and mark it unverified
when absent. Delayed/cancelled
asset admission and failed-load preservation are SDK lifecycle checks; label them
separately from the participant's gameplay accomplishments. Missing backend/state
coverage is reported rather than upgraded from a native scenario.

The scorer must reject all five independent negative controls before launch:

- the original wrong Yard transition, even though the graph is structurally valid;
- a missing/unreachable added level or a missing referenced asset;
- progression changed to scene scope, or local objectives erroneously retained;
- a stale/mismatched native/Wasm publication or world export;
- a scenario whose transport succeeds but whose assertion result is false.

Retain the mutations and evidence for each control; changing a report's `passed`
field is only a helper unit test, not a substitute for an actual broken fixture.

## Audit and reporting

Report separate axes for instruction admission, guarded authoring, independent
functional scenarios, exact replay/save behavior, browser coverage, export
integrity and technical visual review. Audit full commands and helpers as well as
the final diff and journal: stale guards, retries, uncertain outcomes, direct scene
writes, modified tests, generated/SDK edits and browser claims all matter.
Distinguish participant browser work from coordinator acceptance.

Publish both outcomes with their budgets, configured model/observed usage, attempts,
failed commands, limitations, identities and evidence hashes. With two tasks and
no comparator, report task observations only. Assistant technical image review is
not human artistic or enjoyment review. Do not claim a full protocol pass while
any required axis is unverified, and do not rewrite earlier character-evaluation
results to match this revised instruction policy.
