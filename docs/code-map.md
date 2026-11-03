# Code map for contributors and coding agents

Read [AGENTS.md](../AGENTS.md), then choose the task below. This map is a lookup for
owners, contracts and verification, not a list of files to read for every change.
Read the relevant [domain invariants](engine-contracts.md) alongside its guide.
Use the [agent quickstart](agent-quickstart.md) for CLI/MCP workflows and
[implementation status](implementation-status.md) for current guarantees. The
[design document](design.md) describes the larger direction.
Use [primitives, composition and game policy](architecture.md) when choosing a
layer or reviewing a new dependency.

Engine-owned physics code lives in `crates/engine_physics/src`. The sibling `crates/vendor/` directory
contains pinned, licensed upstream Rapier/Parry sources with narrow deterministic
mesh-angle and joint-limit patches. Start with the [vendor provenance note](../crates/vendor/README.md) before changing that code;
ordinary game or controller changes belong in the engine or game modules above it.
Default ripgrep searches exclude that upstream copy; use `rg --no-ignore PATTERN
crates/vendor` when investigating the dependency itself. Builds and source identity
still include the vendored code.

## Follow one game through the engine

1. `engine.toml` selects a game crate, SDK and entry scene. [Toolchain orchestration](../crates/engine_cli/src/toolchain.rs) reads it, publishes matching native/Wasm builds and dispatches project operations to the compiled application.
2. The game crate's `build()` registers typed components, resources, actions and systems with `EngineBuilder`. `game::application()` binds the compiled simulation and authoring identities ([migration](build-identities.md#bind-identities-in-the-application-factory)). Native and Wasm entrypoints install the same factory in `engine_runtime`; native authoring provenance remains separate from the runtime catalog. Native hosts use `engine_cli::main_entry_with_application(game::application)` to keep detached coordination outside game registration and arm worker supervision before registration.
3. `engine_model::Scene` is the authored document. `engine_runtime::parse_scene` validates it against the selected application's registry. `EngineBuilder::for_preview` retains that registry while disabling gameplay systems for editing.
4. `engine_core::Engine` owns the running world. It admits logical actions at fixed ticks, runs ordered systems, validates state and refreshes presentation. `EngineWorld` is the stable-ID interface available to plugins.
   A multi-scene `WorldSession` owns one active engine and a prepared replacement. Its scoped resources enter before startup; its save restores an admitted checkpoint without rerunning startup. See [world lifecycle](worlds.md).
5. `engine_web::WasmSimulation` exposes that runtime. Its `ArenaRenderer` adapter passes sampled entities, camera, particles and trails into `engine_render::SceneRenderer`; the renderer has no dependency on the runtime or browser bindings. The historical `ArenaRenderer` name does not imply arena-specific simulation behavior.
6. `web/game-host.js` adapts keyboard/mouse/gamepad samples, DOM UI and IndexedDB to serialized engine contracts; its `AudioDevice` base in `web/game-host-audio.js` renders audio intent. `web/app.js` coordinates Studio and the project service.
7. Optional `engine_desktop` offers a WebView shell and a [native Rust player](native-player.md). The shell runs the standalone Wasm player with `web/desktop-storage.js`; `--backend native` links the same game factory into Rust, uses the shared renderer, and adapts OS input/audio, shared UI reports and native save storage. See [desktop exports](desktop-exports.md).

## Where to make a change

Paths below are relative to the repository root. Start with the affected Rust
target, for example `cargo test -p engine_features --test terrain --locked`, then
run the row's relevant integration evidence. Prefix `.mjs` helpers with `node`
and `.py` helpers with `python3` unless the command is already shown. Check the
[script guide](../scripts/README.md) and domain guide for build/browser prerequisites
and fresh output directories; a named scenario needs that project's current build.

- [Project operations and agent authoring](#project-operations-and-agent-authoring)
- [Game runtime, state and builds](#game-runtime-state-and-builds)
- [Perception](#perception)
- [2D content, effects and audio](#2d-content-effects-and-audio)
- [3D movement, characters and animation](#3d-movement-characters-and-animation)
- [Browser, rendering and measurement](#browser-rendering-and-measurement)

### Project operations and agent authoring

| Intent | Start here | Evidence to run |
| --- | --- | --- |
| Change game/engine compatibility boundaries | `crates/engine_legacy/`, `game_arena::composition`, runtime compatibility gate and host manifests; [migration](arena-isolation.md) | `scripts/check-arena-isolation.py`, `scripts/check-application-isolation.mjs NEW_DIRECTORY`, model/legacy/arena/runtime tests, scaffold checks and bundled CLI/Wasm save compatibility. |
| Change layer boundaries or default assembly | `docs/architecture.json`, `crates/engine_features/src/composition/`, `crates/engine_runtime/src/compatibility/`; [layer guide](architecture.md) | `python3 scripts/check-architecture.py` and `--self-test`; feature/runtime tests and exact native/Wasm comparison when moving registration or callbacks. Keep public type identities and registration/schedule order. |
| Maintain agent documentation | `README.md`, `docs/agent-quickstart.md`, relevant domain guide and `scripts/README.md` | `python3 scripts/check-docs.py --self-test` and `python3 scripts/check-docs.py`; read the actual API/validator before changing a claim. Links passing does not establish runtime behavior. |
| Launch standalone play | `crates/engine_cli/src/play.rs`, shared `Project::export` and loopback HTTP guards | CLI `play::` and `project_service` tests; native cache ownership/lease tests and actual native window/save/relaunch; actual browser input/save/load on both backends through the launcher. Keep export admission and selected dev preview intact; see [launch contract](../README.md#play-without-the-editor). |
| Check projects for a selected export target | `crates/engine_cli/src/doctor/`, shared `engine_desktop::capabilities` | CLI `doctor::tests` and `project_doctor` fixture; [contract](project-doctor.md); native player admission tests when shared restrictions change |
| Compose a controllable local character | `crates/engine_runtime/src/recipes/`, `crates/engine_cli/src/character_controllable.rs` | Runtime and CLI `controllable_character` tests; `scripts/check-controllable-character.mjs NEW_DIRECTORY`; see [recipe contract](controllable-character.md) |
| Discover registered contracts without a full schema dump | `crates/engine_cli/src/discovery/`, shared `crates/engine_cli/src/schema.rs` | CLI `discovery` module and integration tests; current custom-application read-only discovery, exact schema equality and stale-build rejection; see [focused discovery](discovery.md) |
| Wire new gameplay contracts before compiling Wasm | `crates/engine_cli/src/toolchain/native_authoring.rs`, shared native build preparation, `ui.rs` layout batches and `store.rs` scene journal | Native-authoring/entry/transport, UI batch and contextual journal tests; `scripts/check-native-ui-layout.py` and `scripts/check-native-authoring.py` on the existing Workshop fixture, then paired iteration; see [native authoring](native-authoring.md) |
| Test unpublished scene changes | `crates/engine_cli/src/changes/`, shared `crates/engine_cli/src/transaction/` admission and `crates/engine_cli/src/scenario.rs` | CLI `changes_evaluation` and `change_transports` tests; `python3 scripts/check-change-plans.py --game tactics --output NEW_DIRECTORY` (also run with `--game action` for Signal Run), then `scripts/capture-change.mjs`; see [executable change plans](changes.md) |
| Control long change evaluations | `crates/engine_cli/src/changes/jobs/`, durable records and supervised evaluation | `crates/engine_cli/tests/change_jobs.rs`; verify independent status, cancellation, exact control retries and recovery without rerunning admitted sides |
| Query authored entities or asset consumers | `crates/engine_cli/src/query/{mod,types,validation,projection,ownership,schema}.rs`, shared `crates/engine_cli/src/asset_pipeline/graph.rs`, query guards in `crates/engine_cli/src/transaction/journal.rs` | CLI `project_query`, `project_query_transports`, `query_publication` tests; `scripts/check-project-query.py --output NEW_DIRECTORY --export`; see [project queries](project-query.md) |
| Change scene transactions | `crates/engine_cli/src/store.rs` | `crates/engine_cli/tests/workflows.rs`, editor recovery harness, real MCP workflow |
| Change coordinated scene edits or project isolation | `crates/engine_cli/src/transaction/{mod,lock,validation,journal}.rs` | Transaction unit tests, `crates/engine_cli/tests/transaction_transports.rs`; see [project transactions](project-transactions.md) |
| Improve import/sprite setup and complete acceptance | `crates/engine_cli/src/{project,sprites,verification,regression_suite}.rs`, `scripts/{verify-game.py,verify-native.py,verify-simulation.mjs,verify-ui.mjs,ui-checks.mjs,verify-player.mjs}` | CLI `asset_import_cli`/`sprites` tests, workflow/UI/browser negative controls, and `engine verify` on an existing manifest fixture; see [verification](game-verification.md) |
| Change HTTP/MCP/CLI surfaces | `crates/engine_cli/src/{service,mcp,lib,entry}.rs`; delegate behavior to `Project` | `crates/engine_cli/tests/project_service.rs` |
| Share feature-authoring observations or component changes | `crates/engine_cli/src/authoring.rs`, called by `audio.rs`, `effects.rs`, `sprites.rs` and `tiles.rs` | CLI audio/effects/content2d tests; preserve each operation's guard policy and validation order |
| Track asset sources or review reimport | `crates/engine_cli/src/asset_pipeline/{types,graph,prepare,merge,record}.rs`, mixed project transactions, `crates/engine_assets/src/texture_inspect.rs` | Asset pipeline/character/transaction tests, `scripts/check-asset-reimport.py`; see [asset pipeline](asset-pipeline.md) |
| Declare plugin asset dependencies | `crates/engine_model/src/asset_references.rs`, `EngineBuilder::register_component_asset_references`, `crates/engine_cli/src/asset_references.rs`; feature/game registrations | Model/core/features `asset_references` tests, CLI `declared_asset_dependencies`, `scripts/check-declared-assets.py`, fresh Tactics reimport/export; see [asset dependencies](asset-dependencies.md) |
| Change prefab persistence or UI subtree capture | `crates/engine_cli/src/content.rs`, `content/{composition,composition_authoring}.rs` | Its recovery/capture tests, `scripts/check-ui-intrinsic.mjs`, and CLI `prefab_composition`, `prefab_composition_graph` tests; see [composition](prefab-composition.md) |
| Roll out a prefab across scenes | `crates/engine_cli/src/changes/prefab.rs`, `crates/engine_cli/src/changes/{mod,types}.rs` | Prefab preparation unit tests and `crates/engine_cli/tests/prefab_changes.rs`; see [tested prefab rollouts](prefab-changes.md) |
| Record browser playtests and promote regressions | `web/playtest-{recorder,panel}.js`, `crates/engine_cli/src/scenario.rs`, `scripts/{playtest-regression,verify-simulation}.mjs` | CLI `playtest_scenarios`, host/player tests, `node scripts/check-playtest-workflow.mjs NEW_DIRECTORY`; see [recording contract](playtest-recording.md) |
| Observe gameplay-driven UI headlessly | `crates/engine_cli/src/scenario/{ui,response}.rs`, shared `engine_features::resolve_world_ui_layout`, `scripts/verify-simulation.mjs` | Live UI scenario tests and verifier negative controls; `scripts/check-live-ui-feedback.py` on Workshop, then paired iteration; [contract](scenario-feedback.md#observe-live-ui-at-input-boundaries) |
| Select bounded scenario feedback | `crates/engine_cli/src/scenario.rs`, `crates/engine_cli/src/scenario/response.rs`, `scripts/verify-simulation.mjs` | CLI `scenario::response`, `playtest_scenarios`, `project_service compact_scenario_selection`; `scripts/check-scenario-feedback.mjs`; see [contract](scenario-feedback.md) |
| Add live visual tuning fields | `crates/engine_features/src/{visual_preview,ui_layout}.rs`, `crates/engine_web/src/{visual_preview,renderer}.rs`, `web/visual-preview.js` | Features `visual_preview` / UI tests, host suite, Wasm Clippy and `scripts/check-visual-preview.mjs` on both GPU backends; see [contract](visual-preview.md) |
| Change runtime experiments or debugger recovery | `crates/engine_cli/src/debug/{types,mod,worker,process,query}.rs` | `crates/engine_cli/tests/debug_sessions.rs`, `scripts/check-debug-workflow.py`, `scripts/check-debug-world-workflow.py`, matching-build browser capture; Studio direct handoff: `scripts/check-debug-handoff.mjs --url URL --session ID --output NEW_DIRECTORY` |
| Capture a standalone engine-only fixture | `scripts/capture-scene{,-page}.mjs`, existing `Project::effects` preview | `scripts/check-capture-scene.mjs`, CLI `effects` transport regressions and actual WebGPU/WebGL captures; preserve original guards and exact full-state checks; [contract](scene-capture.md) |
| Batch headless replay and screenshots | `scripts/capture-batch{,-page}.mjs`, shared publication verification and retained runtime helpers | `node scripts/check-capture-batch.mjs`; add `--request FILE --output NEW_DIRECTORY` for real browser cold/warm, parallel and failure checks; [contract](batch-capture.md) |

### Game runtime, state and builds

Build policy lives in `crates/engine_cli/src/toolchain/settings.rs`; identity and
configuration diagnostics live in `toolchain/identity.rs` and `toolchain.rs`.
Use the CLI `toolchain` tests and `scripts/check-build-settings.py` on an existing
counter fixture; see [stable settings](build-identities.md#stable-project-build-settings).

| Intent | Start here | Evidence to run |
| --- | --- | --- |
| Capture native development feedback | `crates/engine_cli/src/toolchain/feedback.rs`, shared scenario boundary observer and `engine_desktop/src/native_capture.rs` | Capture admission/observer tests, capture/native/shell Clippy, `scripts/check-native-feedback-capture.py` on Workshop and `scripts/check-native-player.py`; [contract](native-feedback-capture.md) |
| Native-only gameplay edit feedback | `crates/engine_cli/src/toolchain/feedback.rs`, shared `scenario.rs`, `scenario/preparation.rs` and `debug/{process,worker}.rs` | CLI worker/entry/toolchain tests; `scripts/check-native-feedback.py` and `scripts/check-native-feedback-batch.py --controls` on an owned existing counter fixture, then paired iteration verification; for report-only changes, `scripts/check-native-feedback-batch-report.py RETAINED_REPORT.json` replays existing evidence without building; [contract](native-feedback.md) |
| Reduce verification setup without skipping integrity checks | `crates/engine_cli/Cargo.toml`, `src/toolchain/{identity,publication}.rs` and `src/toolchain.rs` | CLI `toolchain` and `store::digest_tests` tests (hash compatibility, payload corruption, identity and freshness); ignored `scenario_setup_benchmark` for phase costs and `source_observation_benchmark` for source costs with complete input digest equality; `python3 scripts/check-verification-loop-report.py`, then `scripts/check-verification-loop.py` on an existing warm fixture; [publication contract](build-identities.md#publication-and-recovery). |
| Bound compiler caches and completed proof history | `scripts/build_storage.py`, `scripts/clean-build-artifacts.py`, root Cargo dev profile | `python3 scripts/check-build-storage.py`, real offline dry-run/apply and a focused native build; see [storage policy](build-storage.md) |
| Retire old test payloads and enforce evidence budgets | `scripts/evidence_storage.py`, `scripts/clean-test-artifacts.py`, shared `require_build_space` preflight | `python3 scripts/check-evidence-storage.py`, `python3 scripts/check-build-storage.py`, offline dry-run/apply and retained-file checks; no engine rebuild needed; [retention policy](build-storage.md#retaining-test-evidence-and-old-packages) |
| Measure atomic staging or change its report tooling | `scripts/check-atomic-staging.py`, `crates/engine_core/src/entity_lifecycle/staging_bench.rs` | `python3 scripts/check-atomic-staging-report.py` for report/aggregation changes; the release matrix for measured runtime changes. Reuse retained raw reports for tooling-only equivalence checks. See [measurement scope](atomic-staging-performance.md). |
| Reduce semantic hashing and sprite projection work | Core `canonical_hash`, feature `sprite_animation_live_validation.rs` and `runtime_validation.rs` | Core `canonical_hash` tests with default and `serde_json/preserve_order`; `canonical_hash_bench` allocation gates; feature unit/sprite/tween tests; full composition attribution and exact native/Wasm saves. See [runtime work](runtime-validation-work.md). |
| Measure runtime primitives together | `crates/engine_physics2d/examples/support/composition_scaling.rs`, `examples/composition_scaling_bench.rs` | `scripts/check-composition-scaling.mjs` for exact native/Wasm/save continuation; `scripts/compare-composition-scaling.py` for alternating retained release binaries with identical fixture sources. See [scope and commands](composition-scaling.md). |
| Reduce 2D navigation cache lookup work | `crates/engine_physics2d/src/navigation2d_cache.rs` | Cache identity/lifetime unit tests, public navigation tests, retained-binary composition comparison and exact native/Wasm saves; [lookup contract and checks](navigation-cache-work.md). Keep private lookup keys separate from saved route hashes. |
| Attribute validation and invariant costs | `crates/engine_physics2d/examples/composition_validation_bench.rs`, core `EngineWorld::scene_projection` and restore callbacks, feature `runtime_tweens.rs`, physics2d `src/{validation,navigation2d_validation}.rs` | Release attribution separates scene encoding, model/live validation and each registered invariant callback, with complete-state guards. Core `runtime_validation_tests`, `restore_validation_diagnostics` and `scene_projection`; feature `runtime_tweens`; physics2d `validation` tests; then composed native/Wasm and alternating retained release comparisons. See [measurement limits](composition-scaling.md#immutable-validation-attribution). |
| Add local clocks or reusable timers | `crates/engine_core/src/time.rs`, kernel step boundary | Core `time_domains`, `player_controls`, `deferred_commands`, `profiling` tests; `node scripts/check-entity-lifecycle.mjs NEW_DIRECTORY --time-domains`; see [time contract](time-domains.md) |
| Track mutations, relate entities, query nonphysical space or enforce system access | `crates/engine_core/src/{change_tracking,relationships,spatial,system_access}.rs`, world mutation/lifecycle hooks | Core `change_tracking`, `relationships`, `spatial`, `system_access`, `data_primitives` tests; `node scripts/check-entity-lifecycle.mjs NEW_DIRECTORY --data-primitives`; see [contracts](core-primitives.md#data-sharing-primitives). |
| Iterate typed component batches or enqueue checked structural work | `crates/engine_core/src/{typed_queries,system_access,deferred_commands}.rs` | Core `typed_queries`, `checked_commands`, `query_commands_fixture` tests; `node scripts/check-entity-lifecycle.mjs NEW_DIRECTORY --query-commands`; release `query_bench` for repeated selection work/allocations. See [typed queries](typed-queries.md) and [checked access](system-access.md). |
| Compose reusable timed gameplay actions | `crates/engine_core/examples/support/timed_gate.rs` | Existing `atomic_read_guards_fixture` and `node scripts/check-atomic-read-guards.mjs NEW_DIRECTORY`; [example and trial](timed-gate-trial.md). |
| Coordinate scarce capacity | `crates/engine_core/src/reservations.rs`, boundary hook and checked access | Core `reservations_fixture` (including atomic grant guards), atomic read-guard and ownership adapter tests, `node scripts/check-reservations.mjs NEW_DIRECTORY`; [reservation contract](reservations.md). |
| Group and cancel action lifetimes | `crates/engine_core/src/scopes.rs`, timer/message/job/deferred adapters and checked access | Core `ownership_scopes`, `ownership_scope_adapters`, `ownership_scope_jobs`, `ownership_scopes_fixture` tests; `node scripts/check-ownership-scopes.mjs NEW_DIRECTORY`; [contract](ownership-scopes.md). |
| Commit mixed runtime changes atomically | `crates/engine_core/src/{atomic_commands,deferred_commands,messages,system_access}.rs` | Core `atomic_commands` / `atomic_components` / `atomic_read_guards` and their `_fixture` tests; `node scripts/check-atomic-commands.mjs NEW_DIRECTORY`, `node scripts/check-atomic-components.mjs NEW_DIRECTORY`, `node scripts/check-atomic-read-guards.mjs NEW_DIRECTORY`; release `atomic_components_bench` for staging allocations/timing; [contract](atomic-commands.md). |
| Compose temporary scalar values | `crates/engine_core/src/value_modifiers.rs`, scope/boundary hooks and checked access | Core `value_modifiers` and `value_modifiers_fixture` tests; `node scripts/check-value-modifiers.mjs NEW_DIRECTORY`; [contract](value-modifiers.md). |
| Schedule resumable/parallel captured computation or query nonphysical volumes | `crates/engine_core/src/{jobs,spatial_volumes}.rs`, kernel boundary and checked access | Core `jobs`, `parallel_jobs`, `parallel_jobs_fixture`, `parallel_jobs_restore`, `spatial_volumes`, `jobs_volumes_fixture` tests; `node scripts/check-entity-lifecycle.mjs NEW_DIRECTORY --jobs-volumes`; `node scripts/check-parallel-jobs.mjs NEW_DIRECTORY`; [job contract](runtime-jobs.md), [volume contract](spatial-volumes.md). |
| Budget 3D follower route searches | `crates/engine_features/src/navigation_job*.rs`, `crates/engine_physics/src/navigation_budgeted.rs`, core job admission | Feature `navigation_jobs`, physics `navigation_budgeted`/`navigation_conformance`/`navigation_advanced`; `node scripts/check-navigation-budgeted.mjs NEW_DIRECTORY`; [contract and benchmark](navigation-budgeted.md). |
| Shorten a selected 3D walking corridor | `crates/engine_features/src/navigation_smoothing.rs`; `crates/engine_physics/src/navigation_smoothing.rs` and `navigation_runtime.rs` | Features/physics `navigation_smoothing` tests; `node scripts/check-navigation-smoothing.mjs NEW_DIRECTORY`; `navigation_smoothing_bench` example; [contract](navigation-smoothing.md). |
| Share 3D searches across compatible destinations | `crates/engine_features/src/navigation_destination_{field,validation}.rs`; `crates/engine_physics/src/navigation_shared{,_validation}.rs` | Features/physics `navigation_shared` tests; `node scripts/check-navigation-shared.mjs NEW_DIRECTORY`; `navigation_shared_bench` example; [contract](navigation-shared.md). |
| Budget 2D follower route searches | `crates/engine_features/src/navigation2d/job.rs`, `crates/engine_physics2d/src/navigation2d_budgeted.rs`, core job admission | Feature `navigation2d_jobs`, physics `navigation2d_budgeted` and `navigation2d_budgeted_fixture` tests; `node scripts/check-navigation2d-budgeted.mjs NEW_DIRECTORY`; [contract and benchmark](navigation2d-budgeted.md). |
| Share 2D destination searches | `crates/engine_features/src/navigation2d/destination_field.rs`, `crates/engine_physics2d/src/navigation2d_shared.rs` | Feature `navigation2d_destination_field`, physics `navigation2d_shared` and `navigation2d_shared_fixture` tests; `node scripts/check-navigation2d-shared.mjs NEW_DIRECTORY`; [contract and benchmark](navigation2d-shared.md). |
| Track spatial membership and enter/exit delivery | `crates/engine_core/src/{spatial_overlaps,spatial_volumes,messages}.rs` | Core `spatial_overlaps`, `spatial_overlaps_fixture` tests; `node scripts/check-entity-lifecycle.mjs NEW_DIRECTORY --spatial-overlaps`; [tracked overlap contract](spatial-overlaps.md). |
| Detect fast collider-free trigger crossings | `crates/engine_core/src/{swept_triggers,swept_geometry,spatial_volumes}.rs` | Core `swept_geometry`, `swept_triggers`, `swept_triggers_fixture` tests; `node scripts/check-entity-lifecycle.mjs NEW_DIRECTORY --swept-triggers`; [swept trigger contract](swept-triggers.md). |
| Reuse bounded runtime spawn fragments | `crates/engine_core/src/entity_pools.rs` (operations), `entity_pools/validation.rs` (bounds/reset admission), typed component copy binding in `lib.rs` | Core `entity_pools`/`entity_lifecycle`, runtime `entity_pools`, `node scripts/check-entity-pools.mjs NEW_DIRECTORY`; complete native/Wasm lifecycle prefab and separate native allocation counts; [pool contract](entity-pools.md). |
| Change messages, processing, activation, reparenting or runtime queries | `crates/engine_core/src/{messages,processing,activation,hierarchy,reparent,queries}.rs`, physics/playback adapters; paused hosts in `web/player.js` and `web/app.js` | Core `core_primitives` and `hierarchy` tests; `node scripts/check-entity-lifecycle.mjs NEW_DIRECTORY --core-primitives`, then `scripts/check-core-primitives-browser.mjs` with its native report; affected adapter and host tests. See [core contracts](core-primitives.md). |
| Add input contexts, shared edges or buffered presses | `crates/engine_core/src/input_contexts.rs`, kernel input boundary, `web/game-host.js` | Core `input_contexts` tests; `scripts/check-entity-lifecycle.mjs NEW_DIRECTORY --input-contexts`, then `scripts/check-input-contexts-browser.mjs NEW_DIRECTORY`; host tests. See [input contract](input-contexts.md). |
| Register a host channel on the input message lane | `crates/engine_core/src/host_channels.rs`, the admission and partition calls in `Engine::step_inner` | `cargo test -p engine_core --test host_channels --test input_contexts --test player_controls --locked`; `scripts/check-entity-lifecycle.mjs NEW_DIRECTORY --input-contexts`; `scripts/check-conformance.mjs` byte-identical with no channel registered. See [input contexts](input-contexts.md#host-channels). |
| Add controller devices, player claims, rebinding or feedback | `crates/engine_features/src/input/controllers.rs`, desktop `native_gamepad.rs`/`native_input.rs`, Wasm `controllers.rs`, `web/controller-device.js` and `game-host.js` | Features `controllers` tests, `scripts/check-controllers.mjs`, host/browser controller checks and `scripts/check-native-player.py`; [controller contract](controller-input.md). |
| Unify player pause and save continuation | `crates/engine_core/src/player_controls.rs`, runtime sessions, `web/player.js`, CLI `scenario.rs` | Core `player_controls`, runtime `sessions`, physics2d `top_down`, `scripts/check-player.mjs`, simulation verifier and a real browser save/resume hook; see [controls](player-controls.md) and [verification](game-verification.md) |
| Add game rules | `examples/workshop-game/game/src/lib.rs`, or a scaffolded project's game crate | Game Rust tests, project scenarios, project native/Wasm comparison |
| Reduce decal scratch allocations or receiver scans | `crates/engine_render/src/renderer_decal_{clip,receivers}.rs`, `renderer_decals.rs`, `renderer.rs` | `decal_work` exact-bit/allocation tests, renderer native/Wasm Clippy, extended native/browser `runtime_rendering`; `scripts/check-decal-work.py` compares baseline pixels/state/work. [Contract and checks](decal-work.md). |
| Reduce stable draw sorting work | `crates/engine_render/src/renderer_sort.rs`, `renderer_sprites.rs`, `renderer_particles.rs` | `sorting_work` stable-order/allocation tests, renderer tests, native/Wasm Clippy and native/browser `runtime_rendering`; `scripts/check-sorting-work.py` compares work and exact output. [Contract](sorting-work.md). |
| Reuse particle expansion storage | `crates/engine_render/src/renderer_particle_scratch.rs`, `renderer_empty_vec.rs`, `renderer_particles.rs`, `renderer.rs` | `particle_work` allocation test, renderer `particle_scratch` lifetime/retention tests, native/Wasm Clippy and native/browser `runtime_rendering`; `scripts/check-particle-work.py` compares attributed work and exact output. [Contract](particle-scratch-work.md). |
| Defer environment diagnostic JSON | `crates/engine_render/src/renderer_diagnostics.rs`, `renderer.rs` | `diagnostic_work` legacy JSON/allocation/lifetime tests, native/Wasm Clippy, native/browser `runtime_rendering`; `scripts/check-diagnostic-work.py` checks nested work plus exact reports/pixels/state. [Protocol](diagnostic-work.md). |
| Reduce draw-list projection copies | `crates/engine_render/src/renderer_selection.rs`, `renderer.rs` | `draw_selection` allocation/order/Metal tests, native/Wasm Clippy, native/browser `runtime_rendering`, mesh-LOD browser checks; `scripts/check-draw-work.py` compares attributed stages and exact pixels/state. [Protocol](draw-selection-work.md). |
| Reuse CPU upload staging | `crates/engine_render/src/renderer_staging.rs`, `renderer.rs` | `staging_work` allocation/lifetime tests, native/Wasm Clippy, native/browser `runtime_rendering`; `scripts/check-staging-work.py` compares exact frames/state and bounded warm work. [Contract](staging-work.md). |
| Optimize renderer submission/material allocation | `crates/engine_render/src/renderer.rs`, `renderer_material_{cache,gpu}.rs` | Renderer tests/native+Wasm Clippy, paired `scripts/check-render-hotpaths.py`, native/browser `runtime_rendering` pixels and save continuation; [scope and protocol](render-hotpaths.md) |
| Optimize runtime queries, scene projection or presentation | `crates/engine_core/src/lib.rs`, behavior validators in `crates/engine_features/src/behavior/` | Core `plugins`/`scene_projection`/`presentation_math` and feature behavior/sprite tests; paired native benchmarks or `scripts/compare-profile-performance.py`, and exact native/Wasm motion/behavior/lifecycle proofs; see [performance evidence](performance.md) |
| Select focused UI/input/tween/audio composition | `crates/engine_features/src/composition/{ui_bundle,input_bundle,tween_bundle,audio_bundle}.rs`, `runtime_tweens.rs`, `sequence_targets/`; public plugin types at the crate root | `feature_bundles`, `tween_bundle`, `audio_bundle`, `runtime_tweens`, affected UI/audio tests, `node scripts/check-feature-bundles.mjs NEW_DIRECTORY` (add `--tweens` or `--audio` for those domains); preserve full-bundle schema/save outputs. [Contract](feature-bundles.md). |
| Change ECS registration, scheduling or checkpoints | `crates/engine_core/src/lib.rs` | `crates/engine_core/tests/plugins.rs`, `node crates/engine_core/examples/verify_motion.mjs` |
| Change authored scene validation | `crates/engine_model/src/lib.rs`, compatibility physics in `crates/engine_legacy/src/physics_authoring.rs`, relevant plugin descriptor/validator | Model/plugin boundary tests, `validation_equivalence` old-loop diagnostic/callback comparisons, native/Wasm scene parsing; [staging measurements](atomic-staging-performance.md) |
| Reuse typed validation decoding | `crates/engine_model/src/validation.rs`, opt-in registry methods | Model `validation_context`/`validation_diagnostics`/`asset_references` tests, active feature tests, paired runtime benchmarks and exact native/Wasm proofs; see [performance evidence](performance.md) |
| Sequence scene properties and synchronized effects | `crates/engine_features/src/sequence{,_runtime,_validation,_preview}.rs`, `sequence_targets/`, `crates/engine_cli/src/sequence.rs` | Features `sequence`/`sequence_targets`/`sequence_trails`/`gpu_controls`, runtime `sequence_preview`/`sequence_trails_preview`/`scene_layers_sequence_trails`, CLI `sequence` tests; `node crates/engine_features/examples/verify_sequence.mjs`; real browser `scripts/fixtures/sequence-capabilities.html` and `scripts/check-trails-browser.mjs` (fresh trail verifier output) on both backends; see [scene sequences](sequences.md) |
| Animate runtime-selected property endpoints | `crates/engine_features/src/runtime_tweens.rs`, shared `sequence_targets/`, core scope adapters | Features `runtime_tweens` tests; `node crates/engine_features/examples/verify_runtime_tweens.mjs`; [contract](runtime-tweens.md). |
| Generate and replace triangle geometry | `crates/engine_core/src/procedural_geometry.rs`, `crates/engine_render/src/renderer_procedural.rs` | Core `procedural_geometry` tests; `node crates/engine_core/examples/verify_procedural_geometry.mjs`; combined GPU fixture; [contract](procedural-geometry.md). |
| Add screen/depth post effects | `crates/engine_assets/src/material_program/`, `crates/engine_model/src/render_pipeline.rs`, `crates/engine_render/src/renderer_effects.rs`, `crates/engine_cli/src/material.rs` | Material/pipeline/CLI tests, renderer native tests, procedural geometry native/Wasm conformance, runtime rendering native/WebGPU/WebGL fixture; [contract](screen-effects.md) |
| Extend vertex programs, sample camera outputs, or simulate particles on GPU | `crates/engine_assets/src/material_program/`, `crates/engine_model/src/{view_texture,gpu_particles,particle_shapes}.rs`, `crates/engine_features/src/gpu_particles.rs`, `crates/engine_render/src/renderer_gpu_{particles,bounds}.rs` | Asset `material_program`, core `render_extensions`, features `gpu_particles`/`gpu_controls`, native `runtime_rendering` example and `scripts/check-runtime-rendering.mjs`; [GPU fixture](runtime-rendering-verification.md). |
| Sweep rotating body paths | Core and dimensional `rotation_sweep.rs`, shared admitted geometry and pair filtering | Runtime `rotation_sweep`, `relative_motion`; `verify_rotation_sweep.mjs`; [rotation contract](rotation-sweeps.md). |
| Predict two moving bodies | Core and dimensional `relative_motion.rs`, existing admitted-state and collider-part helpers | Runtime `relative_motion`; `verify_relative_motion.mjs`; [relative-motion contract](relative-motion.md). |
| Connect platform commands to character carry | Shared `kinematic_commands.rs`, dimensional `platform_motion.rs` and carrier query adapters | Runtime `platform_moves`, dimensional carrier/character regressions and `verify_platform_moves.mjs`; [platform movement](platform-moves.md). |
| Fix contact sticking or recover kinematics | `crates/engine_core/src/contact_separation.rs`, dimensional `contact_separation.rs`, `rotation_sweep.rs`, `kinematic_commands.rs` | Runtime `contact_motion`, rotation/batch/platform/recovery tests and `verify_contact_motion.mjs`; see [contract](contact-motion.md) |
| Coordinate multiple kinematic paths | Core and dimensional `kinematic_batches.rs`, existing solver schedule adapters | Runtime `kinematic_batches`, `rotation_move` and dimensional physics regressions; `verify_kinematic_batches.mjs`; [batch contract](kinematic-batches.md). |
| Execute collision-aware signed kinematic turns | Core `rotation_move.rs`, dimensional `rotation_move.rs` and `kinematic_commands.rs`, solver step adapters | Runtime `rotation_move`, command/query regression tests and dimensional solver tests; `verify_rotation_move.mjs`; [rotation moves](rotation-moves.md). |
| Plan or execute bounded sliding | Core `slide_test.rs`, dimensional query adapters and `kinematic_commands.rs` | Runtime `slide_test` and existing motion/recovery/command tests; `verify_slide_test.mjs`; [slide contract](slide-tests.md). |
| Inspect overlap and suggest separation | Core and dimensional `recovery_test.rs`, shared `kinematic_sweep.rs` geometry and `motion_test.rs` admission | Runtime `recovery_test`, `motion_test`, `kinematic_sweeps`; `verify_recovery_test.mjs` and existing query/sweep parity helpers; [recovery contract](recovery-tests.md). |
| Predict body movement without stepping | Core and dimensional `motion_test.rs`, dimensional `kinematic_sweep.rs` shared with execution | Runtime `motion_test` and `kinematic_sweeps` tests; `verify_motion_test.mjs` and `verify_kinematic_sweeps.mjs`; [motion query contract](motion-tests.md). |
| Move or teleport ordinary kinematic bodies | Core and dimensional `kinematic_commands.rs`, dimensional `kinematic_sweep.rs`; physics step adapters | Runtime `kinematic_commands` and `kinematic_sweeps` tests; `node crates/engine_runtime/examples/verify_kinematic_commands.mjs NEW_DIRECTORY` and `verify_kinematic_sweeps.mjs`; [kinematic contract](kinematic-commands.md). |
| Apply body forces and impulses | `crates/engine_core/src/body_controls.rs`, `crates/engine_physics/src/body_controls.rs`, `crates/engine_physics2d/src/body_controls.rs` | Core/runtime `body_controls` tests; `node crates/engine_runtime/examples/verify_body_controls.mjs NEW_DIRECTORY`; [body control contract](body-controls.md). |
| Compose owned forces and gravity | `crates/engine_core/src/body_influences.rs`, dimensional physics `body_controls.rs` | Runtime `body_influences`, `body_controls`, `body_motion`; `node crates/engine_runtime/examples/verify_body_influences.mjs NEW_DIRECTORY`; [influence contract](body-influences.md). |
| Configure surface friction and bounce | Core `physics_material.rs`, dimensional `material.rs`, reconciliation and backend validators | Runtime `physics_material`, `body_mass_properties`, `body_motion`; dimensional library tests; `node crates/engine_runtime/examples/verify_physics_material.mjs NEW_DIRECTORY`; [material contract](physics-materials.md). |
| Configure body mass distribution | Core `body_mass_properties.rs`, dimensional `mass_properties.rs`, reconciliation and backend validators | Runtime `body_mass_properties`, `body_controls`, `body_influences`, `body_motion`; `node crates/engine_runtime/examples/verify_body_mass_properties.mjs NEW_DIRECTORY`; [mass contract](body-mass-properties.md). |
| Configure dynamic-body motion | `crates/engine_core/src/body_motion_settings.rs`, dimensional physics `motion_settings.rs`, reconciliation and backend validators | Runtime `body_motion`, `body_controls`, physics library tests; `node crates/engine_runtime/examples/verify_body_motion.mjs NEW_DIRECTORY`; [motion settings contract](body-motion-settings.md). |
| Exclude individual physical pairs | Core and dimensional physics `collision_exceptions.rs`; character sweep adapters | Runtime `collision_exceptions`, dimensional physics regressions; `node crates/engine_runtime/examples/verify_collision_exceptions.mjs NEW_DIRECTORY`; [pair contract](collision-exceptions.md). |
| Observe solver contacts | `crates/engine_core/src/contact_observations.rs`, `crates/engine_physics/src/contacts.rs`, `crates/engine_physics2d/src/contacts.rs` | Core `contact_observations` and runtime `physics_contacts` tests; `node crates/engine_runtime/examples/verify_physics_contacts.mjs NEW_DIRECTORY`; [contact contract](physics-contacts.md). |
| Smooth scalar/vector/angular motion | `crates/engine_core/src/damping.rs`, transform constraint adapter | Core `damping`/`angular_damping` and feature `transform_constraints` tests; shared transform native/Wasm/browser fixture; [contract](damping.md). |
| Constrain ordinary transforms | `crates/engine_features/src/transform_constraints/{mod,math,validation}.rs`, shared `sequence_targets/ownership.rs` | Feature and 2D/3D physics `transform_constraints` tests; `node crates/engine_features/examples/verify_transform_constraints.mjs NEW_DIRECTORY`; `node scripts/check-transform-constraints-browser.mjs --output NEW_DIRECTORY`; [contract](transform-constraints.md). |
| Sample spatial paths or follow distance intent | `crates/engine_features/src/paths/` | Feature `paths::geometry` unit tests, `spatial_paths` / `paths_transform` integration tests; `node scripts/check-spatial-paths.mjs NEW_DIRECTORY`; [contract](spatial-paths.md). |
| Add a reusable game system | `crates/engine_features/src/{animation,audio,input,ui}.rs` | `crates/engine_features/tests/features.rs`, `crates/engine_features/examples/verify_features.mjs` |
| Map a 3D cursor to explicit world planes | `crates/engine_features/src/input.rs`, renderer camera rays, browser/native input adapters | `input_pointer` tests, `verify_features.mjs`, `scripts/check-follow-camera-browser.mjs`, native player acceptance; see [pointer input](pointer-input.md) |
| Attach an agent-authored interaction recipe | `crates/engine_runtime/src/recipes/interaction/`, `crates/engine_cli/src/character_interaction.rs`, bound calls in `engine_features/src/behavior/invocation.rs` | Runtime/CLI `interaction_recipe` tests and `scripts/check-interaction-recipe.mjs NEW_DIRECTORY`; see [contract](interaction-recipe.md) |
| Compose objective and run flow | `crates/engine_runtime/src/recipes/game_flow/`, `crates/engine_cli/src/character_game_flow.rs` | Runtime/CLI `game_flow_recipe` tests; `scripts/check-game-flow-recipe.mjs NEW_DIRECTORY`; see [contract](objective-game-flow.md) |
| Add proximity/hold interaction policy | `crates/engine_features/src/interaction.rs`, `crates/engine_features/examples/support/interaction.rs` | Features `interaction` tests, `node crates/engine_features/examples/verify_interaction_patterns.mjs`, and full project/browser proof `python3 scripts/check-interaction-project.py --output NEW_DIRECTORY`; see [interaction patterns](interaction-patterns.md). Game plugins own selection and rewards. |
| Compose gameplay behaviors | `crates/engine_features/src/{behavior/,behavior_animation/}`, `crates/engine_physics/src/behavior_*.rs`, `crates/engine_physics2d/src/behavior_interaction.rs`, `crates/engine_cli/src/behavior.rs` | Feature/CLI `behavior` tests, feature `behavior_regions`/`behavior_hierarchy`/`behavior_tree`/`behavior_bindings`/`behavior_animation`, physics `behavior_navigation`/interaction tests; `node crates/engine_features/examples/verify_behavior.mjs` and `node crates/engine_runtime/examples/verify_behavior_integrations.mjs`; `node scripts/check-behavior-composition.mjs` covers hierarchy/tree/independent-region native/Wasm save continuation; `behavior_reactive` tests and `scripts/check-behavior-reactive.mjs` cover guarded preemption and parallel latches; inspect exact transition decisions and saved continuation; see [behaviors](behaviors.md) |
| Change durable saves or migrations | `crates/engine_core/src/progress.rs`, `crates/engine_runtime/src/progress.rs`, `crates/engine_cli/src/progress.rs`, `web/progress-{storage,panel}.js` | Progress core/runtime/transport tests, `scripts/check-progress-storage.mjs`, `scripts/check-progress-upgrade.py` for both games; see [progress saves](progress-saves.md) |
| Change engine durable sections or the progress envelope version 2 | `crates/engine_core/src/progress.rs`; `durable_sections` catalog entry in `crates/engine_core/src/lib.rs`; version 2 readers `crates/engine_desktop/src/storage.rs`, `web/progress-storage.js` | `cargo test -p engine_core --locked --test progress_sections --test progress`; `node crates/engine_core/examples/verify_progress.mjs` (native/Wasm version 2 envelope); CLI `progress` and `cloud_progress` tests; `scripts/check-progress-storage.mjs`; see [progress saves](progress-saves.md#engine-durable-sections-and-envelope-version-2) |
| Change native audio streaming | `crates/engine_desktop/src/native_audio/`, native `resources.rs`/`admission.rs` and `window.rs` | Desktop native audio/resource tests, native/shell Clippy and `scripts/check-native-audio-stream.py`; [stream contract](audio.md#native-desktop-streaming). |
| Change native audio DSP or occlusion playback | `crates/engine_desktop/src/native_audio/dsp.rs`, `mixer.rs`, `capabilities.rs`; CLI `doctor/` | Native audio tests, target doctor tests, native/shell Clippy, `scripts/check-native-audio-dsp.py` and shared `check-audio-expansion.mjs`; [contract](audio.md#native-desktop-dsp). |
| Change shared resource ownership or native background decoding | `crates/engine_assets/src/resource_loading.rs`, `crates/engine_web/src/resource_loading.rs`, `crates/engine_desktop/src/native/{resources,window}.rs`, `web/player-runtime.js` | Ledger tests, desktop native tests/Clippy, `scripts/check-resource-loading.py`, native export acceptance; see [resource loading](resource-loading.md) |
| Change native terrain/tile page delivery | `crates/engine_desktop/src/native/{pages,admission,runtime,window}.rs` | Desktop native tests/Clippy, `scripts/check-native-pages.py` and actual OS acceptance; [page loading contract](resource-loading.md#native-terrain-and-tile-pages) |
| Change background world asset loading | `crates/engine_runtime/src/session_preload.rs`, `crates/engine_web/src/{lib,renderer}.rs`, `crates/engine_render/src/renderer.rs`, `web/player-runtime.js`, `web/{app,player}.js` | Session/layer tests, `scripts/check-world-preload.mjs`, `scripts/check-render-staging.mjs`, the native `world_preload` example plus `scripts/check-world-preload-browser.mjs` (also `--stage`); see [preloading](worlds.md#background-render-asset-preloading) |
| Retain unloaded base-scene state | `crates/engine_core/src/dormancy.rs`, `crates/engine_features/src/{dormancy,world_archive}.rs`, `crates/engine_runtime/src/session_archive.rs` | Core/features `dormancy`, runtime `world_archives`, physics root-motion/navigation tests, native `world_archives` example and `scripts/check-world-archives-browser.mjs`; see [archives](worlds.md#retain-unloaded-base-scenes) |
| Change world lifecycle or progression transfer | `crates/engine_runtime/src/session.rs`, `crates/engine_runtime/src/session_layers.rs`, `crates/engine_features/src/world.rs`, `crates/engine_features/src/scene_layers.rs` | Runtime session/layer/persistent-animation tests, `node crates/engine_runtime/examples/verify_scene_layers.mjs`, core resource-scope and reconciliation tests, `scripts/check-world-bindings.mjs`, `node examples/action-game/tools/check_campaign_conformance.mjs` (current Signal Run build and fresh world export; see [worlds](worlds.md)) |
| Change world graph discovery or packaging | `crates/engine_cli/src/{world,project,scenario}.rs` | `crates/engine_cli/tests/worlds.rs`, world export and browser transitions |
| Change compilation, compatibility boundaries or code reload | `crates/engine_cli/src/toolchain.rs`, `crates/engine_cli/src/toolchain/{identity,publication}.rs`, `web/app.js` | Toolchain unit tests and `scripts/check-studio-progress.mjs`; then `scripts/check-build-domains.py` with a fresh private SDK/game and `scripts/check-project-workflow.py` for watch recovery. See [build identities](build-identities.md). |
| Export or host Android games | `crates/engine_android`, `crates/engine_desktop/src/native/mobile.rs`, shared native adapters, CLI `export/android.rs` and `toolchain/android.rs` | Native UI/storage and Android wrapper/export tests; Android-target Clippy; `scripts/check-mobile-player.py` and exact `scripts/check-mobile-replay.mjs`; see [mobile exports](mobile-exports.md) |
| Export or host iOS games | `crates/engine_ios`, shared `native/mobile.rs` and `mobile/ios.rs`, CLI `export/ios.rs` and `toolchain/ios.rs` | iOS wrapper/export tests, iOS-target Clippy and both platform cross-builds, real Simulator `scripts/check-ios-player.py` and exact mobile replay; shared-loop Android regression; [iOS contract](ios-exports.md) |
| Package or host desktop games | `crates/engine_cli/src/export.rs`, `crates/engine_cli/src/toolchain/desktop.rs`, `crates/engine_desktop/src`, `web/desktop-storage.js` | Desktop/CLI unit tests, host tests, `scripts/check-desktop-export.py` on each native OS; `scripts/check-desktop-performance.py --output NEW_DIRECTORY` for macOS timing |
| Change the native Rust player or its device adapters | `crates/engine_desktop/src/native/`, `native_input.rs`, `native_ui.rs`, `native_audio.rs`, shared `crates/engine_render/src` | Desktop tests with `--features native`, Clippy with `--features native,shell`, `scripts/check-native-player.py --output NEW_DIRECTORY` for real window/audio/save and exact Wasm replay; shared renderer changes also require browser checks. See [native contract and bounds](native-player.md). |
| Change or extend the deterministic big-number type | `crates/engine_numeric/src/`, `scripts/bignum-oracle.py`, `test-assets/bignum/vectors.json`; integration in `crates/engine_core/src/numeric.rs`, `crates/engine_features/src/ui_numeric.rs` (with `ui.rs`), `crates/engine_cli/src/scenario/numeric.rs` and `crates/engine_cli/src/discovery/` | `cargo test -p engine_numeric --locked`; `cargo test -p engine_core --locked --test numeric`; `cargo test -p engine_features --locked --test ui_numeric`; `cargo test -p engine_cli --locked --test numeric_scenarios`; `python3 scripts/bignum-oracle.py --check`; `node crates/engine_numeric/examples/verify_bignum.mjs` (native vs Wasm bit-exact, error ratios and bench targets; needs the `wasm32-unknown-unknown` target and an idle machine for the bench); `python3 scripts/bignum-oracle.py --stress 100000 --stress-dir DIR` then `verify_bignum.mjs --vectors DIR/stress-REGION.json --no-bench` for the `pow_f64` bound; `node crates/engine_features/examples/verify_features.mjs` for token text in Wasm. See [big numbers](big-numbers.md). |

### Perception

| Intent | Start here | Evidence to run |
| --- | --- | --- |
| Add sight/hearing or awareness conditions | `engine_features/src/perception/`, dimensional physics `perception.rs`, runtime factory composition | Feature `perception` tests, dimensional `perception3d`/`perception2d` examples, `scripts/check-perception.mjs`; see [perception](perception.md) |
| Bound sight work and inspect freshness | `crates/engine_features/src/perception/{budgeted,targets,runtime}.rs`, dimensional physics `queries.rs` | Feature `perception_budgeted` and dimensional `geometry_queries` tests; `node scripts/check-perception-budgeted.mjs NEW_DIRECTORY`; [budget contract and benchmark](perception-budgeted.md). |

### 2D content, effects and audio

| Intent | Start here | Evidence to run |
| --- | --- | --- |
| Author tilesets and levels | `crates/engine_model/src/tile_collision.rs`, `crates/engine_features/src/tiles.rs`, `crates/engine_features/src/tiles/{prepare,terrain}.rs`, `crates/engine_cli/src/tiles.rs`, `crates/engine_cli/src/tiles/{changes,schema}.rs` | Pure tile/terrain tests, CLI transport/apply/undo tests, `scripts/check-terrain-course.mjs NEW_OUTPUT_DIRECTORY`, `scripts/check-mechanics-course.mjs NEW_OUTPUT_DIRECTORY` for collision overrides, `scripts/check-content2d-studio.mjs`; see [tilesets](tilesets.md) |
| Animate weighted 2D meshes | `crates/engine_core/src/sprite_skin2d.rs`, existing rig animation, `crates/engine_cli/src/sprites.rs`, `engine_render/src/renderer_sprites*.rs`, `engine_runtime/src/presentation.rs` | `skeletal2d` feature tests, CLI `sprites`, renderer/Web tests, `scripts/check-skeletal2d.mjs` and `scripts/check-skeletal2d-browser.mjs`; see [skeletal2D](skeletal2d.md) |
| Animate atlas sprites | `crates/engine_features/src/sprite_animation{,_runtime,_validation,_preview}.rs`, core presentation modifiers | Sprite tests, `crates/engine_features/examples/verify_sprite_animation.mjs`, `scripts/check-sprites-browser.mjs`; see [sprite contract](sprites.md) |
| Animate terrain-resolved tile frames | `crates/engine_features/src/tile_animation/`, `crates/engine_features/src/behavior_animation/tiles.rs`, `crates/engine_cli/src/tiles/` | Features `tile_animation`, CLI `tiles`, runtime `scene_layers_effects`, exact `crates/engine_features/examples/verify_tile_animation.mjs`, and both GPU backends; see [animated tiles](animated-tiles.md) |
| Verify 2D gameplay examples | `examples/engine-lab/game/src/sprite_course.rs`, `examples/tactics-game/game/src/unit_animation.rs`, `scripts/author-content2d.py` | Game Rust tests, `node scripts/check-content2d-games.mjs --game lab --output NEW_DIRECTORY` (or `--game tactics`) |
| Change sprite/map Studio tools | `web/sprites-panel.js`, `web/tiles-panel.js`, `web/content2d-preview.js`, `crates/engine_cli/src/sprites.rs` | `scripts/check-content2d-panels.mjs`, real Studio checks on both backends |
| Warp motion or solve shared-body/surface poses | `engine_features/src/{motion_warp,full_body_ik,foot_plant,ik,pose_constraints}.rs`, `engine_physics/src/root_motion.rs` | Features `advanced_animation`, physics `motion_warp`, `node scripts/check-advanced-animation.mjs NEW_OUTPUT`; see [advanced animation](advanced-animation.md) |
| Change dedicated 2D physics | `crates/engine_physics2d/src/{types,character,character_motion,character_queries,platform,tiles,simulation,state,validation}.rs` | Crate tests, `crates/engine_physics2d/examples/verify_physics2d.mjs`, Engine Lab physics scenario; see [2D contracts](physics2d.md) |
| Route and follow in world XY | `crates/engine_features/src/navigation2d/`, `crates/engine_physics2d/src/navigation2d*.rs`, `behavior_navigation2d.rs`, `crates/engine_cli/src/navigation2d.rs` | Features/physics2d/CLI `navigation2d` tests, runtime `scene_layers_navigation2d`, exact kernel and physics2d helpers; `navigation_dynamic2d`/`navigation_crowd2d` tests and `scripts/check-navigation3.mjs`; see [expansion](navigation-expansion.md), [routing](navigation2d.md), [following](navigation2d-following.md) and [agent authoring](navigation2d-authoring.md) |
| Change 2D polygon/compound geometry or collision queries | `crates/engine_model/src/convex2d.rs`, `crates/engine_physics2d/src/{types,geometry,queries}.rs` | `crates/engine_physics2d/tests/geometry_queries.rs`, exact native/Wasm physics proof; preserve authored convex vertices, world-space witnesses and explicit overlap bounds; see [2D contracts](physics2d.md) |
| Add or control 2D jointed mechanisms | `crates/engine_physics2d/src/{joints,joints_backend}.rs` | `crates/engine_physics2d/tests/joints.rs`, exact native/Wasm physics proof and saved continuation; see [2D joints](joints2d.md) |
| Add ropes, joint breakage or rotating/fast character carriers | `engine_physics{,2d}/src/joints{,_backend}.rs`, `engine_physics2d/src/{platform,character_motion,character_queries}.rs`; diagnostic peak observation in both Rapier vendor crates | Joint/carrier tests, `scripts/check-mechanism-expansion.mjs NEW_OUTPUT_DIRECTORY`, matched native/Wasm builds. See [joints](physics-joints.md), [2D joints](joints2d.md), [platforms](platforms2d.md) and [vendor observation](../crates/vendor/README.md#joint-substep-load-observation-2d-and-3d). |
| Author/test one-way tile runs and moving platforms | `crates/engine_physics2d/src/{platform,tiles,character_motion,character_queries}.rs`, `examples/engine-lab/game/src/platform_course.rs` | Physics `platforms` and `tile_surfaces` tests, exact native/Wasm physics proof, `scripts/check-platform-course.mjs NEW_OUTPUT_DIRECTORY` and `scripts/check-mechanics-course.mjs NEW_OUTPUT_DIRECTORY`; see [platform contracts](platforms2d.md) |
| Change the playable 2D mechanisms course | `examples/engine-lab/game/src/mechanics_course.rs`, `scripts/prepare-mechanics-course.py`, `scripts/mechanics_assets.py` | Game Rust tests, Lab mechanisms scenario, `scripts/check-mechanics-course.mjs NEW_OUTPUT_DIRECTORY` and real browser controls; see [mechanisms course](mechanics2d.md) |
| Fade ribbons at opaque intersections | Features trail sources/projection; render `renderer_trails{,_gpu}.rs`, `trails.wgsl`, shared depth activation | Trail and particle-trail tests, native/Wasm conformance, real native/browser runtime fixture; [contract](soft-trails.md) |
| Attach trails to CPU particles | Features `particles_trails.rs`, particle runtime/validation, shared trail projection and renderer | `particle_trails` tests, complete particle native/Wasm verifier, existing native/browser rendering fixture; [contract](particle-trails.md) |
| Align/stretch particle quads | `crates/engine_model/src/particle_billboards.rs`, features `particles_presentation.rs`, render `renderer_particles.rs`, `renderer_gpu_particles.rs`, `gpu_particles.wgsl`, `renderer_gpu_bounds.rs` | Particle shape tests; CPU/GPU exact conformance; renderer native/wasm Clippy and actual native/browser fixture; [contract](particle-billboards.md) |
| Add particle effects or triggers | `crates/engine_features/src/particles{,_runtime,_validation,_presentation,_preview}.rs`, game-owned `effects.rs` | Particle tests, `crates/engine_features/examples/verify_particles.mjs`, `scripts/check-game-effects.mjs`; see [particles](particles.md) |
| Shape or schedule particle births | `crates/engine_model/src/particle_shapes.rs`, `crates/engine_features/src/particles{,_sampling,_runtime,_validation}.rs`, shared `crates/engine_cli/src/effects.rs` | Features `particles_shapes`, CLI `effects`, runtime `scene_layers_effects`, exact particle verifier; see [shapes and timed bursts](vfx-expansion.md) |
| Preview or edit an effect | `crates/engine_cli/src/effects.rs`, `web/effects-panel.js` | CLI transport/stale-guard tests, `scripts/check-effects-panel.mjs`, real Studio check |
| Author or simulate trails/ribbons | `crates/engine_features/src/trails*.rs`, `crates/engine_cli/src/trails.rs`, behavior builtin controls | Trail runtime/preview tests, CLI `trails`, runtime `trails_schedule` and `scene_layers_trails`, exact trail verifier; see [trails](trails.md) and [guarded authoring](trails-authoring.md) |
| Render joined trail geometry | `crates/engine_render/src/renderer_trails*.rs`, `trails.wgsl`, `crates/engine_web/src/renderer.rs` | Geometry/shader tests, native/Wasm Clippy, `scripts/check-trails-browser.mjs` on both backends |
| Expand particle interactions or decals | `engine_features/src/particles_dynamics.rs`, physics `particles.rs` adapters, `engine_model/src/decals.rs`, render `renderer_{particles,decals,soft_particles}.rs` | [Expanded effects](effects-expansion.md): native/Wasm collision fixtures, renderer shader checks and actual browser counterfactuals |
| Shade CPU quads and trails | `engine_model/src/render_extension_validation.rs`, shared CLI `material.rs`, render `renderer_effect_programs.rs` and particle/trail batches | Feature preview/ownership tests, CLI material/export tests, Metal/WebGPU/WebGL shared rendering fixture; [effect materials](effect-materials.md) |
| Render particle quads | `crates/engine_render/src/renderer_particles.rs`, sprite pipeline and shared transparent ordering | Shader/geometry tests, Wasm Clippy, `scripts/check-particles-browser.mjs` on both backends |
| Add sound cues, mixing or adaptive music | `crates/engine_features/src/audio_mixer{,_runtime,_presentation,_validation,_preview}.rs`, `audio_environment.rs`, `audio_rooms.rs`, `audio_physics.rs`, dimensional physics `audio.rs` | Audio mixer Rust tests, `scripts/check-audio-expansion.mjs`, `crates/engine_features/examples/verify_audio_mixer.mjs`, `scripts/check-audio-games.mjs`; see [audio](audio.md) |
| Author or audition a mixer | `crates/engine_cli/src/audio.rs`, `web/audio-panel.js` | CLI audio tests, `scripts/check-audio-panel.mjs`, real Studio workflow |
| Change browser audio devices | `web/game-host-audio.js`, `crates/engine_web/src/game_host.rs` | `scripts/check-audio-host.mjs`, `scripts/check-audio-effects-host.mjs`, `scripts/check-audio-expansion-browser.mjs`, typed device projection and standalone save/lifecycle checks |

### 3D movement, characters and animation

| Intent | Start here | Evidence to run |
| --- | --- | --- |
| Change physics | `crates/engine_physics/src/lib.rs` | Physics tests, `scripts/check-physics-conformance.mjs`, workshop playthrough |
| Add ragdolls or suspension vehicles | `engine_physics/src/{ragdoll*,character_frame,character_push,vehicle,vehicle_drive}.rs`, `engine_cli/src/character_ragdoll.rs`, runtime factory composition | Physical-character/joint tests, guarded project-service test, `scripts/check-physical-characters.mjs`, `scripts/check-vehicle-expansion.mjs`, `scripts/check-character-expansion.mjs`, public ragdoll fitting tests; see [physical characters](physical-characters.md) |
| Add or control jointed mechanisms | `crates/engine_physics/src/{joints,joints_backend}.rs` | `crates/engine_physics/tests/joints.rs`, `examples/physics-joints.scenario.json`, full native/Wasm physics conformance; see [joint contracts](physics-joints.md) |
| Change 3D hulls, compounds, filtered queries or collider cooking | `crates/engine_physics/src/{convex,queries,collision_prepare}.rs`, `crates/engine_cli/src/collider.rs` | `engine_physics` geometry/query tests, CLI collider tests, `node crates/engine_physics/examples/verify_geometry_queries.mjs`; see [3D geometry](physics3d-geometry.md) |
| Change capsule locomotion or static mesh collision | `crates/engine_physics/src/{character,geometry}.rs` | `crates/engine_physics/tests/character.rs`, Signal Run traversal/checkpoint comparison |
| Change animation blend graphs | `crates/engine_features/src/animation_blend{,_eval,_space}.rs` | `crates/engine_features/tests/{animation_blend,blend_2d}.rs`, `crates/engine_features/examples/verify_animation_blend.mjs`, Engine Lab animation/locomotion scenarios; see [blend contracts](animation-blending.md) |
| Compose graph states, synchronized clocks and animation events | `crates/engine_features/src/animation_controller{,_clock,_runtime,_fade}.rs` | Controller tests and `crates/engine_features/examples/verify_controller_conformance.mjs`, physical controller fixture, Signal Run `scripts/check-signal-animation.mjs` and `scripts/check-animation-controller-browser.mjs` |
| Add foot locks, orientation constraints or blended event sources | `crates/engine_features/src/{foot_plant,pose_constraints,ik,animation_controller_clock}.rs` | `animation_modifiers` and `animation_controller` tests, exact `crates/engine_features/examples/verify_animation_expansion.mjs`; preserve pre-modifier base poses and sampled target state; see [contracts](animation-modifiers.md) |
| Import and animate morph targets | `crates/engine_assets/src/{morph,morph_animation,geometry}.rs`, `crates/engine_features/src/morph_animation.rs`, `crates/engine_cli/src/character.rs` | Asset morph tests, feature `morph_animation` tests, CLI `characters` preparation tests and exact animation expansion proof; renderer proof additionally verifies deformation before skinning; see [contracts](animation-modifiers.md) |
| Extract or consume root motion | `crates/engine_features/src/root_motion.rs`, `examples/engine-lab/game/src/lib.rs` | Translation/yaw root-motion tests, `crates/engine_features/examples/verify_root_motion.mjs`, Engine Lab complete replay and browser controls; see [root-motion contract](root-motion.md) |
| Resolve animation travel against collisions | `crates/engine_physics/src/{character_motion,root_motion}.rs` | Physical request/bridge tests, `crates/engine_physics/examples/verify_character_motion.mjs` and `crates/engine_physics/examples/verify_root_motion_character.mjs`, Engine Lab collision scenarios and browser course; see [character root motion](character-root-motion.md) |
| Retarget imported clips | `crates/engine_assets/src/retarget.rs`, `crates/engine_cli/src/character_retarget.rs` | Pure mapping/math tests, character operation transport tests and exact native/Wasm comparison; see [retargeting](retargeting.md) |
| Modify a two-bone pose | `crates/engine_features/src/ik.rs`, rig/blend samplers | IK boundary/control/checkpoint tests, native/Wasm comparison and Engine Lab character browser scene; see [IK](ik.md) |
| Change joint rigs or follow cameras | `crates/engine_features/src/{rig,camera}.rs`; [camera contract](cameras.md) | `crates/engine_features/tests/rig_camera.rs`, `crates/engine_features/examples/verify_rig_camera.mjs`, `scripts/check-follow-camera-browser.mjs --output NEW_DIRECTORY` for both projections/backends |
| Compose runtime camera ownership, blends and impulses | `crates/engine_features/src/camera_composition.rs`, `crates/engine_runtime/src/presentation.rs`, optional physics camera bridge | Features `camera_composition` and `rig_camera` tests, runtime interpolation tests, physics `camera` tests; `node crates/engine_features/examples/verify_camera_composition.mjs NEW_DIRECTORY` and `scripts/check-follow-camera-browser.mjs --output NEW_DIRECTORY`; [contract](camera-composition.md). |
| Resolve final composed camera obstruction | `crates/engine_features/src/camera_composition_obstruction.rs`, `crates/engine_physics/src/camera_composition.rs`, runtime presentation | Physics obstruction tests, native/Wasm obstruction fixture and real browser camera check; [final obstruction](camera-obstruction.md). |
| Import or author weighted characters | `crates/engine_assets/src`, `crates/engine_cli/src/character.rs`, `crates/engine_core/src/skin.rs` | `crates/engine_assets/tests`, `crates/engine_cli/tests/characters.rs`, `crates/engine_assets/examples/verify_characters.mjs` and both GPU backends; see [characters](characters.md) |
| Change animation decisions or camera obstruction | `crates/engine_features/src/animation_machine.rs`, `crates/engine_physics/src/{camera,queries}.rs` | `crates/engine_features/tests/animation_machine.rs`, `crates/engine_physics/tests/camera.rs`, Signal Run exact replay |
| Follow moving entities | `crates/engine_physics/src/navigation_targets.rs`, `navigation_target_runtime.rs`, `navigation_target_validation.rs` and the target marker in `navigation_runtime.rs` | Physics `navigation_targets` and `navigation_route_passages`; `scripts/check-navigation-targets.mjs NEW_DIRECTORY`; [lifetime, stopping and budget contract](navigation-targets.md) |
| Coordinate narrow 3D passages | `crates/engine_physics/src/navigation_passages.rs`, `navigation_passage_controls.rs`, `navigation_passage_runtime.rs`, `navigation_passage_routes.rs`, `navigation_passage_route_runtime.rs` and the sampled gates in `navigation_runtime.rs` | Physics `navigation_passages` integration tests and library `navigation::passages`; `scripts/check-navigation-passages.mjs NEW_DIRECTORY`; [contract and fixture](navigation-passages.md); automatic route bindings: `navigation_route_passages` tests, `scripts/check-navigation-route-passages.mjs NEW_DIRECTORY`, [route contract](navigation-route-passages.md) |
| Change 3D navigation/traversal/crowds | `crates/engine_features/src/{navigation,navigation_query,navigation_links,navigation_mesh_prepare}.rs`; `crates/engine_physics/src/{navigation,navigation_runtime,navigation_obstacles,navigation_avoidance}.rs`; `crates/engine_cli/src/navigation.rs` | Advanced mesh/physics/CLI navigation tests; crowd scoring: physics library `navigation::avoidance` and `scripts/check-navigation-congestion.mjs NEW_DIRECTORY`, [measurements](navigation-crowds.md); indexed searches: feature `navigation::query::search_tests`, `navigation` tests and `scripts/check-navigation-scaling.mjs NEW_DIRECTORY`; `crates/engine_physics/examples/verify_navigation_advanced.mjs`, `crates/engine_features/examples/verify_navigation.mjs`, `crates/engine_physics/examples/verify_navigation_character.mjs`, `scripts/check-signal-navigation.mjs`, `scripts/check-navigation-browser.mjs`; carving/carrier expansion: features `navigation_carve`, physics `navigation_advanced`, `platform.rs` and `navigation_carriers.rs`, `scripts/check-navigation-expansion.mjs` |
| Route platformer jumps/drops/carriers | `crates/engine_physics2d/src/platformer_navigation/`, `simulation.rs`, `crates/engine_cli/src/navigation2d.rs` | Physics2d `platformer_navigation`/`platforms`, CLI `navigation2d`, `scripts/check-platformer-navigation.mjs`, physics2d `platformer_prepare` and CLI guarded preparation; `scripts/check-navigation-expansion.mjs`, `navigation3` tests and `scripts/check-navigation3.mjs`; `engine_physics` `platform_rotation` and `scripts/check-rotating-carrier.mjs` cover3D yaw; see [navigation expansion](navigation-expansion.md) and [platformer routes](platformer-navigation2d.md) |
| Change grid navigation or sight | `crates/engine_features/src/grid.rs` | `crates/engine_features/tests/grid.rs`, tactics movement/combat and full campaign |
| Change runtime entity lifetime or reference cleanup | `crates/engine_core/src/entity_lifecycle.rs`, `crates/engine_core/src/deferred_commands.rs`, `crates/engine_model/src/entity_references.rs`, physics body/joint reconciliation | Core/model/physics lifecycle tests, runtime `entity_lifecycle` test and `node scripts/check-entity-lifecycle.mjs NEW_DIRECTORY` (add `--deferred` for the owned queue); see [lifecycle contract](entity-lifecycle.md) |
| Change prefab expansion/rebase | `crates/engine_features/src/prefab.rs` | `crates/engine_features/tests/prefabs.rs`; persistence tests if source writes change |
| Resolve nested prefabs, variants and parameters | `crates/engine_features/src/prefab/composition/` | Features `prefab_composition` tests and `node crates/engine_features/examples/verify_prefab_composition.mjs`; real browser `scripts/fixtures/prefab-capabilities.html` on both backends |

### Browser, rendering and measurement

Unlit 3D shading and tone selection belong to model/core material contracts,
`renderer_material.rs`, `arena.wgsl`, and `renderer_tone.rs`/`tone.wgsl`. See
[their semantics and checks](unlit-materials.md). Keep default serialized values,
material batch separation and portable derivative ordering intact.

Primary world resolution belongs to model `render_resolution.rs`, renderer
`renderer_{post,compose,camera_snap}.rs` and shared renderer viewport queries. Run model
`render_pipeline`, native renderer `resolution`, and
`scripts/check-render-resolution.mjs`; compensated scrolling additionally uses native `camera_compensation` and `scripts/check-camera-compensation.mjs`; see [contract](render-resolution.md).

| Intent | Start here | Evidence to run |
| --- | --- | --- |
| Render explicit populations or analytic mesh bursts | `crates/engine_model/src/instances.rs`, `engine_core/src/instances.rs`, `engine_render/src/renderer_{instance_sets,bursts}.rs`, `engine_cli/src/instance_assets.rs` | Model `instances`, CLI `instance_assets`, core `render_extensions`, native renderer `--features native --test instances`, scalar `scripts/check-instance-vectors.mjs --output NEW_DIRECTORY`, and `scripts/check-instances-browser.mjs --output NEW_DIRECTORY` on both backends; see [instance rendering](instance-rendering.md). |
| Change responsive UI or virtual controls | `crates/engine_features/src/{ui_layout,ui_control,ui_source,ui_progress,ui_world_anchor}.rs`, `web/game-host-ui.js` | Layout/control and `ui_world_view` Rust tests, `scripts/check-ui-conformance.mjs`, `scripts/check-game-host-ui.mjs`, real browser touch/focus/scroll checks; see [UI contracts](ui.md) |
| Change intrinsic sizing, grid/wrapping layout or rich text | `crates/engine_features/src/{ui_text,ui_layout}.rs`, `crates/engine_features/assets/fonts`, `web/game-host-ui.js`, `web/player-runtime.js` | `ui_text` and `ui_layout` tests (including bounded nested intrinsic measurement), `scripts/check-ui-intrinsic.mjs` and `scripts/check-ui-intrinsic-browser.mjs`, `crates/engine_features/examples/verify_ui_text.mjs`, `scripts/check-ui-text-host.mjs`, isolated `/ui-text-capabilities.html` font painting check; see [UI contracts](ui.md) |
| Change UI camera images and masks | `crates/engine_features/src/ui_{viewport,mask}.rs`, `crates/engine_render/src/renderer_ui_views.rs`, browser/native UI adapters | `ui_layout` and native UI tests; controller native/Wasm conformance; `runtime_rendering` + `scripts/check-runtime-rendering.mjs`; see [viewports](render-textures.md) and [masks](ui-visuals.md) |
| Change focus scopes and modal routing | `crates/engine_features/src/ui_focus.rs`, `ui_widgets.rs`, `ui_control.rs`, browser/native UI and input adapters | `ui_focus`/widget/control Rust tests, host tests, `scripts/check-ui-focus.mjs`, `scripts/check-ui-focus-browser.mjs`, native player and affected mobile regressions; see [focus contract](ui-focus.md) |
| Add shared UI drag/drop | `crates/engine_features/src/{ui_drag,ui_drag_feedback}.rs`, `web/game-host-ui.js`, native `native_ui_drag.rs` | Feature `ui_drag` tests; `scripts/check-ui-drag.mjs NEW_DIRECTORY`, `scripts/check-ui-drag-browser.mjs --proof FIRST_DIRECTORY --output NEW_DIRECTORY`; native/mobile input regressions; [contract](ui-drag.md) |
| Add virtualized lists/grids | `engine_features/src/ui_collection.rs`, `ui_collection_touch.rs`, `ui_collection_presentation.rs`, `ui_widgets.rs`, `ui_layout.rs`, `ui_drag.rs`/`ui_drop.rs` for item capture and destination admission, shared Wasm bridge and browser/native widget adapters | `ui_collection`/`ui_collection_presentation`/`ui_collection_touch`/`ui_widgets`/`ui_layout` tests; native UI tests; `scripts/check-ui-collections.mjs` and `scripts/check-ui-collections-browser.mjs`; [contract](ui-collections.md) |
| Add anchored popups or tooltips | `crates/engine_features/src/ui_popup.rs` (validation, observation admission, activation), `ui_layout.rs` (geometry), Wasm bridge, browser/native UI adapters | Feature `ui_popup` tests; inventory native/Wasm oracle; `scripts/check-ui-popup-browser.mjs`; host/native UI tests and affected device regressions; [contract](ui-popups.md) |
| Inspect UI through agent tools | `crates/engine_cli/src/ui.rs`, `scripts/verify-ui.mjs`, `WasmSimulation::ui_layout` | Project/CLI/HTTP/MCP single/batch parity and stale-guard tests in `project_service.rs`; `scripts/check-ui-layout-batch.py` for exact results and timing; native/Wasm UI conformance for solver changes |
| Author widgets and locale dictionaries | `crates/engine_features/src/{ui_widgets,ui_locale}.rs`, `web/game-host-widgets.js`, core `InputState` | Feature `ui_widgets` and CLI `ui_widgets` tests; `node crates/engine_features/examples/verify_ui_widgets.mjs`, host checks and real browser controls; see [controls/localization](ui-controls.md) |
| Change 2D rendering/cameras | `crates/engine_model/src/presentation2d.rs`, `crates/engine_core/src/presentation2d.rs`, `crates/engine_render/src/renderer_sprites*.rs` | Presentation/shader tests, tactics native/Wasm comparison and both GPU backends; `scripts/check-sprite-culling-browser.mjs` checks camera work counters, immutable state and optional exact baseline pixels |
| Light 2D sprites and tilemaps | `crates/engine_model/src/lighting2d.rs`, `crates/engine_core/src/lighting2d.rs`, `crates/engine_render/src/renderer_lighting2d.rs` | Model/renderer lighting tests, `node scripts/check-lighting-expansion.mjs test-results/NEW-PROOF`, `node scripts/check-lighting-expansion-browser.mjs --output test-results/NEW-BROWSER-PROOF`, Wasm Clippy and real `/lighting2d-capabilities.html` on both backends; see [2D lighting](lighting2d.md) |
| Change material silhouettes | `crates/engine_model/src/material.rs`, `crates/engine_render/src/renderer_outline.rs`, outline shader and target admission | Model outlines/core material tests, native renderer `--test outlines`, `scripts/check-outlines-browser.mjs`, shader/native/Wasm checks and procedural-geometry saved continuation; [contract](material-outlines.md) |
| Change toon ramps, palette rows, part rows, glint or dither | `engine_model/src/material.rs`, `engine_assets/src/texture_inspect.rs` and `lib.rs` (`Material.name`), `engine_render/src/renderer_toon.rs` and `toon.wgsl` | Model toon/CLI material tests, native `--test toon`, `renderer_toon.rs` unit tests, the `toon/` pixel-presentation cases, `scripts/check-toon-browser.mjs` and procedural geometry native/Wasm continuation; [contract](toon-materials.md) |
| Change PBR maps, alpha or local lights | `crates/engine_model/src/material.rs`, `crates/engine_assets/src/geometry.rs`, `crates/engine_render/src/renderer_{material,material_gpu,lighting}.rs` | Material/asset tests, shader tests, Wasm Clippy, both GPU backends; see [material contracts](materials-lighting.md) |
| Change local shadows, material UV/AO, distance LOD or morph rendering | `crates/engine_model/src/{material,render_detail}.rs`, `crates/engine_render/src/renderer_{local_shadows,material,morph}.rs` | Model/renderer tests, shader translation, Wasm Clippy, isolated `serve-render-capabilities.py` fixture on both backends; see [contracts](render-capabilities.md) |
| Change authored surface programs, HDR or secondary views | `crates/engine_model/src/render_pipeline.rs`, `crates/engine_assets/src/material_program/`, `crates/engine_cli/src/material.rs`, `crates/engine_render/src/renderer_{program_shader,program_gpu,post}.rs`, `crates/engine_web/src/renderer.rs` | Shared compiler/model/core/CLI tests, renderer WGSL/GLSL tests, Wasm Clippy, host admission and both GPU backends; see [renderer extensibility](renderer-extensibility.md) |
| Add explicit runtime debug lines/circles | `engine_model/src/debug_draw.rs`, core `DebugDraw` binding/presentation, `engine_render/src/renderer_debug.rs` | Model `debug_draw`, core `render_extensions`, renderer geometry tests and both real GPU backends; see [debug drawing](debug-draw.md) |
| Capture native frames without a window/surface | `engine_render/src/renderer_capture.rs`, native `offscreen.rs` and shared UI/resource adapters | Native/shell Clippy, readback row tests and real `scripts/check-native-player.py` offscreen PNG/hash/tick/native-Wasm checks; see [offscreen capture](native-offscreen.md) |
| Change GPU assets, staged uploads or rendering | `crates/engine_render/src/renderer*.rs` (incremental transfers: `renderer_upload.rs`), `crates/engine_render/src/arena.wgsl` | `cargo test -p engine_render --features native --lib --locked`, Wasm Clippy, both browser backends; `check-resource-loading-browser.mjs` covers transfer budgets/cancellation/pixels |
| Change standalone packaging or lifecycle | `web/player*.js`, `crates/engine_cli/src/project.rs` export allowlist | `scripts/check-player.mjs`, player measurements, capture negative controls |
| Change browser devices/persistence | `web/game-host.js`, `web/game-host-audio.js` | `scripts/check-game-host.mjs`, audio host/output checks, plus real browser behavior |
| Change Studio authoring/recovery | `web/app.js` | `scripts/check-editor-recovery.mjs` and browser edit/retry/undo |
| Change interpolation or device timing | `crates/engine_runtime/src/presentation.rs`, `engine_core/src/{lib,entity_lifecycle}.rs`, `engine_web/src/{presentation,profile}.rs`, `engine_desktop/src/native/window.rs`, `web/player-runtime.js` | Runtime presentation and core lifecycle tests, full native/Wasm lifecycle proof, host clock tests, `scripts/check-browser-profiler.mjs`, both GPU backends and native fractional captures |
| Change agent profiling | `crates/engine_cli/src/{profile,scenario}.rs`, `crates/engine_core/src/profiling.rs` | CLI profiling tests, core profiling tests, `scripts/check-profile-conformance.mjs`; see [profiling API](performance-api.md) |
| Measure discovery CPU costs | `crates/engine_cli/examples/discovery_bench.rs` | Retain before/after release executables; compare complete saved responses before timings. This probe excludes selected-build freshness and transport overhead; see [performance evidence](performance.md). |
| Change performance evidence summaries | `scripts/performance-campaign-summary.py`, `scripts/performance-campaign-acceptance.mjs` | `python3 scripts/check-performance-campaign-summary.py`, `node scripts/check-performance-campaign-acceptance.mjs`; preserve raw reports and recorded gate scope |
| Change campaign pacing measurement | `scripts/performance-campaign-{probe,raf,metrics}.mjs` | `scripts/check-performance-campaign.mjs`; pair completed ticks with post-player callback timestamps, preserve active/inclusive observations and negative controls |
| Measure UI/device observation costs | `scripts/performance-ui{,-probe}.mjs`, `crates/engine_web/src/game_host.rs` | Retained before/after exports with identical harness; complete query/state/DOM comparison. Use `scripts/check-export-replay.mjs` for exhaustive campaign state parity and the campaign harness for frame budgets. |

## Shared verification commands

For a workspace-wide Rust review, run `cargo fmt --all -- --check`,
`cargo test --workspace --locked`, and
`cargo clippy --workspace --all-targets --locked -- -D warnings`.
Browser changes also use `npm run format:check` and `npm run test:host` after
`npm ci`. These checks do not replace a relevant runtime or browser proof.

| Scope | Commands and prerequisites |
| --- | --- |
| Bundled native/Wasm runtime | Fresh `cargo build -p engine_cli --locked` and `./scripts/build-web.sh`, then `node scripts/check-conformance.mjs`, `node scripts/check-physics-conformance.mjs`, `node scripts/check-ui-conformance.mjs` or `node scripts/check-character-assets.mjs`, according to the changed contract |
| Public authoring workflow | `python3 scripts/check-agent-workflow.py`; requires the fresh bundled native/Wasm build |
| Debugger worker faults | `cargo build -p engine_cli --example debug_faults --locked`, then `python3 scripts/check-debug-workflow.py` and `python3 scripts/check-debug-world-workflow.py` |
| Engine Lab content | Current Engine Lab build, then `node scripts/check-engine-lab.mjs`; targeted terrain/platform/mechanisms helpers are listed above |
| Browser hosts and recovery | `node scripts/check-game-host.mjs`, `node scripts/check-game-host-view.mjs`, `node scripts/check-world-host.mjs`, `node scripts/check-editor-recovery.mjs`, `node scripts/check-character-authoring.mjs` or `node scripts/check-player.mjs`, according to the changed surface |
| Renderer target | `cargo clippy -p engine_web --target wasm32-unknown-unknown --features webgl --locked -- -D warnings`, shader tests and real browser checks on affected GPU backends |

## Discover and build deliberately

The CLI command shapes live in [lib.rs](../crates/engine_cli/src/lib.rs); [MCP definitions](../crates/engine_cli/src/mcp.rs) publish request schemas. `engine schema` has no `--project`: run it from the directory containing the desired `engine.toml`. `engine inspect --source-only --project ROOT SCENE` observes authored content without startup; without `--project`, file-oriented dispatch finds the nearest manifest above the resolved scene. `engine project --project ROOT` uses an explicit root. See [quickstart discovery](agent-quickstart.md#find-the-right-application).

`engine_character` / `Project::character` inspects source skeletons/clips, prepares an entity fragment or explicitly retargets source motion onto a target asset without a scene write. Persist the merged fragment with the destination's original guards through `engine_apply`; [the character guide](characters.md) gives the request sequence.

Toolchain responsibilities:

- [toolchain.rs](../crates/engine_cli/src/toolchain.rs): manifest discovery, source identities, profile selection, publication, project dispatch and watcher orchestration.
- [toolchain/identity.rs](../crates/engine_cli/src/toolchain/identity.rs): versioned input inventory, dependency boundaries, compatibility identities and structured invalidation plans.
- [toolchain/publication.rs](../crates/engine_cli/src/toolchain/publication.rs): complete browser-package integrity, verified bindgen reuse and the executing Studio script's publication stamp.
- [toolchain/cargo.rs](../crates/engine_cli/src/toolchain/cargo.rs): Cargo invocation, compiler diagnostics and actual emitted artifact paths.
- [toolchain/progress.rs](../crates/engine_cli/src/toolchain/progress.rs): stderr phase heartbeats, elapsed time and build decisions; observations never participate in identities.
- [toolchain/packaging.rs](../crates/engine_cli/src/toolchain/packaging.rs): scoped bindgen/native overlap; joins workers on failures before staging cleanup or publication.
- [toolchain/output.rs](../crates/engine_cli/src/toolchain/output.rs): bounded output tails, truncation/UTF-8 accounting and read-error evidence.
- [toolchain/service_process.rs](../crates/engine_cli/src/toolchain/service_process.rs): owned service child lifecycle, live stderr and bounded protocol/error capture.

`toolchain::status` (`engine build-status`, `engine_build_status`) recomputes freshness without compiling, publishing, selecting or writing status. `ensure_current_build` may compile and select; `current_build` is its compatibility alias. Manifest-backed project/schema/inspect operations can reach this effectful path. Export ensures a current **release** bundle through `production_build`, while preserving the selected preview. Read `stale` and `current_source_hash` for each retained profile rather than treating a saved build ID as current.

`identities` describes the published simulation, authoring, presentation, editor,
native and Wasm inputs; `current_identities`, `stale_domains`, `rebuild_plan` and
bounded `invalidation` explain the present source. `artifact_actions` records
actual compile/reuse/package decisions. A new bundle can retain simulation and
checkpoint compatibility. Read [build identities](build-identities.md) before
using `source_hash` or `build_id` as a save-compatibility comparison.

`engine query --project ROOT --request REQUEST.json` / `engine_query` /
`POST /api/query` observes authored entities and declared asset consumers without a build
or startup. Manifest projects must already have a current selected application.
All transports share `Project::query`; each page rescans the complete bounded
inventory. Use its original observation and the complete `guards` read set for
query-derived publication. See [project queries](project-query.md).

`engine change --project ROOT --request REQUEST.json` / `engine_change` /
`POST /api/change` pins proposed scene writes and fixed scenarios before running
baseline/candidate experiments. All transports share `Project::change`; publish
uses the original observation and read guards through the transaction journal.
See [executable change plans](changes.md) for evidence and publication scope.
`change.suite` discovers the exact manifest-declared regression inputs without
building or starting a runtime. `crates/engine_cli/src/changes/suite.rs` owns source pinning and
publication checks; declared scenario bytes are guarded independently of compiled
build freshness.

## State and identity contracts

- **Document revision** hashes exact persisted bytes and guards scene writes. **Scene revision** hashes semantic scene content; runtime `scene_revision` identifies its initial source scene. Neither is a compiled build identity.
- **Validation catalog** fingerprints registered authoring descriptors and selected native authoring provenance, guarding validation assumptions independently of saves. **Runtime catalog** describes components, resources, actions and schedule, including simulation `application_identity`; checkpoint `catalog_hash` fingerprints that complete catalog. Authoring provenance is excluded from that runtime fingerprint. Preview disables systems, so compare catalogs from equivalent lifecycle modes.
- **Asset declarations** identify typed authored component fields, including bounded array/map expansions. Their normalized selectors, kinds and resolver limits enter catalog identity. The shared resolver produces concrete escaped pointers; declaration does not grant reimport ownership or discover resource defaults/runtime asset choices.
- **Project observation** pins the canonical root, complete authored inventory and validation/runtime catalogs. The inventory includes nonmatching scenes, prefab sources and tracked recipes; a newly discovered document also invalidates it. Query cursors bind this observation and selection. `query_observation` on a later prepare/transaction preserves the original decision basis; `guards` validates it and returns all consumed read guards.
- **Source hash** fingerprints the complete declared project/SDK input inventory and build environment. **Simulation identity** fingerprints the conservative runtime dependency subset plus compiler/profile/configuration inputs; generated applications use it as `application_identity`. **Authoring identity** additionally includes native authoring inputs. **Build ID** identifies the immutable publication from source identity and emitted native/Wasm/browser payloads; it is neither a simulation identity nor a checkpoint-compatibility guarantee. See [build identities](build-identities.md).
- **Progress game ID/schema version** identify durable game data independently of executable identity. Migration receipts bind source checksum, destination catalog/application, migrated data and validated resource seeds. Candidate construction rechecks the original preparation hash. Slot revisions hash exact saved JSON; observe before compare-and-swap, and never silently refresh a conflicting guard. See [progress saves](progress-saves.md).
- **State hash** identifies complete observed simulation state for replay comparison. It does not replace a document guard, checkpoint or save envelope.
- **Debug session** pins one scene or complete world plus its build. In campaign mode, `identity.tick` is the session tick; active scene, local tick and transition sequence describe its position. Its controller token grants mutations; generation/tick guards reject stale controls. Durable admission receipts make uncertain worker attempts recover as faulted, without executing them again. Ordinary queries are projections; full evidence is an explicit artifact.
- **Authored scene** and **running scene** are distinct. Play creates a new runtime; stopping must not copy gameplay mutations into authored data.
- **Entity UUID** identifies an object. Labels are editable display text. Prefab local IDs differ from expanded instance IDs; remap only declared references.
- **Request ID** belongs to one normalized mutation request. A retry reuses it; an intentional new edit gets a new ID. **Transaction ID** identifies the resulting durable edit and its undo target. Single-scene and project-group journals are separate; use the operation that created the receipt for status and undo.
- **Prefab source update** and **scene instance rebase** are separate transactions. Nested/base references pin semantic source revisions; source history and flattened baselines have distinct namespaces. Prepared writes retain exact original file guards, including archived dependency absence. Instantiation/rebase use explicit current root pins under the content lock and record the exact chosen expansion for retry; they never implicitly upgrade a child pin. See [composition](prefab-composition.md).
- **Authored feature data** describes intent; runtime state stores playback/UI results. Newly spawned feature data may have implicit default runtime state until its next scheduled update. Existing playback is never reset merely because a frame is observed.
- **Host clocks** render and play sound. **Simulation ticks** decide game state. Browser audio completion and frame rate must not become hidden gameplay inputs.
- **Profiling clocks** are optional observations of the ordinary schedule. Timings, interpolation history and presentation discontinuity epochs never enter authoritative snapshots or checkpoints. Committed spawn, despawn, component removal and parent changes invalidate affected pose/ancestor chains even if final UUIDs and parents match a prior frame; unrelated poses continue interpolating. Explicit teleport/load resets remain global. Browser counters declare their lifetime; a newly admitted save candidate has a new runtime owner and observation history. Native transition event series count actual attempts separately from per-step observations.
- **World revision** binds every declared scene and graph edge. **Session tick** spans scene-local ticks; **transition sequence** is replayed game history. Control **epochs** and browser owner generations invalidate async work and never roll back when a save is loaded.

For browser evidence, `engineStudio.state()` / `WasmSimulation.state_json()` returns all registered components/resources, presentation, events, fault and state hash. `snapshot()` / `snapshot_json()` returns the compatibility render/HUD view and omits custom gameplay state. `scene()` returns authored data. `hostState()` contains a full live scene plus presentation/events, but no resources or state hash. The internal typed [game-host projection](../crates/engine_web/src/game_host.rs) includes only device components (input/UI/audio) plus presentation/events; never use it as a complete scene, assertion source or save. The [quickstart observation table](agent-quickstart.md#browser-observations) lists the browser entrypoints.

`Engine::restored_candidate`, `Simulation::saved_candidate` and `WorldSession::saved_candidate` validate independent live state without running startup. Sessions share immutable authored world data only. Browser hosts admit assets and a first draw before replacing their current owner. In-place load retains the owner and advances its control epoch; independent candidates cannot borrow another owner's prepared transitions.

Typed validation reuse is confined to one immutable scene validation. Every semantic validator still executes; no result is retained across ticks. Raw callbacks and ordinary typed registrations retain their existing behavior unless they explicitly opt into the context.

## Readable changes

Keep game-specific rules in game crates. Prefer a named type/function with a small responsibility over a repeated JSON shape, a long callback or another transport-specific implementation. Add Rust doc comments for public contracts and explain surprising ordering/recovery decisions near the code. Comments should describe the current invariant, not the history of a debugging session.

Feature-authoring operations dispatch to the selected application before calling
`Project::observe_authoring_scene`. The returned observation owns source data and
original guards, not locks. Each operation still owns required-guard policy,
candidate validation and its isolated preview; the shared helper never publishes
or retries an edit.

Audio follows the same source/state/projection split as particles and sprites:
`audio_mixer.rs` defines the public contracts, `_runtime` owns commands and fixed-tick
updates, `_presentation` resolves read-only device intent, `_validation` checks
source/state pairs, and `_preview` runs isolated experiments. The browser's
`AudioDevice` owns node lifetimes and device limits; it does not advance those Rust
clocks. Keep tick-phase order and floating-point multiplication order explicit
when refactoring these modules. Navigation targets similarly separate public
controls/settings (`navigation_targets.rs`), tick decisions (`navigation_target_runtime.rs`)
and saved-state validation (`navigation_target_validation.rs`). Keep resource/type
names, serialized fields, scheduling edges and diagnostic text stable during a
readability-only change; compare complete replay outputs against retained evidence.
Identify necessary metadata corrections separately: changing a registered descriptor
can change catalog identity even when execution is unchanged.

Use `cargo fmt` for Rust and pinned Prettier for browser code. `npm ci` installs only development formatting tools; the engine and exported game do not depend on Node at runtime. `npm run format:check` checks formatting. `npm run test:host` runs host, editor, debugger and authoring harnesses; `npm run test:player` covers standalone lifecycle.

Do not merge project `.engine/target` directories with the SDK target. The browser bridge emits an unhashed `rlib` alongside its `cdylib`; sharing those artifacts across workspaces caused a verified duplicate-registry bug. Downloads can be shared; compiled outputs are isolated per project. `engine dev` uses incremental development builds; `engine build --profile release` and export use production builds. Profile and effective compilation settings participate in application identity, so exact checkpoints do not cross profiles. Durable progress crosses compatible profiles through its separate game-owned contract. An export retains the selected development preview.

Export into a fresh project `exports/` directory, or outside the project via CLI. MCP/HTTP use confined project-relative output paths. Code-bearing exported files or helper scripts under other project directories enter the source fingerprint and can make a publication stale. Generated build outputs live in excluded directories; an arbitrary output directory is not automatically excluded.

Authored scenes/scenarios, Rust game crates, source artwork and reusable scripts
are source inputs. `.engine/scratch/` holds drafts and exact prepared requests;
`.engine/evidence/` and repository `test-results/` hold generated reports. Tracked
`docs/*acceptance*.json` files describe the retained evidence's build and scope,
not the current state of every supported platform. See the
[scripts guide](../scripts/README.md#keep-evidence-and-authoring-separate).

Do not edit `web/pkg`, `target`, `.engine/builds`, or exported copies to fix source behavior. The build regenerates them. After changes to runtime contracts, rebuild native and Wasm together. A browser screenshot establishes rendering, not simulation parity; a native unit test establishes neither GPU behavior nor IndexedDB persistence.

## Subsystem reference

### Audio codecs and streams

Audio codecs and stream manifests live in `engine_assets::audio`; CLI dependency admission is in `audio_assets.rs`, browser scheduling in `game-host-audio.js`. Use the `audio` asset tests, CLI `audio_assets` tests, `check-audio-stream.mjs` and `check-audio-stream-browser.mjs` for stream changes.

### Chunked maps

For chunk residency and terrain seams, start at `engine_features/src/chunked_tiles/`, shared `tiles/terrain.rs`, `engine_cli/src/tiles/chunks.rs` and physics initialization ordering. See [chunked worlds](chunked-worlds.md); run feature/physics `chunked_tiles`, runtime `scene_layers_chunks`, CLI `tiles` and `scripts/check-chunked-tiles.mjs`.

### Text and localization

Authored fonts/shaping and cardinal plurals live in `engine_features/src/ui_shaping/`, `ui_locale.rs`, shared `ui_layout.rs` and `web/game-host-ui.js`. See [text shaping](text-shaping.md), `ui_shaping`/UI tests and `scripts/check-ui-shaping{,-browser}.mjs`.

### World retention and paging

For ordinary unloaded-layer retention, start at `engine_features/src/world_layer_archive.rs`
and `engine_runtime/src/session_layer_archive.rs`; run runtime `layer_archives`,
`scene_layers`, `world_archives` and `scripts/check-layer-archives.mjs`. See [worlds](worlds.md).
For immutable source paging, start at `engine_features/src/chunked_tiles/pages.rs`,
`engine_cli/src/tile_assets.rs` and `engine_web/src/chunk_pages.rs`; the shared host
admission lives in `web/player-runtime.js`. Run feature `paged_tiles`, CLI `tiles`,
host checks and both native/Wasm/browser page helpers described in [chunks](chunked-worlds.md).

For automatic foot contacts, normal alignment or capsule balance, start with
`engine_physics/src/grounding.rs`, `balance.rs`, and
`engine_features/src/pose_constraints.rs`. [Character environment interaction](character-environment.md)
defines producer ordering, single displacement authority and exact save replay.
Run `character_environment`, existing IK/root-motion tests and
`scripts/check-character-environment.mjs`.

### Heightfield terrain

`engine_model/src/terrain.rs` and `terrain/expansion.rs` own source validation, atomic brushes and transition meshes; `engine_features/src/terrain/` owns deformation and immutable page residency; `engine_cli/src/terrain_assets.rs` validates dormant pages; core binds `Terrain` and presentation. `engine_physics/src/geometry.rs` owns fixed heightfield admission/backend equality, and `engine_render/src/renderer_terrain.rs` plus renderer/shader own read-only GPU admission and tier selection. Contract: [terrain3d.md](terrain3d.md). Checks: model/physics/CLI `--test terrain`, physics `--lib terrain_tests`, renderer tests and Wasm Clippy, `scripts/check-terrain.mjs` and its `--stream` mode, physics `--test terrain_stream`, then both terrain and terrain-expansion browser backends.

### Environment lighting

`engine_model/src/environment.rs` owns image/probe/lightmap contracts and typed dependencies; core binds their presentation components. `engine_render/src/renderer_environment.rs` owns bounded image integration and deterministic probe selection; material bindings/shader own irradiance and reflection sampling. See [environment-lighting.md](environment-lighting.md). Checks: model/CLI environment tests, renderer tests and Wasm Clippy, `check-environment.mjs`, both real browser backends with environment-capabilities.

### Multiplayer

See [multiplayer](multiplayer.md). `engine_runtime/src/network` owns protocol, ownership and reconciliation; `engine_cli/src/network.rs` owns loopback transport; `engine_web/src/network.rs`, `network_view.rs` and `web/network-host.js` own browser adaptation. Private view fields/interest live in runtime `network/view.rs`; `view_client.rs` never restores server authority. World authority and readiness live in `network/world.rs` over guarded WorldSession composition. Checks: runtime `network`/`network_view`/`network_world`, CLI `network_transport`, `check-network.mjs` (also `--view`, `--lag`, `--world`) and real two-client browser fixtures.

### Audio device effects

Audio reverb shares `audio_environment.rs` source validation, `audio_mixer_validation.rs` capacity and `web/game-host-audio.js` device ownership, `web/audio-reverb.js` finite kernels and `web/audio-stretch.js` bounded WSOLA. Check `audio_reverb` tests, `check-audio-reverb.mjs`, `check-audio-complete.mjs`, host suite and actual reverb/expanded-audio browser fixtures; see [audio contract](audio.md#finite-cue-reverb).

### Atlas packing

Automatic atlas packing: `engine_assets/src/atlas.rs` owns bounded deterministic pixels/packing; `engine_cli/src/sprite_atlas.rs` owns original-guard preparation and typed candidate validation. See [atlas packing](atlas-packing.md); check asset atlas tests, CLI sprites tests and `check-atlas-packing.mjs`.

### Rig mapping

Automatic rig mapping: `engine_assets/src/rig_mapping.rs` owns conservative name/topology proposals; `engine_cli/src/character.rs` exposes `map_rig` before explicit retarget. See [rig mapping](rig-mapping.md); check assets unit tests, CLI retargeting workflow and `check-rig-mapping.mjs`.

### Static mesh detail

`engine_assets/src/simplify.rs` owns bounded static reduction and compact GLB
preparation; `engine_cli/src/character.rs` exposes `simplify_mesh`, and
`mesh_lod.rs` validates every dormant representation. `engine_model/src/render_detail.rs`
owns the source contract. `engine_render/src/renderer_mesh_lod.rs` selects resident
geometry; `web/player-runtime.js` owns optional background loading. See
[mesh detail](mesh-lod.md). Checks: assets `simplify`, model/CLI `mesh_lod`,
renderer tests/Wasm Clippy, `check-mesh-lod.mjs`, host suite and both GPU backends.

### Offscreen region simulation

For reduced offscreen region simulation, use `engine_features/src/background.rs` and
`background/registry.rs`; `engine_runtime/src/session_background.rs` pins the world
policy. Run runtime `background_regions`, `sessions`, `world_archives` and
`scripts/check-background-regions.mjs`. See [offscreen models](background-regions.md).

### Area lighting and transparency

Area lighting and weighted transparency: `engine_model/src/{material,render_pipeline}.rs`, `engine_render/src/{renderer_lighting,renderer_local_shadows,renderer_oit,renderer_post}.rs` and shared fragment shaders. Checks: model contracts, renderer shader tests, Wasm Clippy and both real backend fixtures in [area/transparency](area-transparency.md).

### Render targets, post passes and device loss

Render-target allocation and the cache: `engine_render/src/renderer_post.rs` (`AllocationKey`, `Prepared`, `Cache`, shared fullscreen helpers). Tone mapping, bloom and FXAA: `renderer_tone.rs` and `tone.wgsl`; named-view composition and display encoding: `renderer_compose.rs` and `compose.wgsl`; both assemble `fullscreen.wgsl` through `renderer_program_shader.rs`, which also holds the `PRESENTATION_MODULES` seam for the mesh shader. Device loss: `renderer_status.rs` (`RenderStatus`), with `engine_web`'s `render_status_json`. Checks: the `AllocationKey` unit tests, `cargo test -p engine_render --features native --lib --test render_status` (allocation counters, Lost status), renderer shader tests, Wasm Clippy and the native offscreen goldens unchanged.

Pixel mode (`render_pipeline.pixel`): schema and bounds in `engine_model/src/pixel_mode.rs` (and `RenderView.pixel_rect` in `render_pipeline.rs`); the integer fit, receipt and byte count in `engine_render/src/renderer_pixel.rs`; the pixel-mode `AllocationKey` (`internal`, `pixel`) in `renderer_post.rs`; nearest, sharp-bilinear, pixel-view and over-surface passes in `renderer_compose.rs` and `compose.wgsl` (`compose_nearest`, `compose_sharp`, `compose_texel`); the draw branch in `renderer.rs` (`draw_entities_with_trails`). Checks: `cargo test -p engine_model pixel`, `cargo test -p engine_render --features native --lib pixel`, `cargo test -p engine_render --features native --example pixel_presentation --locked` (the case helpers), `scripts/check-pixel-presentation.py --baseline-ref main` and `scripts/check-pixel-presentation-browser.mjs`; the fixture is `test-assets/pixel-art/` and each later pixel package adds cases through `crates/engine_render/examples/pixel_presentation/cases/mod.rs` and `scripts/pixel-presentation/cases/index.mjs`.

Tone `none`, palette exactness and LUT grading (`render_pipeline.post.tone_mapping`, `post.lut`): settings, bounds and the `texture` reference declarations (`post.lut.texture`, `post.lut.blend_to`) in `engine_model/src/render_lut.rs` and `render_pipeline.rs`; the `tone_fragment` `none` branch and the `lut_fragment` grade pass (strip lookup, Bayer dither) in `engine_render/src/tone.wgsl` with its pass wiring in `renderer_tone.rs`; strip admission (loaded, `size² × size` pixels), bind groups cached by texture pair, the CPU reference and the `capabilities_json().tone` receipt in `renderer_lut.rs`; the `Accumulation` format (`Rgba8UnormSrgb` for pixel mode with `hdr: off` and `tone_mapping: none`) in `renderer_post.rs` and its lazily compiled scene pipelines (`SceneBuilder`, `ensure_srgb_pipelines`, `prewarm`) in `renderer.rs`. Checks: `cargo test -p engine_model lut`, `cargo test -p engine_render --features native --lib lut`, `--test render_status`, `python3 test-assets/pixel-art/palette/make_palette.py --check`, the `palette/` cases of `scripts/check-pixel-presentation.py` and the browser check.

### Animation preparation and root motion

Animation expansion ownership: `engine_assets/src/{retarget_anatomy,sprite_rig}.rs`,
`engine_cli/src/{character_retarget,sprite_rig}.rs`, and
`engine_features/src/root_motion{,_full}.rs`. Run the respective asset tests,
CLI `sprites`/`retargeting` tests and feature `root_motion_full` tests, then
`scripts/check-animation-expansion.mjs` with a fresh evidence directory.
See [retargeting](retargeting.md), [skeletal2d](skeletal2d.md) and
[root motion](root-motion.md) for limits and original publication guards.

### Polygon platformer routes

Polygon-tile platformer routing: `engine_physics2d/src/platformer_navigation/{surfaces,prepare,runtime}` owns face identity, capsule clearance and replay. Use `polygon_routes`/`platformer_prepare` tests, CLI `navigation2d` guarded preparation and `scripts/check-polygon-routes.mjs`; contract: [navigation expansion](navigation-expansion.md).

### Cloud progress

Cloud progress: `engine_cli/src/cloud_progress` owns scoped authentication, durable CAS storage and HTTP; `web/progress-cloud*.js` owns explicit reviewed transfer. Contract: [cloud progress](cloud-progress.md). Checks: CLI `cloud_progress`, `check-progress-cloud.mjs`, real `check-progress-cloud-browser.mjs`.

### Network pages and renderer assets

Network page/asset integration: `engine_runtime/src/network/pages.rs` owns guarded
active/prepared page admission; `engine_cli/src/network.rs` supplies private page bytes;
`web/network-view-runtime.js` shares authenticated renderer residency. Contract:
[multiplayer](multiplayer.md). Checks: runtime `network_pages`, `check-network.mjs
--pages`, host suite and `prepare-network-assets-browser.mjs` followed by actual
WebGPU/WebGL execution. Export includes both optional network modules together.

## UI appearance and combined effects

- Shared image slices/themes: `engine_features/src/ui_visual.rs`; contract
  [UI visuals](ui-visuals.md); tests `ui_visual`, `ui_layout`, `ui_world_view`.
- Stylized faces/text effects, sampled motion, bitmap atlas metrics and integer
  UI grids: `engine_features/src/{ui_visual,ui_motion,ui_bitmap_font,ui_grid}.rs`;
  [contract](ui-stylized.md), `ui_stylized` tests and shared runtime example;
  `scripts/check-ui-stylized{,-browser,-host}.mjs` for exact reports, device
  painting, capture-preserving price updates and form editing. Grid host wiring (pixel
  receipt, oversized fallback): `PixelFit` in `engine_desktop/src/native_ui.rs`,
  `native_ui_grid_tests.rs`, `web/player-runtime.js` `pixelDeviceFacts` and
  `scripts/check-pixel-receipt-host.mjs`.
- Native guarded widget drafts: `engine_desktop/src/native_ui_widgets.rs`;
  painting `native_ui.rs`; native-feature tests/Clippy and the UI/VFX check.
- Browser immutable bitmap admission: `web/game-host-ui-images.js`;
  `check-ui-images-host.mjs` plus actual browser acceptance.
- Complete effects preview: `engine_runtime/src/effects_preview.rs` and
  `engine_cli/src/effects.rs`; [contract](effects-preview.md); runtime/CLI
  effects tests and `scripts/check-ui-vfx.py`.
