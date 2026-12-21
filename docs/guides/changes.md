# Executable change plans

`Project::change` connects guarded scene authoring to isolated gameplay evidence.
Prepare a candidate, run the same fixed scenarios against its observed baseline
and proposed scenes, inspect the results, then publish the exact candidate that
passed. Preparation and evaluation leave authored scenes unchanged. Publication
uses the existing project transaction journal and the original guards.

| Surface | Invocation |
| --- | --- |
| CLI | `engine change --project ROOT --request REQUEST.json` |
| MCP | `engine_change` with `{"request": {...}}` |
| HTTP | `POST /api/change` with the request as its JSON body |
| Rust | `Project::change(ChangeRequest)` |

Discover `change_schema` through `engine schema` or `engine_schema`, and
`change_limits` through capabilities/project discovery. CLI, HTTP, MCP and the
compiled application's `change` operation share one implementation. The request
parser rejects duplicate JSON keys. MCP marks the tool as a write operation:
preparation and evaluation persist evidence records, and publication edits scenes.

Manifest projects need an already current selected application for new preparation
and publication. Status, bundles and evaluations use retained immutable records
and the pinned worker, so a later source edit does not prevent reproducing the
experiment. Exact recorded retries and committed publication receipts remain
retrievable after the build becomes stale or broken. Change operations never
compile code or silently select another application. Legacy projects use the
bundled application. The scene experiment is distinct from Studio's live runtime.

## Observe, prepare and evaluate

First discover the project's declared regression suite:

```json
{"operation":"suite"}
```

This read-only operation returns a `suite_id`, manifest revision and ordered case
summaries from `engine.toml.tests`. It does not compile or run game code. The ID
binds the canonical project, exact manifest bytes and every declared scenario's
exact bytes and order. Scenario files are not always build inputs, so a fresh
build alone cannot establish that the reviewed tests are unchanged.

Manifest-backed preparation requires `"suite":{"suite_id":"OBSERVED_ID"}`.
Every declared scenario becomes a mandatory case named `project/1`, `project/2`,
and so on. The optional `cases` array adds edit-specific checks; it cannot replace
or weaken the declared suite. Set the suite's `timeout_ms` explicitly for longer
campaigns, for example `300000`; the default is 5000 per worker. The selected
deadline is pinned with the proposal and changes supervision, not assertions.
The combined suite and additional cases share all case, tick and evidence limits.
An oversized suite is rejected explicitly; no declared tests are silently skipped.

Projects without a manifest may continue supplying explicit cases alone. Empty
declared suites are valid observations, but every prepared change still needs at
least one effective case. These are gameplay scenario tests, not candidate Rust
compilation or `cargo test` execution.

Start with [authored queries](project-query.md). Keep the returned project
observation, ask `guards` for its complete read set, and inspect the scene values
needed to construct the proposed writes. Include nonmatching documents, prefab
sources and recipe dependencies in the read set. Creating another authored
document changes the observation even if it would not match the original query.

The `prepare` operation pins that observation, validation catalog, complete
read set, candidate scene writes, affected world roots and named scenario cases.
The `prepare` fields are:

| Field | Source |
| --- | --- |
| `request_id` | A new ID for this exact preparation payload |
| `observation` | The original query's `observation` |
| `validation_catalog` | The original `guards` response |
| `read_set` | The complete original `guards` response; include guarded absences for creations |
| `writes` | A map of canonical scene paths to complete proposed scenes; `null` explicitly deletes a guarded scene |
| `world_roots` | Affected world roots, including unchanged members in `read_set`; defaults to `[]` |
| `suite` | Original suite discovery ID and optional per-worker `timeout_ms`; required for manifest projects |
| `cases` | Additional fixed named scenario cases, each with `name`, `scenario`, optional `invariants` and optional `timeout_ms`; defaults to `[]` |

Each case contains the same `ScenarioRequest` used by the ordinary scenario
operation; optional invariants check intermediate ticks. `timeout_ms` defaults
to 5,000 for each supervised run. Positive-tick cases check invariants after each
successfully committed tick; a zero-tick case checks the startup snapshot. These
inputs belong to the candidate. An evaluation request cannot substitute different inputs, weaker
assertions or a newer source revision.

A case uses ordinary snapshot JSON pointers. For example, this requests a
60-tick scene run and retains an explicit post-tick fault invariant:

```json
{
  "name": "scene startup",
  "scenario": {
    "path": "scenes/main.scene.json",
    "ticks": 60,
    "seed": 1,
    "assertions": [{"path": "/tick", "op": "eq", "value": 60}]
  },
  "invariants": [{"path": "/fault", "op": "eq", "value": null}],
  "timeout_ms": 5000
}
```

Add meaningful game assertions and input frames for the behavior being edited;
this minimal case establishes only that the scene completes 60 healthy ticks.
Session cases use `"mode":"session"`, address the complete session snapshot
(`/active` is its current scene) and resolve every world member from the pinned
source map. Missing pinned sources never fall back to current files.

Preparation retains the suite sources and resolves its complete case list alongside
the additional cases. Every case's scene must belong to the original read set.
Evaluation and bundle replay use these pinned inputs even after live test files
change. Preparation validates the proposed scene/world result through the transaction
admission path. This catches invalid components, asset references and world
membership before gameplay runs. A successful preparation is static admission,
not a passing gameplay result.

Preparation returns `candidate_id`. Evaluation fixes its own retry identity:

```json
{
  "operation": "evaluate",
  "candidate_id": "CANDIDATE_ID_FROM_PREPARE",
  "request_id": "evaluate-jump-change-1"
}
```

`evaluate` runs fresh baseline and candidate runtimes from the pinned inputs.
Read the report's gameplay outcome separately from the transport envelope's
`ok`: delivery of a valid report does not mean its scenarios passed. Reports retain
assertion failures, runtime faults, reproduction inputs and bounded differences.
A difference between the baseline and candidate is evidence to review; the
assertions and invariants define which resulting behavior is acceptable. The
candidate's cases must all pass for publication. A failing baseline remains
recorded evidence and can demonstrate a repair; it does not veto a passing
candidate.

## Run a background evaluation

For a longer suite, `job_start` creates a durable job and returns a short receipt
while a detached coordinator runs the pinned cases:

```json
{
  "operation": "job_start",
  "candidate_id": "CANDIDATE_ID_FROM_PREPARE",
  "request_id": "evaluate-jump-background-1"
}
```

Poll `{"operation":"job_status","job_id":"JOB_ID_FROM_START"}` through the same
CLI, MCP or HTTP operation. Status remains available while simulation runs. It
reports the candidate, control `generation`, `status`, `runner_active` and progress:
total/completed case-side runs, completed ticks, and the active case name, side and
elapsed milliseconds. Completed totals include retained interruption failures;
`failed_runs` and `interrupted_runs` disclose those separately. These totals do
not estimate ticks inside the currently running callback. A completed job exposes
an `evaluation_id` and the ordinary evaluation summary in `result`; use that ID
for the existing `bundle` and `publish` operations. Publication still checks every
original source/build/suite guard and the fixed candidate assertions.
The start receipt confirms durable admission, not successful process launch or
passing tests. Poll status for launch failures, and check `result.passed` after
completion: `completed` means the evaluation finished, including failed cases.

Control generations start at 1. Progress updates do not change the generation;
accepted cancellation or resumption advances it. Cancel using the generation
observed in status:

```json
{
  "operation": "job_cancel",
  "job_id": "JOB_ID_FROM_START",
  "generation": 1,
  "request_id": "cancel-jump-background-1"
}
```

An active job may report `cancelling` before it becomes `cancelled`. A lost
coordinator is reported as `interrupted` once its runner lock is no longer held.
Use `job_resume` with the latest generation and a new request ID to resume an
inactive `queued`, `cancelled` or `interrupted` job. `completed` and `failed` jobs
cannot resume. Control generations are bounded to 1–32; create a new job when the
control budget is exhausted.
An inactive `queued` job is reported as `unclaimed` and can be resumed without
assuming its delayed coordinator ran. Reported worker process IDs are diagnostics;
production controls use the lease and generation journal rather than signaling
a stored PID.

Each case-side run has durable admission and result records. Resume retains
completed sides and runs only sides that were never admitted. An admitted run
without a durable result becomes failed interruption evidence; it is never
silently replayed. Start a new job with a new request ID to deliberately rerun
uncertain work. Cancellation and process supervision do not roll back external
effects from trusted Rust callbacks.
An interrupted candidate side blocks publication. An interrupted baseline remains
disclosed evidence and can coexist with a passing candidate, following the same
repair semantics as an ordinary failing baseline.

Repeat the identical mutation request after an uncertain response. `job_start`,
`job_cancel` and `job_resume` return their original receipt on an exact retry,
including its original status and generation. Use `job_status` for the current
state. A stale control generation or incompatible state rejects a new mutation.
Jobs use retained candidates and pinned workers without rebuilding or selecting a
different application, so status and recovery remain available after source edits.
The synchronous `evaluate` operation remains available for short experiments.
Preparation records version 3 only when the native host attests parent-watched
bootstrap support, or when using the bundled fallback. Preparation/status expose
`candidate_version` and `background_jobs` so callers can inspect support before
starting a job. Historical versions 1 and
2 remain readable and synchronously evaluable; `job_start` rejects them with
`change_job_unsupported`. An existing custom native host that eagerly calls
`install_application` before `main_entry` still produces version 2 after an SDK
update. Migrate its `app_native/src/main.rs` to the bootstrap helper and explicitly
rebuild before preparing a new candidate:

```rust
fn main() {
    engine_cli::main_entry_with_application(game::application);
}
```

The helper parses the command before registration, skips game registration for a
detached coordinator, and arms a watched worker's parent pipe before invoking the
game factory. New project scaffolds use it automatically. Each project retains
at most 16 jobs and admits at most two active coordinators. Archive inactive
experiment evidence explicitly when the retained-job bound is reached.

## Inspect, preview and publish

`status` retrieves a candidate's preparation summary without changing its inputs.
It does not discover a latest evaluation; retain the evaluation ID and its request
receipt. `bundle` writes an immutable JSON artifact containing the larger pinned
before/after payload needed for independent replay or browser capture. Ordinary reports remain bounded. A native simulation
pass does not establish GPU rendering, browser input, physical audio or enjoyable
play; retain those checks separately when they matter to the change.

Use `{"operation":"status","candidate_id":"CANDIDATE_ID"}` for the compact
record. The full bundle request additionally supplies the recorded evaluation:

```json
{
  "operation": "bundle",
  "candidate_id": "CANDIDATE_ID_FROM_PREPARE",
  "evaluation_id": "EVALUATION_ID_FROM_EVALUATE"
}
```

The response returns the artifact's absolute local path and SHA-256. Read and
verify that artifact to access the immutable candidate, complete evidence,
scene/world inputs, final checkpoints/snapshots and pinned build/browser root for
a matching capture. Legacy projects have no packaged browser root. Creating the
bundle does not advance a live game or mark it captured.

After reviewing the passing evidence, publish with:

```json
{
  "operation": "publish",
  "candidate_id": "CANDIDATE_ID_FROM_PREPARE",
  "evaluation_id": "EVALUATION_ID_FROM_EVALUATE",
  "request_id": "publish-jump-change-1"
}
```

`publish` supplies the candidate ID, passing evaluation ID and a publication
request ID. It publishes the stored writes through the shared transaction journal;
callers cannot attach replacement writes. Original document/catalog and complete
inventory guards are checked again. Manifest projects must also retain the exact
prepared build publication, even if a newer build would preserve simulation
compatibility. A build-selection guard is acquired before source guards and held
through the durable decision, so another build cannot be selected between the
last check and publication. The authoring process must match the pinned worker.
A stale conflict requires reconsidering the
change and preparing another candidate; it never authorizes copying in newer
guards to reuse old evidence.

Publication also rechecks the original manifest and scenario bytes. Editing,
removing or reordering a declared test rejects publication even when the compiled
build remains fresh. Exact recorded publication retries still return their
original receipt. Historical plans without a suite pin remain readable and
replayable; a new publication into a manifest project requires a newly prepared
suite-backed plan. These guards coordinate engine operations; an uncontrolled
filesystem writer is outside the project's advisory-lock guarantee.

Evaluation writes a durable admission receipt before invoking any game callback.
On normal completion, that receipt atomically becomes the recorded result. If the
coordinator dies or cannot record completion, an exact retry returns
`passed: false`, `interrupted: true` and no evaluation ID instead of running the
callbacks again. Use a new evaluation request ID to deliberately rerun the pinned
experiment. Immutable candidate/evaluation artifacts are distinct from this single
admission-to-completion receipt transition.

If a publication outcome is uncertain, repeat its exact request ID and payload.
Use the transaction receipt for status, recovery and grouped undo. An intentional
new publication uses a new request ID. See [project transactions](project-transactions.md)
for durable-decision recovery and the distinction between cooperative isolation
and raw filesystem readers.

If Rust embeds an edited scene (including a conservatively tracked test include),
publication can make the compiled build stale. Exact publication retries still
return their recorded receipt. A later undo is a separate operation: explicitly
rebuild if needed, observe its fresh complete guards and submit grouped undo.
This does not authorize refreshing the original candidate's publication guards.

## Bounds and evidence

A request is limited to 8 MiB and a compact reply to 256 KiB, with 1–64 read guards
and scene writes and 1–8
uniquely named cases. Each case permits at most 10,000 ticks, the suite at most
20,000 ticks per side, and the seed must fit unsigned 32 bits. Worker deadlines
range from 100 to 300,000 ms for each baseline or candidate process; the default
remains 5,000 ms. Long campaign cases must opt into the longer deadline explicitly.
The ordinary interactive debugger retains its separate 10,000 ms maximum. An
evaluation may take the sum of its requested case budgets on both sides. Scenario endpoint assertions and optional invariants
each retain the existing 128-assertion limit. Consult `change_limits` for the
current complete contract before constructing large requests.

These are change-evaluation budgets. Complete-game verification discovers its
suite with `engine test-suite` and uses the ordinary manifest/scenario limits;
it does not inherit the eight-case or aggregate change tick limits. See
[game verification](game-verification.md#complete-declared-suite).

The complete suite source/identity payload is additionally bounded to 8 MiB.
Oversized suite diagnostics retain the error code, a bounded message/path preview,
and the omitted original diagnostic's byte count and SHA-256. Truncation is
explicit; malformed source cannot produce an unbounded ordinary reply.
New retained source overlays encode exact UTF-8 document strings instead of JSON
byte arrays; legacy arrays remain readable. This reduces artifact expansion
without changing source bytes, hashes or the 128 MiB artifact ceiling.

The [suite acceptance record](../evidence/change-suites-acceptance.json) preserves the full
declared suites from both reference games, deliberately failing/stale test
controls, exact publication and undo, matching captures, and the separate final
diagnostic-bound checks. The earlier [change-plan acceptance](../evidence/change-plans-acceptance.json)
remains a distinct fixed-case proof.

Final authoritative snapshots and checkpoints are retained when a worker returns.
The debugger retains the last 128 committed tick traces, with system/event
attribution. Earlier ticks have state hashes, not complete snapshots or traces.
Reports disclose omitted traces and dropped events within retained traces; dropped
events in omitted ticks are unknown. This is a bounded observation of execution,
not a proof that a changed system caused a particular difference.

Runtime state, retained trace and retained event comparisons preserve at most 16
changes each. Compact replies show fewer entries and distinguish summary
truncation from truncation of the retained artifact's diff. Omitted values and
long paths carry hashes; a truncated path is display text, not a JSON pointer to
apply. Numeric comparison uses canonical engine semantics, including equal integer
and floating representations and signed zero, without lossy rounding.

The local `.engine/changes` store holds immutable plans and evaluation artifacts,
request receipts and pinned executables. An individual JSON artifact is bounded
to 128 MiB, with 96 MiB reserved for evaluation evidence; the store permits 512
files and 1 GiB. Archive old experiment artifacts
explicitly when the storage limit is reached. Wall times are single local
observations including worker startup and evidence transport, not performance
budgets or a general agent-productivity measurement.

## Scope

[`prepare_prefab_rebase`](prefab-changes.md) derives the complete set of scene
writes for every instance linked to one observed prefab source. It records
derivation evidence and uses the same preparation, evaluation and publication
contracts below; the source itself remains a guarded, unchanged dependency.

This workflow tests authored scene changes against a fixed compiled application.
The deadline-supervised processes isolate runtime instances; they are not a sandbox
for untrusted plugins. Trusted Rust callbacks can have external side effects,
which is why interrupted requests must not silently rerun. The coordinator's
operations preserve authored files during evaluation; this is not a guarantee
against a plugin deliberately writing those files itself.
It does not compile candidate Rust, edit asset bytes, generate natural-language
tests, infer intended gameplay or prove untested input sequences. Reusable prefab
sources and asset recipes participate as guarded dependencies; scene preparation
is not an implicit prefab propagation or asset reimport operation.

Evidence must describe its actual coverage. Bounded retained event/state changes
are not an exhaustive history when a limit is reached. Deterministic replay and
canonical numeric equality retain the engine's existing contracts; differences
are never hidden by rounding.

## Verification

The [recorded acceptance](../evidence/change-plans-acceptance.json) covers private Signal Run
and Lumen Tactics fixtures: 76 public CLI calls, 12 passing baseline/candidate
scenario runs, rejected failed/stale publications, exact tested scene bytes,
retries and grouped undo. Ten matching Wasm/browser captures cover both preview
sides on WebGPU/WebGL and each candidate campaign on WebGPU. The record preserves
the initial native and capture failures, their repairs and all artifact hashes.
Its earlier 765-test workspace run is separate from the final 275-test CLI run
and explicitly invoked fault test. These checks establish the recorded cases,
not performance or agent productivity.

```sh
cargo test -p engine_cli --test it --locked -- changes_evaluation:: change_transports:: change_jobs::
cargo build -p engine_cli --example debug_faults --locked
cargo test -p engine_cli --test it --locked -- change_jobs:: --ignored
node scripts/check-build-publication.mjs
python3 scripts/check-change-plans.py --game action --output NEW_ACTION_DIRECTORY --cache-from examples/action-game
python3 scripts/check-change-plans.py --game tactics --output NEW_TACTICS_DIRECTORY --cache-from examples/tactics-game
python3 scripts/check-change-suites.py --game tactics --output NEW_SUITE_DIRECTORY --cache-from examples/tactics-game
python3 scripts/check-change-jobs.py --output NEW_JOB_DIRECTORY --cache-from examples/tactics-game
node scripts/capture-change.mjs --bundle RETAINED_BUNDLE_ARTIFACT --case preview --side candidate --output NEW_CAPTURE_DIRECTORY --backend webgpu
```

Freeze and rebuild the SDK before the game proofs. The harness defaults to the
`dev` profile; `--profile release` explicitly selects a production-profile proof.
Each harness run makes a fresh private game copy; `--cache-from` optionally performs a macOS APFS copy with
distinct inodes, never a shared Cargo target. The proof changes visible UI plus a
gameplay value, keeps existing campaign and short scenario cases, rejects failed
and stale publication, verifies exact tested scene bytes and retries, then undoes
the transaction to restore the clone's authored bytes. Original games remain
unchanged. The report retains requests, envelopes, worker evidence and the bundle
path. Raw failures remain in the output directory.

Capture is a separate check against the retained build. It replays the selected
case in matching Wasm and compares each tick hash after transition activation.
It uses the runtime digest directly when available and reads the hash from the
full snapshot on older publications. It always compares the complete final
snapshot and checkpoint, then restores and renders that checkpoint in a real browser with
audio disabled. Repeat with `--side baseline` and the affected `webgl` backend
when reviewing a visual change. Capture covers its selected case and backend;
it does not claim visual quality or runtime performance.

The job harness uses a fresh Lumen Tactics copy and every declared scenario plus
preview. It retains status snapshots during execution, checks stable generations
and exact retries, then publishes and undoes the tested bytes. Start/status
latencies are recorded as local observations. The separate fault integration
tests count trusted callback invocations through cancellation and coordinator
death; they verify that resumption executes only untouched sides and that a
worker exits when its coordinator's parent-watch pipe closes.

The [background-job acceptance record](../evidence/change-jobs-acceptance.json) retains the
complete Tactics proof: 12 passing case-side runs, 2,408 ticks, 14 status snapshots,
stale-control rejection, exact publication/retries and grouped undo. It separates
the earlier 322-test CLI run from the final focused checks after host capability
attestation, including real cancellation and coordinator-death tests. This native
orchestration milestone adds no browser or performance claim.
