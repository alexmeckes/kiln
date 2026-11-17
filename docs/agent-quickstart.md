# Agent quickstart

Use this page for the first edit. The [workflow reference](agent-workflows.md)
contains complete examples and transport details; [implementation status](implementation-status.md)
records available features and limits. Historical acceptance records describe
their recorded source and host, not every later build.

| Your task | Start here |
| --- | --- |
| Play an existing game without Studio | On macOS: `"$ENGINE" play --project "$PROJECT"`; elsewhere use `--target web --no-open` for a browser URL. Scene-only projects also require `--scene`. |
| Create a game | [Independent-project setup](../README.md#create-an-independent-game), then this page |
| Edit or repair a game | [Select the application](#find-the-right-application), discover contracts, then make a guarded edit |
| Change the engine | [AGENTS.md](../AGENTS.md) → one [code-map row](code-map.md#where-to-make-a-change) → its domain contract and checks |

For new engine code, distinguish [primitives, composition and game policy](architecture.md)
before choosing a module. Existing domain contracts remain the source of behavior.
Independent wrappers disable bundled host defaults; see [arena isolation](arena-isolation.md)
when migrating an older project or parsing old arena scenes.

Set `ENGINE` and `PROJECT` using [the application-selection steps](#find-the-right-application)
before running these command examples.

## Find the right application

Read the project's instructions and `git status --short` before editing. Preserve
unrelated work. Set absolute paths, then start with operations that do not compile
or run game startup:

```sh
ENGINE=/absolute/engine/target/debug/engine
PROJECT=/absolute/my-game
"$ENGINE" build-status --project "$PROJECT"
"$ENGINE" test-suite --project "$PROJECT"
"$ENGINE" inspect --source-only --project "$PROJECT" scenes/main.scene.json
```

Choose the scene and scenario paths from `engine.toml` and the declared suite;
`scenes/main.scene.json` is only an example. A stale build blocks operations that
need the selected registry. Review `invalidation` and `rebuild_plan`, then build
explicitly when required:

```sh
"$ENGINE" build --project "$PROJECT" --profile dev
```

For a 3D-only game, [select `physics2d = false`](build-identities.md#omit-2d-physics-from-a-3d-game)
and remove the 2D dependency from its factory and wrapper manifests before building.

`project`, ordinary `inspect`, `schema`, `scenario` and `test` may build a missing
or stale application. `build-status`, `test-suite`, `doctor`, source-only `inspect`,
`discover` and `query` never build; registry-dependent checks require a current
selected application. Use `build-status` for polling. Legacy `schema` selects a
custom application only when the current directory itself contains `engine.toml`;
prefer explicit-project `discover`. See [application selection](agent-workflows.md#find-the-right-application).

Source-only inspection also works before the first build or with a stale selected
application. In that case it decodes authored scene structure and preserves custom
component values and prefab references without loading or validating them. The
response has `validation_catalog:null` and
`registry_validation:{"status":"not_performed","reason":"build_not_fresh"}`;
its exact-byte `document_revision` is still an original source observation, but
the response is not a complete validated guard set for preparation or publication.
Build explicitly, inspect
again with the current registry, and reconsider the edit against both observations
before preparing or publishing. With a current application, source-only inspection
retains registry validation and reports `registry_validation.status:"passed"`.
Both forms refuse pending transaction recovery and never run game startup.

## Check feature availability

The SDK inventory and the selected game's registry answer different questions.
[Implementation status](implementation-status.md) describes available engine
features; `discover` reports what that game's factory actually installed. Read the
feature guide for plugin prerequisites, ownership, ordering and limits before wiring
it. For example, BigNum requires `enable_big_numbers()`, and entity following
requires `PhysicsNavigationTargetsPlugin` plus an explicit follow command.

Component descriptors are not universally JSON Schema. Descriptive field strings
explain a contract; use the selected operation's schema and validators for request
validation. A merged design or historical acceptance record does not establish that
a field exists in the current selected registry.

| Interface | Use it for | Important distinction |
| --- | --- | --- |
| CLI/MCP/HTTP project operations | Persistent scenes, assets, recipes, transactions and guarded publication | `inspect --source-only` observes authored content; it does not inspect a running game's state. |
| Rust runtime API in the game factory | Register plugins, actions, ordered systems and typed gameplay commands | A Rust function such as `follow_navigation_target` is not automatically a CLI/MCP operation or behavior capability. |
| Scenarios, feedback and debugger observations | Execute gameplay and inspect state/assertions at declared boundaries | Check `result.passed` and coverage; a returned operation or screenshot is not a gameplay assertion. |

For changing collection prices/labels, use the [presentation update contract](ui-collections.md#collection-buttons-and-live-prices).
For a cooldown button or animated modal, start with [interactive UI composition](interactive-ui.md).
These examples show how game-owned policy composes existing systems.

## Discover, edit, check

1. **Discover only the needed contract.** Create `$PROJECT/.engine/scratch/` if
   needed. Put a request such as
   `{"operation":"list","kind":"component","search":"sprite"}` in
   `$PROJECT/.engine/scratch/discover.json`, then run
   `"$ENGINE" discover --project "$PROJECT" --request "$PROJECT/.engine/scratch/discover.json"`.
   Fetch the exact descriptor with a request such as
   `{"operation":"get","kind":"component","name":"engine.sprite@1","catalog_revision":"OBSERVED_REVISION"}`,
   using the name and catalog revision returned by discovery. Use `kind:"operation"`
   for a command's request schema. Retain the observed catalog identity and page
   cursors; see [focused discovery](discovery.md) for complete request shapes.
2. **Observe the destination.** Use source-only inspection for one scene or
   [query](project-query.md) for a selection across documents. Address entities
   by stable UUID, not label or ECS index.
3. **Prepare with the original guards.** Construct the edit request, or use the
   relevant recipe/asset preparation operation. Preserve the complete consumed
   read set, including unchanged dependencies. Never substitute a newer revision
   into an old candidate. Use a [change plan](changes.md) when a candidate must
   be evaluated before publication.
4. **Publish, check and retain evidence.** `apply` publishes a single-scene edit;
   `transact` publishes coordinated document edits. These are mutations, not
   dry-run preparation commands. For a change plan, evaluate first, then publish
   its exact tested writes. `ok:true` means the operation returned;
   assertion-bearing operations also require `result.passed:true`. Retry an
   uncertain mutation with the same request ID and payload. Reconsider a candidate
   after a confirmed conflict.

Game rules belong in the game's Rust crate. Author scenes through shared project
operations. Generated `web/pkg`, `target`, `.engine/builds` and exports are outputs.

For human playtesting on macOS, use `"$ENGINE" play --project "$PROJECT"` to
launch the native desktop window. It uses the manifest entry scene, preserves the selected
dev preview and builds only the native game for the release profile, without Wasm
or a release publication; `--profile dev` is a faster build for iteration. Close the
window to finish.
For a scene-only project, supply the chosen scene explicitly, for example
`"$ENGINE" play --project "$PROJECT" --scene examples/physics.scene.json` in this
SDK checkout. Native convenience launch currently targets macOS; use the existing
export route for a Windows native package.
`--target web --no-open` instead serves a standalone browser player and emits its
URL on stderr as `event:"play_ready"`; Ctrl-C stops serving. It does not watch edits or
constitute acceptance evidence. See [launch cost, saves and options](../README.md#play-without-the-editor).

## Choose the smallest useful check

| Question | Command or route | What it establishes |
| --- | --- | --- |
| Are source, assets and target prerequisites valid? | `doctor --project "$PROJECT" --target web` | Static diagnostics; no compilation or startup; inspect blocked coverage |
| Did a gameplay-code edit work? | `feedback --project "$PROJECT" --request CASE.json` | Native dev compilation, assertions and requested save continuation |
| Can I wire newly compiled contracts before Wasm? | `native-authoring --project "$PROJECT" --request REQUEST.json` | Native discovery, source inspection, scene apply and UI batches; preserve the returned context |
| Do several scenarios still work? | `feedback --project "$PROJECT" --batch --request BATCH.json` | One build/worker, immutable preparation reuse and fresh runtime state per case |
| Does gameplay produce the expected UI? | `feedback` with scenario `ui_observations` | Live bound text, geometry and interaction assertions at chosen boundaries; save continuation when requested |
| What does an engine-only scene fixture look like? | [Guarded scene capture](scene-capture.md) | One browser frame with shared player UI and complete native/Wasm state checks; no game manifest, build or export |
| How do I check each successive scene edit? | [`feedback-session --project ROOT`](native-feedback.md#check-successive-scene-edits) | Send one scenario per edit over stdin and read its assertion and save result |
| What does that running state look like? | [`feedback --captures CAPTURES.json`](native-feedback-capture.md) | Native GPU frames at input boundaries; no export or Wasm build |
| Do native and Wasm agree? | `verify --project "$PROJECT" --mode iteration --output NEW_DIRECTORY` | Paired build, declared tests, authored UI and exact state/save parity |
| Does the actual player work? | `verify --project "$PROJECT" --target web --output NEW_DIRECTORY` | Full web packaging and device checks; use `--target macos` separately on a Mac |

Prefix commands in the table with `"$ENGINE"`. Request-file paths are relative to
the invoking shell; use absolute paths when working outside the game directory.
Choose an existing scenario from the declared suite. A batch contains
`{"cases":[{"id":"case-name","scenario":SCENARIO_REQUEST}]}`; see the
[complete batch example](native-feedback.md#check-a-batch-with-one-build).
For wiring after a Rust edit, follow [native authoring](native-authoring.md).
Its explicit route leaves the browser publication unchanged; ordinary discovery
still requires a current paired build.

When a scene or HUD edit unexpectedly compiles Rust, check for test helpers that
embed authored JSON. Load that content from disk in tests and inspect the
[compilation count and edited value](native-feedback.md#keep-scene-and-hud-edits-fast).

Native feedback requires an `engine.toml` game project. For a scene-only fixture,
use `scenario` for CPU assertions or [scene capture](scene-capture.md) for an
engine-only visual preview. A manifest requirement is not a reason to create a
new game merely to inspect a fixture.

Feedback leaves the selected native/Wasm publication unchanged and reports
`acceptance:false`. Ordinary feedback and iteration are CPU checks; iteration
reports `full_acceptance:false`. Explicit feedback captures add native GPU image
evidence for the sampled boundaries, but do not verify browser rendering, audio,
physical input or packaging. Full verification is target-specific;
inspect `coverage`, `findings` and `full_acceptance`, not just exit status.
A batch of explicitly selected cases does not claim complete declared-suite coverage.

For concise scenario output, use
`"response":{"mode":"compact","paths":["/tick","/fault"]}`.
Check `response.truncated`; use full output for replay. Set an explicit seed and
`checkpoint_at` at a meaningful boundary. See [scenario feedback](scenario-feedback.md).

## Keep iteration bounded

Keep one warm private Cargo cache per active game and reuse the SDK cache for
engine work. Do not share one target between independent games or copy caches
into evidence. Engine builds default to two Cargo jobs; configure `[build].jobs`
in `engine.toml` when needed. Before large proofs, check free disk and existing
artifact sizes; disposable builds require at least 12 GiB free.

| Content | Location |
| --- | --- |
| Gameplay, reusable helpers, scenes and declared scenarios | Tracked source directories |
| Temporary request JSON and drafts | `.engine/scratch/` |
| Project verification reports | `.engine/evidence/NEW_DIRECTORY` |
| Repository fixture evidence | Ignored `test-results/` |

Verification requires a fresh output directory. Owned disposable proofs stop their
children and call `finish_proof` in `finally`, including after failure. Preserve
source, reports and selected publications; do not tear down an actively developed
project. See [storage discipline](build-storage.md) and [script prerequisites](../scripts/README.md).

## Connect through MCP

Launch the engine's stdio server with absolute paths, send `initialize`,
`notifications/initialized`, then `tools/list`. Discover exact schemas instead of
assuming a CLI request is an MCP argument. Tools return an `{ok,result}` or
`{ok:false,error}` envelope in `structuredContent`; stdout is protocol-only.
See [launch details and tool routing](agent-workflows.md#connect-through-mcp).

## Import, prepare, verify

Import project-local assets with `asset-import`; use **`result.asset_id`**, not
`id`, in components. Prepare pixel sprites with `sprites` and inspect UI through
`ui-layout`. For a local top-down player, compose the [character](controllable-character.md),
[interaction](interaction-recipe.md) and [objective/game-flow](objective-game-flow.md)
recipes. Discover installation and preserve original scene/catalog guards.

## Repair an existing project

Start with target-aware `doctor`, source-only inspection and focused discovery.
Read bounded `findings` before full traces; follow `details.stage_report` and
`causes` for child failures. Empty stderr is not evidence of success. Preserve
existing tests and input hooks. Check saves while actions are held and restart
edges are active; native state checks do not establish physical binding behavior.
See [failure evidence](agent-workflows.md#read-failure-evidence) and the
[repair trial](agent-repair-evaluation.md).

## Query authored sources before a compound edit

Use [the query example](agent-workflows.md#query-authored-sources-before-a-compound-edit)
to retain the original observation and complete read guards across a compound edit.

## Test a candidate before publishing

[Change plans](agent-workflows.md#test-a-candidate-before-publishing) pin candidate
sources and declared regressions; publish the exact evaluated candidate.

## Create, inspect, edit, verify, undo

The [executable transaction example](agent-workflows.md#create-inspect-edit-verify-undo)
covers revision guards, idempotent retry, receipt recovery and guarded undo.

## Named actions and assertions

Use [named actions and JSON-pointer assertions](agent-workflows.md#named-actions-and-assertions)
for generic gameplay state. [Device samples](scenario-inputs.md) additionally check
input-map bindings; logical actions alone do not.

## Compatibility inputs and evidence

The [legacy input format](agent-workflows.md#compatibility-inputs-and-evidence)
is for bundled compatibility workflows. Prefer named actions for custom games.

## Browser observations

Use [the observation table](agent-workflows.md#browser-observations) to choose
complete state versus presentation data, and await asynchronous control calls.

## Independent projects and builds

[Build effects and cache admission](agent-workflows.md#independent-projects-and-builds)
explain profile selection, implicit compilation and optional verified dependency seeding.

### Read failure evidence

[Structured failure evidence](agent-workflows.md#read-failure-evidence) distinguishes
source conflicts, compiler diagnostics, failed assertions and infrastructure errors.

## Reusable content

The [content reference](agent-workflows.md#reusable-content) covers characters,
prefabs, tiles, audio and saved state. The [timed gate example](timed-gate-trial.md)
shows a small complete Rust composition with timers, cancellation and guarded edits.

## Consistent player controls

Use the [shared pause/resume/save flow](player-controls.md). Exact checkpoint
restoration preserves input-edge history; it does not rerun startup. Cross-version
progress uses explicit [progress migrations](progress-saves.md).

## Platform services

`engine platform --project . --request request.json` (MCP `engine_platform`, `POST /api/platform`) is the agent
surface of [platform services](platform-services.md#agent-discovery). Actions: `catalog` (contract, manifest, bindings
validated per target, provider support, packaging requirements, one example per action), `schema` (one contract schema
in 64 KiB pages), `inspect`, `validate_event`, `bindings_template`, `journal` and `simulate` (mock device faults, in
memory). It needs a fresh build of a project that installs `engine_platform`; otherwise `platform_unregistered`.

## Verify the intended player

Follow [target-aware verification](game-verification.md#target-selection) for
prerequisites and actual device coverage. Run web and macOS acceptance separately.

## Repair a reported playtest

[Promote a recording to a regression](playtest-recording.md) against its original
compatible build, then repair it. Never force an old checkpoint onto changed code.

## Reliable iteration and bug evidence

The [evidence reference](agent-workflows.md#reliable-iteration-and-bug-evidence)
covers outcome interpretation, source identities, capture, seeds and diagnostics.
Keep full save/source guards intact when reproducing a failure.

## Select only the needed feature systems

For a UI-focused game, use `UiPlugin` and optionally `InputPlugin` in its Rust
factory. They share the full bundle’s contracts without installing unrelated
feature systems. Register logical actions and game resources explicitly. See
[focused composition](feature-bundles.md) for type-only authoring, duplicate
selection errors, save compatibility and the repeatable native/Wasm check.
For animated UI, add `PropertyTargetsPlugin` then `TweenPlugin`; declare
`engine.ui_motion@1` on an element to tween `ui.offset`. Time domains and ownership
scopes remain explicit selections. Full sequence playback and rigs are not needed.

Add `AudioPlugin` for source transport, cue mixing and music; use the same public
audio controls and host asset validation. Physics is required only for explicitly
configured physical occlusion. See [focused audio](feature-bundles.md#add-sound-without-the-full-bundle).
