# Adversarial Review of the Engine Design

Date: October 4, 2026

Reviewed design: version 0.1. Result: contracts revised in [design version 0.2](../architecture/design.md).

Three parallel reviews challenged persistence and concurrency, runtime and browser behavior, and product evaluation. An integration pass examined build provenance and authority boundaries. A focused second pass checked the revised contracts and exposed two further edge cases: repeating an external write after restore and changing GPU content underneath a correctly labeled capture. Both are incorporated below.

The findings are design defects and missing guarantees, not reproduced bugs in an existing engine. “Addressed” means the design now specifies the required behavior. All runtime acceptance tests below remain to be implemented. P1 identifies a contract that could cause data loss, invalid state, or false verification; P2 identifies a significant operational or evaluation gap.

## Persistence and editing

### R1 Guard references created after validation

**P1 — Addressed.** A deletion preview can find no users of prefab A, then a concurrent transaction creates scene B referencing A. A's document revision remains unchanged, so document guards alone allow a dangling reference.

The [transaction contract](../architecture/design.md#transactions-and-concurrent-editing) now guards collection/relationship query results and revalidates graph integrity against the complete current candidate under the commit lock.

**Acceptance:** Prepare deletion of A, commit B referencing A, then apply the deletion. It must fail without changing either document. Repeat with newly created overrides and duplicate document IDs.

### R2 Bind validation to the actual executable contract

**P1 — Addressed.** A native schema helper can expose a component or field omitted by the Wasm build through target-conditional Rust code. A source revision alone does not identify the schema that the running executable understands.

[Component registration](../architecture/design.md#components-and-schemas) now requires target-independent authored schemas, explicit capability constraints, and catalog agreement across the helper and native/Wasm executables. Transactions guard the catalog and selected validation profile.

**Acceptance:** Add a target-conditional registration or field. Activation and export must reject the mismatch before loading the scene, naming the differing type. A stale catalog cannot validate a later edit.

### R3 Make runtime application transactional or refuse it

**P1 — Addressed.** A collider adapter can mutate successfully before a second adapter fails. Reporting the old revision afterward labels a mixed world as coherent.

[Runtime consistency](../architecture/design.md#filesystem-and-runtime-consistency) now requires fallible preparation before authoritative mutation, followed by an atomic swap or tested rollback. Unsupported updates require a restart. Unexpected partial mutation faults and quarantines the session instead of claiming successful rollback.

**Acceptance:** Inject a failure in the second of two adapters. Either neither change becomes visible or the session becomes unusable pending recovery. It must never continue playing a mixed revision.

### R4 Fence queued commands when ownership changes

**P1 — Addressed.** An expired owner can leave a future input queued that executes after another agent acquires the session. A lost acknowledgement can also cause the same input to be submitted twice.

[Session ownership](../architecture/design.md#runtime-session-ownership) now uses lease epochs checked at both admission and execution, explicit disposition of old queued work, and request deduplication scoped to the session and generation. Same-tick inputs have deterministic producer ordering.

**Acceptance:** Queue input and a long step, expire the lease, transfer ownership, and resume. No unsettled command from the old epoch executes. Resending an identical timed-out request causes one logical event; different content under the same identity fails.

### R5 Preserve edits made while recovery is pending

**P1 — Addressed.** A service can crash after replacing one file of a transaction. If a human changes that file while the service is down, blind recovery can overwrite the newer content.

[Filesystem recovery](../architecture/design.md#filesystem-and-runtime-consistency) now records before/after hashes, absent-file states, a durable commit decision, and an ordered acknowledgement boundary. A third on-disk value enters reconciliation without overwriting it. Historical transaction success is distinct from current worktree divergence.

**Acceptance:** Crash after each prepare, decision, replacement, durability, and receipt phase. Edit an affected file while stopped. Restart must preserve those bytes, expose a precise status, and prevent readers/builds from treating a mixed worktree as a complete revision.

## Simulation and evidence

### R6 Bind captures to pixels and resources

**P1 — Addressed.** A capture submitted for revision A can finish after revision B applies and be mislabeled B. Even frozen metadata is insufficient if a texture or render target is overwritten before the capture uses it.

[Runtime perception](../architecture/design.md#runtime-perception) now stamps evidence at presentation extraction and pins the resource generations used by the frame. Capture copy ordering prevents premature target reuse. Color and entity-ID passes share the same extraction and resources.

**Acceptance:** Delay submission and readback across a scene edit, texture replacement, and another frame. The image, object mapping, and metadata must agree on A, and cannot satisfy a request for B.

### R7 Capture system state beyond ECS components

**P1 — Addressed.** A spawn counter in a private system local or an event-reader cursor can reset during restore even when every visible component is serialized. Change-triggered logic can also run again because a reconstructed world appears newly inserted.

[Checkpoint rules](../architecture/design.md#checkpoints-and-replay-contracts) now require registered authoritative system state, event cursors, and engine change counters. Opaque locals and raw change-detection flags cannot drive gameplay in checkpoint-safe mode. Deferred structural mutations are flushed at snapshot boundaries.

**Acceptance:** Restore fixtures containing a private counter, consumed and unconsumed messages, change-triggered behavior, and deferred entity creation. Compare the subsequent event sequence and every tick's hash. Unregistered opaque state must make the capability unavailable.

### R8 Separate asynchronous results from external effects

**P1 — Addressed.** A fetch from a previous run can complete after restore and enter the new world. Replay can duplicate live callbacks. Separately, a save may commit before its acknowledgement is received, so reissuing the pending write can overwrite newer data.

[Host request rules](../architecture/design.md#simulation-and-reproducibility) now fence completions by generation and identity, supply recorded results during replay, and suppress replay side effects. Restore distinguishes reads from writes. Save effects use stable IDs, expected versions, and non-rewound receipts; unknown outcomes require reconciliation or an isolated experiment namespace.

**Acceptance:** Delay and reorder callbacks across restore, deliver a recorded and live result for the same request, and withhold acknowledgement of a committed save. Require one eligible result, no replay writes, and no repeated write or newer-save overwrite.

### R9 Recover from code that never yields

**P1 — Addressed.** An infinite loop in a main-thread Wasm tick prevents pause, cancellation, lease expiry, and any watchdog sharing that execution thread from running.

[Local execution rules](../architecture/design.md#cli-and-local-access) now separate cooperative cancellation from external fault containment. Native workers and browser test contexts have an external supervisor with a termination path. A fault does not imply recoverable runtime state.

**Acceptance:** Run a nonterminating game system and a hanging importer. The supervisor must time out and terminate the affected worker/context while the coordinator remains responsive, preserving authored files and completed evidence.

### R10 Reject smooth rendering of incorrect simulation speed

**P2 — Addressed.** A game can render at 60 frames per second while advancing only 30 simulation ticks. A rare two-second freeze may also evade a p95-only metric.

[Performance gates](../architecture/design.md#performance-targets-and-measurement) now cover observed frame delivery, maximum stalls, active simulation progress, backlog, input admission latency, and actual workload counts. Only evaluator-controlled lifecycle/load intervals can be excluded.

**Acceptance:** Skip every other simulation tick, inject a two-second foreground freeze, and suppress part of the declared workload. Each must fail even if its p95 or CPU submission timing passes.

## Product claims and evaluation

### R11 Move fresh release evaluation after both games exist

**P1 — Addressed.** M3 previously called for held-out evaluation while M4 created the second game required by that suite. Using those results to improve the engine also contaminated later claims of fresh evaluation.

[Evaluation sequencing](../architecture/design.md#measuring-the-agent-advantage) now uses development tasks at M3 and freezes the final two-game candidate after M4. Tasks whose contents or results guide implementation become development evidence, including successful tasks. New release claims use reserved unexposed tasks and fresh agent contexts.

**Acceptance:** A milestone audit must reject a final two-game result at M3 and reject reuse of an exposed task as fresh evidence for an improved candidate. Report all attempts with task-clustered uncertainty.

### R12 Give the grader independent authority over results

**P1 — Addressed.** An agent can leave assertion files unchanged yet fabricate a passing report, alter its observation adapter, special-case a public seed, or submit an old screenshot. Game build scripts can also reach a grader if it shares their execution boundary.

[Independent verification](../architecture/design.md#flagship-acceptance-exercise) now rebuilds submitted game changes in a separate environment with a pinned engine, immutable grader, permitted-change scope, independent captures, and undisclosed variations. Agent reports remain review material. Release exports are tested independently from instrumented builds.

**Acceptance:** Fabricated JSON, a stale-build capture, a modified observer, and a mechanic hard-coded to the public seed must not establish a pass. Record the remaining observation trust assumptions; this is not a proof against arbitrary malicious game code.

### R13 Prevent the baseline from using the treatment tools

**P2 — Addressed.** Removing MCP does not remove structured tools if the baseline can call their CLI, HTTP, or WebSocket equivalents. Removing ordinary build tools instead would unfairly cripple the baseline.

The [evaluation access matrix](../architecture/design.md#measuring-the-agent-advantage) grants identical ordinary authoring/build/browser access while reserving the prebuilt structured operations under study for the treatment. Enforcement spans transports, and baseline-written instrumentation is allowed with its cost counted.

**Acceptance:** Probe restricted operations over all exposed transports with baseline credentials. They must fail, while build, preview, conventional tests, and export succeed for both arms.

### R14 Require an early product decision

**P2 — Addressed.** The original roadmap could progress into a second game and a richer editor even when structured tools were slower, costlier, and no more reliable than ordinary development.

[M3](../architecture/design.md#milestones-and-exit-gates) now gates further editor/tool expansion on a prespecified improvement in the development comparison. Failure requires revision and another comparison, or an explicit architecture decision explaining why work continues. The ambitious two-game goal remains.

**Acceptance:** Supply a result that is equally correct but slower, costlier, and no less intervention-heavy. The flagship eventually working cannot by itself make M3 pass.

### R15 Make capabilities describe the current session

**P2 — Addressed.** Engine-level checkpoint support says little about a game with unserializable state. A renderer feature may exist but be unavailable on the current adapter. Agents otherwise discover those limits after making changes or launching long work.

[Protocol discovery](../architecture/design.md#agent-and-editor-protocol) now separates implementation, tested conformance, and current availability, with stable IDs, prerequisites, scope, and reasons. The same registry drives preflight and export. Finite job/artifact limits and retention behavior are explicit.

**Acceptance:** Load a non-checkpointable game and a profile missing a required format. Discovery and preflight must explain both failures without mutation. Oversized jobs are rejected or terminated within their declared limits; pinned evidence is not silently evicted.

## Integration findings

### R16 Keep visual readiness and animation quality out of gameplay

**P2 — Addressed.** Enemy spawning can depend on mesh download timing, or a skipped visual animation frame can skip a damage marker. Native tests and slower browsers then execute different games despite sharing source.

[Asset classification](../architecture/design.md#assets-and-gameplay-extensibility) now separates canonical simulation content from presentation variants. Scene start/load boundaries wait explicitly for critical content. Gameplay animation/root motion advances on the simulation clock, independently of rendering.

**Acceptance:** Delay visual downloads, reduce animation quality, skip presentation frames, and switch render profiles while replaying the same logical inputs. Authoritative events and state hashes must remain unchanged within the declared execution profile.

### R17 Separate preview content from editor authority

**P2 — Addressed.** Serving generated game content with the editor's origin or credentials can give it access to project editing/build authority. Loopback binding alone does not establish privilege separation.

[Local access rules](../architecture/design.md#cli-and-local-access) now use distinct origins and scoped tokens, validate cross-window source/origin, and confine preview credentials to its runtime channel. Native build execution remains an explicitly separate trust decision.

**Acceptance:** Preview content must fail to invoke authored writes/builds, read editor credentials, or spoof an authorized cross-window sender. Test Host/Origin validation and symlink path escape as well.

### R18 Do not equate a source hash with a reproducible build

**P2 — Addressed.** A copied source tree can contain a mixed file update or depend on external paths, environment variables, or build-script network access. Its digest does not identify all behavior of the build.

[Build snapshots](../architecture/design.md#transactions-and-concurrent-editing) now verify copied bytes against manifests, require settled input batches, and fingerprint declared tools/dependencies/environment. External path dependencies are copied or rejected. Controlled release builds run offline; uncontrolled development builds are labeled. Executable hashes remain part of evidence identity.

**Acceptance:** Change a source file during capture, introduce an external path dependency, and make a build consult undeclared input. Reject an incoherent snapshot or mark the build outside the reproducible contract; never silently assign it verified provenance.

## Remaining evidence and decisions

The second review pass found the original scenarios addressed at the contract level. Its residual write-restoration, capture-resource, and evaluation-contamination cases are included in the revised requirements above.

The design still needs implementation evidence:

- M0 must establish actual Rust/Wasm build cost, renderer feasibility, schema agreement, checkpoint behavior, and watchdog recovery.
- Transaction fault injection and runtime adapter failure tests must demonstrate the specified atomicity boundaries.
- The stated performance budgets remain provisional, including worst-stall limits and the selected compatibility feature set.
- The agent advantage remains a hypothesis until the controlled M3 comparison and fresh M5 release evaluation pass.

The review retains the Rust runtime, owned architecture, 2D and 3D scope, human editor, and WebGL2 compatibility objective. The changes strengthen their contracts and sequencing; they do not claim that the engineering work has been completed.

## Implementation review: engine foundation, October 4, 2026

The subsequent implementation pass used independent kernel, renderer and project-tool reviews plus actual browser testing. Findings changed the code before delivery:

| Finding | Adjustment and executable evidence |
| --- | --- |
| Arena assumptions leaked into the engine | Separate generic kernel, arena plugin and physics plugin; independent typed motion plugin runs identically in native Rust and Wasm. |
| A checksummed save could still contain aliased physics handles or inconsistent solver/ECS poses | Unique-handle and backend/cache invariants; re-signed invalid checkpoints are rejected without changing the live world. |
| Rust/JavaScript number spelling broke checkpoint restore and source identity | Roundtrip float parsing, exact semantic checksums and source-number canonicalization; browser-normalized physics scenes now match native state and checkpoint continuation. |
| An edit could commit while the editor lost its response and undo receipt | Retain request/receipt, replay the identical request on reconciliation, and scope pending browser storage to canonical project identity. Twelve frontend recovery cases complement durable transaction tests. |
| Direct CLI project edits did not validate referenced assets | Explicit `--project` routing shares HTTP/MCP asset validation; regression covers rejected missing assets, retry after import, deduplication and undo. |
| Exported scene copies polluted source discovery | Generated export roots are excluded using their export manifest; nested export regression preserves a single authored document. |
| Hierarchy shear and physical bodies had competing transform authorities | Exact world matrices in rendering/picking; root-level physical bodies and rejection of dual arena/Rapier authority. |
| GPU backend color-space and editor-grid differences escaped headless tests | Backend-aware output color transfer and grid-before-geometry draw order, followed by real WebGPU/WebGL2 browser checks. Standalone play hides editor overlays. |

The final workspace suite passed 83 Rust tests. Native/Wasm arena replay, full physics state/checkpoints, independent plugin execution, the real-MCP create/edit/assert/undo/import/export workflow, and browser comparison all passed. A standalone exported workshop also ran from a plain static server. These findings establish the implemented foundation's tested boundaries; they do not establish the unimplemented roadmap, performance budgets or held-out agent advantage. See [implementation status](implementation-status.md) for remaining limits and browser coverage.
