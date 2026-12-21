# Working on Kiln

Kiln is a deterministic Rust game engine with browser, native desktop and bounded Android/iOS players. Its authoring tools serve coding agents and a human editor. Keep the generic engine independent of example-game rules. Align all design, feature, and optimization work with the [Project Constitution](CONSTITUTION.md). (The primary CLI binary is `kiln` with canonical `kiln_*` MCP tools; `engine` and `engine_*` remain supported as backwards-compatible aliases alongside stable `engine.toml` and `engine.*@1` wire identifiers.)

## Start with the task

Inspect `git status --short` and the current branch before editing. Preserve
unrelated changes and local task state. `main` is the integration branch; use a
short-lived branch for new engine work and read only the relevant contracts below.

1. For game authoring, use [the agent quickstart](docs/guides/agent-quickstart.md). For an engine change, use [ARCHITECTURE.md](ARCHITECTURE.md) and [`docs/README.md`](docs/README.md) to find its owner, contract and checks.
2. Read the scoped instructions for files you touch: [CLI](crates/engine_cli/AGENTS.md) or [browser](web/AGENTS.md). Read the relevant [domain contract](docs/architecture/engine-contracts.md) and its guide; there is no need to read every guide.
3. Check [ARCHITECTURE.md](ARCHITECTURE.md) and [`docs/README.md`](docs/README.md) before assuming a feature from [the design](docs/architecture/design.md) exists. [README](README.md) covers launch commands; [the scripts guide](scripts/README.md) covers authoring helpers and evidence prerequisites.

## Architecture

Use [primitives and composition](docs/architecture/architecture.md) to choose a layer. Keep
domain mechanisms separate from default plugin assembly in
`engine_features/src/composition/` and game rules separate from recipes. The
legacy wire facade in `engine_runtime/src/compatibility/` forwards arena setup
only with `bundled-arena`; independent wrappers disable host defaults. See
[arena isolation](docs/architecture/arena-isolation.md) before changing features or old scene parsing. Run `python3 scripts/check-architecture.py` and its
`--self-test` when changing crate boundaries or dependencies; review policy
changes rather than widening the allowlist just to make the check pass.

- `engine_assets`: bounded shared GLB decoding, skeleton/clip/material inspection, deterministic animation resampling, portable material-program validation, optional `compressed-audio`/`shader-compiler`/`gltf-3d` gates, and isolated offline `engine_assets::parallel`. No gameplay dependencies or source-asset-specific branches.
- `engine_model`: engine-only authored scenes, UUIDs, schemas, validation, source revisions, and the unified zero-dependency persistent scoped worker pool (`engine_model::parallel`, with `wasm32` inline fallback) shared across all runtime crates.
- `engine_legacy`: explicit legacy input/snapshot wire adapters; opt-in `arena-schema` owns old arena/physics authoring contracts. Never install these implicitly in a generic application.
- `engine_core`: generic typed components/resources, plugins, logical input actions (scalar/axis input channels, not a gameplay command layer), serial systems with `StagePlan::parallel_waves()` conflict analysis, hierarchy, snapshots, checkpoints, and `engine_core::parallel` re-export. No `game.*` dependencies.
- `engine_physics`: reusable Rapier plugin. Physical bodies may descend from nonphysical anchors with positive uniform composed scale and no shear; nested rigid-body authority is rejected.
- `engine_physics2d`: dedicated XY Rapier plugin, planar hierarchy validation, filtered queries and complete solver checkpoints. Keep 2D and 3D transform authority separate.
- `engine_features`: prefabs, animation, sprites/level maps, particles, audio mixing, UI/resource bindings, input maps and bounded navigation.
- `game_arena`: the example game's rules. Put game behavior here or in another plugin, not in core/rendering.
- `engine_runtime`: application factory composition, world sessions, prepared scene admission and save envelopes. `engine.toml` projects compile one matching native/Wasm game factory.
- `engine_cli`: shared project operations, transactions, scenarios, MCP, HTTP and export.
- `engine_render`: read-only GPU rendering, geometry, picking and shaders. Accept sampled presentation data; do not depend on runtime sessions or browser bindings.
- `engine_web`: Wasm runtime bindings and the renderer adapter. Keep authoritative state reads, interpolation sampling and input here. `web/` is Studio, a client of project operations.
- `engine_desktop`: optional WebView shell or native Tao/wgpu player (Windows DX12 & macOS Metal) using the same Rust application factory and renderer, including opt-in live scene hot-reload (`--hot-reload`, `F6`), live TCP/relay co-op (`NativeCoopSession`, `F3` HUD), and parallel software UI rasterization. Device adapters consume shared input/UI/audio contracts; bounded package verification and app-scoped saves stay independent of game rules. No authoring bridge.
- `engine_platform`, `engine_platform_host`: platform service channel contracts, EI-438 commit-barrier driver, mock host, and zero-SDK-dep Steamworks desktop adapter boundary (`engine_platform_host::steam`).

## Domain contracts

Read the relevant section of [engine domain contracts](docs/architecture/engine-contracts.md)
before changing a subsystem. It preserves the ownership, ordering, save and
publication invariants for each domain; the linked domain guides define the full
contracts. Use [ARCHITECTURE.md](ARCHITECTURE.md) to select the
owner and checks. There is no need to read unrelated domains for a focused change.
Add subsystem-specific instructions to that reference; keep this entry point
focused on shared working rules.

## Build and run

```sh
cargo build -p engine_cli --locked -j2
./scripts/build-web.sh
cargo kiln serve --project . --port 4180 --web web
```

Rust and wasm-bindgen versions are pinned. Do not hand-edit generated `web/pkg`. Rebuild the native CLI and Wasm together after changing simulation, registries or checkpoint semantics. Restart a running project service after rebuilding its binary.

`docs/guides/desktop-exports.md` defines optional native packaging. Keep `app_id` stable
for saves and compile shells for the actual host triple. Export must preserve the
selected preview and release scene locks before shell compilation. Desktop runtime
changes require `cargo clippy -p engine_desktop --features shell --all-targets
--locked -- -D warnings` and real native `scripts/verify/check-desktop-export.py`
acceptance on the affected OS; layout tests alone are not native execution evidence.

`docs/guides/native-player.md` defines `--backend native` and its explicit device bounds
(verified on macOS Metal and Windows DX12).
Keep the selected game's factory, dependency features, locked versions and build
profile intact. CPU content verification must not open devices. Admit complete
candidate UI/audio/GPU state before publishing a load or world transition;
device callbacks never change simulation state. Native changes also require
native-feature Clippy and `scripts/browser/check-native-player.py`; exact Wasm replay
does not establish matching pixels, speaker output or another OS's support.

`docs/guides/mobile-exports.md` and `docs/guides/ios-exports.md` define the shared mobile host.
Keep Android activity paths and UIKit window/safe-area handling in their platform
adapters. Suspension releases device resources, freezes elapsed time and saves;
resume admits devices before ticking. iOS retains its key window. Cross-build the
actual platform, preserve the selected factory and distinguish unsigned device
packages from phone execution. Shared loop changes require the affected target’s
Clippy plus real touch/lifecycle/save checks on both mobile hosts; compare their
complete recorded state with `scripts/verify/check-mobile-replay.mjs`. The iOS XCTest
check owns and removes its temporary DerivedData; never erase a user's Simulator.

## Author through public operations

Bootstrap zero-build with `kiln context --project ROOT --compact` (MCP `kiln_project_context`) or `kiln --compact project --project ROOT --summary` (MCP `kiln_project {"summary":true}`, HTTP `GET /api/project?summary=true`), or inspect slices via `kiln test-suite` (add `--with-build` to include `build-status` in one call; MCP `kiln_test_suite`, HTTP `GET /api/test-suite`), `kiln schema`, and `kiln inspect SCENE` (add `--summary` or `--entity-id UUID` for compact output). During native iteration, `kiln build --profile dev --native-only` (MCP `kiln_build {"profile":"dev","native_only":true}`, HTTP `POST /api/build`) skips Wasm compilation, and `kiln test --rust-target NAME` runs one Rust integration target. For targeted state reads without full snapshots, pass `--paths` / `--no-checkpoint` on `kiln simulate` (MCP `kiln_simulate`) or use `operation:"read"` on `kiln_debug`. Use `--compact` / `--compact-json` for single-line JSON output, and pass `--request -` (stdin) or `--request-json '{...}'` on request-taking commands to avoid scratch files. Use `kiln world --project ROOT --request REQUEST.json` for world graph discovery; `docs/architecture/worlds.md` defines transitions, session resources and campaign saves. An MCP client launches `target/debug/kiln mcp --project ROOT --web ABSOLUTE_WEB_DIR` with compact tool schemas (`<30 KiB`, preserving full `kiln_discover`) active by default; pass `--full-schemas` to opt into full schemas on `tools/list`.

Prefer `kiln discover --project ROOT --request-json '{...}'` for a compact
catalog search, single `get`, or batched `get_many` (1–16 items) over exact
registered contracts (including `kind:"operation"` for `feedback`, `feedback-batch`,
and `prefab.<op>`); pass `"include_metadata":false` to omit static `limits`
prose, and use `suggestions` on `discovery_not_found`. [Focused discovery](docs/guides/discovery.md)
requires a current build without compiling or running game startup. Preserve its
catalog identity across pages/detail requests; it does not replace scene guards.
Component descriptors are not universally JSON Schema, and system access remains
advisory. Keep full-schema providers shared rather than copying contracts.

`docs/guides/project-query.md` defines bounded authored entity and declared asset-consumer
queries. Use `kiln query` / `kiln_query` (optionally with `"include_metadata":false`,
and `suggestions` on unregistered component filters) to obtain an original project
observation; queries require a current selected application and never build or
run startup. For targeted diagnostics, use `kiln doctor --project ROOT --scene PATH --compact`;
for scoped UI checks, pass `entity_ids` (<=256) or `diagnostics_only:true` on
`ui-layout` / `ui_layout_batch`.
Preserve that `query_observation` through asset preparation or project
transactions, and include the complete `guards` read set, even for nonmatching
documents. Use `apply_content` for read sets containing prefabs or recipes; prefab
sources are read guards only. New authored documents invalidate the observation.
Never refresh query-derived guards without reconsidering the edit.

For ergonomic single-field (or single-component) scene edits, use `kiln set --project ROOT [--scene PATH] --entity UUID_OR_LABEL --component KIND [--pointer /field] --value JSON [--dry-run] [--compact]` (MCP `kiln_set`), which wraps `inspect` -> guarded atomic `apply` automatically. For multi-operation persistent edits, preflight with `kiln apply RELATIVE_SCENE --project ROOT --request REQUEST.json --dry-run` (or `"params":{"dry_run":true,...}` via MCP/HTTP) to validate guards, operations, schemas and assets with zero disk writes, then publish with `kiln apply` (without `--dry-run`) or the matching HTTP/MCP operation. Supply the observed document revision and validation catalog. Reuse the same request ID and payload when retrying an uncertain outcome; obtain a new revision and reconsider the edit after a confirmed conflict. Do not substitute a newer guard blindly. Use stable UUIDs, not labels or ECS indices. Use `kiln scene-diff --from A --to B --compact` (MCP `kiln_scene_diff`) to inspect bounded structural scene changes. For native feedback checks, read `result.failure_summary` on failures and pass `"compact_passing":true` on `feedback-batch`.

For coordinated scene changes, use `kiln transact --project ROOT --request REQUEST.json` / `kiln_transact`. Guard the complete consumed read set, including unchanged world members, and validate the candidate world before publication. [Project transactions](docs/guides/project-transactions.md) defines creation/deletion, retries, recovery and grouped undo. Acquire the project guard before content/scene locks, after application dispatch; release source locks before startup or stepping callbacks.

`docs/guides/changes.md` defines immutable scene-change candidates, declared regression
suites and supervised evaluation jobs. Manifest plans pin the complete suite;
additional cases supplement it. Publication rechecks original scene/query guards
and exact test sources independently of build freshness. Job completion is not a
passing result; never rerun an admitted side whose outcome was lost. See
`docs/guides/prefab-changes.md` for guarded project-wide rollouts that preserve overrides
and store resolved writes rather than regenerating them during publication.

Without `--project`, an existing scene inside a manifest project still discovers
that project. Outside a manifest project, legacy single-file `apply` does not
resolve project assets. Export uses a fresh output directory and never overwrites an existing package. Studio edits and CLI edits share the same journal; Studio polls external scene changes and successful code rebuilds.

`docs/guides/controllable-character.md` defines the opt-in local 2D recipe. Discover
installation before preparing; preserve original scene/catalog guards through
apply. Recipe controls write motor intent before physics, presentation reads
completed movement, and pause uses the existing kernel control. Keep respawn
edges in checkpoint state and game-specific health/death policy outside the recipe.

`docs/guides/interaction-recipe.md` adds explicit bounded targets and shared typed
capability calls. Prepare without executing callbacks; preserve original guards.
Selection reads completed movement, target switches while held require release,
and synchronous completion errors quarantine. Restore sampled progress/selection
without re-evaluating conditions or reissuing effects.

`docs/guides/objective-game-flow.md` defines opt-in interaction-source objectives and
in-place run restart. Keep explicit source receipts, acyclic prerequisite wiring,
latched terminal phases and held-input barriers. Reset game-owned effects through
the registered command before physics; the clock and unrelated solver/world state
continue. Restore validates receipts without callbacks or failure resampling;
never repin changed live recipe sources on restart.

## Gameplay and verification

Use `crates/engine_core/examples/support/motion.rs` as the minimal complete custom plugin. Register serializable typed data, validators, named actions and ordered systems. Components/resources participate in snapshots and checkpoints. Legacy system access metadata is advisory; opt-in checked callbacks use the restricted typed view described in `docs/architecture/system-access.md`. Plugins remain trusted Rust code. Returned system errors quarantine the runtime rather than rolling arbitrary writes back.

Scenario assertions address generic state by JSON pointer. Check `result.passed`, not just transport `ok`. See `examples/physics.scenario.json` and `scripts/verify/check-agent-workflow.py` for complete public-interface examples. For high-volume 2D rendering, UI, and host storage contracts, use `engine.sprite_batches@1`, `UiWorldAnchor.position`, `UiTextSpan.binding`, `UiImage.overlays`, and `host.save`/`host.write_document` where registered. To replay an already-built paired release directly without recompiling, run `node scripts/verify-simulation.mjs --current-release --project PROJECT --output NEW_DIR --gzip-snapshots`.

Choose checks from [ARCHITECTURE.md](ARCHITECTURE.md) and [the scripts guide](scripts/README.md).
Run the affected crate/test target first, then the relevant public workflow or
native/Wasm comparison. The broad workspace checks remain:

```sh
cargo fmt --all -- --check
cargo test --workspace --lib --bins --tests --locked -j2
cargo test --workspace --doc --locked -j2
cargo check --workspace --examples --locked -j2
cargo clippy --workspace --all-targets --locked -j2 -- -D warnings
```

Plain `cargo test --workspace` also links every example, which is tens of GB of
target; CI keeps it on fresh runners. Crates with `tests/it.rs` collect modules into the `it`
binary. Run a module with `--test it -- module_name::`. Other declared or
auto-discovered integration targets run with `--test target_name`. For example,
`engine_core` exposes `presentation_math` directly.

| Change                                 | Additional verification route                                                                                  |
| -------------------------------------- | -------------------------------------------------------------------------------------------------------------- |
| Simulation, registry or checkpoints    | Matching native/Wasm builds and the subsystem's exact conformance helper                                       |
| Public authoring, transactions or jobs | Relevant CLI tests and public-interface workflow, including conflicts/retries/recovery                         |
| Terrain, sprites or platforms          | Feature/physics tests, CLI preparation tests when affected, and the relevant Engine Lab proof                  |
| Browser/renderer/device behavior       | Host tests; renderer changes also need Wasm Clippy, shader tests and a real browser check of affected backends |
| Desktop runtime                        | Native shell Clippy and actual OS acceptance described above                                                   |
| Parallel passes or hot-path performance | Affected sequential-vs-parallel bit-exact parity tests, `wasm32` `cargo check`, and `python scripts/verify/check-perf-smoke.py` |

The [scripts guide](scripts/README.md) states prerequisites and output effects.
Bundled runtime conformance uses fresh `target/debug/kiln` (or `engine` alias) and `web/pkg`;
independent-game proofs use that project's current native/Wasm build. Native tests
cannot establish GPU or browser behavior. `docs/guides/debugger.md` defines isolated
runtime experiments; [`docs/reference/benchmarks.md`](docs/reference/benchmarks.md) records verified benchmarks and limits.

Project builds bind checkpoints to `identities.simulation`, catalog/schedule and initial scene. Overall `source_hash` and publication `build_id` include authoring/editor/presentation inputs and are not checkpoint identities. Validation guards additionally bind `identities.authoring`. See `docs/architecture/build-identities.md` for dependency promotion, conservative fallback, verified artifact reuse and the one-time legacy identity boundary. Legacy direct builders must version declarations or set application identity when behavior changes. Exact checkpoint saves do not migrate across incompatible simulation builds. Durable game progress uses the separate explicit contract in `docs/architecture/progress-saves.md`: validate each schema step, preserve original preparation and slot guards, and seed typed game resources before fresh startup. Never import physics/session authority or overwrite the source save during loading. JSON numeric transport normalizes signed zero and requires string/binary encoding for values outside supported bounds. Never bypass validation just to make native/Wasm evidence agree.

Shared transform math pins glam's `scalar-math` and `libm` features so native and Wasm use the same arithmetic path. Keep exact snapshot comparisons; `crates/engine_core/tests/presentation_math.rs` covers the x86 SIMD decomposition regression with immutable floating-point bits.

## Readability

Check handbook links with `python3 scripts/check-docs.py` after documentation
changes; run `--self-test` when changing the checker. Its local-link checks do not
establish that an API description matches current behavior.

Keep source formatted and organized by responsibility. Use named public types and functions for contracts; put game rules in game crates and transport-independent authoring behavior in `Project`. Explain invariants and surprising ordering/recovery choices near the code. Do not compress browser code into one-line callbacks or duplicate native simulation logic in JavaScript.

`npm ci` installs pinned development formatting tools. Run `npm run format:check` and `npm run test:host` after browser changes. Generated artifacts and unrelated preview media are ignored. See scoped instructions in `web/AGENTS.md` and `crates/engine_cli/AGENTS.md` for their local contracts.

Keep authored game code, scenes, scenarios and reusable helpers in their source
locations. `web/pkg`, `target`, `.engine/builds` and exports are generated; fix the
source and rebuild. Use `.engine/scratch/` for prepared requests/drafts,
`.engine/evidence/` for project reports, and ignored `test-results/` for repository
acceptance runs. Retained evidence describes its recorded build and scope; it does
not establish correctness of later changes.

## Build storage discipline

Before and after creating acceptance evidence, run
`python3 scripts/clean-test-artifacts.py --check`. The repository evidence budget
is 8 GiB; shared Python proof preflights enforce it too. For idle historical runs,
inspect `python3 scripts/clean-test-artifacts.py` and apply its bounded plan with
`--apply`: it retires compiled payloads after seven inactive days, preserving
reports, sources, saves and media. A run's `.keep` file or historical debug/change
records pin its packages. Do not remove pins or discard reports to force the
budget; follow [evidence retention](docs/guides/build-storage.md#retaining-test-evidence-and-old-packages).

Before a large proof, check free disk and `du -sh target test-results`; do not
start disposable native/Wasm builds with less than 12 GiB free. Reuse the same
project's warm cache while iterating; never copy `target` into evidence or share
one Cargo target across independent games. Use focused crate/target checks before
broad workspace checks, and iteration verification before full export acceptance.

Disposable proof owners must stop their child processes and call
`scripts/dev/build_storage.py::finish_proof` from `finally`, on success and failure.
Keep authored fixtures, logs, reports, saves and exports. Cache retention requires
an explicit `--keep-build-cache` for a specific ongoing investigation. Report
cleanup failures; do not silently claim artifacts were removed. Do not perform
this teardown on the user's actively developed project.

After a completed task, inspect offline fixtures with
`python3 scripts/clean-build-artifacts.py --project PROJECT`; apply the bounded
plan with `--apply`. Keep selected publications and the latest two per profile;
debug/change history pins preserve all publications until explicitly retired.
Do not delete evidence/export trees wholesale. Treat 8 GiB of SDK `target` output
as a maintenance trigger: once Cargo/services are idle, inventory generated files
and prune only identified unused artifacts. Preserve the current CLI and reusable
dependencies; do not use broad `cargo clean` for routine maintenance. Verify the
retained CLI instead of rebuilding every target just to verify cleanup. The
[storage guide](docs/guides/build-storage.md) defines scope, limitations and commands.
