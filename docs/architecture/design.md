# Rust Web Game Engine Design

Status: Proposed architecture, version 0.2

Date: October 4, 2026

Audience: Engine implementers, coding agents, and developers creating games

The [agent-first architecture decision](agent-first-architecture.md) refines the development surface for coding-agent authorship. The current [tracked asset workflow](../reference/asset-pipeline.md) implements reviewed import plans, ownership-aware merges and atomic recipe/scene publication; broader design statements remain subject to implementation status.

Shipping monetized mobile games is proposed in six designs that are **not implemented**: [platform services](platform-services.md) (ads, purchases, notifications, analytics, remote config and the wall clock as recorded host facts with exactly-once grants), [big numbers](../reference/big-numbers.md), [mobile hosts](mobile-hosts.md) (embeddable native shells and a WebView host), the [release pipeline](release-pipeline.md), the [device lab](device-lab.md) and [pixel presentation](pixel-presentation.md) for low-resolution 3D. [Implementation status](../history/implementation-status.md) remains authoritative.

A [stylized pixel UI](../reference/ui-stylized.md) design, also **not implemented** and approved on 2026-10-27, adds per-state button faces, overshoot easing, text outlines and shadows, bitmap fonts, an integer UI-pixel layout grid and collection rows with their own buttons.

## Purpose and product direction

Build a Rust game engine for complete 2D and 3D browser games, with coding agents as primary users of its development tools. A successful agent can understand a project, implement substantial gameplay, inspect the running game, reproduce failures, and deliver a playable browser build with evidence that the change works. A human can inspect, edit, and review the same project through a browser editor.

The engine owns its project format, authoring operations, simulation boundary, renderer integration, asset pipeline, and inspection protocol. It reuses established libraries for lower-level infrastructure. The defining product capability is the complete authoring and verification loop; rendering quality, browser performance, and human usability must support that loop.

This document proposes the architecture and its delivery gates. A generic kernel, reusable physics and gameplay plugins, persistent Studio, MCP tools, and assertion runner now exist; see the [implementation status](../history/implementation-status.md) for what is actually implemented and verified. Unlisted design contracts remain proposed. Numerical budgets are initial engineering targets, subject to an explicit baseline review. `engine` is a placeholder command name, not a selected product name.

Reading guide: [architecture](#system-architecture), [project model](#project-model-and-persistence), [transactions](#transactions-and-concurrent-editing), [agent API](#agent-and-editor-protocol), [verification](#verification-and-agent-evaluation), and [milestones](#milestones-and-exit-gates).

The [adversarial review record](../history/adversarial-review.md) records the failure cases addressed in version 0.2 and the implementation tests they require. Design review does not establish that those tests already pass.

## Core decisions

| Area | Proposed decision | Reason |
| --- | --- | --- |
| Engine ownership | Own the architecture above reusable libraries | Control the authoring experience, compatibility contracts, and browser output |
| Runtime | Rust simulation compiled natively and to WebAssembly | Share gameplay logic between fast local tests and browser execution |
| Rendering | Custom integration and rendering passes over `wgpu` | Control feature profiles, observability, loading, and optional dependencies |
| Entity storage | Standalone `bevy_ecs` behind engine interfaces | Reuse storage and scheduling while retaining our own persistent identity and schema |
| Authoring | Typed Rust for new systems; validated data for scenes, composition, and tuning | Combine extensibility with rapid routine edits |
| Tools | One typed operation layer for CLI, editor, and MCP | Keep behavior consistent across human and agent clients |
| Persistence | Versioned text files, guarded transactions, and explicit runtime application | Make changes reviewable, recoverable, and safe to coordinate |
| Testing | Controlled simulation plus real browser evidence | Verify gameplay and platform behavior separately |
| Platform baseline | Single-thread browser runtime; WebGPU and a constrained WebGL2 profile | Support simple static hosting and deliberate compatibility |
| Delivery | Local development service and independent static game export | A published game runs without an editor, agent, or model service |

These are implementation defaults. Dependency versions and browser support are pinned and measured during the first milestone. Bevy documents that its ECS is usable as a standalone crate; adopting it does not require adopting the full engine. [Bevy ECS documentation](https://docs.rs/bevy_ecs/latest/bevy_ecs/)

## Users and complete workflows

The primary user is a coding agent working with a human game creator. The human supplies goals, plays the result, and makes judgments about feel, readability, and enjoyment. Agents need small, accurate observations, explicit editing contracts, complete examples, and reproducible failures. Engine contributors need stable subsystem boundaries and compatibility tests.

The engine must support these workflows through public interfaces:

1. **Create a game.** Generate a project, discover its schemas and capabilities, assemble a scene, implement gameplay, preview it, and export it.
2. **Extend gameplay.** Locate the relevant components and systems, change code or data, run behavioral tests, inspect the browser result, and provide a reviewable patch.
3. **Repair a defect.** Reproduce a reported failure, inspect state and events, identify the responsible source or asset, make a persistent fix, and rerun the same scenario.
4. **Improve performance.** Capture a declared workload, attribute time and allocations, change one relevant subsystem, and compare measurements under the same conditions.
5. **Collaborate.** Let humans and multiple agents edit independent documents concurrently, reject overlapping stale changes, and review history without losing authored work.

The engine provides mechanisms for those workflows. Task planning, model selection, and natural-language interpretation belong to the agent using the engine. Model credentials and inference are not required by the shipped game.

## Scope and release boundaries

The first complete demonstration is a stylized 3D action arena. Its systems include character movement, cameras, collision, animation, enemy behavior, combat, abilities, pickups, waves, sound, a 2D HUD, touch input, local saves, and a complete win and loss loop. The level and assets should be small enough to expose download and iteration costs.

Before declaring the engine generally usable, build a second game: a 2D turn-based tactics game with a tile map, selection, pathfinding, movement ranges, turn order, combat previews, and save and load. This tests assumptions about dimensions, time, cameras, UI, and state. Shared engine code cannot depend on either example game.

| Stage | Included capabilities |
| --- | --- |
| Architectural prototype | Project schemas, guarded edits, scene validation, headless simulation, browser rendering, structured inspection, and static export |
| Complete arena demonstration | Playable game, reusable gameplay modules, glTF and image import, audio, HUD, CLI, minimal browser inspector, scenarios, and input recording |
| Public preview | Both reference games, usable editor, bounded agent tools, mobile and compatibility profiles, migration fixtures, documentation, and published evaluation results |
| Later extensions | More sophisticated animation tools, richer materials, additional authoring automation, optional scripting, and remote collaboration |

MMO infrastructure, hosted accounts/matchmaking/NAT traversal/relay/WebSocket transport, built-in TLS termination, console platforms, photorealistic rendering, advanced cinematic tooling, an asset marketplace, and a hosted model orchestration service remain outside scope. While authoritative multiplayer was originally outside the initial releases, a bounded 8-peer authoritative multiplayer protocol with both browser loopback/same-host HTTP clients and native desktop TCP loopback/LAN co-op clients (up to 512 replicated view entities per peer, with dense hordes using compact game-owned `engine.sprite_batches@1` resources; no rollback server) has since been implemented—see [authoritative multiplayer](multiplayer.md) and [implementation status](../history/implementation-status.md#authoritative-multiplayer).

## System architecture

```mermaid
flowchart TD
    Agent[Coding agents] --> Tools[CLI and MCP adapters]
    Human[Human creator] --> Editor[Browser editor]
    Tools --> Service[Local project service]
    Editor --> Service
    Service --> Project[Versioned project and asset sources]
    Service --> Build[Validation and build pipeline]
    Project --> Build
    Build --> Native[Native simulation runner]
    Build --> Browser[Browser game runtime]
    Service --> Native
    Service --> Browser
    Native --> Evidence[Snapshots events traces and reports]
    Browser --> Evidence
    Evidence --> Service
    Build --> Export[Independent static web export]
```

The local project service owns project operations, build jobs, the asset catalog, and development sessions. It serves the editor and connects to browser or native runtimes. The browser host supplies canvas lifecycle, input, asynchronous I/O, audio, storage, and the development bridge. Production builds exclude the bridge.

The simulation depends on abstract host services and typed inputs, not on the editor, browser DOM, graphics device, or development server. Rendering consumes an extracted presentation view. GPU handles, audio device objects, and browser objects never enter serialized gameplay state.

The renderer reads this extracted view and cannot mutate authoritative gameplay. Skipping a frame, reducing graphics quality, or disabling a visual effect cannot change damage, collisions, timers, or other simulation outcomes. Authoritative gameplay computation remains on the CPU in the initial profiles.

### Proposed code boundaries

| Crate or package | Responsibility |
| --- | --- |
| `engine_model` | Persistent IDs, project and component schemas, typed asset references, migrations, and validation |
| `engine_runtime` | World lifecycle, ECS facade, schedules, inputs, events, state snapshots, and simulation clock |
| `engine_render` | Presentation extraction, render resources, cameras, sprites, meshes, materials, and debug passes |
| `engine_physics` | Optional 2D and 3D physics adapters, collision queries, and snapshot integration |
| `engine_assets` | Source metadata, importer interfaces, dependency graph, derived artifact manifests, and runtime loading |
| `engine_gameplay` | Optional movement, camera, interaction, ability, combat, and UI binding modules |
| `engine_protocol` | Versioned commands, queries, responses, diagnostics, and capability definitions |
| `engine_dev` | Project coordinator, transaction journal, file watcher, job execution, and runtime connections |
| `engine_test` | Scenario execution, replay comparison, browser harness integration, and evidence reports |
| `engine_cli` | Human-readable and JSON command interfaces; MCP adapter can initially live here |
| `engine_web` | Wasm entry point and a thin TypeScript browser host |
| `editor` | TypeScript editor using generated protocol types and schema-driven controls |

Start with modules where separate crates would add friction; preserve these dependency boundaries as the workspace grows. The runtime may use the model, but the model must not require a runtime, GPU, or filesystem. Protocol types must not expose raw ECS handles or library-specific physics types. The editor must not become a second implementation of project validation.

Asset import and asset loading are separate build features or packages. Full source-format importers, filesystem access, and offline optimizers belong to native development tools. Browser builds consume derived manifests and selected runtime decoders. A Wasm dependency fixture must catch accidental inclusion of tooling-only code.

## Project model and persistence

### Three kinds of state

| State | Examples | Persistence rule |
| --- | --- | --- |
| Authored | Scene hierarchy, spawn positions, prefab definitions, ability configuration, asset references | Saved in versioned project files through project operations or validated file edits |
| Simulation | Current health, velocity, timers, spawned enemies, RNG streams, physics state | Stored in compatible checkpoints or explicitly designed save data |
| Presentation and development | GPU resources, selection, camera inspection controls, profiler buffers, temporary overrides | Reconstructed or kept in a separate session; never silently written into authored content |

Moving a running character does not rewrite its spawn position. Tuning a value temporarily does not persist it until an explicit authored edit is made. Every editing or inspection response identifies which state it addresses.

### File layout

```text
my-game/
  engine.toml
  engine.lock
  Cargo.lock
  game/
    Cargo.toml
    src/lib.rs
  scenes/
    arena.scene.json
  prefabs/
    player.prefab.json
  behaviors/
    enemy.behavior.json
  assets/
    manifest.json
    source/
  tests/
    scenarios/
  config/
    web-profiles.toml
  .engine/
    cache/
    history/
    runs/
  dist/
```

The project manifest selects features, the entry scene, input actions, game module, and export profiles. `engine.lock` records engine and importer identities and resolved content dependencies; `Cargo.lock` records Rust dependencies. Generated cache, session history, reports, and exports are ignored by source control unless deliberately promoted as fixtures. The project remains reconstructible from committed sources and declared asset dependencies.

Canonical scene and prefab files use strict JSON with stable formatting and deterministic map ordering. Entities are keyed by persistent ID, not array position. Unknown fields, unknown component types, duplicate IDs, non-finite numbers, invalid references, and invalid hierarchy cycles are diagnostics, rather than silently ignored content.

Persistent IDs are opaque UUID strings. Labels and tags are searchable metadata and may change without breaking references. Runtime-only spawned entities use session-scoped IDs and record their originating prefab and spawn event. Public inspection maps runtime instances back to authored IDs where possible; internal ECS indices never appear as persistent references.

### Components and schemas

Each registered component describes its namespaced type, schema version, fields, defaults, constraints, units, documentation, references, serialization policy, and reload policy. The schema also marks fields that are authored, simulated, or derived. JSON Schema covers structural constraints; engine validators enforce graph relationships and gameplay invariants. Type registrations generate agent documentation and editor controls from the same definitions.

Custom Rust registrations produce a schema manifest through a game-linked native helper after a successful build. Authored schemas and semantic validators must initially be independent of target architecture; platform differences are expressed through capability constraints. The manifest binds to source snapshot, feature configuration, toolchain, and schema/validator fingerprints. Each native and Wasm executable exposes the corresponding catalog fingerprint, which must match before activation or export. Target-conditional registrations or field layouts that disagree fail with a type-specific diagnostic. New or unknown component data can remain on disk as an invalid draft, but cannot activate against an unrelated or stale catalog. Validation workers run outside the coordinator process for fault containment; they still execute developer code and are not a security sandbox.

For example, an ability schema exposes `cooldown_seconds` as a nonnegative finite number, its input action as a typed reference, and its icon as an image reference. The editor can display the units, and a tool can report the exact field when an agent supplies an invalid value.

A proposed scene fragment illustrates the representation:

```json
{
  "schema_version": 1,
  "id": "74de34b8-2bde-4b22-930a-3c7342424010",
  "label": "Arena",
  "entities": {
    "a420b624-0d60-4678-97c5-8b74c88c1923": {
      "label": "Exit pickup",
      "parent": null,
      "components": {
        "engine.transform3d@1": {
          "translation": [4.0, 0.5, 2.0],
          "rotation": [0.0, 0.0, 0.0, 1.0],
          "scale": [1.0, 1.0, 1.0]
        },
        "game.pickup@1": {
          "kind": "exit_key",
          "amount": 1
        }
      }
    }
  }
}
```

World coordinates use meters, seconds, a right-handed coordinate system, Y up, and a documented forward direction of negative Z. Quaternions use XYZW ordering. Two-dimensional world coordinates use X right and Y up; screen and UI coordinates have an explicit conversion. These conventions belong in schemas and import diagnostics.

### Prefabs and migrations

A prefab is a reusable authored entity graph. Instances retain an explicit source prefab ID and field overrides. Overrides address stable entity and component identities; they do not depend on list order. Initial support permits a single prefab source per instance and rejects recursive dependencies. Nested prefab composition can follow once override behavior is tested.

Each instantiation has its own persistent instance UUID. An inherited entity is addressed by the pair of instance UUID and prefab-local node UUID, so two copies of the same prefab remain distinct. The public entity-reference schema supports both direct authored entity IDs and these instance references. Overrides use the same identity. Copying an instance generates a new instance ID and rewrites internal references; moving or renaming preserves identity.

Inspection returns both the effective value and its origin: prefab default, instance override, runtime state, or development override. Removing a prefab field with existing overrides produces a migration diagnostic. Applying an instance change back to the source prefab is a separate explicit operation.

Project format, component schemas, protocol version, and checkpoint format evolve independently. Migrations are deterministic transformations with a dry-run diff and validation. A migration writes a new project revision and preserves recoverable input. A client encountering an unsupported major version refuses to write it. Game save migrations are a separate game-facing contract.

## Transactions and concurrent editing

The project service is the single commit coordinator for one working directory. It serializes commits while permitting parallel queries, builds from immutable revisions, and agent work on separate documents. Another service can use another Git worktree without sharing mutable session state.

An immutable build snapshot freezes all declared build inputs: authored documents, game Rust source, manifests, lockfiles, build configuration, source asset bytes, importer identities, and resolved derived artifacts. Its digest becomes part of every build and evidence identity. Ordinary code edits enter through file workflows and participate in snapshot hashing. Snapshot capture uses the coordinator lock and compares the actual copied bytes with before/after content manifests; a mismatch fails capture instead of being named a coherent revision. As with commits, uncontrolled simultaneous direct writes cannot receive a full multi-file atomicity guarantee. Callers must publish a settled file batch before requesting a verified build. A build must never read mutable game source or asset files from the live worktree after its snapshot is established.

Dependency packages, approved environment variables, compiler flags, and external tools are resolved and fingerprinted before a reproducible build. Path dependencies outside the project must be copied into the snapshot or rejected. Build scripts may still consult undeclared state; a source digest alone does not prove a hermetic or byte-identical build. Release evaluation uses a controlled offline build environment and records executable hashes. Development builds with uncontrolled inputs are labeled accordingly. [Cargo build script behavior](https://doc.rust-lang.org/cargo/reference/build-scripts.html)

Each change set contains a request ID, expected revisions for every document it read or will change, the validation catalog/profile, typed operations, and optional semantic preconditions. Validation includes the referenced dependency closure. The service adds guards for dependencies discovered during validation. Queries also return catalog or relationship-index revision tokens when a decision depends on a collection, absence, or reverse-reference result. Clients must guard those tokens; a list of previously found documents cannot detect a newly created reference.

The transaction sequence is:

1. Read a consistent project snapshot and validate document guards.
2. Apply operations to a candidate model; check schemas, references, cycles, and declared capability requirements.
3. Produce a preview diff and runtime reload plan. Optional playtests use an isolated candidate revision.
4. Under the commit lock, recheck document, query-index, and validation-catalog guards; validate reference integrity, ID uniqueness, and graph invariants against the complete current candidate project, including newly created inbound references.
5. Persist the change set and recovery information, write changed documents, and record the committed receipt.
6. Request runtime application at a simulation boundary and report that result separately.

Document-level optimistic concurrency is the initial policy. Disjoint changes to independent documents can commit even if the global project revision advanced. Two edits to the same document conflict, even if they appear to touch different fields. The error includes the changed documents and a bounded diff. Automatic field-level merges are a later capability, not an implicit behavior.

Request IDs are durably associated with a canonical request digest and receipt. Retrying the same request returns its existing outcome; reusing the ID with different content fails. Clients can query transaction status after a disconnected response. They must not infer failure from a timeout and blindly create a new edit.

Undo creates a new guarded inverse transaction. It can conflict if subsequent work changed the affected documents. Undoing authored content does not undo arbitrary game side effects or rewind simulation; that requires checkpoint restore or a fresh run.

### Filesystem and runtime consistency

Canonical text files remain the project source of truth. The coordinator durably stages replacement bytes and a prepare record containing each path's before/after hash, including absent-file states. It then persists a commit decision before installing replacements, makes replacements and their directory entries durable, records the receipt and new revision, and only then acknowledges success. A transaction with no commit decision is aborted; one with a decision is completed by recovery. Protocol readers observe complete revisions. Individual filesystem renames do not make a multi-file change atomic to external readers; builds use immutable snapshots provided by the coordinator.

Before serving writes after a crash, recovery compares each current path with its recorded before/after state. A third value means someone changed the file while the service was down. Preserve those bytes and enter `reconciliation_required`; do not blindly roll forward or back. Transaction status distinguishes a durable decision from completion of filesystem reconciliation. The last coherent revision may remain available for read-only inspection, but the mixed worktree cannot be built or presented as committed. Recovering an already acknowledged transaction returns its original receipt and reports later external divergence separately.

Direct file edits remain supported. The watcher reads and validates a settled batch, compares content hashes, and invalidates stale transactions. If direct edits are incomplete or invalid, the service reports a dirty state and retains the last valid runtime revision. It must never silently overwrite those files with an older in-memory model. Uncoordinated writes that race a commit cannot receive the same concurrency guarantee as protocol operations; detect divergence, preserve recovery copies, and require reconciliation.

An authored commit and a runtime update are distinct outcomes. A receipt can say `committed` while a browser session still runs an older revision. The runtime reports `applied`, `pending`, `restart_required`, `failed`, or `faulted`, with its actual applied revision and application ID. A source commit does not grant authority to update a session; its owner's subscription or control lease governs application.

Runtime application has a prepare/commit boundary. Every affected adapter must validate and stage fallible work without changing authoritative state or emitting external effects. Only a supported atomic swap or a complete tested rollback path may commit the update at a tick boundary. Otherwise the update reports `restart_required` before mutation. Preparation failure leaves the old runtime intact. A panic or unexpected partial mutation after the boundary faults and quarantines the session; it cannot keep running while claiming an old coherent revision. Recovery restores a compatible checkpoint or starts a clean run with a new generation. The authored commit remains saved in each case.

## Agent and editor protocol

The protocol exposes typed, bounded operations. It has no arbitrary expression evaluator or generic shell-execution command. CLI, editor, and MCP adapters use the same service methods and generated schemas. MCP is a transport adapter and discovery surface; core engine behavior does not depend on it.

Capabilities have stable IDs and versions, prerequisites, scope, conformance fixture IDs, and separate implementation, test, and current-availability status. Session availability is computed from the engine build, game registrations, scene state, selected profile, and device probes. An unavailable capability returns a reason and remedy. For example, an unregistered authoritative resource makes exact checkpoint restore unavailable even if the engine implements it. Discovery, operation preflight, and export validation consume this same registry; an advertised feature is not a promise that every session can use it.

| Operation family | Representative methods | Useful response |
| --- | --- | --- |
| Discovery | `capabilities.get`, `schema.list`, `schema.get`, `project.describe` | Supported versions, features, component fields, examples, and project summary |
| Authored queries | `project.query`, `asset.query`, `project.diff` | Selected entities or assets, source locations, revision guards, and value origins |
| Authored edits | `project.preview`, `project.apply`, `transaction.get`, `project.undo` | Validation, exact diff, durable receipt, and runtime application status |
| Runtime control | `session.start`, `session.pause`, `session.step`, `session.input`, `session.stop` | Session, tick, build identity, and authoritative state |
| Runtime inspection | `world.query`, `event.query`, `trace.capture`, `render.capture` | Bounded state, event links, timing, screenshot and object mapping |
| Verification | `scenario.run`, `checkpoint.create`, `checkpoint.restore`, `replay.run` | Assertions, incompatibilities, first divergence, and evidence artifacts |
| Build and export | `build.start`, `job.get`, `job.cancel`, `export.web` | Progress, build diagnostics, content manifest, and local output path |

Queries support explicit field selection, filters, stable ordering, page size, and cursors bound to a snapshot revision or tick. Defaults return a concise summary. Initial response limits are 100 records and 64 KiB of JSON; larger artifacts are returned by reference. Truncation, expired cursors, missing trace coverage, and unavailable fields are explicit. A world dump is an opt-in artifact, not the default response.

Long-running builds, imports, captures, and scenarios return job IDs. Jobs support progress, bounded logs, cancellation, and terminal status. Capability discovery publishes finite limits for transaction size, decoded asset size, simulated ticks, capture dimensions, trace retention, job duration, and retained artifacts. Enforce quotas before allocation and during work. Retained evidence and checkpoints can be pinned; cache eviction must not silently invalidate a pinned run. Unpinned expired artifacts return an explicit expired status. Successful cancellation does not undo an already committed project transaction. Diagnostic records include a stable code, severity, source path and JSON pointer or Rust span, involved IDs, and an actionable explanation.

### Example edit and receipt

The following proposed request moves the exit pickup. Revision tokens are illustrative opaque values. The method applies to authored content; it cannot be mistaken for teleporting a runtime object.

```json
{
  "protocol_version": "1.0",
  "request_id": "move-exit-pickup-001",
  "method": "project.apply",
  "params": {
    "validation_catalog": "catalog-h12",
    "validation_profile": "web-compatible-v1",
    "documents": {
      "74de34b8-2bde-4b22-930a-3c7342424010": "doc-r17"
    },
    "operations": [
      {
        "op": "component.set",
        "document_id": "74de34b8-2bde-4b22-930a-3c7342424010",
        "entity_id": "a420b624-0d60-4678-97c5-8b74c88c1923",
        "component": "engine.transform3d@1",
        "pointer": "/translation",
        "expected": [4.0, 0.5, 2.0],
        "value": [2.0, 0.5, 2.0]
      }
    ]
  }
}
```

```json
{
  "protocol_version": "1.0",
  "request_id": "move-exit-pickup-001",
  "status": "committed",
  "transaction_id": "tx-0043",
  "project_revision": "project-r43",
  "validation_catalog": "catalog-h12",
  "validation_profile": "web-compatible-v1",
  "documents": {
    "74de34b8-2bde-4b22-930a-3c7342424010": "doc-r18"
  },
  "undo_token": "undo-tx-0043",
  "runtime": {
    "session_id": "session-7",
    "run_generation": 4,
    "application_id": "apply-43",
    "status": "pending",
    "applied_revision": "project-r42",
    "target_revision": "project-r43"
  },
  "diagnostics": []
}
```

The client waits for an application acknowledgement or explicitly restarts before gathering evidence for `project-r43`. A screenshot or passing scenario from `project-r42` cannot verify the new edit.

Document IDs are canonical protocol selectors; paths are display and diagnostic metadata. Moving a document preserves its identity. Clients may resolve a path through discovery, but commit guards always bind to the resolved document.

### Runtime session ownership

Read-only observers may share a session. Pause, step, input, restore, stop, and revision application require its control lease. Independent agents normally create separate test sessions pinned to immutable build snapshots. Test sessions never accept unrelated authored commits automatically; a shared development preview subscribes to live edits only through an explicit owner policy.

Mutating controls carry the session ID, run generation, control-lease epoch, request ID, and expected tick or future input tick where applicable. Epochs increase on lease acquisition or transfer and are checked both at admission and execution. Expiry pauses at a safe boundary, cancels or explicitly settles all remaining old-epoch inputs and steps, and reports their dispositions before the next owner resumes. Input to a tick that has already passed is rejected. Runtime requests are deduplicated by session, generation, and request ID; retrying identical content returns its prior admission/execution status, while changed content fails. A dropped acknowledgement cannot double-inject an input.

Restart and restore increment the run generation. Queued commands, query cursors, pending captures, and host I/O completions from the old generation cannot affect the new one. A session can be shared for observation while retaining one controller, so independent agents cannot accidentally change one another's experiments.

### CLI and local access

Proposed commands include `engine new`, `engine dev`, `engine check`, `engine schema`, `engine query`, `engine apply`, `engine test`, `engine replay`, `engine capture`, and `engine export web`. All support documented exit codes; machine-oriented commands support JSON output. Examples ship with complete source and expected results. Tool discovery and local documentation work without internet access after dependencies are installed.

The service binds to loopback by default, authenticates development sessions with scoped capability tokens, validates Host and Origin plus WebSocket connections, and confines paths to the selected project including symlink resolution. Read, authoring-write, runtime-control, and build privileges are distinct. Tokens stay out of URLs, logs, and production bundles. Generated assets and metadata are treated as data. Opening a project does not automatically execute import hooks or arbitrary plugins.

The editor and project preview execute on separate origins. The preview receives only a session-scoped runtime channel, never the editor's authoring or build token. Cross-window messages validate both source and exact origin, and use an explicit target origin. A generated game or asset viewer must not inherit authority over project files through the editor page. This browser boundary does not sandbox native build scripts. [Cross-window messaging guidance](https://developer.mozilla.org/en-US/docs/Web/API/Window/postMessage)

Building game Rust code runs developer code, including possible dependency build scripts; the engine does not claim that this is sandboxed. Agent tooling must distinguish read and edit access from build execution. Production export removes project mutation routes, source paths, session tokens, and development tracing by construction.

Fault containment is a separate requirement: native simulations, importers, and game validators run in supervised child processes, and browser test sessions have an out-of-process watchdog. An infinite Rust loop can prevent a same-thread cancellation handler or lease-expiry callback from running. On timeout the supervisor terminates the child or browser context, records a fault, and leaves the project coordinator responsive. Ordinary development does not promise automatic recovery of state after a trap, out-of-memory failure, or process termination.

## Simulation and reproducibility

The same gameplay systems run in native tests and browser Wasm. The simulation receives tick-indexed logical input actions rather than browser-specific key events. Input actions carry analog values, device mappings, and accessibility alternatives. Each producer has a monotonic input sequence; accepted events for the same tick use a declared ordering by producer priority/ID and sequence, never network arrival order. Browser input mapping and UI hit testing are tested separately from logical action replay.

Host requests carry run generation, request identity, content/revision identity, and a completion-admission policy. Stale or duplicate callbacks are rejected even if underlying cancellation fails. Checkpoints describe outstanding logical requests, classifying replayable reads separately from side effects. Restore may reissue a pinned read under the new generation, but cannot blindly reissue a write whose acknowledgement was lost. Local-save writes use stable effect IDs, expected save versions, and durable receipts outside rewindable simulation state. Restore resolves those receipts without repeating the effect or overwriting a newer save; an adapter unable to determine the outcome returns `effect_outcome_unknown` and requires reconciliation or an isolated experiment storage namespace. Restore does not undo completed external writes. Replay supplies recorded or mocked results, verifies content hashes, and suppresses all live external side effects. Recorded and live results cannot both satisfy one request.

Use a configurable fixed simulation rate, initially 60 Hz, and interpolate presentation between completed ticks. The default schedule is input admission, gameplay intent and authoritative animation/root motion, physics, consequences, lifecycle changes, event publication, snapshot bookkeeping, and presentation extraction. Systems declare ordering and mutation dependencies; dependency cycles are validation failures. Hit markers, attack windows, and root motion that affect gameplay advance on the simulation clock and are included in checkpoints. Visual pose interpolation and animation quality settings cannot emit authoritative events.

The reproducible test profile uses explicit system ordering, stable input and lifecycle event ordering, seeded RNG streams, and a controlled clock. Single-thread execution alone is insufficient if system order or iteration-dependent reductions remain unspecified. Performance-oriented parallelism can be added after equivalence is demonstrated for the affected systems.

Native headless runs advance a requested number of ticks as fast as possible without sleeping. The browser bounds catch-up work per frame, emits an overload diagnostic, and pauses on document suspension by default. A hidden tab must not accumulate minutes of physics work to execute on resume. Browsers commonly suspend animation callbacks in background tabs, so the host must handle this lifecycle explicitly. [Animation frame documentation](https://developer.mozilla.org/en-US/docs/Web/API/Window/requestAnimationFrame)

Record foreground elapsed time, completed ticks, simulation backlog, input admission latency, and any discarded or paused time. Catch-up limits protect responsiveness but cannot disguise under-running simulation as acceptable performance. Outside recorded lifecycle/load pauses, the reference workload must sustain its configured tick rate; an overload that slows gameplay fails the performance gate even if frames remain smooth.

### Checkpoints and replay contracts

A checkpoint includes authoritative component and resource state, RNG streams, timers, entity allocation state, pending gameplay events, physics state, and admitted input position. It records engine build, game build, toolchain, schema, feature flags, asset hashes, scene revision, and target profile. Resources that cannot be serialized require an explicit reconstruction contract or make checkpointing unavailable with a diagnostic.

Checkpoint-safe systems place every persistent authoritative value in registered engine state, including per-system counters, logical input queues, event-consumption cursors, and engine change-version counters. Opaque mutable closure captures and raw ECS locals/change-detection flags cannot determine authoritative behavior in this mode. Bevy's `Local` is persistent system-private state and would otherwise be lost when reconstructing systems. Unrestricted systems remain possible, but mark exact checkpoint/replay support unavailable until they supply a tested state adapter. [Bevy system-local state](https://docs.rs/bevy_ecs/latest/bevy_ecs/system/struct.Local.html)

Checkpoints occur only at a completed tick boundary after deferred structural mutations have been flushed. Future logical events and inputs are serialized, while opaque queued executor jobs are not. Restore recreates systems and ephemeral caches, restores registered state and consumption/change counters, and rebinds recorded pending work to the new generation under the restoring owner. Tests must compare the subsequent event sequence and per-tick state hashes, including consumed and unconsumed messages and deferred entity creation.

A replay packages initial state or a compatible checkpoint, tick-indexed inputs and external events, and selected state hashes. Comparison reports the earliest differing tick and then a bounded component and event diff. GPU output and wall-clock profiler values are excluded from simulation hashes.

The current `engine verify` implementation requires exact native/Wasm simulation
state and checkpoint continuation for its supported application. Game code must
use the pinned scalar-math/libm path for authoritative transcendentals, explicit
matching seeds, and registered checkpointed random streams. See
[the authoring quickstart](../guides/agent-quickstart.md) and [core primitives](core-primitives.md).
GPU pixels and audio device output are separate host checks.

The first guarantee is repeatability within a pinned build and declared execution environment. Native and browser runs must pass the same behavioral assertions; bitwise cross-platform identity is a separate, tested capability. Rapier distinguishes local determinism from cross-platform determinism and documents additional configuration and initialization requirements. That library capability does not establish determinism for the whole game. [Rapier determinism documentation](https://rapier.rs/docs/user_guides/rust/determinism/)

The initial replay gate runs a 10,000-tick fixture ten times in the same build, target, and profile and requires matching authoritative-state hashes. Restoring an intermediate checkpoint must reach the same final hash as uninterrupted execution. Native and browser builds additionally pass identical behavioral assertions and event-order fixtures.

Reloading data or changing code starts a new revision of an experiment. Replaying old input against a new revision is a comparison run, not an assertion that the original replay still has identical semantics. Incompatible checkpoints fail with a reason and offer a clean restart. Versioned game saves intentionally preserve a smaller, stable gameplay model than development checkpoints.

Exact checkpoint restore requires the recorded executable and compatibility manifest. Moving state into a changed executable is a separate, explicitly requested state import with a declared migration policy. Matching field schemas alone is insufficient evidence of behavioral compatibility. The imported state starts a new experiment with its own identity and cannot be reported as an exact replay of the original build.

### Runtime perception

Inspection supports entity components, effective authored values, collision contacts, input routing, animation states, gameplay events, and timing by system. Development captures can include an entity-ID buffer, depth, collision overlays, and UI bounds alongside the rendered image. Artifact identity is fixed from the immutable presentation extraction before GPU submission or asynchronous readback: session, run generation, source/build digest, applied revision, frame ID, simulation tick endpoints and interpolation fraction, camera, viewport, and backend. Completion time never substitutes the session's current revision. A capture requested for a particular generation/revision either matches it or returns stale; a late image cannot verify a newer edit.

Each in-flight frame pins its asset variants and GPU resource generations. Reload cannot mutate a texture, mesh, descriptor, or instance buffer still needed by that frame. Capture copies are ordered before render-target reuse, and color/entity-ID passes use the same extraction and resources. Retain the required generations until submission/readback completes and include their content digests in evidence. Immutable labels alone are insufficient if referenced pixels or buffers can change underneath them.

Use causality IDs to connect supported input, ability, damage, animation, and UI events. A query such as why health changed can return the recorded damage event and originating system. Arbitrary custom Rust writes cannot be explained retrospectively unless instrumented. Schema metadata declares tracing support, and missing evidence is reported as unknown.

Always-available summaries are cheap. Detailed traces are opt-in, bounded by duration and memory, and selective by entity or system. Production exports omit them by default. Screenshot collection is asynchronous and should not stall every frame.

## Rendering and the browser host

`wgpu` is the selected GPU abstraction. Its documented browser targets include WebGPU and WebGL2, with missing features on the WebGL2 backend. The renderer therefore has explicit capability profiles rather than assuming equivalent features. [wgpu web documentation](https://wgpu.rs/doc/wgpu/documentation/platforms/web/index.html)

| Profile | Initial rendering contract |
| --- | --- |
| WebGPU | Forward rendering, instancing, skinned meshes, physically based and unlit materials, bounded lights and shadows, sprites, text, and optional post-processing |
| WebGL2 compatibility | CPU culling, sprite and text batching, unlit and a bounded metallic-roughness material subset, skinned meshes, limited lights and shadows, and no mandatory compute or storage-buffer path |
| Native development | The same presentation model through native GPU backends, with optional diagnostic features that do not become web requirements |

The first renderer should support a stylized arena well: reliable lighting, readable shadows, animated characters, particles, and a crisp HUD. Begin with a small pass graph and explicit resource ownership. Advanced effects become optional features, with their download, memory, and frame costs visible in export reports.

M0 freezes a machine-readable minimum compatibility contract. The initial proposal includes sprites and shaped text, four skinning weights per vertex and 64 joints per mesh, one shadowed directional light, four unshadowed point lights, alpha-tested and blended materials, a HUD pass, and color capture with an entity-ID mapping pass. Resource limits, supported texture formats, and attachment formats are checked against the adapter. Missing advanced effects use explicitly declared visual substitutions; unsupported required content fails validation. Both reference games must exercise this minimum on a forced WebGL2 run before it becomes a support claim.

Backend selection probes actual capabilities and handles adapter or device creation failure. A dual-profile export may contain separate Wasm payloads and fetch only the selected variant. A project declares its minimum profile. If fallback is unavailable or insufficient, the page presents a clear unsupported-device message. There is no silent substitution of gameplay behavior to make a render profile pass.

Current input bounds: the browser and native desktop players expose a world XY
pointer only for a 2D camera. A separate recorded camera ray and explicit
`pointer_plane_axis` bindings support 3D plane aiming; see [pointer input](../reference/pointer-input.md).
Unlocked mouse deltas and wheel observations are available. Authored InputMap
`pointer_lock` optionally enables relative capture on browser and native desktop,
with a fresh primary gesture and release on focus/pause/save/reset boundaries.
Mobile adapters do not capture; embedded WebViews may lack or refuse the API.
Relative device units remain host-dependent; see the input contract for bounds.

### Browser platform responsibilities

- **Execution:** A main-thread, single-thread Wasm baseline with asynchronous loading. Threads or worker rendering remain optional experiments until their hosting and compatibility costs are measured. Shared Wasm memory depends on browser isolation requirements; the baseline must not require those headers. [Shared memory documentation](https://developer.mozilla.org/en-US/docs/Web/JavaScript/Reference/Global_Objects/SharedArrayBuffer)
- **Input:** Keyboard, pointer, touch, gamepad where available, action remapping, focus loss, resize, pixel density, fullscreen and pointer-lock state. Clear held inputs on focus loss to prevent stuck movement.
- **Audio:** Browser-managed audio with activation from a user gesture, explicit suspended and resumed states, volume controls, and bounded queued playback. Tests cover the first interaction and resume path. [Browser autoplay guidance](https://developer.mozilla.org/en-US/docs/Web/Media/Guides/Autoplay)
- **Storage:** Versioned local saves through a host storage interface, with asynchronous failure reporting and an in-memory fallback. Saving does not assume storage is permanent or always available.
- **Lifecycle:** Pause and resume, device loss, failed fetches, storage failure, and asset retry. A device recovery path rebuilds presentation resources without corrupting simulation state.
- **Embedding:** A small JavaScript API for mount, pause, resume, input configuration, events, and disposal. Test both a standalone page and an embedded canvas or iframe.

The runtime batches Rust-to-JavaScript communication for input, audio, and other host services. Gameplay does not make per-entity DOM calls. The editor can use normal HTML controls; the game HUD uses a retained UI model with measurable layout and text behavior. Accessibility metadata and logical focus should be available to a DOM accessibility layer without turning the simulation into browser-specific code.

### Static export

An export contains HTML, a small JavaScript loader, Wasm payloads, content-addressed derived assets, and a build manifest. It supports hosting at a path prefix, correct Wasm MIME types, and documented cache behavior. WebGPU delivery requires an appropriate secure context. [wgpu hosting guidance](https://wgpu.rs/doc/wgpu/documentation/platforms/web/index.html)

Validation walks the selected dependency graph, reports unavailable features and missing assets, strips development services, and emits compressed transfer sizes and required hosting settings. Export verification serves the generated directory independently and runs browser smoke tests against it. Cloud publishing is a separate adapter; the core export does not require a particular hosting provider.

## Assets and gameplay extensibility

Asset records retain a stable ID, source path and digest, importer version, import settings, dependencies, dimensions or bounds, coordinate conventions, and relevant attribution metadata. Derived artifacts use content hashes and are rebuildable. Runtime manifests select target variants without changing authored references.

An import cache key includes source bytes, settings, importer version, target profile, and transitive dependency digests. Incomplete or failed import generations cannot replace a ready asset generation. Release export rejects unresolved assets; an editor placeholder is explicitly a preview state.

Classify artifacts as simulation-critical or presentation-only. Collision/navigation data, gameplay tables, and authoritative animation timing/root motion belong to a canonical simulation-content manifest shared across render profiles. Scene activation waits for required simulation content before tick zero. An explicitly streamed simulation boundary pauses and records the load transition instead of advancing a partial world. Texture and visual mesh readiness may use placeholders but cannot gate enemy spawning, collisions, or gameplay timers. Delayed rendering assets and quality variants must produce identical simulation traces for the same input tape.

The initial formats are glTF or GLB for meshes and animation, common image formats for sprites and textures, browser-supported audio inputs normalized by the pipeline, and font sources processed by the text pipeline. glTF is specifically designed for runtime 3D asset delivery. Import support must declare which extensions and material features it accepts. [Khronos glTF overview](https://www.khronos.org/gltf/)

Importers validate units, orientation, mesh and texture limits, animation bindings, missing dependencies, and declared budgets. They produce previews and actionable source-linked diagnostics. Collision geometry is explicitly authored or derived by a declared recipe; a visible mesh does not automatically become an appropriate collider.

Generated art enters the same import and validation process as other assets. External generation services are optional adapters. They cannot silently replace source assets or become runtime dependencies. Later optimization can add texture compression, mesh optimization, animation compression, and level-of-detail variants based on measured bottlenecks.

### Reload behavior

| Change | Default application policy |
| --- | --- |
| Ordinary tuning or authored field | Validate, commit, and apply through a component-specific adapter at a tick boundary |
| Texture, mesh, or sound replacement | Import off the simulation path, validate, then replace resources when ready |
| Behavior data | Validate graph and references; restart affected behavior state unless a compatible migration exists |
| Hierarchy, physics shape, or prefab structure | Reconcile the affected subtree explicitly; report state that will reset |
| Rust system implementation | Rebuild and restart; an explicitly declared state migration may initialize a new experiment |
| Schema change | Run migration before loading the new project or state |

The engine does not promise arbitrary native-library or Wasm code replacement while preserving all state. The fast path is data and assets. Rebuild time remains a measured product metric.

### Gameplay SDK

Initial optional modules provide character controllers, cameras, interaction targeting, combat events, abilities and cooldowns, animation state machines, and UI bindings. Inventory and dialogue remain later SDK candidates unless a reference-game acceptance task requires them. Each module has a schema, small complete examples, behavioral tests, and declared capabilities. Projects enable only the modules they use.

New mechanics are implemented as Rust systems with explicit input, output, schedule, and state requirements. Structured behavior data composes registered actions and conditions with bounded execution; it does not introduce unrestricted code evaluation. A new scripting language is considered only after measuring Rust iteration costs and observing needs that data composition cannot meet.

Physics is supplied through optional Rapier adapters for 2D and 3D. Each simulation space declares its dimensionality; cross-dimensional collisions are unsupported. Physics runtime handles stay behind stable engine IDs. Debug queries and snapshots are first-class requirements for the adapter. The two dimensions share authoring concepts while retaining explicit shape and motion semantics.

## Human editor

The editor begins with a playable viewport, hierarchy, schema-generated inspector, asset browser, validation panel, history, and test runner. Selection, gizmos, and property edits call the same project operations agents use. The user can inspect a pending change, compare before and after, and undo it through ordinary guarded transactions.

Later additions include animation and behavior timelines, prefab overrides, material editing, and richer layout tools. Each feature must expose equivalent useful operations to the agent protocol. Editor-only hidden state must not be required to build a valid game.

Keep play, edit, and temporary inspection modes visibly distinct. Display both the saved project revision and the runtime applied revision when they differ. Failed validation, builds, and runtime preparation preserve the previous coherent session and identify what remains unapplied. Unexpected runtime faults instead show a faulted/unresponsive state with explicit recovery; the editor must not imply that a partially mutated or hung session remains playable.

## Verification and agent evaluation

### Engineering checks

| Layer | Required evidence |
| --- | --- |
| Project model | Schema agreement across native/Wasm, newly introduced reverse references, migrations, prefab overrides, and malformed inputs |
| Transaction coordinator | Conflicting edits, idempotent retries, guarded undo, crashes at every commit phase, post-crash external edits, and runtime prepare/commit failure |
| Simulation | Gameplay invariants, system-private state/cursors, checkpoint restore, per-tick replay comparison, lease transfer, duplicate inputs, stale I/O rejection, and suppressed replay side effects |
| Platform | Wasm builds, input/lifecycle behavior, audio activation, storage failure, hang termination, and capability preflight |
| Rendering | Captures delayed across revision changes, shader validation, backend-specific image comparisons, animation/asset independence, and device-loss recovery |
| Delivery | Clean-checkout builds, independent static export, path-prefix hosting, and absence of development endpoints |

Use property-based tests and fuzzing where malformed scenes, transactions, import data, or protocol input could violate invariants. Maintain deterministic fixtures for schema changes. Browser screenshots use declared viewport, fonts, assets, and backend; image comparison tolerances are profile-specific. Pixel identity across unrelated GPUs is not a correctness requirement.

### Flagship acceptance exercise

From a clean arena revision, give an agent this task:

> Add a dash ability that passes through enemies, damages each enemy at most once per activation, has a five-second cooldown, and shows cooldown progress in the HUD. Keep ordinary walls blocking. Add an accessible alternate input. Then diagnose and repair the unreachable exit pickup in the supplied broken-level variant.

The task succeeds only when the browser game is playable, the authored change is persistent, and independent assertions pass. Repeated input cannot bypass cooldown, repeated contacts cannot duplicate damage, a missed dash still consumes cooldown, and changing render quality cannot change the ability's rules. At 60 Hz, the cooldown lasts 300 simulation ticks under the defined tick-admission convention.

For that convention, an activation admitted at the start of tick N sets its next eligible activation to tick N plus 300. Inputs before that tick are rejected; input admitted at that tick is eligible. The HUD derives remaining duration from the same simulation clock. Wall-clock pauses do not consume cooldown.

The agent must produce an evidence bundle containing project and build identities, the patch, validation results, scenario assertions, inputs, selected state and event traces, browser captures, runtime errors, performance measurements, and the exported build. The broken level must fail the reachability scenario before the repair and pass afterward. The agent cannot modify evaluator-owned assertions or treat teleportation as proof of reachable movement.

Agent-produced reports assist review but cannot establish the independent pass result. The grader rebuilds the submitted game source in a separate evaluation environment with a pinned engine/toolchain and an immutable evaluator. Build workers cannot modify the grader or its private fixtures. The grader generates its own reports and browser captures, checks artifact and build identities, and runs undisclosed scenario variations. Gameplay tasks permit changes only to declared game/content paths; changes to engine observation code, the grader, or its build configuration invalidate the attempt. Export smoke tests run against the actual release artifact, with instrumentation-build results identified separately.

Independent observation and hidden variations reduce accidental self-confirmation and simple benchmark special cases. They do not constitute a proof against arbitrary malicious game code. The evaluation report states its permitted-change and observation trust assumptions, and includes negative controls for fabricated reports, stale screenshots, and behavior hard-coded to a public seed.

The second game repeats the workflow with tactics-specific tasks such as movement range, turn advancement, save and load, and UI selection. The review records every engine-core change required to support it.

### Measuring the agent advantage

M3 uses an arena development suite to establish the initial product decision. After M4 supplies both games, freeze the candidate engine, evaluator, analysis plan, and release suite identities before the final evaluation. Maintain at least 24 unexposed held-out tasks for public-preview claims, alongside separate development fixtures and reserve tasks. Cover features, scene repair, asset integration, UI/input, performance, saves, and conflicting edits in both games. If engine/tool implementers inspect a task's contents or results to guide implementation changes, that task becomes development evidence, whether it passed or failed; replace it from the reserve for a fresh held-out claim. Historical results remain recorded against their original candidate.

Run each held-out task at least three times from a clean revision and fresh agent context, without cross-attempt workspace or conversation memory; report all attempts and failure categories. Completion rates use all task attempts as the denominator, count budget expiry as failure, and include results by game and category. Report uncertainty clustered by task, since three attempts on one task are not three independent task designs. Passing once in three attempts counts as one success, not three. Retain task wording, permitted paths, budgets, run manifests, and intervention records.

Compare the full tool interface with an internal baseline using the same engine through ordinary files, shell commands, and browser controls. Merely omitting MCP does not create this baseline because CLI and HTTP routes expose the same operations. The evaluator enforces and audits this access matrix across all transports:

| Access | Baseline and treatment |
| --- | --- |
| Game sources, component/SDK documentation, ordinary file editing, and browser controls | Identical access |
| Clean build, preview, export, ordinary logs, and conventional tests | Identical access |
| Prebuilt structured project query/edit, runtime inspection, tracing, replay, and scenario evidence tools under study | Treatment only, through scoped service credentials and command policy |
| Instrumentation or tests written by the agent | Allowed in both arms, with implementation and execution cost counted |
| Final private evaluator | Identical evaluator; its implementation and private data are unavailable to both arms |

The baseline cannot invoke restricted prebuilt operations indirectly through another transport or obtain treatment credentials from its workspace. Negative probes exercise CLI, MCP, HTTP, and WebSocket routes. Baseline-created instrumentation remains legitimate work and is included in cost. This measures the value of supplied tools; it does not claim agents are incapable of constructing alternatives. A smaller external comparison uses an established engine with equivalent game requirements to assess the complete workflow cost.

Hold model version, task wording, assets, machine, token and wall-clock budgets, and assistance policy constant where feasible. Record differences. Agent-written tests are useful, but completion is determined by independent assertions, browser evidence, and a human review rubric.

Measure verified completion rate, completion without intervention, time to first playable result, time to verified completion, tokens and tool calls, failed iterations, regressions, unrelated changes, and human review time. Count setup repairs and hints as interventions. Initial preview targets are at least 80 percent verified completion and 70 percent completion without intervention on the fixed held-out suite; these are targets, not measured claims.

M3 is a product decision gate: before collecting treatment results, select a primary metric and numerical improvement threshold from baseline development measurements. Structured tools must show a meaningful benefit in verified completion, intervention rate, or time/cost to verified completion without a material correctness regression. An equally correct result that is slower, costlier, and no less intervention-heavy does not pass. Failure requires revising the operation/authoring model and repeating the development comparison before expanding editor and tool scope; continuing despite failure needs an explicit recorded architecture decision.

Public-preview acceptance repeats the prespecified comparison on the fresh two-game suite. Freeze its threshold and correctness guardrails before those runs. Report timed-out and failed runs separately from successful-run latency, compare matched task cohorts, and count retry budgets so a faster success-only median cannot conceal lower completion.

Human play review covers visual readability, control feel, feedback, and obvious defects. Automated playtests can establish specified behavior and expose failures; they cannot establish that a game is enjoyable.

## Performance targets and measurement

Milestone M0 records named development, desktop browser, and mobile reference devices with CPU, GPU, memory, OS, browser version, resolution, power mode, and network conditions. No performance gate passes against an unnamed machine or an unspecified scene. The following budgets are provisional for the reference arena and must be confirmed or revised with recorded reasons after that baseline.

| Metric | Initial target | Measurement |
| --- | --- | --- |
| Initial transfer | At most 5 MiB compressed before play | Browser network log for chosen Wasm variant, loader, and required first-scene assets |
| Cold interactive startup | p95 at most 4 seconds at 20 Mbps and 50 ms RTT | Navigation to first presented frame that accepts and visibly reflects input; no cached assets or compiled Wasm |
| Desktop frame delivery | p95 observed interval at most 16.7 ms at 1080p | Three 120-second scripted foreground runs after warmup; measure frame delivery rather than CPU submission duration |
| Mobile frame delivery | p95 observed interval at most 33.3 ms at the declared mobile resolution | Same scene and gameplay rules, with documented rendering quality reductions |
| Stalls and pacing | No foreground frame interval over 100 ms; at most 1 percent over twice the profile's target interval | External browser/harness timing; report p99, worst stall, and interval distribution |
| Simulation progress | Completed ticks within two ticks of configured rate times active elapsed time; no silently discarded active time | Measure tick progress, backlog, overloads, and active entity/projectile counts throughout the run |
| Input responsiveness | p95 at most 100 ms from test input to simulation admission | Foreground reference workload; report presentation feedback latency separately |
| Runtime memory | At most 128 MiB Wasm linear memory and 128 MiB tracked GPU allocations | Peak after loading and during the reference scenario; browser process memory reported separately where measurable |
| Data edit feedback | p95 at most 250 ms | Receipt of a valid small property edit to the browser displaying the applied revision; no import or Rust build |
| Rust edit feedback | p95 at most 10 seconds on the development machine | Warm incremental game-code build, restart, and first interactive frame; clean build reported separately |
| Headless simulation | At least 10 times real time | Native reference scene at 60 Hz, no renderer, declared entity count and instrumentation |
| Ordinary inspection | p95 at most 100 ms | Local query of at most 100 entities with a declared field set and response size |

Freeze the benchmark arena content before comparing implementations: initially target 50 active enemies, 200 simultaneous projectiles, one animated player, one arena, one shadowed directional light, and the HUD. These are workload definitions, not engine maximums. Define a separate sprite-heavy 2D workload during the second game.

Use at least 30 fresh-profile startup trials per baseline and 200 small-edit and inspection samples after warmup. Record build timing across at least 20 representative game-only changes. Keep functional browser CI separate from hardware performance gates; emulation cannot establish physical mobile GPU performance. Both reference games must complete their core scenarios on every profile advertised for that game, including forced WebGL2 on named devices and documented visual reductions.

Only evaluator-controlled suspension and declared load transitions are excluded from active elapsed time. A game cannot improve its score by pausing itself, skipping simulation ticks, suppressing enemies, or repeatedly presenting cached state. Negative controls that run simulation at half rate and inject a two-second foreground freeze must fail even if p95 otherwise meets its target. CPU and available GPU timestamps diagnose cost but do not replace observed delivery/progress metrics.

Continuous checks report both absolute budgets and regressions against the pinned baseline. Keep raw measurements, workload hashes, and build flags. Detailed tracing and editor overhead are measured separately from release performance. A failed target leads to a documented tradeoff or optimization; it must not be hidden by silently changing quality, scene content, or hardware.

## Milestones and exit gates

Milestones are dependency ordered and do not imply calendar commitments. Every stage leaves a runnable system and includes the relevant validation. Supporting 3D early does not require completing every renderer or editor feature first.

| Milestone | Deliverable | Exit gate |
| --- | --- | --- |
| M0 Architecture experiments | Minimal owned runtime using selected ECS and GPU libraries; native ticks; browser WebGPU and WebGL2 paths; representative import; pinned toolchain and device profiles | Measure startup, transfer, memory, build times, native/Wasm catalog agreement, checkpoint-safe state, and external hang recovery; resolve blocking issues and record the baseline |
| M1 Executable project contract | Stable IDs, schemas, scene files, validation, guarded transactions, recovery, CLI, public queries, and a simple rendered browser scene | Create, edit, save, reload, query, and export through public interfaces; new reverse references, stale catalogs, and crash/external-write fixtures cannot produce a partial valid revision |
| M2 Playable arena | Gameplay modules, 3D assets and animation, audio, HUD, touch controls, local save, minimal editor, and scenario runner | Human completes win and loss loops; agent makes one meaningful change and produces behavioral and browser evidence |
| M3 Reliable agent iteration | Checkpoints, replay, event causality, bounded queries, browser capture, history, MCP adapter, and arena development evaluation | Flagship exercise and adversarial runtime/evidence fixtures pass; prespecified tool advantage is demonstrated before expanding editor/tool scope |
| M4 General engine workflows | Independent 2D tactics game, tile and sprite tools, reusable module boundaries, richer editor, and multi-agent exercises | Both games build cleanly; no required game-specific branch in core; concurrent independent edits succeed and stale overlapping edits fail usefully |
| M5 Public preview readiness | Mobile tuning, capability matrix, compatibility renderer completion, migrations, packaging, documentation, and frozen two-game release evaluation | Independent static exports, upgrade rehearsals, fresh held-out task gates, and the baseline comparison pass; evaluator negative controls reject false evidence |

M0 must exercise both rendering profiles with something representative, not just adapter creation. M1 should deliver inspection and persistent edits before elaborate editor tooling. M2 requires a complete game loop. M3 tests the product hypothesis on development tasks, M4 establishes generality, and M5 evaluates fresh two-game release tasks. Browser fault handling is required throughout; supported-device coverage is hardened at M5. No stage can claim final two-game held-out results before both games and the frozen evaluation protocol exist.

The implementation backlog starts with the following sequence:

1. Pin the toolchain and dependency candidates; establish minimal native and Wasm build commands and CI.
2. Define persistent IDs, document schemas, diagnostics, canonical serialization, and fixtures.
3. Implement transaction validation, document guards, idempotent receipts, journal recovery, and guarded undo.
4. Implement fixed-tick world construction, action inputs, seeded state, and a headless scenario.
5. Render that same world in a browser and expose generation, applied revision, tick, state query, correctly stamped capture, and external timeout recovery.
6. Connect CLI and a minimal editor through the shared service; produce an independent static export.
7. Add the smallest asset and gameplay modules needed for the arena, measuring each module's costs.

## Alternatives and tradeoffs

| Alternative | Benefit | Reason for the proposed choice |
| --- | --- | --- |
| Build directly on the full Bevy engine | Faster access to a broad renderer, asset pipeline, and plugin ecosystem | Owning these boundaries gives direct control over browser packaging and authoring contracts; the additional engineering cost is accepted and must be justified by measurements |
| Write all subsystems from scratch | Maximum internal control | Existing ECS, GPU, physics, and codec libraries let effort concentrate on the differentiated interfaces |
| Use a JavaScript-first engine | Direct browser integration and potentially simpler iteration | Rust is the requested core and supports a shared native simulation; the browser host still uses JavaScript where appropriate |
| Put all authored behavior in Rust | One language and strong static checking | Routine content edits need a cheaper path; use validated data for composition and tuning |
| Introduce a new scripting language immediately | Potentially fast gameplay iteration | It creates another compiler or interpreter, debugging model, and compatibility surface before the actual bottleneck is known |
| Store the entire project in a database or opaque binary | Easier centralized persistence and efficient random access | Text sources support Git, direct code editing, ordinary review, and recovery without an editor; the coordinator handles service-level consistency |
| Offer only WebGPU | Smaller compatibility surface | A deliberate WebGL2 subset expands the intended device reach, at the cost of additional rendering paths and tests |

If M0 demonstrates that the owned rendering stack prevents viable web budgets or consumes effort disproportionate to the authoring gains, reconsider the full Bevy integration while preserving the project and protocol contracts. This is a specific decision gate, not an additional parallel implementation to maintain.

## Risks and unresolved decisions

| Risk | Design response | Evidence that determines the next decision |
| --- | --- | --- |
| Scope prevents a useful release | Tie new subsystems to an acceptance task from either reference game | A complete M2 game and M3 task results |
| Rust compilation slows iteration | Data and asset reload, small optional modules, measured incremental builds | Actual edit-to-play latency and rebuild frequency |
| Observability costs too much | Cheap summaries, selective bounded traces, asynchronous capture, stripped release instrumentation | Instrumented versus release profiles |
| Replay omits hidden state or admits old I/O | Checkpoint-safe systems, generation-fenced host results, and suppressed replay effects | Per-tick restore comparisons and delayed/duplicate completion fixtures |
| Agents verify their own mistakes | Isolated grader, pinned observers, independent captures, and fresh variations | Fabricated-report, stale-build, and hard-coded-seed negative controls |
| Concurrent edits lose work | Document/index/catalog guards, durable decisions, and reconciliation | Phantom-reference and post-crash external-edit exercises |
| A runtime edit partially applies or a game hangs | Staged application, faulted-session quarantine, and external supervision | Adapter-failure injection and nonterminating tick fixtures |
| Tools add cost without improving authoring | M3 baseline comparison before expanding scope | Prespecified development improvement and fresh M5 evaluation |
| Asset or dependency growth breaks web budgets | Feature gating, content manifests, dependency-size reports, and target variants | Clean export transfer, startup, and memory measurements |
| Library upgrades break projects | Pinned builds, versioned schemas, migration fixtures, and facade boundaries | Upgrade rehearsal on both reference games |
| A public tool service leaks development access | Loopback sessions, capability checks, path and origin validation, no production bridge | Export inspection and unauthorized-request tests |

Open choices have working defaults so implementation can proceed:

- **Product name and license:** Undecided. Use neutral package names until selected; record dependency licenses before distribution. Public licensing needs an explicit project decision.
- **Exact dependency versions:** Select and pin in M0. Proposed libraries are candidates until native, Wasm, and budget checks pass.
- **Supported browser versions and devices:** Test current stable Chromium, Firefox, and Safari on applicable desktop platforms plus physical Android Chrome and iOS Safari. M0 records exact tested versions; M5 publishes an explicit supported matrix and profile per entry.
- **Text and UI implementation:** Use a retained game UI with schema-backed layout and a browser accessibility bridge. Select shaping and rasterization libraries through representative multilingual and layout fixtures before freezing the API.
- **Behavior expressiveness:** Start with registered Rust actions and validated state-machine data. Revisit scripting only with measured authoring evidence.
- **Multi-agent granularity:** Start with document guards and independent document ownership. Introduce finer merges only if recorded conflicts justify them.
- **Cross-platform deterministic mode:** Preserve the architecture needed for it, but advertise it only for tested configurations. Baseline releases promise controlled replay and behavioral conformance.
- **Remote collaboration and hosted services:** Keep local project operations and static exports complete first. Remote operation will require an explicit security, identity, and persistence design.

The next design revision should incorporate M0 measurements and replace provisional dependency, profile, and performance choices with recorded decisions. It should retain the authoring and evidence contracts unless experiments show a concrete reason to change them.
