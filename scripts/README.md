# Build, authoring and verification scripts

Use the [agent quickstart](../docs/guides/agent-quickstart.md#choose-the-smallest-useful-check)
for game iteration, or one [code-map row](../docs/history/code-map.md#where-to-make-a-change)
for an engine change. This page is a reference for each helper's prerequisites,
outputs and cleanup responsibilities; it is not a suite to run in full.

- [Choose an entrypoint](#choose-the-right-entrypoint) for the question being tested.
- [Check storage and evidence rules](#keep-evidence-and-authoring-separate) before a proof.
- Use the feature's contract to distinguish CPU parity from browser/device evidence.
- For documentation edits, run `python3 scripts/check-docs.py` and its `--self-test`.

## Directory layout

- **Top-level entrypoints (`scripts/`, 27 files):** Core offline CI/policy gates (`check-architecture.py`, `check-arena-isolation.py`, `check-determinism-math.py`, `check-unsafe-policy.py`, `check-docs.py`, `check-doc-examples.py`, `check-host.mjs`), primary build/verify/capture entrypoints (`build-web.sh`, `export-web.sh`, `serve.py`, `verify-game.py`, `verify-player.mjs`, `verify-simulation.mjs`, `verify-native.py`, `capture-scene.mjs`, `capture-batch.mjs`, `capture-debug-session.mjs`, `performance-player.mjs`), maintenance/packaging tools (`clean-build-artifacts.py`, `clean-test-artifacts.py`, `inventory-sdk-target.py`, `package-android.py`, `package-ios.py`, `check-16kb.py`, `check-android-back.py`), and the shared crate-example binding helper (`node-fixture-bindings.mjs`).
- **`scripts/host/` (66 files):** Mock-host, Studio, UI, audio, network, and persistence harnesses executed by `node scripts/check-host.mjs` (`npm run test:host`).
- **`scripts/browser/` (34 files):** Real Playwright Chromium, Studio, player, WebGL/WebGPU, and capture verification scripts.
- **`scripts/verify/` (47 files):** Conformance, workflow, desktop, mobile/device, and subsystem verification scripts.
- **`scripts/dev/` (56 files):** Shared Python/MJS support libraries, content authoring/preparation utilities, benchmarks, and agent evaluation harnesses.
- **Specialized kits:** `scripts/campaign-evaluation/`, `scripts/device-lab/`, `scripts/mobile/`, `scripts/pixel-presentation/`, `scripts/blender/`, `scripts/fixtures/`, `scripts/tests/`.
- **Archived wave proofs ([`scripts/archive/`](archive/README.md), 226 files):** Historical one-off milestone/wave verification and benchmark scripts not run in CI. Entries below referencing `scripts/archive/...` point to archived proofs.

## Choose the right entrypoint

| Task | Entrypoint | Inputs and effects |
| --- | --- | --- |
| Check arena-free production graphs | `python3 scripts/check-arena-isolation.py`; optional `--json` or `--self-test` | Locked offline Cargo tree, no compilation or devices. Checks generic CLI/web/native/mobile paths and bundled positive controls. See [feature contract](../docs/architecture/arena-isolation.md). |
| Verify project 2D physics selection | `python3 scripts/archive/check-physics-selection.py --output NEW_DIRECTORY` | Requires a current CLI, pinned Rust/Wasm/bindgen tools, Node and 12 GiB free. Copies the existing Workshop and small Engine Lab fixtures; rejects an incompatible opt-out dependency graph before compilation, records actual native/Wasm compiler invocations, and runs public iteration verification for all twelve Workshop scenarios. The default-on Engine Lab control runs its declared Rust/scenario tests and the shared exact native/Wasm save verifier; its UI layout acceptance is separate. Retains reports and source copies; finishes both private caches in `finally`, unless `--keep-build-cache`. No browser or device claim. |
| Verify application isolation and save parity | `node scripts/archive/check-application-isolation.mjs NEW_DIRECTORY` | Pinned native/Wasm tools, Node and 12 GiB free. Existing motion fixture, shared SDK cache, two jobs. Exact selected-application state across native/Wasm and generic/bundled modes; records artifact bytes, retains JSON traces/reports and removes temporary bindings in `finally`. No new game or device/performance claim. |
| Verify focused authored animation | `node crates/engine_features/examples/verify_features.mjs` | Existing animated-panel fixture on native and Node/Wasm. Compares full and focused playback, marker events and paused/running checkpoint continuation. Uses the shared SDK target and writes `target/features-conformance.json`. [Contract](../docs/architecture/feature-bundles.md). |
| Verify focused UI/input plugins | `node scripts/archive/check-feature-bundles.mjs NEW_DIRECTORY` | Shared SDK release native/Node-Wasm; existing UI-controls fixture, complete state/save/layout parity, mapped input and pause, and idle callback/checkpoint counts. Checks evidence/free-space budgets; removes temporary bindings. No game, private cache or device/FPS claim. [Contract](../docs/architecture/feature-bundles.md). |
| Verify focused property targets/tweens | `node scripts/archive/check-feature-bundles.mjs NEW_DIRECTORY --tweens` | Extends that fixture with UI offsets, independent/gameplay clocks, cancellation, replacement, destruction/recreation and JSON-save continuation. Compares full/focused native/Wasm state and layout; records added work/state over UI/input alone. Same storage limits and CPU-only scope. |
| Verify focused audio | `node scripts/archive/check-feature-bundles.mjs NEW_DIRECTORY --audio` | Existing mixer fixture plus legacy source; complete native/Wasm state/mix and JSON-save continuation, play/stop, fades, pause and destruction/recreation. Shared cache, bounded evidence and temporary-binding cleanup; no device claim. Run `check-audio-browser.mjs` and `check-native-audio-stream.py` for shared host output regression. |
| Check crate boundaries | `python3 scripts/check-architecture.py`; optional `--json` or `--self-test` | Locked offline Cargo metadata; no compilation or source writes. Checks all workspace crates against [layer policy](../docs/architecture/architecture.md), including optional/target-specific normal, build and dev dependencies. Does not enforce semantic ownership inside modules. |
| Check handbook links | `python3 scripts/check-docs.py`; optional `--json` or `--self-test` | Checks local inline/reference links and Markdown fragments in README, root/scoped instructions, docs and this guide; ignores fenced/inline code and external URLs. No build or network access. Optional file arguments narrow the scope. It does not verify documented runtime behavior. |
| Build, test, export and browser-check a game | `engine verify --project GAME --output NEW_EVIDENCE_DIRECTORY` | SDK `verify-game.py` orchestrates public CLI calls, source/build guards, authored/live UI gates, complete declared-suite discovery (independent of change-plan limits), exact native/Wasm scenario parity and save continuation with per-case progress, fresh release export and real WebGL/WebGPU checks; retains logs and compact results. Optional authored browser hook. See [workflow and limits](../docs/guides/game-verification.md). |
| Resume verification without repeating accepted stages | `engine verify --project GAME --mode iteration --resume OLD/report.json --output NEW` | Requires matching source/tool/build identities and retained stage evidence. Failed/incomplete stages rerun. `--owned-fixture` adds bounded failure-cache retention and success cleanup. `python3 scripts/archive/check-verify-resume.py` tests rejection/retention paths without builds; `python3 scripts/archive/check-verify-resume-workflow.py --project OWNED_FIXTURE --owned-project --output NEW` performs a real interruption, resume and stale-source rejection. |
| Verify modal UI focus | `node scripts/archive/check-ui-focus.mjs NEW_DIRECTORY`; `node scripts/archive/check-ui-focus-browser.mjs --proof FIRST_DIRECTORY --output NEW_DIRECTORY` | Requires matching SDK `ui_focus` example executable and browser Wasm. Compares native/Wasm layout, shared focus and saved widget continuation; browser uses real keyboard/pointer on both backends. No game or private compiler cache. See [contract](../docs/reference/ui-focus.md). |
| Verify shared UI drag/drop | `node scripts/archive/check-ui-drag.mjs NEW_DIRECTORY`; `node scripts/archive/check-ui-drag-browser.mjs --proof FIRST_DIRECTORY --output NEW_DIRECTORY` | Requires matching SDK `ui_drag` example and browser Wasm. Exact native/Wasm recognition, delivery, saved continuation and duplicate rejection; real browser pointer input on both backends. No game or private compiler cache. See [contract](../docs/reference/ui-drag.md). |
| Exercise inventory UI composition | `node scripts/archive/check-ui-inventory-trial.mjs NEW_DIRECTORY` | Requires matching native and Wasm `ui_inventory_trial` examples; see the [build commands and trial findings](../docs/history/ui-inventory-trial.md). Extends the existing drag fixture in memory. Game-owned equip/unequip, collection rearrangement and scroll identity, modal confirmation, save continuation and stale-drop rejection are compared exactly; temporary bindings are removed in `finally`. No new game or private compiler cache. |
| Verify stylized presentation UI | `node scripts/archive/check-ui-stylized.mjs NEW_DIRECTORY`; `node scripts/archive/check-ui-stylized-browser.mjs --proof FIRST_DIRECTORY --output NEW_DIRECTORY` | Requires matching native/release-Wasm `engine_runtime --example ui_stylized` built with `--features bundled-arena` (the browser Wasm registers the arena actions its button names) and current browser Wasm. Exact complete face/bitmap/grid reports and fractional motion checkpoint continuation; real WebGPU/WebGL atlas painting, pressed/released faces, stable price-update capture and transformed form keyboard selection/editing. Uses the shared SDK cache; browser/server close in `finally`. |
| Verify virtualized collections | `node scripts/archive/check-ui-collections.mjs NEW_DIRECTORY --gzip-snapshots`; `node scripts/archive/check-ui-collections-browser.mjs --proof FIRST_DIRECTORY --output NEW_DIRECTORY` | Build the native and Wasm `ui_collections` examples with `--features bundled-arena` to match the SDK browser factory. Keep the first report with its plain or compressed traces. Checks bounded 1,000-item list/grid projection, stable IDs, item dragging through cell recycling, same/cross-collection destinations and placement, transient drag captions/markers, stale-drop rejection, live-price button capture, current-disabled activation rejection, activation save continuation and real browser wheel/key/pointer/touch input. See [collection contract](../docs/reference/ui-collections.md). Shared SDK cache only. |
| Verify anchored popups and tooltips | `node scripts/archive/check-ui-inventory-trial.mjs NEW_DIRECTORY`; `node scripts/archive/check-ui-popup-browser.mjs --proof FIRST_DIRECTORY --output NEW_DIRECTORY` | Build the [native/Wasm inventory examples](../docs/history/ui-inventory-trial.md#reproduction) with `bundled-arena` and the current SDK browser Wasm first. The oracle compares shared placement, delay, lifetime and save/reset behavior; browser checks use real pointer/focus on both backends. See [popup contract](../docs/reference/ui-popups.md). No private compiler cache. |
| Verify nested intrinsic UI | `node scripts/archive/check-ui-intrinsic.mjs NEW_DIRECTORY`; `node scripts/archive/check-ui-intrinsic-browser.mjs --output NEW_DIRECTORY [--software]` | Requires current matching SDK CLI and `web/pkg`; browser route also needs pinned Playwright Chromium with WebGL/WebGPU. Reuses the SDK build without compiling or creating game caches. Creates a manifest-free evidence fixture and publicly captures/instantiates the UI subtree with guarded idempotent retries; checks exact native/Wasm/restored layout at four viewports, hidden space, scrolling and locale-change restoration. For the instantiated browser scene append `--project FIRST_OUTPUT/project --scene instance.scene.json`; the common harness checks visible DOM rectangles and captures three viewports. Writes fresh reports/screenshots; browser/server close in `finally`. |
| Measure warm gameplay edit feedback | `python3 scripts/archive/check-serve-workflow.py --fixture EXISTING_COUNTER_FIXTURE --warm-samples 3 --keep-build-cache --output NEW_BASELINE` | Reuses the lifecycle helper with concurrent first-frame observers and timestamped build phases; compare with `--existing-project BASELINE/project --warm-samples 3 --output NEW_CANDIDATE`, then clean its single owned cache. Same build/browser prerequisites; see [method and limits](../docs/guides/warm-edit-feedback.md). |
| Verify public serve/dev lifecycle | `python3 scripts/archive/check-serve-workflow.py --fixture EXISTING_COUNTER_FIXTURE --output NEW_DIRECTORY` | Current CLI, pinned build/browser tools, POSIX process inspection and 12 GiB free. Copies existing counter source into one owned private target; checks public serve frames, dev code reload/failure/recovery on both GPU backends, parent-only shutdown and finally cleanup. See [scope](../docs/guides/serve-lifecycle.md). |
| Verify a development iteration | `engine verify --mode iteration --project GAME --output NEW_EVIDENCE_DIRECTORY` | Native gameplay/save gate first, then dev native/Wasm build, Rust/scenario tests, authored UI, exact parity/save continuation and final freshness guards. Skips release export and all browser checks; no Chromium needed. Reports `full_acceptance:false`. |
| [Replay a selected release](../docs/guides/game-verification.md#replay-the-selected-release) | `node scripts/verify-simulation.mjs --current-release --project GAME --output NEW_DIRECTORY --gzip-snapshots` | Requires the current SDK CLI and a selected, fresh release. Runs the full suite against native and Node Wasm with save continuation. Writes evidence and removes a private source copy. No build or device use. |
| Verify a native macOS project | `engine verify --target macos --project GAME --output NEW_DIRECTORY` | Shared dev tests/UI/parity/doctor, native release export, payload/CPU integrity and three real GPU processes checking pause/save/exact restoration/resume. Requires an interactive Mac and audio device. No physical-input or audible-output claim. |
| Check an existing native macOS export | `python3 scripts/verify-native.py --export PACKAGE --output NEW_DIRECTORY` | Reuses desktop integrity/save checks; no build, writes only logs/scripts/saves in fresh evidence. Does not establish project freshness by itself. |
| Verify native gameplay before Wasm | `python3 scripts/archive/check-native-first.py`; `python3 scripts/archive/check-verification-diff.py`; `node scripts/archive/check-native-verification-evidence.mjs`; `python3 scripts/archive/check-native-first-workflow.py --project OWNED_FIXTURE --owned-project --output NEW` | Fast bounds/pinning/save and bounded assertion/fault/save-difference diagnostics tests (`check-verify-game.py` also checks the child-process report path), then an existing-fixture early failure, full native/Wasm acceptance, native compiler reuse, exact-request evidence reuse and resume check. The real proof restores its temporary assertion and cleans its owned compiler cache. |
| Compare single-frame and batched Wasm verification       | `node scripts/archive/check-replay-batches.mjs`; `python3 scripts/archive/check-replay-batching.py --project OWNED_FIXTURE --owned-project --build BUILD_JSON --suite SUITE_JSON --output NEW`                                                                | Planner/message/pause controls, then alternating replay of every declared case against a current retained native/Wasm build. Requires exact saves, UI results, final snapshots and equal input coverage with fewer calls. Optional `--native-evidence INDEX` reuses guarded native results. No compilation or game edits; cleans only the owned fixture cache. See [batched replay](../docs/guides/game-verification.md#batched-wasm-replay).                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                    |
| Exercise target-aware verification | `python3 scripts/archive/check-target-verify.py --output NEW_DIRECTORY` | Minimal existing counter scaffold, iteration then full web and macOS runs, followed by a deliberate scenario failure. Requires both target prerequisites. Cleans fixture caches in `finally`; no new game. |
| Check compact feedback during a UI/VFX edit | `node scripts/archive/check-scenario-feedback.mjs --fixture EXISTING_UI_VFX_ACCEPTANCE --output NEW_DIRECTORY` | Reuses `check-ui-vfx.py` scenes/assets and current SDK CLI/Wasm. Guarded particle/UI edits, full/compact verdict equality, exact save continuation and WebGPU/WebGL frame checks. No builds/new game/cache copies; bounded small fixture assets. See [contract](../docs/guides/scenario-feedback.md). |
| Check live UI/material tuning | `node scripts/archive/check-visual-preview.mjs --fixture EXISTING_SCENARIO_FEEDBACK_OUTPUT --output NEW_DIRECTORY` | Current CLI/Wasm, npm and Chromium; reuses the prior small fixture. Exact state/save continuation, both Studio backends, pixel revert, stale/invalid rejection and separate guarded publication. Owns/closes service and browser; copies ≤16 MiB assets, no builds/cache copies/game/export. See [contract](../docs/guides/visual-preview.md). |
| Check opt-in watched-system debugging | `python3 scripts/archive/check-debug-system-watch.py` | Requires current `cargo build -p engine_cli --example debug_faults --locked`. Uses the existing fixture executable and temporary authored scenes; verifies later-writer observations, unchanged legacy tick watches, complete checkpoint/snapshot/input/hash equality with tracing off/on, retries, replay and bounded truncation. `--prepare-trials NEW_DIRECTORY` creates authored cases, a neutral brief and operation-timing wrapper without compiling a game; `--verify-trials DIRECTORY` independently checks repaired scenarios. |
| Check direct debugger-to-Studio feedback | `node scripts/archive/check-debug-handoff.mjs --url http://127.0.0.1:PORT --session EXISTING_SESSION_ID --output NEW_DIRECTORY` | Requires a running project service with matching Studio/Wasm, a paused native debugger session containing visible UI, and Chromium. Reuses that experiment on WebGPU/WebGL, checks complete state before/after screenshot, UI presence, mismatch rejection and unchanged authored data/session list. Five local preview timings per backend; no edits/builds/new sessions. Retains two PNGs and a compact report, closes owned browsers. See [handoff contract](../docs/guides/debugger.md#direct-agent-handoff-to-an-open-studio). |
| Run a fresh-agent repair pilot | `python3 scripts/dev/agent-repair-trial.py prepare --output NEW_DIRECTORY --keep-build-cache` | Baselines the existing interaction fixture on web/macOS, seeds three defects and writes a participant brief. Give that brief to an isolated agent; freeze SDK sources. `evaluate --output SAME_DIRECTORY` scores protected sources, a held-out continuation and both targets, then cleans caches. See [protocol and recorded result](../docs/history/agent-repair-evaluation.md). |
| Check an existing standalone export | `node scripts/verify-player.mjs --export PLAYER --output NEW_DIRECTORY` | No build or project service; explicit first-frame readiness, build identity, rendering/ticks, browser errors, screenshots and static asset integrity on both backends. |
| Measure native feedback batches | `python3 scripts/archive/check-native-feedback-batch.py --owned-project test-results/EXISTING_COUNTER_PROJECT --output NEW_DIRECTORY --controls` | Compares 1/10/50 warm repeated cases with one native batch, separates cold warmup and phase timings, checks isolation/save continuation and failure/cancellation/source-edit/deletion controls. Add `--mode batch --mixed-scene scenes/stress.scene.json` for alternating existing sources and per-source reference hashes. Uses the same owned fixture cache, restores temporary source edits and calls `finish_proof` in `finally`. Explicit `--keep-build-cache` only for immediate follow-up; full paired acceptance remains separate. |
| Check native feedback report processing | `python3 scripts/archive/check-native-feedback-batch-report.py PATH/TO/report.json [MORE_REPORTS...]` | Replays retained single/batch JSON and stderr through the report helpers, compares summaries and medians exactly, and rejects failed, compiling, mismatched-state or browser-build evidence. Requires adjacent raw logs; creates no project/cache and runs no compiler. This validates report tooling, not current engine behavior or performance. |
| Capture native gameplay feedback | `python3 scripts/archive/check-native-feedback-capture.py --owned-project examples/workshop-game --output NEW_DIRECTORY` | Requires current CLI, a native GPU, pinned native/Wasm tools and 12 GiB free. Checks actual PNGs, repeated and paused boundaries, unchanged state/save evidence, fresh-path controls and warm edit-to-image latency, then full paired iteration. Restores owned source edits and calls `finish_proof` in `finally`; explicit `--keep-build-cache` only for an immediate follow-up. [Contract](../docs/guides/native-feedback-capture.md). |
| Check retained dev feedback | `python3 scripts/archive/check-retained-feedback.py --owned-project DISPOSABLE_WORKSHOP --output NEW_DIRECTORY` | Start with an idle, dev-published Workshop copy, its compiler cache retired, the original build environment, and POSIX. Checks absent, empty and populated cache directories, exact Focus scenario continuation, native authoring, stale sources and damaged publications. [Retained dev builds](../docs/guides/native-feedback.md#resume-after-compiler-cache-cleanup). |
| Compare Workshop's full and focused plugin selections | `python3 scripts/verify/check-workshop-cold-profile.py --compare focused-composition --output NEW_DIRECTORY` | Two isolated native builds of the same game. Checks the selected catalog, all declared gameplay and save cases, warm scene feedback, a Rust edit and 1,000-tick completion. Repeat with `--baseline-first` in a fresh directory. [Select the feature in a copy](../examples/workshop-game/README.md#choose-the-feature-composition). |
| Compare a proposed feature boundary | `python3 scripts/verify/check-workshop-cold-profile.py --compare feature-boundary --sdk BASELINE --candidate-sdk CANDIDATE --output NEW_DIRECTORY` | Two source checkouts, a current CLI, POSIX, offline native dependencies, 12 GiB free and LLVM's Rust-aware `llvm-nm`. Compares actual catalog changes, native compiler costs and the declared Workshop suite. [Reproduce the behavior tree experiment](../docs/history/first-run-builds.md#test-a-subsystem-boundary-on-workshop). |
| Measure Workshop without 2D physics | `python3 scripts/verify/check-workshop-cold-profile.py --compare physics3d-only --sdk BASELINE --candidate-sdk CANDIDATE --output NEW_DIRECTORY` | Checks first native feedback, actual compiled solver packages, Workshop's runtime catalog and the declared gameplay/save suite. [Prepare both SDKs and reproduce the result](../docs/history/first-run-builds.md#measure-3d-only-native-feedback). |
| Time Workshop's first Wasm verification with and without 2D physics | `python3 scripts/archive/check-workshop-wasm-physics.py --output NEW_DIRECTORY` | Warm native, cold Wasm, compiler CPU time by crate, declared gameplay, HUD and save checks. Repeat with `--reverse` in a fresh directory. [Protocol and prerequisites](../docs/history/first-run-builds.md#measure-first-wasm-verification-with-3d-only-physics). |
| Compare cold native dev profiles | `python3 scripts/verify/check-workshop-cold-profile.py --output NEW_DIRECTORY` | Runs two sequential cold Workshop builds and eight warm edits per profile. Requires POSIX, offline native dependencies and 12 GiB free. Reports package CPU time and wall time spent as the only active rustc, checks gameplay observations, then cleans each private target. For large runs, use a scratch directory outside the repository and retain the JSON reports. Use `--compare dependency-incremental` to measure cache size and verify a Rust rule edit recompiles only workspace code, or `--compare features-codegen` / `--compare features-opt` for the 1,000-tick comparisons. `--compare physics-opt` also runs every declared Workshop case and save continuation while varying only the 3D physics wrapper’s dev optimization. Add `--first-frame` for a separate cold standalone Chromium launch, keyboard input and save/reload comparison. Use `--sdk` to measure a frozen SDK checkout. [First build measurements](../docs/history/first-run-builds.md#first-native-request-from-a-generated-game). |
| Measure the first native feedback request | `python3 scripts/archive/check-workshop-feedback-seed.py --output NEW_DIRECTORY` | Times identical edited Workshop rules with an empty target and with a verified dependency donor. Checks exact scenario and save results, warm reuse, and host-only copying. Requires offline Cargo dependencies, pinned wasm-bindgen and the Wasm Rust target for donor preparation. Reserves 12 GiB free before each build stage and cleans both project caches. [Native feedback](../docs/guides/native-feedback.md#use-an-existing-build-to-speed-up-the-first-request). |
| Measure repeat scene edits in one session | `python3 scripts/verify/check-workshop-feedback-session.py --check-invalidation --output NEW_DIRECTORY` | Compares 12 matched edits and save continuations on a disposable Workshop copy. Requires offline native dependencies and 12 GiB free. Add `--hud` to measure real Metal/GPU screenshots, compare all 12 PNG pairs, and check switching between CPU and GPU requests. Separately reports the first request, tests rebuild and stale-input handling, and removes the private cache. [Session protocol](../docs/guides/native-feedback.md#check-successive-scene-edits). |
| Measure scene, HUD and Rust edit latency | `python3 scripts/verify/check-workshop-edit-loop.py --output NEW_DIRECTORY` | Times three edits on a disposable Workshop copy. Requires offline Cargo dependencies, an offscreen GPU for HUD images and 12 GiB free. Checks zero content recompilation, changed pixels and fresh Rust behavior. Use `--owned-project DISPOSABLE_WORKSHOP` to measure the first scene edit against an existing dev publication in the same build environment. Use `--cases scene hud --compare-engine PREVIOUS_CLI` to alternate coordinators against one worker build. Use `--cases rust --compare-engine PREVIOUS_CLI` to compare full gameplay and save results across worker targets on matched recompilations. Add `--inspect-after-rust` to include native authoring and compare the complete inspected scene while keeping gameplay worker bytes matched. Use `--cases hud --require-publication` on a capture-capable dev build to catch recompilation starting with the first screenshot. Add `--check-invalidation` for source and dependency edits during an admitted run and replacements of both macOS executable paths. Retains requests, timings and PNGs and cleans the private cache. [Native feedback](../docs/guides/native-feedback.md#keep-scene-and-hud-edits-fast). |
| Measure native-only gameplay feedback | `python3 scripts/archive/check-native-feedback.py --owned-project test-results/EXISTING_COUNTER_PROJECT --mode native --output NEW_DIRECTORY` | Temporarily edits an owned existing counter fixture, measures compilation plus assertions/save continuation, checks same-size/mtime edits and failed compilation, restores source and cleans its cache in `finally`. `--mode paired` measures the ordinary scenario route; explicit `--keep-build-cache` only for an immediate follow-up. Shared-host timing limits and API contract: [native feedback](../docs/guides/native-feedback.md). |
| Check live gameplay UI headlessly | `python3 scripts/archive/check-live-ui-feedback.py --owned-project examples/workshop-game --output NEW_DIRECTORY` | Current CLI, pinned native/Wasm tools and 12 GiB free. Declared Focus HUD and interactive-panel states at three viewports, paused/save boundaries, failure controls and complete declared-suite native/Wasm UI/state parity. Native steps preserve browser publication selection; proof cleans its private cache in `finally`. No device rendering claim. [Contract](../docs/guides/scenario-feedback.md#observe-live-ui-at-input-boundaries). |
| Check authored UI before Wasm | `python3 scripts/archive/check-native-ui-layout.py --owned-project examples/workshop-game --output NEW_DIRECTORY` | Requires a current CLI, pinned native/Wasm tools and 12 GiB free. Reuses Focus HUD at desktop/portrait/landscape sizes, guarded break/repair, stale guards, batch timing and complete no-startup Wasm layout/input comparisons; finishes the complete declared iteration suite. Restores fixture bytes and cleans the private cache in `finally`; `--keep-build-cache` is only for an immediate follow-up. No GPU/device evidence. [Contract](../docs/guides/native-authoring.md#check-authored-ui-before-wasm). |
| Check Workshop suite evidence guards | `python3 scripts/archive/check-workshop-suite.py` | CPU-only controls: added scenarios are accepted only with complete evidence; missing required cases, duplicate declarations and missing save comparisons fail. No build/cache/device effects. |
| Wire gameplay contracts before Wasm | `python3 scripts/archive/check-native-authoring.py --owned-project examples/workshop-game --output NEW_DIRECTORY` | Requires a current CLI, pinned native/Wasm tools and 12 GiB free. Uses the existing Focus fixture for native discovery, source inspection, guarded edits, stale/context/catalog conflicts and durable retries, then native feedback and complete paired iteration. Temporarily edits and restores owned fixture source, keeps browser selection unchanged during native operations, and cleans the private cache in `finally`. Use `--keep-build-cache` only for an immediate follow-up. [Contract](../docs/guides/native-authoring.md). |
| Measure gameplay Rust edits | `python3 scripts/archive/performance-build.py --fixture EXISTING_COUNTER_PROJECT --output NEW_DIRECTORY/build.json --samples 5 --require-packaging-overlap` | Copies existing source only, warms one private dev cache, then measures actual speed edits through coherent native/Wasm publication and exact replay. Records phase timings, same-build save continuation, old-build save rejection and compiler failure recovery. `--require-packaging-overlap` checks bindgen/native phase overlap; `--baseline-engine RETAINED_CLI` alternates paired edits against another orchestrator on the same current SDK and private cache. Cleans the owned cache in `finally`; `--keep-build-cache` retains it for a browser follow-up. `--project` instead uses an explicitly disposable warm project and leaves its edits/cache. Browser feedback is measured separately with `scripts/archive/measure-edit-to-play.mjs`; see [gameplay edit loop](../docs/history/performance.md#gameplay-code-edit-loop--2026-10-19). |
| Measure the warm verification loop | `python3 scripts/archive/check-verification-loop.py --project GAME --output NEW_DIRECTORY [--baseline PREVIOUS_REPORT.json]` | Run one ordinary iteration first. Measures three complete public iteration runs, requires reused builds and already-built Rust tests, checks unchanged authored inputs/coverage, and reports stage medians. `--target web` or `--target macos`; no devices. May compile if stale, but rejects that sample as warm evidence. Does not edit or clean the supplied project; disposable proof owners must clean its cache afterward. |
| Measure authored UI batching | `python3 scripts/archive/check-ui-layout-batch.py --project CURRENT_PROJECT --discovery DISCOVERY.json --policy UI_POLICY.json --output NEW_DIRECTORY` | Requires a current selected build and original discovery/policy from verification. Three single/batch timing samples with complete result equality, actual batched verifier, stale/invalid controls and a tiny source-only oversized-panel fixture. Never compiles, edits or cleans the supplied project; creates no Cargo cache. |
| Verify stable build settings and reuse | `python3 scripts/archive/check-build-settings.py --fixture EXISTING_COUNTER_PROJECT --output NEW_DIRECTORY`; `--self-test` checks its manifest edit without building | Copies bounded existing source only. Real native/Wasm build, caller job variants, independently logged no-compile reuse, every logged Cargo child using `--target-dir`, no `CARGO_TARGET_DIR` and no project path in any `CARGO_*` variable, `ENGINE_BUILD_JOBS` leaving build identity and reuse unchanged while the child gets `build.jobs=N`, `invalid_build_jobs` before any compile, source/lock/configuration invalidation, and iteration/save parity. Cleans the single private cache after children exit; `--keep-build-cache` only for immediate follow-up. See [settings](../docs/architecture/build-identities.md#stable-project-build-settings). |
| Measure first project builds | `python3 scripts/archive/check-first-run-builds.py --fixture EXISTING_COUNTER_PROJECT --output NEW_DIRECTORY` | Copies bounded existing sources only; whole-command native/Wasm phase timings, Cargo counts, exact declared-suite replay and native/Wasm JSON save continuation, payload/cache bytes and final freshness. Optional `--cache-source COMPLETED_DONOR` exercises private dependency seeding; `--keep-build-cache` retains the owned donor for a paired run. No new game, shared target, tool installation or browser claim. `check-first-run-browser.mjs --url LOCAL_SERVICE --build-id ID --output NEW_DIRECTORY` separately checks both backends' first submission. See [protocol and limits](../docs/history/first-run-builds.md). |
| Test Wasm-only cache seeding after native feedback | `python3 scripts/archive/check-workshop-wasm-seed.py --output NEW_DIRECTORY` | Requires the [experimental CLI patch and benchmark setup](../docs/history/first-run-builds.md#wasm-only-seeding-after-native-feedback). Times two Workshop iteration runs, checks executable and state hashes, samples disk use and cleans both caches. |
| Rebuild the bundled browser runtime | `./scripts/build-web.sh` | Uses the pinned Rust/bindgen versions; generates `web/pkg`. Pair with a fresh native CLI after runtime changes. |
| Replay and capture many frames headlessly | `node scripts/capture-batch.mjs --request FILE --output NEW_DIRECTORY` | Restores a retained native/Wasm debugger bundle into bounded warm workers, runs unpaced fixed ticks and captures only requested offsets. Optional complete native endpoint snapshot/save comparison; verified publication, PNG hashes, timings and cancellation. No build or service required; temporary web staging is removed. See [batch capture](../docs/history/batch-capture.md). |
| Check batch replay speed and isolation | `node scripts/host/check-capture-batch.mjs --request FILE --output NEW_DIRECTORY` | Reuses 2–8 existing fixture jobs with native endpoint bundles. Cold/warm/two-worker runs must match complete endpoints and PNG bytes; checks output budget, deadlines, cancellation, state/save and signed-zero mismatches, plus oracle-free simulation. Reports phase timings; optional `--max-finish-boundary-ms N` gates warm serial endpoint boundary p95. Retains screenshots and compact acceptance evidence; no compiler caches. Without arguments, runs admission tests only. |
| Verify suite pinning and capture during source edits | `python3.11 scripts/archive/check-pinned-tooling.py --project EXISTING_COUNTER_FIXTURE --output NEW_DIRECTORY` | Uses one existing POSIX manifest fixture with an `advance` action, a shape and one-line `tests` declaration. Builds one current native/Wasm publication in its required private target; tests source/test-file/guarded-scene edits during admitted suites, then complete native endpoint parity and repeatable GPU captures on both backends while the authored scene differs. Restores fixture source/scene edits in `finally`; retains immutable publications/evidence. Measure and explicitly clean the generated private target after all children exit. No new game or shared-target override; `--skip-build` only reuses an already current matching publication. |
| Inspect SDK build storage | `python3 scripts/inventory-sdk-target.py --details [--include-example-twins]` | Lists outdated SDK libraries, tests and examples. The optional scan also finds matching Cargo copies of examples. [Review usage and limits](../docs/guides/build-storage.md#ordinary-development) before pruning. The inventory is read-only. |
| Inspect or clean completed project builds | `python3 scripts/clean-build-artifacts.py --project PROJECT [--apply]` | Dry-run by default. Offline POSIX cleanup with locks and `lsof`: removes compiler caches, retains selected builds plus two recent publications per profile. Historical debugger/change pins preserve all publications. Sources, reports, saves and exports remain. See [storage policy](../docs/guides/build-storage.md). |
| Bound test evidence and retire old compiled packages | `python3 scripts/clean-test-artifacts.py [--check or --apply]` | `--check` enforces an 8 GiB maintenance budget; no flag previews retirement of compiled payloads in runs inactive for seven days. `--apply` requires idle runs, records SHA-256 receipts, and preserves reports, fixtures, saves, media and recent/pinned packages. Shared Python proof preflights check the budget. Run `python3 scripts/archive/check-evidence-storage.py` for safety tests; see [retention](../docs/guides/build-storage.md#retaining-test-evidence-and-old-packages). |
| Verify shared resource loading and lifetime | `python3 scripts/archive/check-resource-loading.py --output NEW_DIRECTORY` | Use `--content-only` for CPU validation of the three-scene package without a desktop session. The full check requires matching native/CLI/Wasm builds, an interactive GPU/audio desktop and Chromium. It covers cancelled travel, repeated ownership and residency and exact browser save continuation on WebGPU/WebGL; delayed/corrupt HTTP controls use the real Wasm ledger. The browser proof also checks large texture/mesh transfer budgets, partial cancellation and exact staged/synchronous pixels. Reuses SDK target, no new game; child groups and proof cleanup in `finally`. `--skip-build` is iteration only. See [resource contract](../docs/architecture/resource-loading.md). |
| Verify world asset preloading | `cargo run -p engine_runtime --features bundled-arena --example world_preload --locked -j2 > test-results/world-preload-native.json`, then `node scripts/archive/check-world-preload-browser.mjs --native test-results/world-preload-native.json --output NEW_DIRECTORY` | Requires matching native and `web/pkg` builds and Chromium with WebGL/WebGPU; dev builds suffice. Small authored world fixture, no game/project clone or compiler cache. Exact native/Wasm transition/save comparison, slow/failed fetches, stable repeated residency, real shipped player stepping during prefetch. Writes only report/screenshots; closes browser/server in `finally`. `node scripts/host/check-world-preload.mjs` supplies deterministic budget/cancellation/stream-corruption controls and runs in `test:host`. |
| Verify sprite/tile camera culling | `node scripts/browser/check-sprite-culling-browser.mjs --output NEW_DIRECTORY [--web WEB_DIR] [--reference BASELINE_DIRECTORY]` | Requires release `web/pkg` and Chromium with both WebGL/WebGPU. Isolated 50,157-quad source, orthographic/perspective/panned/empty views, secondary-view aspect, offscreen asset errors and exact unchanged state/checkpoint. Retains screenshots, work counters and 50 CPU draw-submission timings after 15 warmups; optional reference requires exact state/checkpoint/pixel hashes. No authored writes. Parent directory must exist. See [measurement limits](../docs/history/performance.md#sprite-and-tile-camera-culling--2026-10-11). |
| Verify the interaction recipe and real browser input | `node scripts/archive/check-interaction-recipe.mjs NEW_DIRECTORY` | Reuses SDK native/release-Wasm example caches; exact full saves, real Chromium/WebKit keyboard events through shipped GameHost, Rust/DOM HUD, IndexedDB save roundtrip and exact native replay of captured samples. Requires 12 GiB free, pinned bindgen and Playwright browsers; closes browsers/server in `finally`. No game project or GPU-renderer claim. See [interaction recipe](../docs/guides/interaction-recipe.md). |
| Measure a macOS package | `python3 scripts/archive/check-desktop-performance.py --output NEW_DIRECTORY [--baseline PACKAGE --fixture-project RETAINED_FIXTURE]` | Current CLI/release Wasm, 12 GiB free and an unlocked interactive Mac. Publicly authors a 165-entity stress fixture, exports, checks exact native/packaged-Wasm state and save continuation, then measures three native WKWebView processes after warmup. Optional alternating comparison rejects CPU p50/p95 regression above 10%. Removes its owned shell cache in `finally`; `--keep-build-cache` explicitly retains it for a follow-up. Reports/packages/saves stay. See [packaged measurement scope](../docs/guides/desktop-exports.md#packaged-performance-on-macos). |
| Check authored sources and local target prerequisites | `engine doctor --project ROOT --target web` (or `--target macos --backend native`) | Read-only, current selected application required; never builds or runs startup. Bounded structured diagnostics, no evidence directory or project compiler cache. Repeatable small fixture: `cargo test -p engine_cli --test it --locked -j2 -- project_doctor::`; local HTTP socket required. See [doctor](../docs/guides/project-doctor.md). |
| Verify the native Rust desktop player | `python3 scripts/browser/check-native-player.py --output NEW_DIRECTORY` | Interactive macOS/Windows desktop, GPU/audio device, pinned Rust/Wasm/bindgen, Node and 12 GiB free. Reuses SDK caches for a small fixture; opens an actual native wgpu window, scripts shipped input/UI adapters, checks nonzero OS audio callbacks, saves/relaunches/loads and compares exact complete Wasm replay. Retains reports/saves/bindings and runs proof cleanup in `finally`; no new game or private target. `--skip-build` reuses binaries without establishing freshness. Scripted input is not physical device evidence; no pixel/audio-sample parity or performance claim. See [native contract](../docs/guides/native-player.md). |
| Verify desktop packaging and saved continuation | `python3 scripts/verify/check-desktop-export.py --backend native --output NEW_DIRECTORY` | Uses the public export, relocates and verifies the package, and runs three native processes for save/load/resume. Requires a current CLI and matching browser build for shared content staging. Omit `--backend native` to check the existing WebView player. `--project ROOT --scene PATH` selects an existing custom factory; its owner must finish cache cleanup after the proof. Reports, saves and packages are retained. |
| Verify headless native GPU readback | Included in `python3 scripts/browser/check-native-player.py --output NEW_DIRECTORY` | Uses the same verified fixture/package and game factory. Creates no Tao window/event loop or surface for its separate `--offscreen` script. Checks odd-width RGBA row padding against PNG pixels, repeated image hashes, fractional entity/world-UI poses, exact native/Wasm state and fresh-path/bounds negative controls. Retains PNGs and receipts under `offscreen/`; device support is host-specific. See [offscreen capture](../docs/guides/native-offscreen.md). |
| Verify Signal Run observations | `node scripts/verify/check-signal-animation.mjs --output NEW_DIRECTORY --gzip-snapshots`, then `check-signal-navigation.mjs` and `check-audio-games.mjs --game signal` with separate output directories | Requires current native and Wasm project builds. Checks [component reads](../docs/guides/game-verification.md#reading-one-live-component) against complete snapshots, native/Wasm equality and save continuation. Omit `--gzip-snapshots` for plain JSON. |
| Check the navigation overlay and saves | `node scripts/browser/check-navigation-browser.mjs --backend all --output NEW_DIRECTORY --gzip-snapshots` | Drives browser keyboard events through Signal Run on WebGPU and WebGL. Compares every input and navigation frame, complete captured states and save continuations. The flag stores each route in `runs[].trace_file.path` alongside compressed captures and saves. Omit it for plain JSON and inline `runs[].trace`. |
| Verify live observations and saves | `node scripts/host/check-verification-snapshots.mjs` for local controls. For an existing build run `node scripts/verify/check-audio-games.mjs --game lab --output NEW_DIRECTORY --gzip-snapshots` | Choose `lab`, `signal` or `tactics`. Lab drives movement with the [course resource](../docs/guides/game-verification.md#reading-one-live-resource), transform and motor. All three check overlapping voices, music fades, victory, and three 60-tick save continuations. |
| Compare Signal Run release Wasm | `node scripts/dev/benchmark-signal-wasm.mjs BEFORE_BUILD_DIR AFTER_BUILD_DIR NEW_REPORT.json [--phases] [--chromium] [--reads]` | Runs three paired District missions on two trusted release publications in Node, compares full snapshots and verifies same-build save continuation. Add `--phases` for an instrumented pair, `--chromium` for three browser pairs checked against Node or `--reads` for candidate observation costs. No builds or rendering. [Method and limits](../docs/history/performance.md#signal-run-simulation). |
| Compare playtest digest cost | `node scripts/dev/benchmark-signal-wasm.mjs BEFORE_BUILD_DIR AFTER_BUILD_DIR NEW_REPORT.json --digests [--chromium] [--native]` | [Times the state hash](../docs/history/performance.md#timing-replay-digests) on 160 District inputs, checks each digest against a full snapshot and restores saves. Use trusted releases. `--native` runs both published binaries on that recording and times the complete CLI replay separately. |
| Compare packaged simulation CPU | `node --expose-gc scripts/archive/benchmark-packaged-simulation.mjs BASELINE_PACKAGE CANDIDATE_PACKAGE NEW_REPORT.json` | Requires two trusted, verified desktop exports of the same scene and Node; no builds or browser. Five pairs use 240 warmup/measured ticks per side in alternating 12-tick batches, require exact complete final states, and retain phase timings. Parent directory must exist; refuses an existing report. Passing means valid samples/state equality, not an automatic speedup. See [method and limits](../docs/history/performance.md#identical-animation-decoding--2026-10-16). |
| Compare UI sizing work | `python3 scripts/archive/compare-ui-text-work.py --baseline OLD_UI_TEXT --candidate NEW_UI_TEXT --output NEW_DIRECTORY` | Build and retain both `engine_features --example ui_text` native dev executables from identical fixture sources before timing. Three alternating pairs reuse the existing four-node UI fixture, compare complete layouts/checkpoints and gate requested allocation reductions in validation, layout and ticks. For a focused change, `--improve-stage layout` requires both layout metrics to decrease while other stages must not regress; repeat the flag for more stages. Gate negative controls: `python3 scripts/archive/test_compare_ui_text_work.py`. No compilation or devices; timings include host preemption. Exact native/Wasm check: `CARGO_BUILD_JOBS=2 node crates/engine_features/examples/verify_ui_text.mjs`. [Measurement scope](../docs/history/performance.md#dimensions-only-text-sizing--2026-11-13). |
| [Compare retained builds on a suite](../docs/history/performance.md#compare-retained-releases) | `node scripts/dev/compare-runtime-replay.mjs --project ROOT --baseline BUILD_JSON --candidate BUILD_JSON --baseline-evidence SIMULATION_DIR --candidate-evidence SIMULATION_DIR --output NEW_DIRECTORY` | Use passing direct-native reports. Supports compressed release evidence, world sessions, platform input and same-build saves. Separates profiling from 1–5 paired Node runs. Check `same_wasm` before interpreting timings. No compilation or package changes. |
| Compare native runtime performance | `python3 scripts/archive/compare-runtime-performance.py --baseline BASELINE_DIR --candidate CANDIDATE_DIR --output NEW_DIRECTORY` | Three alternating pairs of retained `runtime_hotpaths_bench` and `sprite_animation_bench` executables. Use `--runtime-only` to skip the sprite binary and compare full ticks, validation, throughput and presentation. Both versions must use the same benchmark source, including flat and sixteen-level hierarchy presentation. No builds during timing; exact full state equality required. Fresh output only. See [method and build prerequisites](../docs/history/performance.md#validation-lookup-and-diagnostic-allocation--2026-10-16). |
| Compare retained native simulation profiles | `python3 scripts/archive/compare-profile-performance.py --baseline BEFORE --candidate AFTER --project FIXTURE --request PROFILE.json --output NEW_DIRECTORY` | Pass two native CLIs, or add `--release-builds` for trusted project release directories. Use a **non-manifest** fixture so both runs cannot dispatch to the same selected worker. Five alternating pairs check executable hashes, workload, catalogs, schedules and full reference digests. Retains profiles and paired median/p95 changes. [Signal Run example and interpretation](../docs/history/performance.md#comparing-retained-native-releases). |
| Verify time domains and timers | `node scripts/archive/check-entity-lifecycle.mjs NEW_DIRECTORY --time-domains` | SDK native/release Node-Wasm fixture, exact checkpoints/snapshots and six-step continuation at eight observations: fractional scale, pause, cancellation, repetition, acknowledgement and lifetime expiry. Requires 12 GiB free and pinned bindgen; uses the SDK cache, creates no game project. No browser/GPU claim. See [time domains](../docs/architecture/time-domains.md). |
| Verify hierarchy and retained spatial propagation | `node scripts/archive/check-entity-lifecycle.mjs NEW_DIRECTORY --hierarchy-spatial` | SDK native/Node-Wasm proof, exact bitwise hierarchy oracle, full-vs-retained queries and eight checkpoints with four continuation ticks. `cargo build -p engine_core --example hierarchy_spatial --release --locked`, then run `target/release/examples/hierarchy_spatial --bench` after builds stop for paired consumer timings and deterministic work assertions. No new game or GPU claim. See [core contract](../docs/architecture/core-primitives.md). |
| Verify budgeted 3D navigation | `node scripts/archive/check-navigation-budgeted.mjs NEW_DIRECTORY` | Shared SDK release native/Node-Wasm complete snapshots and solver checkpoints across eight small trials; quota/capacity, cancellation, geometry, lifetime, pause/inactivity and saves. Requires 12 GiB free and pinned bindgen; writes compressed reports, no private game cache. `navigation_budgeted_bench` separately measures complete CPU tick peaks and planning delay. See [contract](../docs/reference/navigation-budgeted.md). |
| Verify indexed 3D navigation scaling | `node scripts/archive/check-navigation-scaling.mjs NEW_DIRECTORY` | Shared SDK release native/Node-Wasm queries at 16/64/256/512 regions, zero native allocations for valid mesh checks, original complete-route digests, query allocation bounds, saved-bake reconstruction and existing complete physical traversal/save fixtures. Requires 12 GiB free and pinned bindgen; writes compressed reports. CPU-only; no game or private cache. See [search contract](../docs/reference/navigation.md#indexed-route-searches). |
| Verify budgeted physical 2D navigation | `node scripts/archive/check-navigation2d-budgeted.mjs NEW_DIRECTORY` | Shared SDK native/Node-Wasm fixture, exact complete solver checkpoints, running/pending saves, pause, request/map cancellation and owner cleanup. Requires 12 GiB free and pinned bindgen; no game or private target. See [contract and measurement commands](../docs/reference/navigation2d-budgeted.md). |
| Verify shared destination 2D navigation | `node scripts/archive/check-navigation2d-shared.mjs NEW_DIRECTORY` | Shared SDK native/Node-Wasm fixture with exact complete checkpoints, partial searches, cancellation, field eviction and served-route restoration. Requires 12 GiB free and pinned bindgen; writes compressed complete fixture JSON. [Contract and benchmark](../docs/reference/navigation2d-shared.md). |
| Verify runtime composition | `node scripts/archive/check-composition-scaling.mjs NEW_DIRECTORY` | Shared SDK native/release Node-Wasm proof of 8/32/64 actors navigating, animating and using owned timers through deferred destruction and five save points. Complete per-tick state and restored continuation; 12 GiB free and pinned bindgen, no game/private cache/device claim. See [composition scaling](../docs/history/composition-scaling.md). |
| Compare composed runtime costs | `python3 scripts/archive/compare-composition-scaling.py --baseline RELEASE_EXECUTABLE --candidate RELEASE_EXECUTABLE --output NEW_DIRECTORY --gzip-snapshots` | Retain two `composition_scaling_bench` executables from identical fixture sources. The check alternates three pairs, verifies complete state, and reports paired timing differences by lifecycle stage. Use `--candidate-first` to reverse the order or pass the same binary twice to measure noise. See [protocol and limits](../docs/history/composition-scaling.md#native-performance). |
| Attribute immutable validation costs | `target/release/examples/composition_validation_bench --samples 100 > NEW_REPORT.json` | Build the current release diagnostic first using the shared SDK target. Unchanged 8/32/64 composition fixture at tick 16; separate elapsed/allocation samples for projection, model/world checks, component probes and 15 indexed restore callbacks plus their ordered pass. Indices belong to the exact built engine, not stable callback names. Pure/read-only callbacks repeat; complete frozen-state guards stay outside timing. No builds during measurement. See [commands, guards and scope](../docs/history/composition-scaling.md#immutable-validation-attribution). |
| Verify tracked spatial overlaps | `node scripts/archive/check-entity-lifecycle.mjs NEW_DIRECTORY --spatial-overlaps` | Shared SDK native/Node-Wasm proof of enter/exit delivery, sampled membership, lifetime cancellation, pause and exact saved continuation. Requires 12 GiB free and pinned bindgen. No game project or private compiler cache. See [tracked overlaps](../docs/reference/spatial-overlaps.md). |
| Verify swept trigger intervals | `node scripts/archive/check-entity-lifecycle.mjs NEW_DIRECTORY --swept-triggers` | Shared SDK native/Node-Wasm proof of fast crossings, moving targets, teleport resets and exact saved continuation. Requires 12 GiB free and pinned bindgen; no game or private compiler cache. See [swept triggers](../docs/reference/swept-triggers.md). |
| Verify camera composition | `node crates/engine_features/examples/verify_camera_composition.mjs NEW_DIRECTORY`; `node scripts/archive/check-follow-camera-browser.mjs --output NEW_DIRECTORY` | Shared SDK native/Wasm checkpoint parity, then actual WebGPU/WebGL camera transition, pause and save rendering. Requires matching CLI/Wasm; no game or private target. See [camera composition](../docs/reference/camera-composition.md). |
| Verify final camera obstruction | `node crates/engine_physics/examples/verify_camera_composition_obstruction.mjs NEW_DIRECTORY`; `node scripts/archive/check-follow-camera-browser.mjs --output NEW_DIRECTORY` | Bounded native/Wasm obstruction/recovery/save proof, then actual WebGPU/WebGL protected-camera frames. Reuses the SDK target; see [final obstruction](../docs/reference/camera-obstruction.md). |
| Verify GPU loss reconstruction | `node scripts/archive/check-device-recovery.mjs --output NEW_DIRECTORY` | Requires current SDK `web/pkg` with recovery bindings and pinned Chromium supporting WebGPU/WebGL. Uses one generic shape, destroys/loses each backend, admits a new renderer and checks subsequent submissions plus exact checkpoint equality. No game, Cargo build or private cache; writes a compact report and closes its local HTTP server/browser in `finally`. `node scripts/host/check-renderer-recovery.mjs` is the controlled host-only counterpart. Native recovery is injected by `check-native-player.py`, including exact runtime observation and held-key/save continuation checks. See [device recovery](../docs/architecture/device-recovery.md). |
| Verify ordinary transform constraints | `node crates/engine_features/examples/verify_transform_constraints.mjs NEW_DIRECTORY`; `node scripts/archive/check-transform-constraints-browser.mjs --output NEW_DIRECTORY` | Shared SDK native/Wasm complete-state proof, then matching stock CLI/Wasm with real WebGPU/WebGL aim/follow and linear/angular damped momentum, target reversal/expiry/reset, save continuation and draw purity. Fresh output and 12 GiB free; no game or private target. See [contract](../docs/reference/transform-constraints.md). |
| Verify spatial paths and saved followers | `node scripts/archive/check-spatial-paths.mjs NEW_DIRECTORY` | Shared SDK native/release Node-Wasm fixture; complete XY/XYZ motion, pause, source/owner lifecycle and JSON-restored continuation. Requires 12 GiB free and pinned bindgen; compressed traces, no game/private target/device claim. See [contract](../docs/reference/spatial-paths.md). |
| Verify shared action lifetimes | `node scripts/archive/check-ownership-scopes.mjs NEW_DIRECTORY` | Shared SDK native/Node-Wasm proof with eight cases and eight complete restored boundaries each: nested cancellation, sibling isolation, timer/message/job/command composition, owner reuse, pause, capacity and release. Requires 12 GiB free and pinned bindgen; gzip traces, no game/private target or device claim. See [ownership scopes](../docs/architecture/ownership-scopes.md). |
| Check semantic hash allocation work | Build `cargo build --release --locked -j2 -p engine_core --example canonical_hash_bench`, then run `target/release/examples/canonical_hash_bench > NEW_REPORT.json` | Alternating frozen-oracle/candidate samples, exact digests and allocation gates including empty/scalar controls. Shared SDK target; wait for builds to stop before timing. No FPS claim. See [runtime work](../docs/history/runtime-validation-work.md). |
| Check replay digest allocations | `target/release/examples/canonical_hash_bench --scene-digest` after the build above, then `cargo run --locked -j2 -p engine_features --example animation_validation_allocations -- --rig-digest` | Compares live digests with independent full snapshots in a 256-actor scene and the existing Signal Run rig. Uses the shared SDK target. See [replay digests](../docs/history/runtime-validation-work.md#replay-digests). |
| Measure atomic staging phases | `python3 scripts/archive/check-atomic-staging.py --output NEW_DIRECTORY` | Shared SDK release core test binary; 1/8/32 edits through 4,096 entities, phase timing/allocation counters and exact checkpoint/save continuation. Optional `--baseline-executable PATH` alternates before/after runs. Fresh output, 12 GiB free; no game/private target or FPS claim. See [measurement contract](../docs/history/atomic-staging-performance.md). |
| Verify read-only atomic preconditions and timed actions | `node scripts/archive/check-atomic-read-guards.mjs NEW_DIRECTORY` | Shared SDK native/Node-Wasm complete-state continuation for captured dependencies, absence/null, conflicts, incarnation safety, pause/cancellation and actual JavaScript pending-save transport; also repeated timed-gate refresh/completion and scope retirement. See the [timed action example](../docs/history/timed-gate-trial.md). Compressed traces, no game/private target/device claim. See [atomic commands](../docs/architecture/atomic-commands.md#read-only-preconditions). |
| Verify typed atomic component edits | `node scripts/archive/check-atomic-components.mjs NEW_DIRECTORY` | Shared SDK native/Node-Wasm proof of component-local conflicts, preserved unrelated movement, insert/remove, cancellation and complete save continuation. Compressed traces; release `atomic_components_bench` compares whole-entity/component staging without a game or private target. See [atomic commands](../docs/architecture/atomic-commands.md). |
| Verify atomic runtime batches | `node scripts/archive/check-atomic-commands.mjs NEW_DIRECTORY` | Shared SDK native/Node-Wasm proof of mixed entity/resource/message commit, rejection, owner cancellation and complete save continuation. Compressed traces; no new game/private target or device claim. See [atomic commands](../docs/architecture/atomic-commands.md). |
| Verify scoped scalar composition | `node scripts/archive/check-value-modifiers.mjs NEW_DIRECTORY` | Shared SDK native/Node-Wasm proof of ordered contributions, scoped cancellation, base changes, owner expiry and complete restored continuation. Compressed traces; no game/private target. See [value modifiers](../docs/architecture/value-modifiers.md). |
| Verify resumable jobs and spatial volumes | `node scripts/archive/check-entity-lifecycle.mjs NEW_DIRECTORY --jobs-volumes` | Shared SDK native/Node-Wasm graph-search fixture: operation quotas, captured volume overlaps, cancellation/revision replacement, pause and exact checkpoint continuation. Requires 12 GiB free and pinned bindgen. No new game/private compiler target, GPU or wall-time latency claim. See [jobs](../docs/architecture/runtime-jobs.md) and [volumes](../docs/reference/spatial-volumes.md). |
| Verify parallel captured runtime jobs | `node scripts/archive/check-parallel-jobs.mjs NEW_DIRECTORY` | Shared SDK native/Node-Wasm complete checkpoints: one vs four host workers, running/pending restore, cancellation, replacement, owner expiry and atomic callback failure. Wasm takes the serial fallback. Requires 12 GiB free and pinned bindgen; defaults `CARGO_BUILD_JOBS=2`. No private game build or GPU claim. |
| Benchmark captured runtime jobs | `cargo run --release -p engine_core --example parallel_jobs --locked -j2 -- --benchmark` | Reuses the SDK release target. Emits full-boundary CPU timings for small and expensive integer captures, one warmup and five alternating-order samples for one vs four workers, with exact result checks. Includes queue/validation/thread overhead; small captures may regress. Timing is diagnostic and excluded from native/Wasm equality. |
| Verify typed queries and checked deferred commands | `node scripts/archive/check-entity-lifecycle.mjs NEW_DIRECTORY --query-commands` | Shared SDK native/Node-Wasm fixture, complete checkpoint/snapshot equality, independent changed-only cursors, deferred edits, cancellation and save continuation. Requires 12 GiB free and pinned bindgen; no game or browser/GPU claim. Build `cargo build -p engine_core --example query_bench --release --locked`, then run `target/release/examples/query_bench` after builds stop for five alternating read-selection allocation/work comparisons. See [contract](../docs/architecture/typed-queries.md). |
| Verify data-sharing primitives | `node scripts/archive/check-entity-lifecycle.mjs NEW_DIRECTORY --data-primitives` | Reuses the SDK target for a core-only native/Node-Wasm fixture: incremental cursors, checked writes, relationship lifetime policies, spatial observations and exact JSON save continuation. No game project or GPU/browser claim. Requires 12 GiB free and pinned bindgen. See [contracts](../docs/architecture/core-primitives.md#data-sharing-primitives). |
| Verify combined core primitives | `node scripts/archive/check-entity-lifecycle.mjs NEW_DIRECTORY --core-primitives` | SDK native/release Node-Wasm exact checkpoints, independent subscribers, domain processing, activation, queries, reparenting and save continuation; no game project. Requires 12 GiB free and pinned bindgen. See [core contracts](../docs/architecture/core-primitives.md). |
| Verify input contexts and buffers | `node scripts/archive/check-entity-lifecycle.mjs NEW_DIRECTORY --input-contexts`, then `node scripts/archive/check-input-contexts-browser.mjs NEW_BROWSER_DIRECTORY` | SDK native/release-Wasm exact saves and continuation, real browser keyboard through GameHost/Rust mapping, controlled gamepad samples and full native replay of captured snapshots. Requires 12 GiB free for builds and pinned bindgen/Playwright; no new game or private cache. See [input contract](../docs/reference/input-contexts.md). |
| Verify controller ownership and rebinding | `node scripts/archive/check-controllers.mjs NEW_DIRECTORY`, then `node scripts/archive/check-controller-input-browser.mjs NEW_BROWSER_DIRECTORY` | Shared native/Wasm routing, guarded preferences, feedback checkpoint continuation and malformed-save rejection. The browser check requires fresh `web/pkg` and exercises GameHost/Rust UI with controlled Gamepad API observations. Native device injection and save/relaunch are in `check-native-player.py`. Reuses SDK targets; no physical controller or rumble-motor claim. See [controller contract](../docs/reference/controller-input.md). |
| Verify paused browser processing | `node scripts/archive/check-core-primitives-browser.mjs NEW_DIRECTORY NATIVE_REPORT` | Run the combined core proof first; pass its `native.json`. Uses the resulting release fixture Wasm, real Chromium DOM clicks, local storage and shipped clock accounting. Checks pause/save/load/resume against native output. Fresh report/bindings directory; no GPU or standalone IndexedDB-envelope claim. |
| Verify runtime entity lifecycle | `node scripts/archive/check-entity-lifecycle.mjs NEW_DIRECTORY` | SDK native/release-Wasm fixture, complete checkpoint/presentation equality, prefab wildcard bindings, atomic reference repair, 2D/3D same-UUID recreation and save continuation. Add `--deferred` for queued spawning/destruction, incarnation-owned cancellation, pause and exact pending/result save restoration. Requires 12 GiB free and pinned bindgen. Fresh evidence directory; no disposable project/cache, browser or GPU claim. See [lifecycle](../docs/architecture/entity-lifecycle.md). |
| Verify objectives, run flow and browser restart | `node scripts/archive/check-game-flow-recipe.mjs NEW_DIRECTORY` | Extends the same two-switch fixture, reuses SDK native/release-Wasm cache; exact checkpoints and native replay of Chromium/WebKit physical input, real save/load buttons and IndexedDB across page reloads. Tests won/failed/held-restart saves and no duplicated effects. Requires 12 GiB free, pinned bindgen and Playwright; closes browsers/server in `finally`. No new game or GPU claim. See [game flow](../docs/guides/objective-game-flow.md). |
| Verify the controllable character recipe | `node scripts/archive/check-controllable-character.mjs NEW_DIRECTORY` | Builds one SDK native/release-Wasm example using the warm cache; exact full checkpoints, mapped input, collision, sprite/camera/HUD, pause and respawn saved continuation. Requires 12 GiB free and pinned bindgen; fresh evidence directory, no game project or disposable cache. Headless; no browser/GPU claim. See [recipe](../docs/guides/controllable-character.md). |
| Verify contact reversal and recovery | `node crates/engine_runtime/examples/verify_contact_motion.mjs NEW_DIRECTORY` | Existing native-dev/release-Node-Wasm fixture: separation, tangency, rotating re-entry, explicit recovery and saves. Shared SDK cache, 12 GiB free, pinned bindgen; no GPU claim. See [contract](../docs/reference/contact-motion.md). |
| Verify collision-aware platform movement | `node crates/engine_runtime/examples/verify_platform_moves.mjs NEW_DIRECTORY` | Existing native-dev/release-Node-Wasm fixture: clipped lift/rotation carry, ceilings, fast crossings, cancellation and complete save continuation. Shared SDK cache, 12 GiB free and pinned bindgen. No new game or GPU claim. See [contract](../docs/reference/platform-moves.md). |
| Verify coordinated kinematic batches | `node crates/engine_runtime/examples/verify_kinematic_batches.mjs NEW_DIRECTORY` | Shared SDK native-dev/release-Node-Wasm fixture: crossing/rotating/three-member paths, all-or-none rejection, cancellation and complete save continuation. Requires 12 GiB free and pinned bindgen. No game, private cache or GPU/device claim. See [contract](../docs/reference/kinematic-batches.md). |
| Verify the bundled native/Wasm runtime | `node scripts/verify/check-conformance.mjs` | Requires fresh `target/debug/engine` and `web/pkg`; compares complete state. |
| Verify pose modifiers, morph playback and blended events | `node crates/engine_features/examples/verify_animation_expansion.mjs` | Builds matching release native/Wasm examples with pinned bindgen, then compares complete catalogs, snapshots, checkpoints and saved continuations. Writes `target/animation-expansion-conformance/`; no game startup, authored writes or browser/GPU claim. See [animation contracts](../docs/reference/animation-modifiers.md). |
| Exercise agent discovery and guarded authoring | `python3 scripts/verify/check-agent-workflow.py` | Creates an isolated temporary project and uses MCP to inspect, edit, test and export. |
| Verify an independent project | `target/debug/engine test --project examples/engine-lab` | Requires that project's current build; runs its declared scenarios and Rust tests. |
| Verify terrain preparation and gameplay | `node scripts/verify/check-terrain-course.mjs NEW_OUTPUT_DIRECTORY` | Requires a current Engine Lab; retains detached previews, native/Wasm snapshots and save continuations without publishing scene edits. |
| Verify sprite animation in Lab or Tactics | `node scripts/verify/check-content2d-games.mjs --game lab --output NEW_DIRECTORY --gzip-snapshots` | Use `--game tactics` to check campaign goals and every live unit’s animation. See [diagnosing a failed game probe](../docs/guides/game-verification.md#diagnosing-a-failed-game-probe). Requires a current build. Compares each captured state against native and each save against 30 ticks of a fresh replay from startup. The optional flag compresses full native snapshots. |
| Verify animated tiles | `node crates/engine_features/examples/verify_tile_animation.mjs`, then `node scripts/archive/check-tile-animation-browser.mjs --output NEW_DIRECTORY` | First builds native/Wasm fixtures and compares exact clocks, terrain/frame sampling and saves; writes `target/tile_animation-*.json`. Browser check needs fresh `web/pkg`, uses that native fixture and an ephemeral static server, and captures both GPU backends with pixel checks. No authored writes or audio. |
| Verify platforms and drop-through saves | `node scripts/archive/check-platform-course.mjs NEW_OUTPUT_DIRECTORY` | Requires a current Engine Lab; compares existing authored scenarios and native/Wasm state. |
| Verify 2D shapes, joints and query gameplay | `node crates/engine_physics2d/examples/verify_physics2d.mjs`, then `node scripts/verify/check-mechanics-course.mjs NEW_OUTPUT_DIRECTORY` | Shared release native/Wasm proof, followed by the current compiled Engine Lab course and saved continuation. Neither establishes browser rendering. See [mechanisms](../docs/reference/mechanics2d.md). |
| Verify world-XY grid navigation | `node crates/engine_features/examples/verify_navigation2d.mjs`, then `node crates/engine_physics2d/examples/verify_physics2d.mjs` | Builds matching native/Wasm examples; compares bounded clearance, routes, source/policy hashes and exact checkpoints, followed by physical follower/one-shot motor continuation. Writes generated evidence under `target/`; no authored writes or browser/audio access. See [routing](../docs/reference/navigation2d.md) and [following](../docs/reference/navigation2d-following.md). |
| Verify hold interactions from authoring through export | `python3 scripts/verify/check-interaction-project.py --output NEW_DIRECTORY` | Requires fresh CLI, pinned Rust/Wasm/bindgen, SDK npm dependencies and Chromium. Creates a private project, performs guarded scene authoring with retry/conflict checks, and runs full `engine verify`: nine scenarios, exact native/Wasm saves, UI layouts, release export and physical-key/IndexedDB hooks on both backends. Retains source/evidence/export; cleans compiler caches on success and failure unless `--keep-build-cache`. See [interaction patterns](../docs/reference/interaction-patterns.md). |
| Verify agent-authored 2D navigation in a new game | `python3 scripts/archive/check-navigation2d-project.py --keep --output NEW_DIRECTORY` | Requires a fresh native CLI plus pinned Rust/Wasm/bindgen and Node. Creates a private scaffolded project, builds matching native/Wasm once, authors through guarded public operations, rejects stale guards, checks typed movement behavior and exact saved continuation. Retains evidence; `--keep` retains successful project sources, failures always retain them. Compiler caches are cleaned unless `--keep-build-cache`. No server, browser or audio. |
| Draft or regenerate the terrain example | `python3 scripts/dev/prepare-terrain-course.py --replace` | Prepares an existing destination without publishing; imports its atlas and retains the draft/requests. Add `--publish` to write the scene through a guarded transaction. |
| Draft or regenerate the platform example | `python3 scripts/archive/prepare-platform-course.py` | Writes a scratch draft. `--publish` enables a guarded scene write; an existing destination also requires `--replace`. |
| Draft or regenerate the mechanisms example | `python3 scripts/dev/prepare-mechanics-course.py --replace` | Requires a current Engine Lab; imports the procedural atlas, obtains Rust tile projection and retains a scratch scene/request. Add `--publish` for complete guarded scene validation/publication. |
| Generate source artwork | `content2d_assets.py`, `terrain_assets.py`, `mechanics_assets.py`, `audio_assets.py` | Imported helper modules produce original atlas/audio bytes. Authoring scripts import assets and publish references through public operations. |
| Check host/editor behavior | `npm run test:host` | Runs the ordered Node harnesses listed in `check-host.mjs`, with a fresh process for each and a stop on the first failure; mock-device checks do not establish real browser rendering or audio output. |
| Run an iOS export on the iOS 27 SDK (CONT-6, temporary) | `python3 scripts/dev/build-ios-scene-seed.py --export EXPORT_DIR --platform simulator\|device --out NEW_DIR [--project PROJECT]` | The winit host cannot launch under UIKit's required scene life cycle. Needs the matching `engine export --target ios --backend native` output, Xcode and the iOS Rust targets. Builds `engine_ios_scene` for the target, links it with the Swift UIScene shell in `hosts/ios-scene-seed`, swaps the export's executable and Info.plist, re-signs a Simulator app ad hoc (a device app stays unsigned), rewrites the manifest payload hashes and writes `scene-seed.json` (Xcode version, staticlib hash). Run `check-ios-player.py --output` on the parent of the new `export` directory and `check-mobile-replay.mjs` as for the winit host. MH-03a replaces it. |
| Check frame pacing on a mobile route (MH-08) | `python3 scripts/verify/check-mobile-embed.py --output NEW_DIR --tape scripts/fixtures/mobile-embed/pacing.tape.json`, then `python3 scripts/archive/check-mobile-pacing.py --embed-report NEW_DIR`; or `python3 scripts/archive/check-mobile-pacing.py --output NEW_DIR --adb ABS_ADB --serial SERIAL --app-id ID` | The embed mode asserts the `set_frame_rate` sequence (60, 30 after 2 s, 20 after 60 s, low power, thermal, INACTIVE), the edges between snapshots, ticks at 60 per second on Skip frames, and 30/20 presented fps from the renderer. The tape is three parts, each from a prepare, to stay under the 4,096-frame trace cap. The emulator mode needs the lab fixture already installed (`check-mobile-player.py` installs it), waits for Idle, taps twice and reads `logcat -s EngineActivity:I`; it records, and does not assert, the per-state presented rates (SwiftShader is slow). |
| Tap the world on a mobile export (MH-05) | `python3 scripts/dev/prepare-world-tap-fixture.py --project NEW_PROJECT`, export it, then `python3 scripts/archive/check-world-tap.py --output NEW_DIR --export EXPORT_DIR --adb ABS_ADB --serial SERIAL --app-id ID --point-pt X,Y [--hold-ms N]` (Android) or `python3 scripts/archive/check-world-tap.py --assert-world-tap TOUCHED.json --initial INITIAL.json` (any platform's report) | The project is the touch-controls Arena plus `pointer_plane_axis` (and primary-button `dash`) bindings on the Player and a world label anchored to it. The Android run installs only the allowlisted fixture from `EXPORT_DIR/game.apk`, holds one finger at X,Y (points from the surface origin) with `input swipe`, writes `initial`, `touched`, `background`, `resumed`, `saved` and `relaunched` reports and `before`/`during`/`after.png`, and copies the export's `resources/` so `check-mobile-replay.mjs NEW_DIR web/pkg` runs unchanged. The report assertion needs a held button 0 with a pointer ray and the Player moving toward the pointer. The embed tape is `scripts/fixtures/mobile-embed/world-pointer.tape.json`. |
| Tap the world on an iOS Simulator export (MH-05) | `python3 scripts/browser/check-ios-player.py --output OUTPUT --simulator UDID --tap-pt X,Y` | Presses at X,Y (points from the surface origin) instead of the left control at 95,200 (`ENGINE_ACCEPTANCE_TAP` in the xctestrun environment); other behavior is unchanged. Use the world-tap fixture's export, then `check-world-tap.py --assert-world-tap OUTPUT/touched.json --initial OUTPUT/initial.json`. |
| Replay an input under `periodic:N` and under Full and look for a masked fault | `python3 scripts/verify/check-validation-shadow.py --engine BIN --project DIR --every 7,300 --output NEW_DIR (--scenario FILE \| --scene S --ticks T [--seed S] [--tape FILE] \| --lab-report DIR --scene S)`; `--self-test --engine BIN [--output NEW_DIR]` | One `engine profile` request per input and N (reference Full, measured run the policy). Exit 1: a Full fault the policy does not show (the step is printed), a policy fault outside `[full_step, full_step + N - 1]` or with no Full fault, a `state_hash`/`snapshot_digest` difference with no fault or on the prefix before the first fault. A `--scenario` input drops `ui_observations` and `assertions` and caps `ticks` at 10,000 (listed per case in `verdict.json`). `--self-test` runs canned verdicts and the invalid fixture (`scripts/fixtures/validation-shadow/`, built into `--output`) and exits 0 only when every case gets its expected verdict. It removes the disposable Cargo cache on success and failure, retaining the fixture and its reports. Standard library only. |
| Start a lab run on a phone, emulator or Simulator | `python3 scripts/device-lab/lab_request.py build --mode play --duration-s 45 --run-id ID [--validation full\|periodic:N] [--pacing auto\|active] --out request.json`, then `lab_request.py launch --platform android\|ios-device\|ios-sim --device ID --app APP --request request.json [--push TAPE]` | `build` validates an `engine.lab-request@1` ([schema](device-lab/schemas/lab-request-1.json); `--validation` is `headless_profile` only and omitted when full), writes it and prints its unpadded base64url. `launch` pushes tapes by sha256 (on Android it first creates the lab directories and makes each one the shell owns 2777, since a shell-created directory under `Android/data` is one the app cannot enter), stops the allowlisted app (`com.engine.mobilefixture`, `com.engine.w64spike`), clears the previous run's `report.json`, `frames.bin` and `full-report.json` (pushed tapes stay; on an iPhone, where devicectl cannot delete, `report.json` becomes a placeholder that is never pulled) and launches it with the request (intent extra `engine.lab`, `ENGINE_LAB`, `SIMCTL_CHILD_ENGINE_LAB`); `--dry-run` only prints the commands. A launch without a request behaves exactly as before. Needs a mobile build with the lab hooks in `native/mobile/lab.rs`, which the winit host (`mobile.rs`) and the iOS scene shell (`mobile_scene.rs`, see `build-ios-scene-seed.py`) both call; on the iOS 27 SDK only the scene shell launches. No installs, no other app is touched. |
| Pull a lab run's directory | `python3 scripts/device-lab/pull_report.py --platform android\|ios-device\|ios-sim --device ID --app APP --out NEW_DIRECTORY [--wait-complete SECONDS]` | Copies the app's `engine-lab/` (`report.json`, `frames.bin`, `full-report.json`, tapes) into a new directory (`adb pull` without `run-as`, `devicectl device copy from`, or the Simulator container), optionally polling until `"complete": true` (on an iPhone each poll copies `report.json`), and validates `report.json` against [`lab-report-1.json`](device-lab/schemas/lab-report-1.json). Emulator and Simulator pulls are functional evidence only. |
| Check a pulled lab report | `python3 scripts/verify/check-lab-report.py REPORT_DIR [--expect-complete] [--expect-mode M] [--replay-pkg web/pkg --export EXPORT_DIR]` | Schema plus the cross-field rules (histogram counts, ordered percentiles, `ticks.expected` from `active_s`, phase statistics and validation share, process start present on native Android and iOS hosts, series alignment, background ticks 0, `frames.bin` start-to-start intervals and percentiles against the report; a refused request has no `frames.bin`), one summary line per section; exits 1 on a problem. With `--replay-pkg` it runs `replay_report.mjs` on `full-report.json`. Python unit tests: `python3 -m unittest discover -s scripts/device-lab/tests -p 'test_lab_request.py'`. |
| Replay a lab run's input trace through Wasm | `node scripts/device-lab/replay_report.mjs EXPORT_DIR web/pkg REPORT_DIR/full-report.json [MORE.json]` | The `check-mobile-replay.mjs` algorithm for named full reports: restore `initial_checkpoint`, replay `input_frames`, deep-equal the final checkpoint and snapshot. Needs a `web/pkg` built from the same engine and the export of the app that ran. Writes `parity.json` next to the first report and exits 1 on any difference. |
| Run the `engine profile` workload headless on a phone, emulator or Simulator | `python3 scripts/device-lab/device-profile.py --platform android\|ios-device\|ios-sim --device ID --app APP --project DIR (--scene SCENE --ticks N [--seed S] [--tape TAPE] \| --request PROFILE.json --scenario HEADLESS.json) --out NEW_DIR [--record FILE --device-id ID]` | Runs desktop `target/debug/engine profile` for the reference `state_hash`, writes the [`engine.headless-scenario@1`](device-lab/schemas/headless-scenario-1.json) (and, with `--scene`, the profile request, the tape expanded to compact `actions`) with that hash, pushes the scenario and the [`engine.input-tape@1`](device-lab/schemas/input-tape-1.json) into the app's lab directory and launches a `headless_profile` request. The app (`native/mobile/lab_profile.rs`, both the winit and the iOS scene host) runs the reference, the warm-ups and the measured runs on fresh runtimes with `engine_runtime::profile_stats`, the statistics code `engine profile` uses, opens no window or audio and writes `report.json` with `headless` filled. `headless.json` holds `passed`, `phone_state_hash`, `desktop_state_hash`, `tick_p95_ms` and `world_validation_share`; `case.json` the DL-HEADLESS metrics against the host-viability thresholds. Every device command runs under `heavy_lock.py run --device ID --device-only`; exit 75 means the device is busy. `--record` is for physical devices only. `--validation full\|periodic:N` (default full) sets the policy of the measured runs on the phone and in the desktop request it writes (the reference stays Full); with `--request/--scenario` the request's own `validation` must equal the flag (exit 2 otherwise). `headless.json` also holds `validation`, the phone's `validation_policy` and `tick_p50_ms`. |
| Drive one Gate 0 case on a phone, emulator or Simulator | `python3 scripts/device-lab/mobile-perf.py --case launch\|soak\|lifecycle\|touch --platform android\|ios-device\|ios-sim --device ID --app APP --out NEW_DIR [--tape FILE] [--duration-s N] [--cycles N] [--render-scale 1\|0.5] [--pacing active\|auto] [--export DIR] [--record FILE --device-id ID]` | `launch`: a first launch after `pm clear` and five after force-stop (cold start from process start); `soak`: one `soak` request (default 610 s, `--tape` replayed, `--pacing active` by default: soak only, and `auto` is recorded, never judged) with battery and `thermalservice` sampled every 10 s and `dumpsys meminfo` at the end; `lifecycle`: `--cycles` background/foreground cycles (default 20), crashes and `background_ticks`, then SPK-1's `check-mobile-player.py` for `restore_exact` (needs `--export`); `touch`: 60 s of taps on the left control and the native/Wasm parity of `full-report.json` (needs `--export` and `web/pkg`). Each case writes `report.json` and `case.json` (spikes.md section 4 metrics from [`metrics.py`](device-lab/metrics.py), judged against `acceptance.HOST_VIABILITY`); a tape makes the host ignore live touches. `--record` adds the case to an `engine.device-acceptance@1` record and refuses emulators and Simulators. Emulator and Simulator results are functional evidence only. Python unit tests: `python3 -m unittest discover -s scripts/device-lab/tests -p 'test_*.py'`. |

The `check-*` prefix means verification, not universally read-only behavior:
some checks create temporary projects, export packages or exercise mutations in
isolated fixtures. Read a script's header and options before running it against
a project. Browser checks additionally need a real browser; their screenshots
and backend reports are distinct from headless simulation evidence.

`npm run format:check` checks Rust, browser source and JavaScript helpers,
including nested `scripts/fixtures/` and `scripts/campaign-evaluation/` modules.
`npm run format` applies the same formatting rules. The quoted globs are expanded
by pinned Prettier, so coverage does not depend on the caller's shell.

The host suite is intentionally an explicit list rather than every `check-*`
script: other checks may need compiled projects, a browser or export directories.
Run an individual harness directly, for example
`node scripts/host/check-ui-widgets-host.mjs`, while working on its subsystem.

## Keep evidence and authoring separate

- `test-results/` holds ignored local evidence. Many checks require a new output
  directory so an earlier failure or capture cannot be overwritten.
- For SDK examples with a Node-only adapter, use
  [the temporary bindings helper](node-fixture-bindings.mjs). `loadNodeBindings`
  loads a module directly. `withNodeBindingsSync` keeps it on disk until the
  worker exits. Keep the reports, hashes and native/Wasm observations. Leave
  packages used by browser servers or later replays with their owners.
- `.engine/scratch/` holds drafts and exact prepared requests. A draft is not a
  published scene. Preserve the original guards and request ID on an uncertain
  retry; a confirmed conflict requires inspecting and reconsidering the edit.
- Authored `scenes/`, `prefabs/` and asset recipes belong to the public project
  operations. Source artwork belongs to the example's `content/` directory;
  `assets/` contains the imported content-addressed bytes.
- `web/pkg`, `target`, `.engine/builds` and exports are generated outputs. Fix
  their source and rebuild; do not patch a generated copy.
- `docs/*acceptance*.json` records the scope and locations of prior evidence.
  It does not mean that an old build or screenshot verifies the current source.

Check scenario `result.passed`, not only the transport's `ok`. Compare complete
native/Wasm state without rounding. For restore checks, keep an uninterrupted
reference as well as the restored runtime; comparing two restored copies does
not establish continuation equivalence.

The terrain authoring example keeps semantic brushes, scene framing, request
recording and guarded publication in named functions. Keep new scripts similarly
direct: orchestration belongs here, while reusable validation, simulation and
authoring decisions belong in Rust.

Draft terrain/mechanisms artwork is staged in a temporary visible project directory because
public asset imports reject hidden paths. The script removes that directory
before observing query guards; the imported asset and scratch evidence remain.
Draft mode never replaces the authored source artwork or publishes a scene.

## Additional subsystem checks

For ownership-scoped capacity, `node scripts/archive/check-reservations.mjs NEW_DIRECTORY`
compares complete native/Node-Wasm traces and saved continuation for eight small
contention cases. It reuses the SDK target (`-j2`), requires 12 GiB free and the
evidence budget, retains compressed traces and creates no new game.
See the [reservation contract](../docs/architecture/reservations.md).

The reservation proof also verifies atomic grant guards: twelve cases of mixed
commit, invalidation, paused execution and complete native/Wasm save continuation.
It retains the original eight contention cases and uses the same SDK cache.

The existing runtime-rendering proof also covers [CPU effect materials](../docs/reference/effect-materials.md): native/Wasm initial and continued scene equality, same-backend saved pixels, rejection recovery and stable geometry-buffer/target capacity. It reuses the SDK cache and adds no game project.

For renderer allocation work, `check-render-hotpaths.py` alternates two prebuilt
release benchmark executables, checks every captured frame/state and allocation
reductions, and records timings as diagnostics under external load. It owns no
Cargo cache and retains bounded reports/logs. See the
[protocol and limits](../docs/history/render-hotpaths.md).

For stable draw sorting, `check-sorting-work.py BASELINE/native.json
CANDIDATE/native.json NEW_REPORT.json --self-test` checks sort invocation/comparison
counts, allocation reductions and exact output using the same instrumented fixture.
See the [ordering contract](../docs/history/sorting-work.md).

For particle expansion scratch, `check-particle-work.py BASELINE/native.json
CANDIDATE/native.json NEW_REPORT.json --self-test` verifies preparation counters,
bounded warm reuse and exact pixels/state using the existing instrumented fixture.
See the [scoped lifetime contract](../docs/history/particle-scratch-work.md).

For deferred environment diagnostics, `check-diagnostic-work.py BASELINE/native.json
CANDIDATE/native.json NEW_REPORT.json --self-test` compares nested capture work,
complete report values, pixels and state. Use the same `native,allocation-tracing`
fixture build on both sides; [protocol and retention bounds](../docs/history/diagnostic-work.md).

For draw-list selection, build `runtime_rendering` with `native,allocation-tracing`
and use `check-draw-work.py BASELINE/native.json CANDIDATE/native.json NEW_REPORT.json
--self-test`. It checks stage allocations, exact pixels/state and existing staging
receipts; [protocol and limits](../docs/history/draw-selection-work.md). Production players
do not enable allocation tracing.

For bounded CPU upload staging, `check-staging-work.py BASELINE/native.json
CANDIDATE/native.json NEW_REPORT.json --self-test` compares warmed allocations,
exact frames/state and retention receipts without timing gates. It uses the existing
runtime-rendering fixture and SDK cache; see [the protocol](../docs/history/staging-work.md).

For decal scratch/receiver work, `check-decal-work.py BASELINE/native.json
CANDIDATE/native.json NEW_REPORT.json --self-test` checks exact pixels/state and
work reductions without timing gates. It reads existing reports and creates no
build cache. See [the fixture and limits](../docs/history/decal-work.md).

Run commands from the repository root. Start with the relevant row in the
[code map](../docs/history/code-map.md); it identifies the smallest useful check for a
change. The [agent quickstart](../docs/guides/agent-quickstart.md) describes public
operations. Scripts are callers of those operations, not alternate engine APIs.

For manual play without Studio, use `target/debug/engine play --project GAME`.
It opens a native desktop window using the manifest entry scene; `--target web`
selects the standalone browser player. See
[launch options and build cost](../README.md#play-without-the-editor). Verify the
browser launcher with `node scripts/archive/check-play-launcher.mjs --output NEW_DIRECTORY` after
building the SDK CLI and Wasm. This reuses the bundled physics scene, checks real
WebGL/WebGPU controls and exact save restoration, and stops its owned server and
browser. It retains screenshots/logs only; it creates no game or private cache.

`python3 scripts/archive/check-native-play-launcher.py --output NEW_DIRECTORY` checks the
default native window on an unlocked Mac, including exact save/load and relaunch.
It reuses the bundled scene and SDK cache, retains tapes/reports/saves, and leaves
one normal play package under `.engine/play/native/package`. It does not establish
Windows execution or custom-game factory parity.
`python3 scripts/archive/check-native-play-project.py --output NEW_DIRECTORY` checks native
play on an independent game (the counter starter) on an unlocked Mac: a cold
release play with no Wasm build, publication or build status, an unchanged
relaunch that compiles nothing and restores its save exactly, an edited-source
relaunch, a `--profile dev` launch with its own caches and app ID, and an
`engine export` that still builds the release publication with Wasm. It builds a
cold game (release, native and Wasm) and records each launch's wall time; it
cleans the fixture's owned build caches in `finally`
(`--keep-build-cache` retains them). `--check-arguments` alone verifies in
seconds that its export command carries every option `engine export` requires.

Browser helpers using `performance-browser.mjs` resolve the pinned Playwright
version from this checkout by default. For a read-only SDK, install the version
in the SDK's `package.json` in a separate writable npm package, install Chromium
there, and set `ENGINE_BROWSER_TOOLS=/absolute/package`. This variable selects
the package directory containing `node_modules`, not the browser executable.

Native window proofs share `native_desktop.py`: on macOS they reject a known
locked console before building and recheck before launch. Unlock the Mac and
retry in a fresh output directory after `native_desktop_locked`; headless and
package-only modes remain available. `python3 scripts/archive/check-native-desktop.py`
tests detection without opening devices. The lock probe does not replace actual
GPU/audio/save acceptance.

Native `--script` playback owns gameplay input for the duration of its tape, so
ambient desktop typing/clicking cannot change the recorded scenario. Real window
focus, visibility, resize and close events still apply; scripted device evidence
does not establish physical keyboard/mouse coverage.

World-resolution checks reuse the existing instance fixture and SDK cache:
`cargo test -p engine_render --features native --test resolution --locked -j2 -- --nocapture`
uses the native GPU; `node scripts/archive/check-render-resolution.mjs --output NEW_DIRECTORY`
uses current `web/pkg` on real WebGPU/WebGL2. The latter closes its server/browser
in `finally` and retains reports/screenshots without creating a game or build cache.
See [resolution semantics and measurement limits](../docs/reference/render-resolution.md).

Unlit/tone checks reuse the procedural triangle: native
`cargo test -p engine_render --features native --test unlit --locked -j2 -- --nocapture`
and real-browser `node scripts/archive/check-unlit-browser.mjs --output NEW_DIRECTORY`.
The browser helper supports `--baseline` before a renderer change and
`--reference BASELINE/report.json` afterward for exact default-image comparison.
It closes its browser/server in `finally` without creating a game or compiler
cache. See [color semantics and proof bounds](../docs/reference/unlit-materials.md).

Toon checks reuse the procedural triangle and instance tables:
`cargo test -p engine_render --features native --test toon --locked -j2 -- --nocapture`
and `node scripts/archive/check-toon-browser.mjs --output NEW_DIRECTORY`. Build current
CLI/Wasm first. They check band boundaries, atlas rows, lighting, batching and
save restoration. The browser helper also checks camera snapping; native snapping
uses `cargo test -p engine_render --features native --test camera_snap --locked -j2`.
See [toon semantics](../docs/reference/toon-materials.md). The procedural
geometry conformance helper compares complete native/Wasm saved continuation.

Material silhouette checks reuse the existing procedural geometry and instances:
`cargo test -p engine_render --features native --test outlines --locked -j2`
and `node scripts/archive/check-outlines-browser.mjs --output NEW_DIRECTORY`. Build current
matching CLI/Wasm first. The browser helper closes its browser/server in `finally`;
no game or private build cache is created. See [bounds and evidence](../docs/reference/material-outlines.md).

Compensated camera scrolling uses a small shared scene and the SDK cache:
`cargo test -p engine_render --features native --test camera_compensation --test camera_compensation_effects --locked -j2`
and `node scripts/archive/check-camera-compensation.mjs --output NEW_DIRECTORY`.
Build current matching CLI/Wasm first. The fixture checks pans across snap boundaries,
edge coverage, coordinate mapping, resize, restoration and stable allocation counters.
The browser helper owns and closes its server/browser in `finally`; it creates no
private compiler cache. Run the procedural-geometry helper for complete native/Wasm
save continuation. See [camera compensation](../docs/reference/render-resolution.md#compensated-scrolling-and-overscan).

Scene-only visual feedback: `node scripts/capture-scene.mjs --project ROOT --request GUARDED_PREVIEW.json --output NEW_DIRECTORY`. It uses the existing effects preview request and current CLI/Wasm without building/exporting. One frame/backend, original guards, exact native/Wasm state, shared player UI, frozen runtime/assets and owned browser/server teardown; see [scope and limits](../docs/guides/scene-capture.md). `node scripts/host/check-capture-scene.mjs` covers admission and exact-state failure checks.

### Manual play comparison

To compare Studio with standalone dev play, run
`node scripts/verify/check-workshop-web-play.mjs --project WARM_WORKSHOP --output NEW_DIRECTORY`
against an isolated Workshop with a current selected dev build and no release
artifacts. Both paths use fresh browser contexts and the same keyboard sequence.
The report separates command-to-URL, URL-to-observed-playable-frame, and
frame-to-delivery time. After the last standalone delivery, the check saves the
scored game, restarts it, reloads the page, and compares the complete restored
snapshot before resuming. This work is outside the timing samples.
The default is two pairs in alternating order with the
healthy lane (`-2`). Use `--expected-lane 2` for a fixture seeded with the
shot-count lane regression. The check retains small logs and JSON and reuses the
supplied project's cache. To compare standalone launcher versions against the
same current game publication, add `--baseline-engine /path/to/older/engine`.
Both launchers must support dev web play. The check compares the hash of every
advertised payload, generated document and asset alias as well as gameplay.

## Isolated renderer capability fixture

`python3 scripts/archive/serve-render-capabilities.py --port UNUSED_PORT --web web` serves
`fixtures/render-capabilities.html` and the current generated web package read-only.
It does not compile, start a browser, run game startup or write authored content.
Open the printed URL through browser UI, then exercise both `backend=webgpu` and
`backend=webgl`. Controls expose local shadows, UV1/UV transforms, occlusion, morphs,
distance LOD and shared geometry instances. Visible observations compare the entire
isolated state before and after draw/pick. [Renderer contracts](../docs/architecture/render-capabilities.md)
state limits and focused checks. Retain screenshots/readouts under `test-results/`
with the build identity; those observations do not verify later builds.

Generated-data fixtures require explicit inputs from the proof you intend to test:

| Browser fixture | Server option | Input producer |
| --- | --- | --- |
| `/audio-complete.html` | `--audio-data PROOF/engine_features-audio_complete/native.json` | `node scripts/archive/check-audio-complete.mjs PROOF` |
| `/mesh-lod.html` | `--mesh-lod-data PROOF/native.json` | `node scripts/archive/check-mesh-lod.mjs PROOF` |
| `/sprite-rig.html` | `--sprite-rig-dir PROOF` | `cargo run -p engine_cli --example sprite_rig_fixture --locked -- PROOF` |

These options may be combined. Missing input files reject startup; omitted options
leave their generated-data routes unavailable. Stop the task-owned server when done.
`python3 scripts/archive/check-fixture-workflows.py` checks routing, input preflight and failed TLS setup cleanup without
building or launching a browser. See [cloud progress](../docs/architecture/cloud-progress.md#bounds-and-evidence)
for the separate authenticated browser proof.

The same server exposes `/ui-text-capabilities.html`. Its Wide, Narrow and Narrow
scrolled controls exercise measured rich text, grid columns, intrinsic heights and
truncation through the real shared DOM host. It loads the bundled regular/italic
FontFaces, compares painted fragment advance widths with Rust (0.1 CSS pixel
device tolerance), and checks complete state remains unchanged. This tolerance is
only a browser painting observation; native/Wasm reports are compared exactly by
`node crates/engine_features/examples/verify_ui_text.mjs`, which builds its engine-only
fixture and writes `target/ui-text-conformance`. `scripts/host/check-ui-text-host.mjs`
covers font device failures, cancellation, literal spans and retained DOM nodes
with controlled mocks; it is included in `npm run test:host`.

`node crates/engine_runtime/examples/verify_scene_layers.mjs` compares exact native/Wasm composed-world snapshots and solver checkpoints, including additive floor contacts, unload persistence, save continuation and travel. It uses independent engine contracts and writes evidence under `target/scene-layers-conformance`.

The fixture server also exposes `/world-layers.html?backend=webgpu` and
`?backend=webgl`. Its run control admits an additive floor, checks shared physical
contacts, saves/restores exact state, unloads/reloads, and travels with a persistent
entity while verifying the source stays frozen during candidate preparation.

`node crates/engine_physics/examples/verify_geometry_queries.mjs` compares complete native/Wasm hull/compound simulation and filtered query observations. `node crates/engine_physics/examples/verify_navigation_advanced.mjs` compares traversal, obstacle and crowd state including midair checkpoint continuation. See the bounded [3D collision](../docs/reference/physics3d-geometry.md) and [navigation](../docs/reference/navigation.md) contracts.

## Scene sequence verification

`node crates/engine_features/examples/verify_sequence.mjs` compares complete native/Wasm
catalogs, snapshots, checkpoints, control results and isolated previews. Its shared
trail-cue fixture includes all five controls, seek ordering, pending entry and
paused/draining continuation. After a matching CLI/Wasm build, serve `scripts/archive/serve-render-capabilities.py --port 4192 --web web`
and open `/sequence-capabilities.html?backend=webgpu` (then `backend=webgl`) using
the supported browser tools. The engine-only fixture checks 2D/3D property pixel
changes, DOM UI, cue intent, ownership rejection and saved continuation. It creates
no audio device and does not write a project. Native tests alone are not GPU proof.

## Prefab composition verification

`node crates/engine_features/examples/verify_prefab_composition.mjs` compares the
complete native/Wasm resolution, provenance, parameter updates, snapshots and saved
continuation of nested 2D/3D variants. It writes the generated browser input to
`target/prefab-composition-native.json`; regenerate it after source changes.
After matching CLI/Wasm builds, use the same read-only server on a task-owned port
and open `/prefab-capabilities.html?backend=webgpu` and `backend=webgl` with the
supported browser tools. The fixture checks actual parameter-driven pixel changes,
stable entity IDs, one owning anchor, explicit override precedence and read-only
rendering through the existing editor admission path. It creates no audio device.
See [composition contracts](../docs/reference/prefab-composition.md); the browser checks do
not establish authoring guards or runtime continuation, which have separate tests.

## Behaviors, UI controls and 2D lighting

`node crates/engine_features/examples/verify_interaction_patterns.mjs` builds a
matching native/Wasm hold-interaction fixture and compares full snapshots and JSON
checkpoints, including neutral resume, once-only completion, HUD text and reset
edges. Requires pinned Rust/Wasm/bindgen and Node; writes
`target/interaction-patterns-{native,wasm,conformance}.json`. It exercises no browser
or storage device. See [interaction patterns](../docs/reference/interaction-patterns.md).

`node crates/engine_features/examples/verify_behavior.mjs` compares complete
native/Wasm behavior catalogs, state machines and checkpoint continuation.
`node crates/engine_runtime/examples/verify_behavior_integrations.mjs` compares
movement requests, physics interaction and animation observations plus saved
continuation with a fresh native/Wasm engine-only fixture. Both helpers compile
their sources and write comparison artifacts under `target/`.
`node crates/engine_features/examples/verify_ui_widgets.mjs` checks typed control
messages, locale resolution and saved values. `node crates/engine_core/examples/verify_lighting2d.mjs`
checks exact lighting component/presentation transport and saved continuation;
it does not establish GPU results.

After matching native CLI/Wasm builds, the read-only fixture server exposes
`/lighting2d-capabilities.html?backend=webgpu` and `?backend=webgl`. Its comparisons
exercise actual lit/occluded pixels, masks/layers, parent transforms, legacy
unlit content and read-only rendering. Use task-owned ports; port 4180 remains
reserved. The [UI controls guide](../docs/reference/ui-controls.md) defines the real DOM
fixture and input checks. Retain new reports under an unused `test-results/`
directory; earlier screenshots do not verify a later build.

## Trails and ribbon effects

`node crates/engine_features/examples/verify_trails.mjs` builds the native/Wasm
trail fixture and compares complete snapshots, catalogs, source-bound histories,
render strips and saved continuation. It also checks the shared isolated preview
stimulus; JavaScript does not duplicate its simulation. Outputs are generated
under `target/` and must be regenerated after simulation changes.

After fresh native CLI and Wasm builds, regenerate the verifier output above, then use
`node scripts/archive/check-trails-browser.mjs --output test-results/NEW-TRAIL-RUN` for
real WebGPU and WebGL ribbon pixels, ordering and immutable draw checks. It also
compares sequence-controlled live and isolated-preview phases to Rust observations,
checks visible pause/break/drain/restart behavior, and restores both game saves and
same-owner preview checkpoints. The helper serves only static fixtures on an ephemeral loopback port, never port 4180, and
opens no audio device. See [trails](../docs/reference/trails.md) for geometry and preview bounds.

`verify-game.py` runs `verify-simulation.mjs` against its selected development build
and declared suite before export. The helper retains native save envelopes, Wasm
round trips, continued snapshots and the first exact mismatch. See
[scope and checkpoint selection](../docs/guides/game-verification.md). Regression commands:
`node scripts/host/check-verify-simulation.mjs`, `node scripts/browser/check-player.mjs`, and
`python3 scripts/verify/check-verify-game.py` and `python3 scripts/archive/check-verify-native.py`.

Verification streams stage elapsed times and bounded child build phases to stderr,
including native/Wasm rebuild reasons and artifact reuse. Its retained report
separates Cargo's fresh/compiled artifact counts from Rust-test and scenario time.
See [iteration measurement and progress](../docs/guides/game-verification.md) before
comparing warm, scene-only, tooling-only and gameplay-edit runs. Complete acceptance
still runs the tests, parity/save checks, UI checks, export and browser checks.

`verify-ui.mjs` checks all discovered authored scenes with Rust layout reports,
batching up to 16 scene/viewport queries per engine invocation. Original document
guards and the observed catalog remain required across batches; capacity failures
may split, stale observations cannot retry. Individual evidence and all policy
checks remain. See [batch inspection](../docs/reference/ui.md#batch-authored-observations).
`ui-checks.mjs` shares diagnostic policy with `verify-player.mjs`; it does not solve
layout in JavaScript. Run `node scripts/host/check-ui-checks.mjs` for policy negative
controls and `node scripts/host/check-verify-ui.mjs` for batch splitting, bounded calls,
large single-report fallback and stale-guard failure handling. `verification.json` supplies viewports and explicit allowances; see
[verification](../docs/guides/game-verification.md).

### Warm verification measurements

Warm the existing fixture with `engine verify --mode iteration` before running
`check-verification-loop.py`. The helper records three complete runs, stage medians,
source/suite/build observations and compiler-reuse evidence. An optional earlier
`--baseline REPORT.json` must have the same authored sources, suite, target and
coverage. `passed` describes correctness and measurement admission;
`comparison.performance_improved` separately describes the timing result. Shared
host load can change wall time, so retain every sample and compare like-for-like.
Run `python3 scripts/archive/check-verification-loop-report.py` for rejection controls.

For a paired package-hashing measurement, use a retained publication's web path
and build ID with the ignored `publication_scan_benchmark` CLI library test:

```sh
ENGINE_PUBLICATION_BENCH_WEB=/absolute/game/.engine/builds/BUILD_ID/web \
ENGINE_PUBLICATION_BENCH_ID=BUILD_ID \
cargo test -p engine_cli --lib publication_scan_benchmark --locked -- --ignored --nocapture
```

This alternates six separate/combined scan pairs over identical package bytes
and checks exact digests. It excludes native payload hashing, source freshness,
gameplay and devices; it does not replace complete verification. No project build
cache is created by the paired scan. The full-loop helper uses the supplied
project's own cache; its owner must clean disposable proof caches in `finally`.

To separate source scanning, identity derivation, status reporting and full
publication integrity costs, use an existing project's retained selected bundle:

```sh
ENGINE_SETUP_BENCH_PROJECT=/absolute/game \
cargo test -p engine_cli --lib scenario_setup_benchmark --locked -j 2 -- --ignored --nocapture
```

The four JSON samples report seconds as `sources`, `identities`, `status` and
`integrity`. No game compilation or project cache is created. A stale retained
publication is allowed for profiling; its complete integrity must still pass.
These isolated timings do not establish freshness, gameplay correctness or
device performance. Pair them with complete warm verification and preserve both
the baseline and changed-build evidence when comparing implementations.

To isolate source observation without checking a retained publication:

```sh
ENGINE_SETUP_BENCH_PROJECT=/absolute/game \
cargo test -p engine_cli --lib source_observation_benchmark --locked -j 2 -- --ignored --nocapture
```

This reports six fresh observation timings and a digest of the complete derived
build inputs, including file hashes, domain identities, promotions and conservative
fallbacks. Identity derivation is outside the timed interval. Compare baseline
and candidate executables against the same unchanged source tree, alternating
their order, and require identical digests. It does not compile the game, cache
source observations, prove freshness of a selected build or replace full native/Wasm
verification. Retain measurement logs and remove any temporary baseline executable
after the comparison; do not copy a Cargo target tree into evidence.

### Chunked audio fixture

`prepare-audio-stream.py --source PCM.wav --output NEW_SOURCE_DIR [--seconds 4] [--flac]`
creates bounded complete WAV/FLAC chunks and `stream.json`, plus an ordered import
list. It never publishes scenes or writes an asset catalog. Optional FLAC encoding
requires local ffmpeg; the engine runtime uses its pinned Rust decoder. Import all
chunks, then the manifest, using `engine asset-import`. See [audio](../docs/reference/audio.md).

After matching native/Wasm builds:

```sh
cargo run -p engine_cli --example audio_stream --locked > test-results/audio-stream-native.json
node scripts/host/check-audio-stream.mjs
node scripts/archive/check-audio-stream-browser.mjs --native test-results/audio-stream-native.json --output test-results/audio-stream-browser
```

The browser proof uses the SDK cache, original small tone fixtures and no game
project or copied export. It closes Chrome/server in `finally`. Output is a fresh
report directory with exact native/Wasm PCM-bit comparisons, persistent-world
travel/save continuation, OfflineAudioContext chunk-boundary output and bounded
cache observations. This proves Web Audio graph output, not physical speakers.

For native desktop output, run:

```sh
python3 scripts/archive/check-native-audio-stream.py --output test-results/native-stream-new
```

The helper reuses the native-player fixture and SDK native/Wasm caches, creates
a five-segment track (larger than its four-segment cache window), and verifies actual CPAL output, window bounds, looping,
paused silence, disk-save relaunch and exact Wasm continuation. CPU package
verification rejects a corrupt dormant segment. It requires an unlocked desktop,
GPU/audio device and 12 GiB free; `--skip-build` does not establish freshness.
Reports/packages/saves are retained and proof cleanup runs in `finally`.
The short loop keeps complete native traces inside the 32 MiB bound. Audio proofs
declare their two replay cases explicitly; the general native-player check still
requires all five UI/input cases, and missing declared reports remain failures.
`python3 scripts/archive/check-native-replay-cases.py` checks case selection with stub
bindings, including missing and failed reports. It also checks that CPU resource
admission requires a verified native reply and skips devices only when requested.
Use the real player for replay and device acceptance.

## Dormant world archive conformance

Reuse current SDK artifacts. The SDK browser build includes `bundled-arena`.
Pass the same feature to the native example so the scene roles, runtime
catalog and checkpoint signatures match. Rebuild the CLI and Wasm after
simulation changes. Then compare the same world on both hosts.

```sh
mkdir -p test-results/world-archives-native
cargo run --quiet -p engine_runtime --features bundled-arena --example world_archives --locked -j2 > test-results/world-archives-native/native.json
node scripts/archive/check-world-archives-browser.mjs --native test-results/world-archives-native/native.json --output test-results/world-archives-browser
```

The browser output directory must be new. The helper starts a private static
server and browser and closes both in `finally`. It writes a hash-bound report
with complete native/Wasm comparison of archived solver state, timer freeze,
reentry and uninterrupted-versus-restored continuation. This exercises runtime
bindings, not GPU rendering or a new game. Focused `world_archives` Rust tests also
cover spawns/deletions, pending signals, current persistent groups, capacity,
forged saves, self-travel, cancellation and first-tick subsystem clocks.

## Staged world device preparation

`node scripts/host/check-render-staging.mjs` tests bounded warm ownership, cancellation,
foreground handoff, failures and live readiness with controlled device mocks.
It is included in the host suite. For real device acceptance, rebuild the matching
CLI and browser package. Use the `world_preload` native report prepared with
`--features bundled-arena` as described above.

```sh
node scripts/archive/check-world-preload-browser.mjs --stage --native NATIVE_REPORT.json --output NEW_DIRECTORY
```

The `--stage` variant uses the same small fixture and exact native/Wasm transition
tape on WebGL2 and WebGPU. It draws the active world between preparation steps,
checks warmed travel performs zero asset imports, records admission/operation
timings, repeats travel to bound residency, and exercises failure/cancellation,
saved continuation and the shipped player's real RAF loop. Timing observations
are device-specific; zero asset imports is not zero total activation work. The
helper retains evidence and closes its browser/server in `finally`, without a
private game build or Cargo cache.

### Platformer route execution

`node scripts/archive/check-platformer-navigation.mjs NEW_OUTPUT_DIRECTORY` builds one
small SDK fixture in native dev and release Wasm, then compares complete catalog,
physical snapshots, solver checkpoints and mid-traversal continuation for walking,
jumping, dropping, an elevator and a horizontal ferry. It needs the pinned Rust
Wasm target, `.tools/bin/wasm-bindgen`, Node and 12 GiB free. It creates JSON reports
and a small Node Wasm package in the fresh output directory; it reuses SDK caches
and creates no game/cache copy. Inspect `du -sh target test-results` first and clean
idle incremental/unused profiles at the 8 GiB maintenance trigger. This is physics
and routing evidence, not GPU evidence. See [the contract](../docs/reference/platformer-navigation2d.md).

`node scripts/archive/check-chunked-tiles.mjs NEW_DIRECTORY` builds an engine-only physical seam fixture using the shared SDK native/release-Wasm caches. Requires the pinned toolchain and wasm-bindgen. Compares complete snapshots, catalog and solver saves with restored continuation; writes JSON and a small Wasm package in a fresh evidence directory. Checks 12 GiB free and creates no independent game build cache. No GPU claim.

`prepare-ui-font.py` writes a fresh guarded transaction request from a bounded local font/license and observed scene; it never publishes. `check-ui-shaping.mjs NEW_DIRECTORY` reuses SDK native/release-Wasm caches, checks 12 GiB free and writes exact layout/outline/save evidence plus an authored fixture. `check-ui-shaping-browser.mjs PROOF_DIRECTORY NEW_DIRECTORY` requires matching web/pkg and Chrome/Playwright, retains SVG screenshots and layout comparisons, and stops its browser/server in finally. Neither creates a disposable game project/cache.

`engine ui-bitmap-font --font FONT.ttf --pixel-size N --chars SET --license FILE
--output NEW_DIRECTORY` prepares a binary-coverage atlas and bitmap metrics without
running game startup. It bounds outline work and reports missing/non-grid glyphs;
the report does not claim hinted outline-font quality. `SET` is `latin1`,
`latin-ext-a`, `latin1+latin-ext-a`, or a UTF-8 character file.
`scripts/archive/prepare-ui-bitmap-font.py --project PROJECT --scene SCENE --font FONT.ttf
--pixel-size N --license FILE --font-entity UUID --text-entity UUID --output NEW_DIRECTORY`
observes the original scene before rasterization, imports the immutable atlas,
and writes `request.json` with those original transaction guards. The output must
be a new directory inside the project. It never applies the scene; review warnings
and submit the prepared request through `engine transact`.


### Advanced animation conformance

`node scripts/archive/check-advanced-animation.mjs NEW_OUTPUT_DIRECTORY` builds the engine-only advanced animation fixture in the SDK native dev and release-Wasm caches. It requires 12 GiB free and the pinned wasm-bindgen binary; writes complete raw snapshots/checkpoints and `report.json` to a fresh output. It creates no disposable game project or independent target. It compares shared-body poses, moving foot surfaces, pause/save continuation, motion-warp caps, collision blocking and physical receipts exactly. See [contract](../docs/reference/advanced-animation.md).

### Behavior composition

`node scripts/archive/check-behavior-composition.mjs NEW_OUTPUT_DIRECTORY` requires the pinned Rust/Wasm tools and 12 GiB free. It reuses SDK native-dev/release-Wasm caches and writes compressed exact snapshots/checkpoints and `report.json`. It creates no game workspace. Covers parent timers, inherited transitions, memory-tree tasks, completion/cancel/timeout, pause, signals and dormant save continuation. See [behaviors](../docs/reference/behaviors.md).

The behavior composition proof includes independent FSM regions on one actor,
next-tick targeted interruption, entry/exit receipts, local/global pause and exact
JSON-restored native/Wasm continuation. It reuses the shared SDK cache with two
Cargo jobs, checks free space/evidence bounds, pins wasm-bindgen and retains
compressed traces. See [region semantics](../docs/reference/behaviors.md#independent-state-machine-regions).

- `node scripts/archive/check-layer-archives.mjs NEW_DIRECTORY`: engine-only native/release-Wasm
  conformance for base-scoped ordinary layer retention, deleted/spawned entities,
  dormant clocks and full campaign saves. Reuses the SDK cache and writes the full
  native and Wasm results alongside the report.
- `node scripts/archive/check-paged-tiles.mjs NEW_DIRECTORY`: exact native/release-Wasm
  page-cache, terrain-halo, eviction and save-continuation fixture; same cache policy.
- `node scripts/archive/check-paged-tiles-browser.mjs --output NEW_DIRECTORY`: requires current
  matched native/Wasm builds and installed Playwright browser. Uses a temporary
  loopback static server; checks page admission on WebGPU and WebGL2 and closes
  browser/server in `finally`. Writes a report and screenshots, no compiler cache.
- `node scripts/host/check-chunk-pages-host.mjs`: mocked bounded fetch, stale cancellation
  and GPU-before-publication lifecycle checks; included in `npm run test:host`.

### Expanded physical mechanisms

`node scripts/verify/check-mechanism-expansion.mjs NEW_OUTPUT_DIRECTORY` runs small SDK
fixtures for 2D/3D ropes, break latches and explicit repair, rotating and fast 2D
carriers and the complete existing 2D physics workload. It reuses native dev and
release-Wasm SDK caches and writes full checkpoints and reports
under the fresh evidence directory. No independent game is built; no GPU claim.

`node scripts/archive/check-navigation-expansion.mjs NEW_OUTPUT_DIRECTORY` builds SDK
native-dev and release-Wasm fixtures for runtime carving, generated 2D platformer
routes and 3D carrier navigation. It checks complete snapshots/solver checkpoints,
midflight/midride continuation, pending obstacle edits, blocked carry and rejected
carrier decision tampering. It requires 12 GiB free and writes raw JSON
and a report into a new directory. It creates no independent game cache and never
copies `target`. Inspect SDK target size before and after; perform idle dev-cache
maintenance at 8 GiB. This is simulation evidence, with no browser/GPU claim.

### Character environment proof

`node scripts/archive/check-character-environment.mjs test-results/NEW-CONTACT-PROOF`
uses SDK native dev and release Wasm caches, requires 12 GiB free and a fresh
output directory, and retains exact raw snapshots/checkpoints plus `report.json`.
It covers automatic ground contacts, surface normals/anchors, paused controls,
capped/blocked balance and save continuation. It creates no game project and
makes no GPU claim. See [the contract](../docs/reference/character-environment.md).

### Skeletal2D proof

`node scripts/archive/check-skeletal2d.mjs test-results/NEW-SKELETAL-PROOF` reuses SDK
native dev/release Wasm caches and requires 12 GiB free plus a fresh output
directory. It compares exact rig/graph deformation and complete saved continuation.
With matching fresh `web/pkg`, run `node scripts/archive/check-skeletal2d-browser.mjs
--output test-results/NEW-SKELETAL-BROWSER --fixture
test-results/NEW-SKELETAL-PROOF/engine_features-skeletal2d/native.json` for actual
WebGPU/WebGL pixel, picking, bounds and save checks. Both retain reports; browser
acceptance retains rest/bent screenshots and closes its browser/server in finally.
No independent game or Cargo target is created. See [the contract](../docs/reference/skeletal2d.md).

### Expanded 2D lighting

`node scripts/archive/check-lighting-expansion.mjs test-results/NEW-PROOF` compares complete
native/release-Wasm SDK fixture snapshots, collider-derived outlines and saved
continuation. It retains reports in the selected new output.
With matching fresh native CLI and `web/pkg`, `node scripts/archive/check-lighting-expansion-browser.mjs
--output test-results/NEW-BROWSER-PROOF` starts a task-owned loopback server and browser,
checks actual WebGPU/WebGL penumbra/normal/moving-shadow pixels and saves, then closes
both in `finally`. No independent game, copied target or disposable build cache.

### Spatial audio effects

`node scripts/archive/check-audio-expansion.mjs test-results/NEW-PROOF` reuses SDK native
and release Wasm targets across generic audio plus 2D/3D physics fixtures, retaining
exact intent/save comparisons plus device
fixture frames. Run with 12 GiB free; no independent game or target is created.
`node scripts/archive/check-audio-expansion-browser.mjs --output test-results/NEW-OUTPUT
--fixture test-results/NEW-PROOF/engine_features-audio_expansion/native.json` owns a
loopback server/browser, measures actual OfflineAudioContext pitch/filter/compressor/
occlusion output through the production host, then closes both in `finally`.
The report pins fixture/host hashes. This establishes browser processing, not
physical speaker output or latency. `npm run test:host` includes bounded effects
ownership, partial allocation cleanup and pitched stream scheduling checks.

### AI perception

`node scripts/archive/check-perception.mjs test-results/NEW-PROOF` compares generic and
2D/3D physical sight/hearing fixtures, exact complete saves and continuation. It
reuses SDK native-dev/release-Wasm caches, requires 12 GiB free and retains reports.
Review the idle SDK cache at 8 GiB. No new game or browser device required.

`node scripts/archive/check-perception-budgeted.mjs NEW_OUTPUT` verifies eight small
budgeted sight cases in both XY and XYZ, comparing complete native/Wasm state,
solver saves, freshness and continuation. It pins two Cargo jobs and the SDK
`target`, requires 12 GiB free, and retains compressed JSON traces.

For CPU timing and detection latency together, run:

```sh
CARGO_BUILD_JOBS=2 cargo run --release -p engine_physics2d --example perception_bench --locked -- \
  --mode paired --sight-budget 512 --obstacles 256 --warmup 16 --ticks 96 --trials 3 --profile
```

The engine-only dense/sparse fixture reports complete tick median/p95/peak,
per-system profiles, sight work, all affected sensors' detection delay and missed
transients. Profiled stepping must preserve every complete state hash; save restore
is also checked. `--mode default` and `--mode budgeted` isolate either policy.
It creates no project or private Cargo cache; redirect JSON to a fresh evidence
file if retaining a run. Timing is host dependent and includes scheduling noise.
See [the contract and measured tradeoffs](../docs/reference/perception-budgeted.md).

`node scripts/archive/check-behavior-reactive.mjs NEW_OUTPUT` compares complete native/release-Wasm reactive selector/sequence and parallel all/any task snapshots, pause, cancellation, timeout and saved/dormant continuation. Uses SDK caches, writes fresh reports; no new game. Run matching native CLI and Wasm builds for public integration.

`node scripts/archive/check-navigation3.mjs NEW_OUTPUT` compares six engine-only native/release-Wasm tile-run, rotating-carrier, carving and crowd cases with exact saves. Requires12 GiB free; reuses SDK caches, writes fresh reports and creates no game. See [the contract](../docs/reference/navigation-expansion.md).

`node scripts/archive/check-rotating-carrier.mjs NEW_OUTPUT` compares complete native/release-Wasm off-center3D yaw carry and rotating navigation docking, including mid-rotation saves. Uses SDK caches and a fresh report directory; no game or GPU claim.

### Heightfield terrain acceptance

`node scripts/archive/check-terrain.mjs OUTPUT --stream` runs the tiny paged-heightfield
fixture: atomic delivery, eviction, deformation, return and exact native/Wasm
save continuation. It uses the same SDK cache policy. The expansion browser
fixture is `/terrain-expansion.html?backend=webgpu` / `webgl`; it exercises layer
textures, triplanar projection, morph selection, cut-cell picking and production
page admission. Neither fixture creates a new game.

`node scripts/archive/check-terrain.mjs OUTPUT` creates a fresh evidence directory and reuses SDK native/release-Wasm caches for exact full solver continuation and zero-time source-edit comparison. It requires the pinned tools and 12 GiB free; no disposable game build or game startup. See [terrain contract](../docs/reference/terrain3d.md). GPU evidence separately uses `serve-render-capabilities.py --port 4197 --web web` and `/terrain-capabilities.html?backend=webgpu` / `webgl`, after matching CLI/Web builds. Keep readouts/screenshots; stop the fixture server when done.

### Environment lighting acceptance

`node scripts/archive/check-environment.mjs OUTPUT` creates fresh native/Wasm component/save evidence using SDK warm caches (12 GiB free required). It does not render. After matching CLI/Web builds, use `serve-render-capabilities.py --port 4197 --web web` and `/environment-capabilities.html?backend=webgpu` / `webgl` for actual image/probe/lightmap rendering. See [contract and limits](../docs/reference/environment-lighting.md); stop the fixture server afterward.

### Decals and particle interactions

`node scripts/archive/check-particle-collisions.mjs OUTPUT engine_physics` (or
`engine_physics2d`) compares complete native/release-Wasm collision, delayed child
emission and saved continuation in both plugin orders. It requires a fresh output
and 12 GiB free, reuses SDK caches and creates no game. Use matching CLI/Web builds
and `serve-render-capabilities.py --port 4197 --web web` with
`/effects-expansion.html?backend=webgpu` / `webgl` for decals, soft intersections,
mesh particles, dormant dependencies, invalid admission and read-only rendering.
Retain readouts/screenshots and stop the server afterward. See [limits](../docs/reference/effects-expansion.md).

### Physical character and vehicle acceptance

`node scripts/archive/check-physical-characters.mjs NEW_OUTPUT` compares exact full
native/release-Wasm ragdoll handoffs, pending requests, physical and recovery poses,
wheel suspension/traction and saved solver continuation in both plugin orders.
Requires 12 GiB free, reuses SDK caches and retains reports in a fresh
directory. No new game or GPU claim. See [contract](../docs/reference/physical-characters.md).

### Multiplayer proofs

`node scripts/archive/check-network-lifecycle.mjs test-results/NEW` builds one engine-only
fixture in the SDK's existing native/release-Wasm caches, then drives it in real
Playwright Chromium and WebKit. It requires the pinned wasm-bindgen tool, installed
browser binaries, permission to bind loopback, a fresh output directory and at
least 12 GiB free. It compares complete native/browser-Wasm lifecycle receipts and
performs actual HTTP preloading between travel/save/return stages. It checks page
admission, cancellation, reconnect barriers, stale frames/inputs, exact save
continuation, terrain collider removal and a one-asset byte-cache budget. It does
not claim rendering or multiplayer HTTP transport coverage. The small native
fixture embeds both authority and peers, so its Wasm is a test harness, not a
public private-view client bundle. Browser/server cleanup runs in `finally`;
receipts and bindings stay in the output directory. There is no disposable game
or copied Cargo target. See [the integration review](../docs/history/integration-review.md).

`node scripts/archive/check-network.mjs test-results/NEW` compares complete native/Wasm session and prediction results using SDK caches. `node scripts/archive/prepare-network-browser.mjs test-results/NEW` prepares matching production Wasm bindings, a native loopback server and a two-client fault fixture; it does not start a process or establish browser acceptance. Run its printed command, open `/network.html`, press Run and preserve the actual report. Stop the task-owned server afterward. No disposable project target is created. See [multiplayer](../docs/architecture/multiplayer.md).

### Reverb acceptance

`node scripts/archive/check-audio-reverb.mjs test-results/NEW` uses warm SDK caches for native/Wasm exact intent continuation. `node scripts/archive/prepare-reverb-browser.mjs test-results/NEW-BROWSER PROOF/native.json` copies only the bounded source fixture and production audio adapter; it does not build or launch a browser/server. Serve the resulting directory on loopback and press Run at `/reverb.html` for actual OfflineAudioContext measurements. Retain the report and stop the task-owned server.

`node scripts/archive/check-atlas-packing.mjs test-results/NEW` compares exact native/release-Wasm PNG bytes and frame mapping, retaining `atlas.png`. It reuses SDK caches and creates no game/project build cache. Public apply/retry/conflict/export is covered by CLI `sprites` tests. See [atlas packing](../docs/reference/atlas-packing.md).

`node scripts/archive/check-rig-mapping.mjs test-results/NEW` compares complete native/Wasm selected-skin proposals and retargeted tracks for a real character with target namespace/case changes and reversed skin order. SDK cache only. Public guarded apply/retry/conflict/continuation is covered by CLI `retargeting` tests.

`node scripts/archive/check-network.mjs test-results/NEW --view` compares private-view
projections, interest entry/exit and authoritative continuation exactly across
native and release Wasm. `node scripts/archive/prepare-network-view-browser.mjs
test-results/NEW` prepares a native-only private fixture and the stock public SDK
Wasm. Run its printed loopback server and both WebGPU/WebGL URLs, press Run, save
the actual reports and stop the owned server. The preparation command itself is
not browser acceptance. It reuses SDK caches and creates no game or independent
Cargo target.

`node scripts/archive/check-network.mjs test-results/NEW --lag` compares historical hit
queries and unchanged authoritative continuation exactly across native/Wasm.
`python3 scripts/archive/check-network-https.py --output test-results/NEW` builds the small
SDK fixture server and runs real verified TLS through an isolated authenticated
proxy. Requires OpenSSL and local socket permission; test keys live in a temporary
directory, no trust store is changed. The script stops both server and proxy on
success/failure, retains reports and reuses SDK build storage. It is not a public
deployment or Caddy acceptance test.

### Network world travel

`node scripts/archive/check-network.mjs test-results/NEW --world` checks exact native/Wasm
forward/return travel and campaign-save continuation. It reuses SDK caches.
`node scripts/archive/prepare-network-view-browser.mjs test-results/NEW --world` prepares
the native world fixture and stock public SDK clients. Start the printed server,
open `/network-world.html?backend=webgpu` and `?backend=webgl`, and press Run on each.
Preserve actual reports/screenshots; preparation alone is not GPU evidence. Stop
the task-owned server. This creates no game or disposable Cargo target.

### Static mesh detail acceptance

`node scripts/archive/check-mesh-lod.mjs NEW_OUTPUT` compares immutable simplified GLB
bytes and constraint receipts exactly between native and release Wasm. It reuses
SDK caches, requires 12 GiB free, and writes reports and a tiny Wasm fixture package.
For the browser fixture, rebuild CLI/Web and pass `--mesh-lod-data NEW_OUTPUT/native.json`
to the fixture server. Open `/mesh-lod.html?backend=webgpu` and `?backend=webgl`
through `serve-render-capabilities.py`. Check delayed loading/fallback, dither
selection, picking, eviction and unchanged authority. Stop the server afterward.

### Offscreen region model acceptance

`node scripts/archive/check-background-regions.mjs NEW_OUTPUT` compares exact native/Wasm
model values, snapshots and saves through cadence, pause, cancelled candidates,
archived travel and additive membership. Requires pinned Cargo/wasm-bindgen and
12 GiB free. It reuses SDK dev/release-Wasm caches, creates no game project and
retains the full results and report in the fresh evidence directory. No browser/GPU
claim is made. See [contract](../docs/reference/background-regions.md).

### Character physics expansion

`node scripts/archive/check-character-expansion.mjs NEW_OUTPUT` builds the SDK physics
fixture natively and for release Wasm, then compares exact snapshots, receipts,
prepared ragdoll fragments and solver continuation. It covers sideways gravity,
rotated foot probes, virtual-mass pushing, contact-gated ragdoll balance, all three
recovery choices and pending recovery restore. Requires pinned Rust/Wasm tooling,
Node and at least 12 GiB free. Reuses the SDK target cache; creates a fresh report
folder with native/Wasm JSON. No new game or GPU claim.

### Area lighting and transparency

`/render-expansion.html?backend=webgpu` and `?backend=webgl`, served by `serve-render-capabilities.py`, run isolated area-light and weighted-transparency GPU fixtures. Require matching rebuilt CLI/Web, retain the readout/screenshots, and stop the task-owned server. No project or game is created. See [contract](../docs/reference/area-transparency.md).

### Animation expansion

`node scripts/archive/check-animation-expansion.mjs test-results/NEW-ANIMATION-PROOF`
builds only SDK diagnostic examples in the shared native and release-Wasm caches.
It requires pinned Cargo/wasm-bindgen, Node and 12 GiB free. It writes complete
native/Wasm data, Node Wasm packages and a report into a fresh directory; it
creates no game/project and never copies targets. It compares XYZ root-motion
saves/continuation, reviewed anatomical transfer and automatic sprite chain data.
Public preparation guards are covered by CLI retargeting/sprite tests.

### Expanded audio

Expanded audio acceptance: `node scripts/archive/check-audio-complete.mjs NEW_OUTPUT`
reuses SDK native/release-Wasm caches. It compares complete authoritative room,
speed and save state exactly, and separately retains every compressed PCM sample
bit with measured native/Wasm device differences. The original bit-equality failure
is retained in expansion4 evidence; codec output is not checkpoint authority.
Run `check-audio-stretch-host.mjs` (also in the host suite), then rebuild CLI/Wasm
and open `/audio-complete.html` from `serve-render-capabilities.py` for real
OfflineAudioContext codec, impulse, room and speed checks. The current diagnostic
route requires `--audio-data NEW_OUTPUT/engine_features-audio_complete/native.json`
on the fixture server; it never selects a historical run implicitly.
Save its visible report, close the fixture tab and stop the loopback server. No
new game project or per-proof target is created. The audio contract documents the
ADTS/Ogg subsets, five-second WSOLA bound and room approximation limits.

### Vehicle drivetrain and contacts

`node scripts/archive/check-vehicle-expansion.mjs NEW_OUTPUT` reuses SDK native and release
Wasm caches for complete checkpoint comparisons: gears, neutral/clutch/reverse,
three differential modes on split support, and ray/sphere/cylinder contacts over a
narrow rail. Run focused `vehicle_expansion` and legacy `physical_characters` tests
first. No new game or browser-side simulation is involved. The helper writes
native/Wasm JSON and a report; retain evidence and clean completed SDK proof
binaries once Cargo is idle. Match CLI and Wasm builds before the next public proof.

### Polygon platformer routing

`check-polygon-routes.mjs OUTPUT` builds SDK physics2d native/release-Wasm examples in the existing cache, compares slope-walk/jump preparation and complete restored solver state, and retains JSON/build hashes under the fresh output directory. Requires the pinned Rust/Wasm toolchain and 12 GiB free; creates no game or separate target cache.

### Cloud progress synchronization

`node scripts/archive/check-progress-cloud-browser.mjs OUTPUT SAVES_JSON` uses the current CLI, explicit input from the SDK `cloud_progress_fixture` example, installed Playwright Chromium/WebKit and OpenSSL. It starts a local HTTPS proxy and cloud server, verifies two independent IndexedDB clients/conflicts/retries, then stops children and removes temporary credentials/keys in `finally`. Keeps evidence/store data, creates no game or target cache.

### Native terrain and tile page delivery

`python3 scripts/archive/check-native-pages.py --output test-results/NEW-NATIVE-PAGES`
builds the SDK native player/fixture and current Wasm, then exercises a small
mixed terrain/tile package: background delivery, cancellation, eviction, saved
terrain edits, return, native window presentation and disk-save continuation.
It compares six complete native/Wasm states and eight continuation ticks per
state, with actual terrain/tile rendering on WebGPU and WebGL. Requires the
pinned toolchains, installed Playwright browser, at least 12 GiB free, and an
unlocked desktop with GPU/audio devices for the native window check.

`--headless` explicitly omits native window/device acceptance while retaining
worker/runtime and real browser checks. `--skip-build` is iteration only and does
not establish freshness. The helper reuses SDK caches, creates no game or private
Cargo target, stops child process groups, and calls `finish_proof` in `finally`.
Fresh output retains the package, logs, reports, screenshots and any native saves.
The lower-level browser helper takes `--fixture FIXTURE_DIR --output NEW_DIR` and
requires current `web/pkg` and the native fixture's `native.json`/`resources`.

### Network page and asset integration

`node scripts/archive/check-network.mjs test-results/NEW --pages` checks exact native/Wasm
page-boundary holds, stale/invalid delivery rejection, generated visibility,
prepared-world admission and complete save continuation. It uses SDK caches.
`node scripts/archive/prepare-network-assets-browser.mjs test-results/NEW_BROWSER` builds
one SDK server and matching stock Wasm, copies browser payloads and prints the
server command. Run both printed WebGPU/WebGL URLs and press Run to check
credentialed mesh downloads, anonymous denial, responsive polling during detail
loads, fallback/picking, terrain pages and two-peer travel. Save the JSON reports
and screenshots, then stop the owned server. Preparation is not browser evidence;
no game or independent Cargo target is created. The fixture source asset catalog
is retained. `check-network-view-runtime.mjs` is part of the host suite and checks
stale generation, ownership and world rejection separately.

## Android development APKs

`package-android.py` is invoked by `engine export --target android --backend native`; it needs Android SDK/platform/build tools, NDK, Java and a current Rust cross-build as described in [mobile exports](../docs/guides/mobile-exports.md). It creates a new APK and retains a project-local development signing key. `--orientation portrait|landscape` and `--icon PNG` (a legacy launcher icon) are optional; `engine export` passes them from its own `--orientation` and `--icon DIR` flags. No store upload or Gradle cache is involved.

`prepare-mobile-fixture.py --project NEW_PROJECT` copies the existing Arena scene and adds two touch controls through guarded public operations. `check-mobile-player.py --output OUTPUT --adb ABS_ADB --serial SERIAL` requires its current APK in `OUTPUT/export`; it uninstalls/reinstalls only `com.engine.mobilefixture` (including its old saves), sends actual Android input, checks suspension/relaunch and retains screenshot/diagnostic evidence. It stops the fixture app in `finally`; it does not stop an emulator it did not start. `node scripts/verify/check-mobile-replay.mjs OUTPUT web/pkg` requires matching Wasm and compares full recorded mobile state. Follow the usual proof/cache cleanup discipline; emulator evidence is not physical-mobile performance evidence.

### iOS native fixture

`package-ios.py` is the CLI-owned packager for arm64 Simulator/unsigned device apps.
`check-ios-player.py --output OUTPUT --simulator UDID` requires Xcode, an already
exported dedicated fixture and a booted Apple Silicon Simulator. It resets only the
fixture/test-runner apps, sends real touches through XCTest and verifies OS
suspension/save restoration. It retains reports, screenshots and XCTest results;
`finally` stops its apps and removes its unique temporary DerivedData cache. Follow with `check-mobile-replay.mjs OUTPUT web/pkg`.
See [the iOS guide](../docs/guides/ios-exports.md) for signing bounds and build storage.

## Shared UI and combined VFX

`python3 scripts/archive/check-ui-vfx.py --output NEW_DIRECTORY` builds matching SDK
fixtures and web bindings, runs real WebGPU/WebGL UI/effects checks and macOS
native scripted widgets/save/relaunch with exact Wasm replay. It needs an unlocked
Mac, local browser/GPU/audio access and 12 GiB free build headroom.
At fit-table surfaces with k = 2, 3 and 4 it also measures the font-pixel blocks of the
grid label in `native_ui_grid_tests.rs`, composed on the real offscreen renderer with its
receipt, and, with the window, checks the UI grid fixture's
(`fixtures/ui-grid-window.scene.json`) resolved grid and device against the window's receipt
at four fit-table surfaces (k = 2, 3, 3, 4). A case whose window the display's visible frame
(NSScreen) constrains reruns with the window's render surface pinned to the exact fit-table
size, and the report (`grid.window`) keeps the window size the OS gave, the display frames and
the mode of each case. A case beyond the GPU surface limit is BLOCKED with the display size,
and the step fails unless k = 2, 3 and 4 each ran.
`--headless` omits native device execution; `--skip-build` requires current
artifacts. Optional `--tick-p95-ms`, `--draw-p95-ms`, `--frame-p95-ms` fail
when either density/backend exceeds the selected budget. Evidence includes
source/artifact hashes, raw samples, screenshots and explicit scope. It reuses
the SDK target, creates no game project, and retains no copied compiler cache.
See [combined effects](../docs/reference/effects-preview.md) for metric limits.

## Browser playtest repair loop

`node scripts/archive/check-playtest-host.mjs` checks recorder bounds and state isolation
against the current bundled Wasm. `node scripts/archive/check-playtest-workflow.mjs
NEW_DIRECTORY` requires the current CLI/Wasm, pinned npm tools and Chromium. It
uses public guarded operations on an existing Arena copy, exported WebGPU/WebGL
players and Studio, then proves failure-before/repair-after, exact native replay,
Wasm/save continuation and bounded IndexedDB retention. It leaves packages,
recordings, screenshots and reports, with no independent build cache or new game.
`node scripts/archive/playtest-regression.mjs --project ROOT --recording FILE --assertions
FILE --start fresh --output NEW_CASE` replays the recording with its original
retained build and writes a scenario for the recorded scene. For a standalone
bindings directory, use `--pkg ORIGINAL_PKG`. The [playtest contract](../docs/guides/playtest-recording.md)
covers checkpoint starts and explicit scene paths.

## Authored follow-camera repair check

`node scripts/archive/check-follow-camera-browser.mjs --output NEW_DIRECTORY` uses current
SDK Wasm, pinned npm browser tools and real WebGPU/WebGL. A two-entity fixture
checks perspective and orthographic views at two distances, fixed orthographic
ground coverage, drawing without state changes, and exact saved continuation.
It also uses real cursor/click/wheel events to verify plane aiming, stationary
camera updates, viewport exit, logical-pixel motion and one-shot wheel delivery.
It owns its loopback server/browser and retains eight PNGs plus a JSON report.
It creates no game project or compiler cache. Run the matching CLI/Wasm build
and `verify_rig_camera.mjs` first; see the [camera contract](../docs/reference/cameras.md).

`node crates/engine_physics/examples/verify_navigation_crowd.mjs` uses the shared
SDK cache for a no-game 100/128-agent physical navigation fixture. It writes
complete native/Wasm checkpoint evidence under `target/navigation-crowd-conformance`,
checks exact save continuation and rejects 129 agents. It needs the pinned Rust
and wasm-bindgen tools, but no browser, service or asset downloads.

`node scripts/archive/check-device-scenarios.mjs NEW_DIRECTORY` requires the current SDK
CLI and Wasm builds. It reuses the arena scene as an input-wiring fixture and
checks raw device mapping, logical holds, profiling and exact native/Wasm save
continuation. It writes a small scene and evidence without a new game/cache.
See [scenario input tapes](../docs/guides/scenario-inputs.md).

## Runtime and rendering primitives

`crates/engine_core/examples/verify_procedural_geometry.mjs` and
`crates/engine_features/examples/verify_runtime_tweens.mjs` /
`verify_gpu_particles.mjs` reuse the SDK target for exact native/Wasm state and
save continuation checks. They create no game project or copied Cargo cache.

The shared fixture also covers ordered screen-color/depth effects, stable target reuse, resize and rejected shader/domain candidates. GPU particle cases check texture atlas wrapping/clamping, size/color/rotation lifetime curves, restored pixels, missing/incompatible images and cumulative buffer allocation stability. Finite GPU emission adds local/world birth frames, drain/stop/restart/destruction, high serial ranges and allocation reuse through births/expiry; the native/Wasm helper compares pending requests, pause and complete restored continuation. GPU depth/blend cases share CPU soft-depth reconstruction and weighted passes; the native example records warm 1,024-particle draw/readback timings and rejects excess shared triangles. The browser runner checks orthographic/perspective/named-view intersections, blending order, stable allocations and the existing CPU soft-depth fixture on both backends.

`cargo run -p engine_render --features native --example runtime_rendering --locked -- NEW_DIRECTORY`
executes a small offscreen GPU fixture and emits source inputs, exact material
bytes, PNGs and a report. Serve those current inputs with
`python3 scripts/archive/serve-render-capabilities.py --port PORT --runtime-rendering-dir NEW_DIRECTORY`
after rebuilding the matching CLI and web package. Run
`node scripts/archive/check-runtime-rendering.mjs http://127.0.0.1:PORT/runtime-rendering.html NEW_BROWSER_DIRECTORY`
for WebGPU execution and WebGL2 portable execution/compute rejection. If the
page never reports (default 120 s, `RUNTIME_RENDERING_TIMEOUT_MS`), the failure
lists the requests still pending and the last fixture case. See
[verification scope](../docs/history/runtime-rendering-verification.md); CPU tests alone
are not device evidence. The shared UI cases check nested geometric masks,
camera viewports and picking, real browser clicks, resize, runtime replacement,
and save/load. All output directories must be fresh.

`node crates/engine_features/examples/verify_controller_conformance.mjs` also
checks live/frozen animation fades and complete UI layout/mask/viewport reports
across native/Wasm checkpoint continuation using the shared SDK cache.
`prepare-mobile-fixture.py --project NEW_PROJECT --presentation-surfaces` adds
masked touch controls and a camera viewport to the existing mobile fixture;
use the Android/iOS player and exact replay checks above for host regressions.

`prepare-mobile-fixture.py --project NEW_PROJECT --ui-grid --pixel` turns on the pixel pipeline, so the
grid takes the receipt's integer fit `k` (3 or 4 on a phone) instead of the scale. The two touch controls
are then taller (`y` 60 to 240 UI pixels), because the player and tape taps are placed in scale-sized
cells and must still land on a control. `check-mobile-replay.mjs` replays the `background`, `resumed`
and `relaunched` reports of a lifecycle tape, or every report with an input trace for any other tape
(`ui-idle`).

### Pixel presentation

`python3 scripts/verify/check-pixel-presentation.py --output NEW_DIRECTORY [--baseline-ref REF]
[--case PREFIX] [--palette FILE] [--skip-build]` runs the `pixel_presentation`
example (a primitives-only fixture, `test-assets/pixel-art/`, on the native
offscreen renderer) and `runtime_rendering`. With `--baseline-ref` it adds a
detached worktree at REF (sibling `<worktree>-base`, or `--base-worktree PATH`; the script removes only a worktree it added, and fails without touching an existing path), runs the
same examples there with their own `target/pixel-base` (a target directory shared with
HEAD lets cargo reuse one side's workspace artifacts for the other), and requires an
identical `pixel_sha256` for every case present at both. `--self-test` reproduces that
on a scratch workspace and fails if either side sees the other's library. One `PASS`/`FAIL` line per case,
assertion and comparison; exit 1 on any failure; goldens are never re-baselined.
The example alone is `cargo run -p engine_render --features native --example
pixel_presentation --locked -- NEW_DIRECTORY [--case PREFIX] [--palette FILE.json]
[--bench]`; it writes `native.json`, one PNG per capture and `fixture.json`.
`node scripts/browser/check-pixel-presentation-browser.mjs --output NEW_DIRECTORY --fixture
NATIVE_DIRECTORY [--backend all|webgpu|webgl] [--web web] [--port N] [--case PREFIX]`
replays that fixture on WebGPU and WebGL2 (needs `scripts/build-web.sh` and
`npm ci`), reads frames back by screenshotting the canvas element, runs the same
assertions and reports any byte difference from native with its maximum channel
delta. Each later pixel package adds one module and one registry line on each
side (`cases/mod.rs`, `scripts/pixel-presentation/cases/index.mjs`). Output
directories must be fresh.

The `palette/` cases (`test-assets/pixel-art/palette/`, regenerate or verify with
`python3 test-assets/pixel-art/palette/make_palette.py [--check]`) render 48 unlit
sRGB colours with `post.tone_mapping: none` and require every 96×96 cell byte-exact on
Metal, WebGPU and WebGL2, plus a counterfactual on the 8-bit linear target, identity and
snap LUTs, and the dither crossfade. `--palette FILE.json` (a list of 48 `#rrggbb`
strings) replaces the fixture palette in `palette/unlit48` and the counterfactual; for
example `scripts/verify/check-pixel-presentation.py --case palette/unlit48 --palette FILE.json`.
LUT strips are texture assets: the example admits them with `Ctx::import_texture`
(sha256 ids) and `fixture.json` carries their bytes for the browser check.

The `pixel_sprites/` cases render 1080×1920 pixel-mode scenes with the 64×64 atlas `test-assets/pixel-art/sprites/sprites.png`: a 16×24 and a 15×23 camera-plane cutout frame must cover exactly their internal pixels, texels in order, over an 11×11 camera sweep and an 11×11 pivot sweep (corners on the lattice); a wall in front of or behind a pivot sprite hides all or none of its 384 pixels, and a tilted quad is partly hidden with `depth: quad` but wholly shown or hidden with `pivot`; a cutout sprite's outline equals the edge mask of its alpha and `outline_ids: false` draws none; the drawn rectangle picks at nine residuals; default sprites are not pixel sprites. The `stability/` cases render 1080×1920 pixel-mode scenes with an axis-aligned or the
pan sweep's camera: a pixel-snapped cart (a root with two wheels in its `group`) driven
0.1 texel per tick must repeat or shift one whole internal texel per frame without its
wheels separating; the pan sweep under `environment.shadow` (1024 map, `snap`) must do
the same including every shadow edge pixel, while the same sweep without the block, with
a box moving off screen that makes the refit follow it, must not; flat quads at `fade`
0, 0.5, 1 and -1 and the A/B pair at 0.25 and -0.75 must cover exactly 100%, 50%, 0%,
nothing and once, and the pair's shadow must equal an opaque quad's; the shadow maps
must stay unallocated until a frame needs them. The browser mirror reads the composed
surface instead of the internal image. The deleted-root case is in
`crates/engine_core/tests/render_extensions.rs`.

### Native desktop audio DSP

`python3 scripts/archive/check-native-audio-dsp.py --output NEW_DIRECTORY` reuses SDK
native/release-Wasm artifacts and the streaming fixture. It measures production
filter attenuation, compressor dynamic range and release-profile 64-voice mixer cost
(using the export host target cache), then checks
real CPAL/GPU output, pause/save/load, disk relaunch and exact native/Wasm state.
Requires unlocked macOS with an output device, pinned tooling and 12 GiB free.
`--skip-build` does not establish artifact freshness; use only with independently
verified matching artifacts. Reports, saves and packages are retained; temporary
proof state is cleaned in `finally`. Moving box/physics occlusion is covered by
`node scripts/archive/check-audio-expansion.mjs NEW_DIRECTORY`. See the
[native DSP contract](../docs/reference/audio.md#native-desktop-dsp) for device differences.

### Structured contact observations

`node crates/engine_runtime/examples/verify_physics_contacts.mjs NEW_DIRECTORY`
compares complete native/Wasm 2D/3D solver-contact checkpoints, geometry oracles,
pause, independent notification readers and saved continuation. It needs the
pinned Rust/Wasm toolchain, wasm-bindgen and Node, checks for 12 GiB free, reuses
the SDK target and writes compressed evidence to a fresh directory. No new game,
private Cargo cache or device is created. See [the contract](../docs/reference/physics-contacts.md).

### Shared rigid-body controls

`node crates/engine_runtime/examples/verify_body_controls.mjs NEW_DIRECTORY`
compares complete native-dev/release-Node-Wasm 2D/3D states for impulses,
persistent forces, torque, velocity, wake, pause, cancellation, incarnation
replacement and save continuation. Independent mass/inertia checks verify the
physical effect. It uses two build jobs, the shared SDK target and compressed
traces; it requires 12 GiB free. No game, private Cargo cache or device is created.
See [the contract](../docs/reference/body-controls.md).

### Owned body forces and gravity

`node crates/engine_runtime/examples/verify_body_influences.mjs NEW_DIRECTORY`
compares complete native/Wasm snapshots and checkpoints for independent forces,
gravity priority/direction/scale, cancellation, lifetime cleanup, activity, pause,
sleep and saved continuation. Requires the pinned Rust/Wasm and wasm-bindgen tools
and at least 12 GiB free disk. Uses the shared SDK target, two Cargo jobs and a fresh
evidence directory; no private cache or game. See [the contract](../docs/reference/body-influences.md).

### Body mass distribution

`node crates/engine_runtime/examples/verify_body_mass_properties.mjs NEW_DIRECTORY`
compares complete native/Wasm mass-distribution fixtures: center/point impulses,
principal inertia frames, shape/mass edits, pause, inactivity, sleep, replacement
and exact save continuation. Requires pinned Rust/Wasm/wasm-bindgen tools and
12 GiB free; uses the shared SDK target and two jobs. No game or private cache.
See [the contract](../docs/reference/body-mass-properties.md).

### Rigid-body motion settings

`node crates/engine_runtime/examples/verify_body_motion.mjs NEW_DIRECTORY`
compares complete native-dev/release-Node-Wasm 2D/3D damping, axis locks,
sleep/wake, activation, pause, CCD crossings and saved continuation. It checks
that settings edits retain solver handles. Uses two build jobs, the shared SDK
cache, compressed traces and a 12 GiB free-space guard. No new game or device
is created. See [the contract](../docs/reference/body-motion-settings.md).

### Pairwise collision exceptions

`node crates/engine_runtime/examples/verify_collision_exceptions.mjs NEW_DIRECTORY`
compares complete native-dev/release-Node-Wasm pair filtering for CCD, sensors,
sleep, capsule/top-down sweeps, removal, incarnation replacement, pause and save
continuation. Geometric queries retain their own filters. Uses two build jobs,
the shared SDK cache, compressed traces and a 12 GiB free-space guard. No game,
private Cargo cache or device is created. See [the contract](../docs/reference/collision-exceptions.md).

### Physics materials

`node crates/engine_runtime/examples/verify_physics_material.mjs NEW_DIRECTORY`
compares complete native/Node-Wasm floor-and-box traces for friction, bounce,
combination rules, runtime edits, sleep and saved continuation. It uses the SDK
`target`, two Cargo jobs, pinned wasm-bindgen and a fresh evidence directory with
at least 12 GiB free. No game, private cache or GPU/device check is created.
See [the material contract](../docs/reference/physics-materials.md).

### Kinematic command conformance

`node crates/engine_runtime/examples/verify_kinematic_commands.mjs NEW_DIRECTORY`
checks exact native-dev/release Node-Wasm target motion, teleport, dynamic pushing,
rotation, lifetimes, pause and saved continuation. Requires the pinned Rust/Wasm
and wasm-bindgen tools and 12 GiB free. Uses the root Cargo cache with two jobs
and writes compressed observations and a report to a fresh evidence directory.
It creates no game. See [the contract](../docs/reference/kinematic-commands.md).

`node crates/engine_runtime/examples/verify_kinematic_sweeps.mjs NEW_DIRECTORY`
uses the same prerequisites/cache discipline for exact thin-wall, overlap/touch,
compound, filter, parented-body and saved-hit conformance. It writes compressed
native/Wasm observations and a report. Node bindings are temporary.

`node crates/engine_runtime/examples/verify_motion_test.mjs NEW_DIRECTORY` compares
complete native-dev/release-Node-Wasm body motion queries and unchanged checkpoints.
It covers hypothetical/chained poses, admitted geometry, queued work, body authority
and restored/replaced identities. Pair it with `verify_kinematic_sweeps.mjs` for
prediction-versus-execution coverage. Both reuse the shared root cache, require
12 GiB free and create a fresh evidence directory. No game or device check. See
[the motion test contract](../docs/reference/motion-tests.md).

`node crates/engine_runtime/examples/verify_recovery_test.mjs NEW_DIRECTORY` compares
complete native-dev/release-Node-Wasm overlap recovery results and unchanged state.
It covers corners, compounds, tight spaces, budgets, filters, explicit application
and restore/replacement. It reuses the root target, requires 12 GiB free and creates
a fresh evidence directory. No game or device check. See
[recovery tests](../docs/reference/recovery-tests.md).

`node crates/engine_runtime/examples/verify_slide_test.mjs NEW_DIRECTORY` compares
complete native-dev/release-Node-Wasm sweep-and-slide plans and saved command state.
It reuses the existing body-query fixture and SDK target with two Cargo jobs;
requires pinned Rust/Wasm tools, wasm-bindgen 0.2.129 and 12 GiB free. It retains
compressed full traces and artifact hashes in the fresh directory.
No new game, GPU or device proof. See [slide tests](../docs/reference/slide-tests.md).

`node crates/engine_runtime/examples/verify_relative_motion.mjs NEW_DIRECTORY`
compares complete native-dev/release-Node-Wasm two-body translation queries:
moving crossings and witnesses, compound gaps, filters, replacement history and
save continuation. It uses the existing fixture, shared target and two Cargo jobs.
Requires pinned Rust/Wasm, wasm-bindgen 0.2.129 and 12 GiB free. It writes
compressed traces and artifact hashes to a fresh directory. No device check.
See [relative motion](../docs/reference/relative-motion.md).

`node crates/engine_runtime/examples/verify_rotation_sweep.mjs NEW_DIRECTORY`
compares complete native-dev/release-Node-Wasm rotating-door, compound-gap,
translating-pivot, filter and historical-save observations. Uses the existing
body-query fixture and shared target with two Cargo jobs. Requires pinned
Rust/Wasm tools, wasm-bindgen 0.2.129 and 12 GiB free. Retains compressed traces
and artifact hashes in a fresh directory. No game or device check.
See [rotation-aware sweeps](../docs/reference/rotation-sweeps.md).

`node crates/engine_runtime/examples/verify_rotation_move.mjs NEW_DIRECTORY`
compares complete native-dev/release-Node-Wasm collision-aware kinematic turns
using the existing body-query fixture. Covers pivots, full winding, compound gaps,
translation plus rotation, bounded failures, cancellation and saved continuation.
Uses the root SDK target with two Cargo jobs and checks 12 GiB free first. It
saves compressed snapshots and checkpoints with the report. No new game,
private cache, device or performance claim. See [rotation moves](../docs/reference/rotation-moves.md).

`node scripts/host/check-ship-shell-host.mjs` (part of `npm run test:host`) runs the web
ship shell against DOM mocks in plain node: the device-pixel backing store, splash,
fatal screen, audio unlock, back hook and `player.js` in both shells with the dev
panels absent from the loaded export. `node scripts/browser/check-ship-shell.mjs --export
SHIP_EXPORT --output NEW_DIR [--backend both|webgl|webgpu] [--browser chromium,webkit]
[--modal-export SHIP_EXPORT_OF_MODAL_FIXTURE]` drives an export written with
`--shell ship` in real browsers at 390x844 (DPR 3) and 412x915 (DPR 2.625) with
emulated safe areas (Chromium is launched once per ratio with
`--force-device-scale-factor`): no nav or dev module request, insets, canvas device
size, audio unlock, throttle, back, splash and the fatal screen, with a screenshot per case
(and one with the emulated notch drawn) for judging. Needs `web/pkg`, wasm-bindgen
0.2.129 and `npm ci` with Playwright's browsers. No audible-output or device claim.
See [web shipping](../docs/guides/web-shipping.md).

`node scripts/host/check-ship-persistence-host.mjs` (part of `npm run test:host`) runs ship
persistence in plain node on a fake IndexedDB: strict durability on every readwrite
transaction, each restore branch, quarantine order, the third failure and the recovery
screen, foreign game ids, Retry/Export/Start new, autosave timing on a fake clock, saves
only between ticks, the replay hash with autosave on and off, and the fatal flush.
`node scripts/browser/check-ship-persistence.mjs --game-upgrade DIR --web WEB --output NEW_DIR
[--backend webgl|webgpu] [--browser chromium,webkit] [--cases a,b]` drives two ship
exports of an application with a progress migration between builds (DIR is the output of
`python3 scripts/verify/check-progress-upgrade.py --game action-game --output DIR`; run that
first, the check waits for its `report.json`) at one origin and path in Chromium and
WebKit: reload restores exactly, autosave within 10 s of active time, a hidden tab saves,
strict durability as the browser reports it, a corrupt record is quarantined byte for byte,
the third failure shows the recovery screen and changes nothing, Start new keeps every
record, a fatal Restart restores, the two-build migration, and a recorded input sequence
on a synthetic clock with autosave on and off. `--export DIR` runs one ship export (no
build swap); `--reuse-exports DIR` with `--game-upgrade` reuses the `export-n` and
`export-n1` directories of an earlier run. Needs `target/debug/engine`, `web/pkg`, wasm-bindgen 0.2.129 and Playwright's
browsers; it writes `recovery-*.png`, `fatal-*.png` and `report.json`. IndexedDB flushing
to disk and a Capacitor WebView are not established. See
[web shipping](../docs/guides/web-shipping.md#persistence).

## Phone bring-up kit

`. scripts/mobile/env.sh` (zsh or bash) exports the Android SDK/NDK, JDK, `adb`, pinned `wasm-bindgen`, heavy-lock and Simulator names the spike runner uses (and its sccache build-cache names when `/opt/homebrew/bin/sccache` exists), picks the highest installed Android build-tools and platform that are at least 35.0.0 and android-35 (`ENGINE_ANDROID_BUILD_TOOLS` / `ENGINE_ANDROID_PLATFORM` override; the APK still targets SDK 35), and defines the `hk_*` helpers, `hk_build` included. `scripts/mobile/env.sh --check` prints one `ok:` or `missing:` line per prerequisite with its install item and exits 1 if any is missing; it installs nothing. `scripts/mobile/fixture-ids.json` is the allowlist of fixture app ids every device script accepts (`fixture_ids.py`; the git-ignored `fixture-ids.local.json` holds a Personal Team replacement). See `scripts/mobile/README.md`.

`scripts/mobile/launcher.py` (`component(adb, serial, app)`) resolves the launcher activity of the installed app with `cmd package resolve-activity --brief -c android.intent.category.LAUNCHER` and falls back to `android.app.NativeActivity`; `check-mobile-player.py`, `check-world-tap.py` and the device-lab launch commands use it, so they drive the Kotlin `EngineActivity` template build and the development APK alike.

`check-mobile-player.py` also takes `--app-id` (allowlisted) and `--touch-span-s S` (S above 1 taps every 0.5 s for S seconds; the app's 4,096-frame input trace counts every tick from launch through resume, about 36 per second on the `hk_pixel8` AVD and up to 60 on a phone, so use 40 or less; a truncated trace fails the run), records the device model, manufacturer, Android release, SDK, page size and GPU in `report.json` (also written as `mobile-report.json`), counts the crash markers logged since the run started (`logcat -d -T` from the device clock; the shared log is never cleared), and runs on a physical phone's `adb` serial unchanged. `report.json` also carries `stage` (the last step started) and, when the device or its connection rather than the app stopped the run (a locked device, a lost `adb` or `devicectl` connection), `blocked`; `device-lab/acceptance.py from-check` records such a run as `blocked`, not `failed`. A run whose cleanup fails has `passed: false`.

`sign-ios-dev.py --list` prints the signing identities and provisioning profiles it can see and changes nothing. `sign-ios-dev.py --app OUT/export/Game.app --identity SHA1 --profile FILE --output OUT/signed/Game.app [--device UDID]` copies an unsigned device app, embeds the profile you chose, signs it with the identity you chose and verifies it; it never chooses an identity or profile and never lets Xcode update provisioning.

`check-ios-device.py --output OUT --device UDID [--touch assisted|xctest]` installs the signed fixture on a paired iPhone with `xcrun devicectl`, backgrounds it by launching Settings, relaunches it and compares the restored checkpoint hash, writing the same reports as `check-mobile-player.py` so `check-mobile-replay.mjs OUT web/pkg` works unchanged. It records `scripted` or `assisted` per step and touches only the fixture app and the process it launched.

`ios-canary.py --output NEW --simulator UDID [--developer-dir DIR]... [--device UDID --identity SHA1 --profile FILE]` exports the Arena fixture with each Xcode, runs `check-ios-player.py` on the booted Simulator (and `check-ios-device.py` with `--device`), reads the app's Simulator log for UIKit's UIScene-lifecycle messages and writes `NEW/canary.json` (`outcome`: `winit_ok`, `winit_fails` or `inconclusive`, plus `cause: uiscene_required` when UIKit killed the app for lacking a scene delegate); exit 0 for a conclusive answer, 1 otherwise. Replay parity of a `winit_ok` run is `check-mobile-replay.mjs NEW/xcode-27.1/simulator web/pkg`.

`device-lab/acceptance.py` writes and validates `engine.device-acceptance@1` records (`new`, `add-device`, `add-case`, `attach-parity`, `validate`, `from-check`); the computed `passed`, looser-than-default thresholds, unknown fields and evidence paths outside the run directory are rejected, and `from-check` refuses emulator and Simulator output. `python3 -m unittest discover -s scripts/device-lab/tests -p 'test_acceptance.py'` and `python3 -m unittest discover -s scripts/mobile -p 'test_mobile.py'` need no device.

## Explicit rendering populations

`node scripts/archive/check-instance-vectors.mjs --output NEW_DIRECTORY` builds only the
shared model example for native and Wasm using the SDK cache, compares complete
f32 bits and retains JSON evidence. It needs the pinned Wasm target and
`.tools/bin/wasm-bindgen`; it creates no independent project or build cache.
`node scripts/archive/check-instances-browser.mjs --output NEW_DIRECTORY` serves the
primitives-only `test-assets/instances` sources with fresh `web/pkg`, checks actual
WebGPU/WebGL2 prefix and restored-burst captures, and retains PNGs and JSON. It
stops its browser and loopback server in `finally`; it does not compile.
`ENGINE_INSTANCE_EVIDENCE=/absolute/report/path cargo test -p engine_render
--features native --test instances --locked -j2` additionally retains native
Metal PNGs and receipts (the test process starts in the crate directory, so use an
absolute report path). See [instance rendering](../docs/reference/instance-rendering.md).

The GPU particle conformance helper also runs the shared behavior/sequence control
fixture (`crates/engine_features/examples/support/gpu_controls.rs`), comparing
complete native/Wasm checkpoints, pending seek requests, pause and deletion
continuation. `check-runtime-rendering.mjs` exercises the selected sequence preview
on actual WebGPU and rejects compute admission on WebGL; see
[verification](../docs/history/runtime-rendering-verification.md).

The existing native `runtime_rendering` fixture also writes `visibility-cost.json`:
eight 4,096-particle GPU emitters with eight/one/zero owners visible, measured with
blocking readback. Dispatch counts are asserted; noisy timing is diagnostic.
`check-runtime-rendering.mjs` checks camera re-entry, independent secondary views,
finite world/local births and saved continuation. See [visibility verification](../docs/history/runtime-rendering-verification.md).

The GPU particle fixture also covers disk/ring, sphere/shell and cone emission,
with shared native/browser scenes and exact native/Wasm saved-input continuation.
For distribution statistics, run the native renderer library test
`production_gpu_shape_distributions_and_transformed_motion` with `--features native`;
it requires a real compute adapter and reads transient GPU output only in the test.
See [the verification guide](../docs/history/runtime-rendering-verification.md) for commands
and backend limits. Reuse the SDK cache and retain only reports/captures after the proof.

The shared runtime-rendering proof includes CPU/GPU aspect ratio, velocity
alignment and capped stretching. CPU cases execute on WebGL and WebGPU; compute
cases require WebGPU/native. `verify_particles.mjs` and `verify_gpu_particles.mjs`
cover complete saved-input and derived-velocity continuation. Native library tests
also check geometry fallbacks, culling bounds and actual GPU geometry readback;
see [particle quad geometry](../docs/reference/particle-billboards.md).

The shared runtime-rendering fixture also checks CPU particle-attached ribbons,
death/expiration counterfactuals and exact saved redraw on Metal/WebGPU/WebGL.
See [particle trails](../docs/reference/particle-trails.md) and its native/Wasm continuation helper.

The runtime-rendering fixture also verifies [soft billboard trails](../docs/reference/soft-trails.md):
moving opaque intersections, named/padded views, weighted/additive blending,
unchanged hard defaults and exact restored pixels on Metal/WebGPU/WebGL.

### Entity pool lifecycle proof

`node scripts/archive/check-entity-pools.mjs test-results/NEW-DIRECTORY` reuses the SDK target
and the existing lifecycle prefab. Requires the pinned Rust/Wasm toolchain,
`.tools/bin/wasm-bindgen`, Node, Python and at least 12 GiB free. It builds the
native/Node-Wasm fixture, compares complete state and saved continuation through
pool reuse and 2D/3D resets, and records native structural allocation counts against
ordinary prepared spawning. Writes compressed traces, `work.json` and
`report.json`; calls `finish_proof` in `finally`. No game project, device execution,
private Cargo cache, frame-time claim or automatic deletion of retained evidence.

For [shared 3D destination searches](../docs/reference/navigation-shared.md),
`node scripts/archive/check-navigation-shared.mjs NEW_DIRECTORY` compares complete
native/Wasm state and five saved continuations across eleven small cases. It reuses
SDK caches (`-j2`), checks disk/evidence budgets and retains compressed observations.
`cargo run --release --locked -j2 -p engine_physics --example navigation_shared_bench`
compares common and unrelated goals, reporting peak/total CPU work, latency and
cold saves separately; wall-clock results on a busy host are not thresholds.

For [bounded 3D corridor smoothing](../docs/reference/navigation-smoothing.md),
`node scripts/archive/check-navigation-smoothing.mjs NEW_DIRECTORY` compares full
native/Wasm pure geometry reports and physical saves across all three planners,
moving blockers, pause/cancel and saved continuation. It builds one SDK example
per target with `-j2`, requires the pinned wasm-bindgen and 12 GiB free, and
retains compressed reports in the fresh output directory. It invokes
proof cleanup from `finally`; no game/private target, browser or device is created.
`cargo run --release --locked -j2 -p engine_physics --example navigation_smoothing_bench`
prints bounded path-quality assertions and busy-host CPU/save observations.

For [crowd scoring and congestion](../docs/reference/navigation-crowds.md),
`node scripts/archive/check-navigation-congestion.mjs NEW_DIRECTORY` compares 360 exact
native/Wasm checkpoint hashes and selected complete states, with cold JSON saves,
cancellation and destroyed-neighbor cleanup. It uses the shared SDK cache with
`-j2`, requires 12 GiB free and the pinned wasm-bindgen, checks the evidence budget,
and runs `finish_proof` in `finally`. Compressed reports are retained.
The `navigation_congestion` example accepts `--benchmark` for 32/64/128-actor
arrival/stall/CPU measurements and `--profile` for phase/system timings. These
checks create no game, browser or devices and do not assert frame-rate thresholds.

For [reserved navigation passages](../docs/reference/navigation-passages.md), run
`node scripts/archive/check-navigation-passages.mjs NEW_DIRECTORY`. It builds matching
release native/Wasm fixtures in the shared SDK cache and compares ten doorway
cases, every checkpoint boundary, selected full state and cold save continuation.
Requires 12 GiB free, pinned bindgen and evidence within its budget; retains
compressed reports and runs `finish_proof` in `finally`. No new game,
private target or device access. The same example's `--benchmark` alternates
uncoordinated/coordinated four-actor doorway runs and records arrivals and CPU
times without timing thresholds.

For [entity-targeted navigation](../docs/reference/navigation-targets.md), run
`node scripts/archive/check-navigation-targets.mjs NEW_DIRECTORY`. It compares complete
native/Wasm checkpoint boundaries and cold continuation for moving targets through
two doors and back, holding jitter, target replacement, inside cancellation, pause,
budgeted/shared planning and smoothing. It records target updates, physical plan
changes and stable-ticket samples. It uses shared SDK caches, requires 12 GiB free
and evidence within 8 GiB, and calls `finish_proof` in `finally`. No new game,
private target cache or device-performance claim.

For [automatic passage routing](../docs/reference/navigation-route-passages.md), run
`node scripts/archive/check-navigation-route-passages.mjs NEW_DIRECTORY`. It compares
native/Wasm two-door, queue, planner, smoothing, redirect/cancel, retry and pause
cases plus a legacy explicit passage. Every boundary is compared exactly, with
cold saves and selected full snapshots; plan-change counts and stationary-wait
assertions check repeated planning. Uses the SDK target, requires 12 GiB free
and evidence within budget, retains compressed reports, and calls
`finish_proof` in `finally`. No game, private cache or device access.

For the [web platform slice](../docs/guides/web-shipping.md#platform), `node scripts/host/check-ship-telemetry-host.mjs`
(part of `npm run test:host`) needs only node: the D9 lane order, the slice around a fake
driver and the uploader on a fake clock. `node scripts/browser/check-ship-telemetry.mjs --project
examples/platform-fixture --web WEB --output NEW_DIR` exports the fixture with `--shell ship`
and drives Chromium against a local fixture endpoint (facts replay, queue reload and offline,
consent off, a 48 h tape, the paused-clock premise). It needs `target/debug/engine`, a current `web/pkg`, Playwright's
Chromium and 12 GiB free; the fixture project's build cache is the runner's to remove with
`finish_proof`.

`python3 scripts/verify/check-mobile-embed.py --output NEW_DIR --tape scripts/fixtures/mobile-embed/lifecycle.tape.json
[--content RESOURCES_DIR] [--factory arena|platform-mobile]` drives MobileCore on macOS through the exported `engine_host_*` ABI
(`crates/engine_desktop/examples/mobile_embed_driver.rs`, an `engine.embed-tape@1` tape, a headless surface):
prepare, attach, lifecycle, frames, touch, save and relaunch. It checks the reports the tape snapshots (no
error, complete trace, frozen background ticks, exact restore) and every step's expected status, and writes
`NEW_DIR/check.json`; `node scripts/verify/check-mobile-replay.mjs NEW_DIR web/pkg` then replays the same reports in
Wasm. Without `--content` it exports the Arena fixture for macOS (needs `target/debug/engine` and `web/`) and
tears that fixture down with `finish_proof`. `--tape scripts/fixtures/mobile-embed/device-loss.tape.json` loses the GPU device three times (recovered) and a fourth time (a `device_lost` fault carrying RESTART after the exact save) and checks both; `--release` runs a tape as a release build (`EhConfig.flags` 0) and `--expect-no-report` asserts that `data/mobile-report.json` never appeared (D1). It is the builders' inner loop and never mobile-host evidence. `--factory platform-mobile` runs the game of `examples/platform-fixture-mobile/` instead of the bundled Arena (MH-09a); its `services-mock.tape.json` applies a `MockProvider` policy and fixed entropy from the tape header.

`scripts/browser/check-mobile-player.py`, `scripts/archive/check-world-tap.py` and `scripts/device-lab/acceptance.py` accept an export manifest whose `package_kind` is `android_apk` (version 2, REL-4) beside the version 1 `android_player`.

`scripts/check-16kb.py --apk|--aab|--so FILE [--json]` is the static 16 KB check of native libraries (Python 3.9 standard library; tests: `python3 -m unittest discover -s scripts/tests -p 'test_check_16kb.py'`). `scripts/check-android-back.py --output NEW_DIR --adb ABS_ADB --serial SERIAL --app ID [--expect-consumed | --relaunch]` presses Back on the installed fixture and writes `back-report.json`, `logcat.txt`, `activities-before.txt` and `activities-after.txt` (and `activities-relaunch.txt`) (MH-04b, EN-38): it fails when Back finishes the activity (the activity record is read before and after, and a CLOSE transition fails), and `--relaunch` checks the same activity resumes in the same process (tests: `python3 -m unittest discover -s scripts/tests -p 'test_check_android_back.py'`); `check-mobile-player.py --expect-page-size N` fails when the device's `getconf PAGE_SIZE` differs.

`scripts/archive/check-echo-kill.py --output NEW_DIR --adb ABS_ADB --serial SERIAL --apk APK [--app-id com.engine.mobilefixture] [--delay-ms 8000]` (MH-09b; `APK` is a lab export with `core.router` and `lab.echo`) taps `Watch ad` once, presses HOME as soon as `lab.echo` logs the show, asserts the reward is journaled while the app is in the OS background (the journal's `next_seq`, baselined right after HOME with no `sent` line yet, grows within 2 s of the `sent` line; the open show keeps the host OBSCURED, so this is the shell's poll, not a frame) and that the exit save lands after the reward (`background_saved`, coins 0), force-stops and relaunches, and asserts the coins are 10 at relaunch and still 10 three seconds later (granted once); it writes `report.json` plus the report snapshots and `logcat.txt`; exit 0 passes, 1 fails, 2 is a device problem or an inconclusive run (the reward was already sent at the HOME baseline: rerun with a longer `--delay-ms`). It uninstalls only the allowlisted fixture app id.

`scripts/archive/check-presentation-faults.py --output DIR --adb ABS_ADB --serial SERIAL --app ID [--kinds none|K1,K2,...] [--require K1,...] [--duration-s 60]` (BETA-E5; `DIR` holds `export/`, a lab export) installs the export, runs a `play` lab request that injects `presentation_faults` of the listed kinds (`lab_request.py build --presentation-faults K1,K2`), samples `engine-lab/report.json` around a background and resume, and asserts the app keeps ticking with every injected resource degraded once (`faults.json`, `result.json`, `screen.png`, `logcat.txt`); exit 0 passes, 1 fails, 2 is a device problem. `scripts/dev/prepare-mobile-fixture.py --presentation-assets` adds one texture, one GLB mesh and one audio clip to the Arena fixture so a fault run has something of each kind to fail. `check-mobile-player.py` and `check-mobile-embed.py` fail when a clean run's report lists any `presentation_faults`.
