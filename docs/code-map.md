# Code map for contributors and coding agents

Start with `AGENTS.md`, then this map and `docs/implementation-status.md`. The design document describes the larger direction; implementation status describes what callers can rely on today.

Engine-owned physics code lives in `crates/engine_physics/src`. The sibling `crates/vendor/` directory
contains pinned, licensed upstream Rapier/Parry sources with a narrow deterministic
mesh-angle patch. Start with the [vendor provenance note](../crates/vendor/README.md) before changing that code;
ordinary game or controller changes belong in the engine or game modules above it.
Default ripgrep searches exclude that upstream copy; use `rg --no-ignore PATTERN
crates/vendor` when investigating the dependency itself. Builds and source identity
still include the vendored code.

## Follow one game through the engine

1. `engine.toml` selects a game crate, SDK and entry scene. `engine_cli/src/toolchain.rs` reads it, generates builds, publishes artifacts and selects the compiled application for project operations.
2. The game crate's `build()` registers typed components, resources, actions and systems with `EngineBuilder`. `game::application()` adds compile identity. Native and Wasm entrypoints install the same factory in `engine_runtime`.
3. `engine_model::Scene` is the authored document. `engine_runtime::parse_scene` validates it against the selected application's registry. `EngineBuilder::for_preview` retains that registry while disabling gameplay systems for editing.
4. `engine_core::Engine` owns the running world. It admits logical actions at fixed ticks, runs ordered systems, validates state and refreshes presentation. `EngineWorld` is the stable-ID interface available to plugins.
5. `engine_web::WasmSimulation` exposes that runtime. `ArenaRenderer` renders its presentation; its historical name does not imply arena-specific simulation behavior.
6. `web/game-host.js` adapts keyboard/mouse/gamepad samples, DOM UI, Web Audio and IndexedDB to serialized engine contracts. `web/app.js` coordinates Studio and the project service.

## Where to make a change

| Intent | Start here | Evidence to run |
| --- | --- | --- |
| Add game rules | `examples/workshop-game/game/src/lib.rs`, or a scaffolded project's game crate | Game Rust tests, project scenarios, project native/Wasm comparison |
| Change ECS registration, scheduling or checkpoints | `crates/engine_core/src/lib.rs` | `crates/engine_core/tests/plugins.rs`, MotionPlugin comparison |
| Change authored scene validation | `crates/engine_model/src/lib.rs`, relevant plugin descriptor/validator | Model/plugin boundary tests, native/Wasm scene parsing |
| Add a reusable game system | `crates/engine_features/src/{animation,audio,input,ui}.rs` | `tests/features.rs`, `examples/verify_features.mjs` |
| Change prefab expansion/rebase | `crates/engine_features/src/prefab.rs` | `tests/prefabs.rs`; persistence tests if source writes change |
| Change prefab persistence | `crates/engine_cli/src/content.rs` | Its recovery tests and `tests/project_service.rs` |
| Change physics | `crates/engine_physics/src/lib.rs` | Physics tests, `scripts/check-physics-conformance.mjs`, workshop playthrough |
| Change capsule locomotion or static mesh collision | `crates/engine_physics/src/{character,geometry}.rs` | `tests/character.rs`, Signal Run traversal, checkpoint and native/Wasm comparison |
| Change joint rigs or follow cameras | `crates/engine_features/src/{rig,camera}.rs` | `tests/rig_camera.rs`, `examples/verify_rig_camera.mjs`, Signal Run browser play |
| Import or author weighted characters | `crates/engine_assets/src`, `crates/engine_cli/src/character.rs`, `crates/engine_core/src/skin.rs` | Asset malformed/real-file tests, `engine_cli/tests/characters.rs`, native/Wasm asset comparison and both GPU backends; see `docs/characters.md` |
| Change animation decisions or camera obstruction | `engine_features/src/animation_machine.rs`, `engine_physics/src/{camera,queries}.rs` | Machine transition/save tests, physics camera sweeps, Signal Run exact replay |
| Change runtime experiments or debugger recovery | `crates/engine_cli/src/debug/{types,mod,worker,process,query}.rs` | `tests/debug_sessions.rs`, `scripts/check-debug-workflow.py`, matching-build browser capture |
| Change 2D rendering/cameras | `crates/engine_model/src/presentation2d.rs`, `crates/engine_core/src/presentation2d.rs`, `crates/engine_web/src/renderer_sprites*.rs` | Presentation/shader tests, tactics native/Wasm comparison and both GPU backends |
| Change grid navigation or sight | `crates/engine_features/src/grid.rs` | `tests/grid.rs`, tactics movement/combat and full campaign |
| Change standalone packaging or lifecycle | `web/player*.js`, `engine_cli/src/project.rs` export allowlist | `scripts/check-player.mjs`, player measurements, capture negative controls |
| Change scene transactions | `crates/engine_cli/src/store.rs` | `tests/workflows.rs`, editor recovery harness, real MCP workflow |
| Change compilation or code reload | `crates/engine_cli/src/toolchain.rs` | `scripts/check-project-workflow.py` from a fresh project |
| Change HTTP/MCP/CLI surfaces | `service.rs`, `mcp.rs`, `lib.rs`; delegate work to `Project` | Real transport tests in `tests/project_service.rs` |
| Change GPU assets or rendering | `crates/engine_web/src/renderer*.rs`, `arena.wgsl` | Renderer unit/shader tests, Wasm Clippy, both browser backends |
| Change browser devices/persistence | `web/game-host.js` | `scripts/check-game-host.mjs` plus real browser behavior |
| Change Studio authoring/recovery | `web/app.js` | `scripts/check-editor-recovery.mjs` and browser edit/retry/undo |

## State and identity contracts

- **Debug session** pins one source/build. Its controller token grants mutations; generation/tick guards reject stale controls. Durable admission receipts make uncertain worker attempts recover as faulted, without executing them again. Ordinary queries are projections; full evidence is an explicit artifact.
- **Authored scene** and **running scene** are distinct. Play creates a new runtime; stopping must not copy gameplay mutations into authored data.
- **Entity UUID** identifies an object. Labels are editable display text. Prefab local IDs differ from expanded instance IDs; remap only declared references.
- **Document revision** hashes exact persisted bytes and guards edits. **Scene revision** is semantic. **Validation catalog** identifies authoring descriptors. **Application identity** binds the runtime catalog and saves to compiled source inputs.
- **Request ID** belongs to one normalized mutation request. A retry reuses it; an intentional new edit gets a new ID. **Transaction ID** identifies the resulting durable scene edit and its undo target.
- **Prefab source update** and **scene instance rebase** are separate transactions. Instantiation/rebase use the latest source under the content lock and record the exact chosen expansion for retry.
- **Authored feature data** describes intent; runtime state stores playback/UI results. Newly spawned feature data may have implicit default runtime state until its next scheduled update. Existing playback is never reset merely because a frame is observed.
- **Host clocks** render and play sound. **Simulation ticks** decide game state. Browser audio completion and frame rate must not become hidden gameplay inputs.

## Readable changes

Keep game-specific rules in game crates. Prefer a named type/function with a small responsibility over a repeated JSON shape, a long callback or another transport-specific implementation. Add Rust doc comments for public contracts and explain surprising ordering/recovery decisions near the code. Comments should describe the current invariant, not the history of a debugging session.

Use `cargo fmt` for Rust and pinned Prettier for browser code. `npm ci` installs only development formatting tools; the engine and exported game do not depend on Node at runtime. `npm run format:check` checks formatting and `npm run test:host` runs the two browser-host/recovery harnesses.

Do not merge project `.engine/target` directories with the SDK target. The browser bridge emits an unhashed `rlib` alongside its `cdylib`; sharing those artifacts across workspaces caused a verified duplicate-registry bug. Downloads can be shared; compiled outputs are isolated per project. `engine dev` uses incremental development builds; `engine build --profile release` and export use production builds. Profile and effective compilation settings participate in application identity, so saves do not cross profiles. An export retains the selected development preview.

Do not edit `web/pkg`, `target`, `.engine/builds`, or exported copies to fix source behavior. The build regenerates them. After changes to runtime contracts, rebuild native and Wasm together. A browser screenshot establishes rendering, not simulation parity; a native unit test establishes neither GPU behavior nor IndexedDB persistence.
