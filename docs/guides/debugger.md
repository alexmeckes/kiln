# Isolated runtime debugging

The debugger runs the selected game's native executable in a supervised child process. An experiment pins its original scene or complete campaign, seed, executable digest and, for independent game projects, the matching published native/Wasm build. Editing source or rebuilding a game does not change an existing experiment.

Experiments are paused between explicit steps. There is no wall-clock background simulation or shared live controller. The same operations are available through `engine debug --project ROOT --request request.json`, MCP `engine_debug` with a `request` argument, and `POST /api/debug`. Studio's **Debugger** tab calls that HTTP interface.

## Start and inspect

Build an independent project first, then send a start request with a fresh UUID:

```json
{
  "operation": "start",
  "request_id": "10000000-0000-4000-8000-000000000001",
  "path": "scenes/main.scene.json",
  "seed": 17
}
```

The receipt supplies `identity` and `control_token`. The start request ID is also its session ID. Repeating the exact start request recovers its original receipt and controller token. A different payload using that ID fails.

Query fields selectively. Ordinary responses are limited to 64 KiB; entity pages contain labels and component names unless particular component values are requested. JSON pointers address the generic engine snapshot, including `/scene/entities/<UUID>/components/<type>` and `/resources/<type>`.

```json
{
  "operation": "query",
  "session_id": "10000000-0000-4000-8000-000000000001",
  "generation": 0,
  "tick": 0,
  "limit": 10,
  "components": ["engine.grid_occupant@1"],
  "paths": ["/resources/tactics.state@1/phase", "/resources/tactics.state@1/selected"]
}
```

Use `next_after` as the next query's `after`, retaining the same generation and tick. Queries reject changed observations rather than silently paging through a moving world. `status` and `list` return summaries without opaque solver state. Request a `bundle` when complete state is needed.

## Campaign sessions

Add `"mode":"session"` to `start` and select the playable world root, for example
`"path":"scenes/hub.scene.json"`. The default `mode:"scene"` preserves existing
clients and stored scene experiments. Studio selects session mode for an authored
`engine.world@1` root.

Session start resolves and validates every declared scene under the project
observation guard inside the deadline-supervised application worker. It pins the
complete `WorldBundle`, semantic world revision and each source document revision;
subsequent steps never reread authored scenes. Pending project recovery rejects
this read rather than repairing source as part of an isolated experiment.

The identity distinguishes the two clocks:

| Field | Session-mode meaning |
| --- | --- |
| `tick` | Campaign `session_tick`; use this for every query and control guard. |
| `active_scene` | UUID of the currently admitted scene. |
| `local_tick` | Current simulation tick. Legacy replacement-only worlds reset it on scene entry; worlds with additive layers or persistent entities keep it equal to the continuous `session_tick`. |
| `transition_sequence` | Number of successful scene admissions. |
| `world_revision` | Semantic digest of the entire pinned world bundle. |
| `scene_revision_count`, `scene_revisions_hash` | Bounded identity of the pinned source observations; the bundle carries the complete `scene_revisions` list. |

Entity pages inspect the active scene. JSON pointers address the complete
`SessionSnapshot`: `/active/scene/entities/<UUID>`, `/active/resources/<type>`,
`/active_scene`, `/session_tick` and `/transition_sequence`. For example,
`/active/resources/signal.progression@1/clears/district` observes Signal Run's
persistent progression without adding game-specific debugger logic.

Each input advances the ordinary `WorldSession` path. A requested transition is
prepared, validated and admitted before that debugger tick becomes durable. Trace
records identify source and destination clocks, the prepared ticket, and emitted
fixed-step system events. Destination startup executes normally on entry; startup
callbacks themselves are not individual traced-system records. A destination
startup failure retains the last complete valid session, including progression and
input latch. A panic or deadline discards the whole uncommitted worker request.
Assertions still stop at their first failing *completed* tick.

Named checkpoints include the complete `SessionSave`. Worker resume and restore
rehydrate validated typed state without rerunning entry or active-scene startup.
Replay deliberately starts the pinned campaign from its original seed, checks the
initial hash, and compares every complete authoritative session hash across scene
changes. No scene or resource fields are omitted to make equality pass.

## Step, assert, and trace

Every mutation requires a `control` object with the session ID, controller token, observed generation, expected current tick, and a new UUID request ID. An uncertain retry must repeat that complete request. A last-good interrupted receipt is durably admitted before game callbacks execute, then atomically replaced with the resulting state and receipt. A crashed coordinator or failed final publication leaves that admitted receipt; retries do not rerun uncertain callbacks. Read-only operations do not need the controller token.

```json
{
  "operation": "step",
  "control": {
    "session_id": "10000000-0000-4000-8000-000000000001",
    "token": "REPLACE_WITH_CONTROL_TOKEN",
    "generation": 0,
    "expected_tick": 0,
    "request_id": "10000000-0000-4000-8000-000000000002"
  },
  "ticks": 60,
  "actions": [{"actions": {"end_turn": 1}}],
  "watch": ["/resources/tactics.state@1/phase"],
  "assertions": [{"path": "/resources/tactics.state@1/turn", "op": "lte", "value": 2}],
  "timeout_ms": 5000
}
```

Actions are one explicit logical input frame per tick, with at most 10,000 frames
and no more frames than requested ticks. Debug steps do not expand scenario-only
`hold` fields. Ordered messages belong only to their listed frame. Missing frames
have no active actions. Assertions are evaluated after every completed tick; execution stops at the first failure. Assertions describe invariants during this step, not only the requested final state. Use the existing `scenario` operation for final-state assertions.

Check `passed` even when the transport returns `ok:true`. A failing assertion preserves its completed state for inspection. A system error reports the failing system and keeps the last valid checkpoint. A panic or deadline failure discards the uncommitted worker attempt and retains the previously committed checkpoint. Faulted sessions must restore a checkpoint before stepping again.

The `trace` operation accepts `session_id`, `generation`, optional `after_tick`, and
a page `limit`. It returns the largest whole-record prefix that fits both the
requested limit and the 64 KiB reply ceiling. `has_more` indicates remaining rows;
`page_limited:true` identifies a byte-limited page. Continue with `next_after_tick`
and the same generation until `has_more:false`; no omitted row advances the cursor.
A single record that cannot fit with its envelope fails explicitly with a `bundle`
remedy. Restoring a checkpoint invalidates the old generation and its page cursor.
Each retained tick records its input, state hash, watched value changes and ordered systems. Events are attributed to the system executing when they were emitted. Declared reads/writes remain advisory metadata. Arbitrary component writes have no inferred causal explanation. Per-system event truncation and dropped trace ticks are explicit. Tracing is outside authoritative state and does not affect hashes.

### Opt-in watched fields around systems

Add `system_watch` to a step to observe selected registered typed values immediately
before and after scheduled fixed-step callbacks. This is separate from the existing
`watch` array, which still compares completed tick snapshots. For example:

```json
{
  "selectors": [
    {"kind":"component","entity":"72000000-0000-4000-8000-000000000002","component":"fixture.motion@1","pointer":"/intent"},
    {"kind":"resource","resource":"fixture.counter@1","pointer":"/value"}
  ],
  "max_value_bytes": 4096,
  "max_trace_bytes": 65536
}
```

Use that object as the step's `system_watch` value, retaining the original control
guards. A pointer is relative to its selected component/resource; the empty default
selects the complete typed value. There are no wildcard or inferred selectors.
Unknown registrations and structurally invalid configurations are rejected before
mutation admission against the original worker's pinned registration names, leaving
the session usable. Historical sessions without that catalog can continue ordinary
steps but must start a current experiment before opting in. Independent worker
admission rechecks the contract before stepping; a worker failure retains the
usual durable fault receipt and last-good state. Exact retries include the same
selectors and budgets. Changing them requires a new request ID.

Each retained tick includes `system_watch.config`, so selector indices remain
interpretable when different steps select different fields. Each system's optional
`watched.changes` reports `selector_index`, `before`, `after` and component owner
generations. Observation statuses are `present`, `missing`, `error` and `truncated`;
a missing field differs from a present JSON null. Presence/status changes, errors and truncated samples remain explicit even when no
usable value comparison is available. A persistently missing selector with the same
reason and owner does not produce a change. Owner generation
changes distinguish replacement of an entity with the same UUID. Unchanged present
values do not produce a change. Tracing off omits these additions entirely.

These are callback boundary observations, not intercepted writes or proof of
causality. A callback can write and restore a value without a visible difference.
Kernel input/context/time/deferred/message boundaries and destination startup are
outside these samples. Their changes must not be attributed to the first scheduled
system. Campaign transition evidence continues to describe admission separately.
Declared read/write access remains advisory for legacy callbacks; opt-in
[checked systems](../architecture/system-access.md) enforce their restricted API separately from
these observations. Only selected codecs are used; trusted
codec implementations can allocate internally, and retained diagnostic limits do
not sandbox plugin code.

A configuration admits 1–32 unique selectors, names up to 128 bytes, canonical
entity UUIDs and JSON pointers up to 512 bytes. Value budgets are 1–16,384 bytes
(default 4,096); per-tick system trace budgets are 1,024–262,144 bytes (default
65,536). Oversized observations and omitted observations/systems report truncation
and drop counters. The public completed-tick envelope still has its 64 KiB ceiling;
it may omit trailing complete system records, reporting
`system_watch.systems_dropped`, `observations_dropped` and `truncated`.
These outer counters include counters carried by removed records. Lower budgets reduce diagnostic
coverage without changing completed simulation state. Unrelated legacy oversized
tick watches/assertions remain subject to their existing explicit size rejection.

Tracing is request-local diagnostic state. Checkpoints, complete snapshots and
state hashes retain all authoritative fields. Restore discards abandoned trace
history. Replay runs without watched instrumentation and compares the original
complete authoritative hash history; it does not reconstruct per-system samples.
Returned callback errors retain bounded attempted-system evidence, while panics and
deadlines retain the last-good checkpoint through the existing worker supervisor.

## Checkpoints and replay

Start creates the named checkpoint `initial`. `checkpoint` and `restore` take `control` and `name`; names are unique and bounded. Restore increments the session generation, restores the input/hash history at that point, clears traces from the abandoned branch, and rejects later controls from the old generation. Retrying a previously completed restore still returns its original receipt.

`replay` takes `session_id` and optional `timeout_ms`. It starts a new worker from the original scene and seed, replays committed inputs, and compares every recorded state hash. A mismatch identifies the first divergent tick. Failed worker attempts are retained separately in `last_attempt` evidence rather than presented as committed replay history.

`stop` takes `control`. It prevents further mutation while preserving readable evidence and receipts. Tokens are local experiment control capabilities, not remote authentication. This trusted-workspace debugger does not sandbox native Cargo scripts or malicious plugins.

## Evidence and exact browser capture

`bundle` takes `session_id` and returns a content-addressed artifact path, digest and byte size. The bundle contains the pinned authored scene, checkpoint, complete authoritative snapshot, input tape, per-tick hashes, retained traces, failure and last attempted request, plus executable/build identities. Session-mode bundles use version 2 and additionally carry the complete world and session save; scene bundles retain version 1. It deliberately reports `capture_status:not_captured`.

For an independent game with a published matching Wasm build:

```sh
node scripts/capture-debug-session.mjs \
  --bundle /absolute/project/.engine/debug/bundles/HASH.json \
  --output /absolute/project/.engine/captures/experiment-1 \
  --backend webgl
```

The capture tool verifies build provenance, restores the checkpoint or campaign save in Wasm without startup, compares every supplied authoritative snapshot field plus tick/hash, renders the exact active scene without advancing simulation, and rechecks state. It writes `capture.png` and `capture.json` with generation, tick, build, backend, camera, dimensions and artifact hashes. Output must be a new directory. Browser dependencies are development tools; exported games do not require Node or Playwright.

Capture verifies the complete format-2 publication: native and Wasm payloads,
input index, browser files, Studio stamp and the resulting build identity. It
executes a private snapshot of those verified browser bytes. Older publications
without full browser integrity metadata fail explicitly and require their original
capture tool. `node scripts/check-build-publication.mjs` covers modified payloads,
extra files, forged hashes and snapshot isolation. The reported provenance-file
hash records descriptive metadata; the pinned build identity binds executable
payloads and input identities.

For many independent replays or screenshots, use [headless batch capture](../history/batch-capture.md).
It reuses a verified publication and warm workers, advances fixed ticks without
real-time pacing, and captures only requested offsets from a restored checkpoint.
The single-frame command above remains available.

### Direct agent handoff to an open Studio

Await `engineStudio.ready`, fetch the existing session's public frame, and pass it
straight to the development bridge. This does not create another experiment or
require the controller token/tab storage:

```js
const response = await fetch('/api/debug/frame', {
  method: 'POST',
  headers: { 'Content-Type': 'application/json' },
  body: JSON.stringify({ session_id: SESSION_ID }),
});
const envelope = await response.json();
if (!envelope.ok) throw new Error(JSON.stringify(envelope.error));
await engineStudio.ready;
const receipt = await engineStudio.previewDebugFrame(envelope.result);
```

An already obtained complete debugger bundle is also accepted. The operation
shares the **Preview exact state** implementation: startup-free restore, complete
snapshot/hash validation, asset/font/image admission, then camera/canvas submission
and DOM UI update. It validates state again after admission and rendering. The
receipt contains the debugger identity, state hash/tick, camera, canvas dimensions,
and resolved live UI layout. Use your browser's screenshot operation on `#viewport`
to include both the canvas and game UI. No extra simulation steps or sleeps are
needed. The promise confirms submission and DOM update, not GPU completion or
physical display. Exact preview freezes automatic ticks, including paused-domain
callbacks; explicit stepping or resume remains available. `progress().exact_preview`
exposes that freeze. Busy authoring/runtime work and incompatible states reject;
the caller retains the original frame rather than refreshing its guards.

This works with a matching local bundled SDK Studio as well as manifest projects.
It establishes runtime-state compatibility, **not verified browser publication
provenance**. Use the retained-publication capture command above when that stronger
evidence is needed. Exported players do not expose this mutation bridge.

Studio's **Preview exact state** transfers the complete checkpoint explicitly and verifies the current browser build can reproduce it. It does not overwrite authored data. If a retained session belongs to a different build, use its bundle capture tool rather than trying to migrate the checkpoint. Bundled projects without `engine.toml` have no coherent published browser bundle; use the local Studio handoff above for state-checked previews, not the retained-publication capture command. Version 1 evidence remains readable, but historical Wasm modules without the static restoration APIs fail explicitly; use the capture tool matching their original build. The startup-free capture guarantee applies to capable matching modules.

## Bounds and verification

Defaults and ceilings are discoverable through `engine schema` (`debug_schema`) and capabilities (`debug_limits`). Current bounds: 32 retained sessions per project, 10,000 committed ticks per session, 128 retained trace ticks, 8 checkpoints including `initial`, 256 mutation receipts, 128 MiB session/worker/bundle payloads (world inputs remain limited to 64 MiB), 64 KiB ordinary replies, and 100–10,000 ms worker deadlines, including executable bootstrap, source validation and startup. Large queries fail explicitly with a remedy. Fault details exceeding 128 KiB are explicitly truncated; compact receipt summaries point to the evidence operation. No receipt is silently evicted. Stopped sessions count toward retention; archive their files from `.engine/debug/sessions` when their experiment is no longer needed.

```sh
cargo test -p engine_cli --test it -- debug_sessions::
cargo test -p engine_core --test debug_trace
cargo build -p engine_cli --example debug_faults --locked
python3 scripts/check-debug-workflow.py
python3 scripts/check-debug-world-workflow.py
python3 scripts/check-debug-system-watch.py
```

The black-box fixtures exercise actual Rust infinite loops, panics, returned system errors, exact retries, first failing assertions, event provenance, replay, evidence artifacts and MCP queries. Campaign coverage adds input-driven transitions, pinned authored revisions, complete progression/checkpoint equality, startup-free resume and destination admission failures. Browser capture and game behavior require their separate acceptance checks. This is correctness evidence, not a measured claim about agent completion rates.

## Observed repair exercise

In a copied tactics project, one authored `KeyS` binding was deliberately changed from `cursor_down` to `cursor_up`. A coding agent used public inspection, the Wasm physical-input mapper, bounded debugger queries, stepping, traces and replay to locate the wrong field. One revision-guarded `component.set` restored `/bindings/7/action`; an identical retry recovered the same transaction receipt. Independent verification confirmed the resulting scene equaled the pre-injection baseline, all unrelated authored content was unchanged, and the same physical input moved the cursor from `[1,6]` to `[1,7]` instead of `[1,5]`. Both recorded sessions replayed successfully.

This single exercise was not blinded: the repairing agent had previously worked on the game. It demonstrates the tool workflow, not general task success, cost, or an advantage over another engine.

## Watched-system acceptance and small repair comparison

[The acceptance record](../evidence/system-watch-acceptance.json) preserves the public checks,
exact state/replay boundary, optional tracing overhead and two fresh agent trials.
One Sol participant in each condition repaired the same three authored fixture
faults, with identical initial scene hashes and one frozen executable. Both repaired
3/3 cases and passed all nine independent regression scenarios. The baseline used
49 CLI operations in 157.74 seconds; mandatory watched tracing used 52 in 215.64
seconds. The watched participant directly observed the later position overwrite.
This small sequential comparison does not establish a speed or completion-rate
advantage; prompts and exploration differed, and both participants could inspect
the fixture source.

The trials exposed an input-schema mismatch and an oversized nine-record trace
reply. The subsequent shared schema correction advertises explicit ordinary frames
for debug/progress while retaining scenario/profile holds. Trace responses now page
whole records within the same reply ceiling. The recorded trials used the earlier
frozen binary; they were not rerun after these corrections. A separate single local
debug-profile sample with two selectors measured about 1.98 times the plain
fixed-step duration; that is diagnostic overhead evidence, not a frame-rate claim.
