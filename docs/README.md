# Kiln Documentation Index

This index organizes all **223** documentation guides under `docs/`.
Point-in-time acceptance, benchmark, and audit JSON snapshots live in [`evidence/`](evidence/README.md);
machine-readable crate layer policy lives in [`architecture.json`](architecture.json).

## Contents

- [Getting Started](#getting-started) (9) — Entry points, codebase orientation, and end-to-end recipes.
- [Architecture & Contracts](#architecture--contracts) (25) — Core engine layering, determinism, ECS, persistence, and runtime contracts.
- [Authoring & Schemas](#authoring--schemas) (83) — Assets, animation, physics, navigation, AI perception, UI, audio, input, and gameplay primitives.
- [Rendering & Multi-Platform](#rendering--multi-platform) (45) — WebGPU/WebGL/native rendering pipelines, materials, VFX, desktop, web, mobile, and platform services.
- [AI / Agent Workflows](#ai--agent-workflows) (29) — Agentic editing, guarded transactions, debugging, change plans, and evaluation trials.
- [Verification & Performance](#verification--performance) (27) — Verification pipelines, build storage, profiling, hot-path work, and acceptance evidence.
- [Audits & Drafts](#audits--drafts) (5) — Security/determinism audits, adversarial reviews, repair ledgers, and working drafts.

## Getting Started

Entry points, codebase orientation, and end-to-end recipes.

- [Agent quickstart](agent-quickstart.md) — `agent-quickstart.md`
- [Import and animate a character](characters.md) — `characters.md`
- [Code map for contributors and coding agents](code-map.md) — `code-map.md`
- [Controllable character recipe](controllable-character.md) — `controllable-character.md`
- [Rust Web Game Engine Design](design.md) — `design.md`
- [Implementation status](implementation-status.md) — `implementation-status.md`
- [Local interaction recipe](interaction-recipe.md) — `interaction-recipe.md`
- [Wire an interactive game panel](interactive-ui.md) — `interactive-ui.md`
- [Objective and game-flow recipe](objective-game-flow.md) — `objective-game-flow.md`

## Architecture & Contracts

Core engine layering, determinism, ECS, persistence, and runtime contracts.

- [Primitives, composition and game policy](architecture.md) — `architecture.md`
- [Explicit arena compatibility](arena-isolation.md) — `arena-isolation.md`
- [Atomic runtime command batches](atomic-commands.md) — `atomic-commands.md`
- [Big numbers](big-numbers.md) — `big-numbers.md`
- [Incremental runtime change tracking](change-tracking.md) — `change-tracking.md`
- [Guarded cloud progress](cloud-progress.md) — `cloud-progress.md`
- [Messages, processing, activation, hierarchy and queries](core-primitives.md) — `core-primitives.md`
- [Engine domain contracts](engine-contracts.md) — `engine-contracts.md`
- [Runtime entity lifecycle](entity-lifecycle.md) — `entity-lifecycle.md`
- [Bounded entity pools](entity-pools.md) — `entity-pools.md`
- [Typed entity relationships](entity-relationships.md) — `entity-relationships.md`
- [Focused feature composition](feature-bundles.md) — `feature-bundles.md`
- [Authoritative multiplayer](multiplayer.md) — `multiplayer.md`
- [Ownership and cancellation scopes](ownership-scopes.md) — `ownership-scopes.md`
- [Player pause, resume and saves](player-controls.md) — `player-controls.md`
- [Durable progress across game updates](progress-saves.md) — `progress-saves.md`
- [Ownership-scoped reservations](reservations.md) — `reservations.md`
- [Shared resource loading and lifetime](resource-loading.md) — `resource-loading.md`
- [Budgeted runtime computations](runtime-jobs.md) — `runtime-jobs.md`
- [Deterministic gameplay scripting & rules](scripting.md) — `scripting.md`
- [Checked system access](system-access.md) — `system-access.md`
- [Time domains and reusable timers](time-domains.md) — `time-domains.md`
- [Typed component queries](typed-queries.md) — `typed-queries.md`
- [Scoped scalar value modifiers](value-modifiers.md) — `value-modifiers.md`
- [Worlds and campaign sessions](worlds.md) — `worlds.md`

## Authoring & Schemas

Assets, animation, physics, navigation, AI perception, UI, audio, input, and gameplay primitives.

- [Motion warping, shared-body IK and surface feet](advanced-animation.md) — `advanced-animation.md`
- [Animated tiles](animated-tiles.md) — `animated-tiles.md`
- [Animation blend graphs](animation-blending.md) — `animation-blending.md`
- [State-selected animation graphs](animation-controller.md) — `animation-controller.md`
- [Animation events, pose modifiers and morph weights](animation-modifiers.md) — `animation-modifiers.md`
- [Declared component asset dependencies](asset-dependencies.md) — `asset-dependencies.md`
- [Tracked assets and reviewed reimport](asset-pipeline.md) — `asset-pipeline.md`
- [Audio cues, mixing and adaptive music](audio.md) — `audio.md`
- [Gameplay behaviors](behaviors.md) — `behaviors.md`
- [Rigid-body forces and impulses](body-controls.md) — `body-controls.md`
- [Owned forces and per-body gravity](body-influences.md) — `body-influences.md`
- [Center of mass and rotational inertia](body-mass-properties.md) — `body-mass-properties.md`
- [Rigid-body motion settings](body-motion-settings.md) — `body-motion-settings.md`
- [Character contacts, foot normals and balance](character-environment.md) — `character-environment.md`
- [Collision-aware animation locomotion](character-root-motion.md) — `character-root-motion.md`
- [Streamed 2D geometry](chunked-worlds.md) — `chunked-worlds.md`
- [Pairwise collision exceptions](collision-exceptions.md) — `collision-exceptions.md`
- [Contact-aware movement and explicit recovery](contact-motion.md) — `contact-motion.md`
- [Controllers, player ownership and input preferences](controller-input.md) — `controller-input.md`
- [Damped motion](damping.md) — `damping.md`
- [Two-bone inverse kinematics](ik.md) — `ik.md`
- [Input contexts, shared action state and buffered presses](input-contexts.md) — `input-contexts.md`
- [Reusable hold interactions](interaction-patterns.md) — `interaction-patterns.md`
- [2D jointed mechanisms](joints2d.md) — `joints2d.md`
- [Coordinated kinematic motion batches](kinematic-batches.md) — `kinematic-batches.md`
- [Kinematic movement commands](kinematic-commands.md) — `kinematic-commands.md`
- [2D mechanisms and collision course](mechanics2d.md) — `mechanics2d.md`
- [Read-only body motion tests](motion-tests.md) — `motion-tests.md`
- [Budgeted 3D route planning](navigation-budgeted.md) — `navigation-budgeted.md`
- [Crowd steering: performance and congestion](navigation-crowds.md) — `navigation-crowds.md`
- [Tile stations, rotating carriers and dynamic XY crowds](navigation-expansion.md) — `navigation-expansion.md`
- [Reserved navigation passages](navigation-passages.md) — `navigation-passages.md`
- [Passage bindings in normal route following](navigation-route-passages.md) — `navigation-route-passages.md`
- [Shared 3D destination searches](navigation-shared.md) — `navigation-shared.md`
- [Bounded 3D corridor smoothing](navigation-smoothing.md) — `navigation-smoothing.md`
- [Entity-targeted navigation](navigation-targets.md) — `navigation-targets.md`
- [3D navigation, traversal and local avoidance](navigation.md) — `navigation.md`
- [Budgeted XY route planning](navigation2d-budgeted.md) — `navigation2d-budgeted.md`
- [Continuous XY navigation following](navigation2d-following.md) — `navigation2d-following.md`
- [Shared destination XY route planning](navigation2d-shared.md) — `navigation2d-shared.md`
- [World-XY grid navigation](navigation2d.md) — `navigation2d.md`
- [Budgeted sight and explicit recent observations](perception-budgeted.md) — `perception-budgeted.md`
- [Sight, hearing and remembered targets](perception.md) — `perception.md`
- [Physical characters and vehicles](physical-characters.md) — `physical-characters.md`
- [Structured physics contacts](physics-contacts.md) — `physics-contacts.md`
- [Jointed mechanisms](physics-joints.md) — `physics-joints.md`
- [Physics materials](physics-materials.md) — `physics-materials.md`
- [Dedicated 2D physics](physics2d.md) — `physics2d.md`
- [3D collision geometry and spatial queries](physics3d-geometry.md) — `physics3d-geometry.md`
- [Collision-aware platform movement](platform-moves.md) — `platform-moves.md`
- [Explicit platformer routes and moving carriers](platformer-navigation2d.md) — `platformer-navigation2d.md`
- [Moving platforms and one-way ledges](platforms2d.md) — `platforms2d.md`
- [Pointer input and explicit world planes](pointer-input.md) — `pointer-input.md`
- [Prefab composition](prefab-composition.md) — `prefab-composition.md`
- [Read-only overlap recovery](recovery-tests.md) — `recovery-tests.md`
- [Two-body relative-motion queries](relative-motion.md) — `relative-motion.md`
- [Explicit animation retarget preparation](retargeting.md) — `retargeting.md`
- [Automatic rig correspondence proposals](rig-mapping.md) — `rig-mapping.md`
- [Translation, yaw and full rotation root motion](root-motion.md) — `root-motion.md`
- [Collision-aware kinematic rotation](rotation-moves.md) — `rotation-moves.md`
- [Rotation-aware body sweeps](rotation-sweeps.md) — `rotation-sweeps.md`
- [Runtime property tweens](runtime-tweens.md) — `runtime-tweens.md`
- [Scene sequences](sequences.md) — `sequences.md`
- [Skeletal 2D sprites](skeletal2d.md) — `skeletal2d.md`
- [Shared sweep-and-slide](slide-tests.md) — `slide-tests.md`
- [Tracked collider-free spatial overlaps](spatial-overlaps.md) — `spatial-overlaps.md`
- [Spatial paths and distance followers](spatial-paths.md) — `spatial-paths.md`
- [Collider-free spatial point queries](spatial-queries.md) — `spatial-queries.md`
- [Collider-free spatial volume overlaps](spatial-volumes.md) — `spatial-volumes.md`
- [Sprite animation](sprites.md) — `sprites.md`
- [Swept trigger observations](swept-triggers.md) — `swept-triggers.md`
- [Authored fonts, shaping and plural text](text-shaping.md) — `text-shaping.md`
- [Tilesets and level maps](tilesets.md) — `tilesets.md`
- [Top-down XY movement](top-down2d.md) — `top-down2d.md`
- [Ordinary transform constraints](transform-constraints.md) — `transform-constraints.md`
- [Virtualized UI collections](ui-collections.md) — `ui-collections.md`
- [Typed UI controls and localization](ui-controls.md) — `ui-controls.md`
- [Shared UI drag and drop](ui-drag.md) — `ui-drag.md`
- [UI focus scopes and modal routing](ui-focus.md) — `ui-focus.md`
- [Anchored popups and tooltips](ui-popups.md) — `ui-popups.md`
- [Stylized pixel UI contract](ui-stylized.md) — `ui-stylized.md`
- [UI images, themes and native widgets](ui-visuals.md) — `ui-visuals.md`
- [Responsive authored UI](ui.md) — `ui.md`

## Rendering & Multi-Platform

WebGPU/WebGL/native rendering pipelines, materials, VFX, desktop, web, mobile, and platform services.

- [Area lighting and weighted transparency](area-transparency.md) — `area-transparency.md`
- [Automatic sprite atlas preparation](atlas-packing.md) — `atlas-packing.md`
- [Offscreen region models](background-regions.md) — `background-regions.md`
- [Owned camera composition](camera-composition.md) — `camera-composition.md`
- [Final camera obstruction](camera-obstruction.md) — `camera-obstruction.md`
- [Authored follow cameras](cameras.md) — `cameras.md`
- [Runtime diagnostic geometry](debug-draw.md) — `debug-draw.md`
- [Windows, macOS and Linux game exports](desktop-exports.md) — `desktop-exports.md`
- [Recovering a presentation device](device-recovery.md) — `device-recovery.md`
- [Material programs on CPU particles and trails](effect-materials.md) — `effect-materials.md`
- [Decals and particle interactions](effects-expansion.md) — `effects-expansion.md`
- [Complete-scene effects preview](effects-preview.md) — `effects-preview.md`
- [Image lighting, static probes and baked lightmaps](environment-lighting.md) — `environment-lighting.md`
- [Compute-driven visual particles](gpu-particles.md) — `gpu-particles.md`
- [Explicit instances and analytic bursts](instance-rendering.md) — `instance-rendering.md`
- [Native iOS host and export](ios-exports.md) — `ios-exports.md`
- [2D lighting, normal maps and polygon shadows](lighting2d.md) — `lighting2d.md`
- [Bounded material silhouettes](material-outlines.md) — `material-outlines.md`
- [Material program authoring](material-programs.md) — `material-programs.md`
- [Materials and local lighting](materials-lighting.md) — `materials-lighting.md`
- [Static mesh simplification and streamed detail](mesh-lod.md) — `mesh-lod.md`
- [Native mobile exports](mobile-exports.md) — `mobile-exports.md`
- [Shipping mobile hosts (design)](mobile-hosts.md) — `mobile-hosts.md`
- [Native desktop player](native-player.md) — `native-player.md`
- [Particle quad alignment and stretching](particle-billboards.md) — `particle-billboards.md`
- [Particle-attached trails](particle-trails.md) — `particle-trails.md`
- [Particle effects](particles.md) — `particles.md`
- [Pixel presentation for 3D scenes (design)](pixel-presentation.md) — `pixel-presentation.md`
- [Platform services](platform-services.md) — `platform-services.md`
- [Procedural triangle geometry](procedural-geometry.md) — `procedural-geometry.md`
- [Release pipeline (design)](release-pipeline.md) — `release-pipeline.md`
- [Renderer capabilities and detail selection](render-capabilities.md) — `render-capabilities.md`
- [Independent world render resolution](render-resolution.md) — `render-resolution.md`
- [Camera outputs as material textures](render-textures.md) — `render-textures.md`
- [Renderer extensibility](renderer-extensibility.md) — `renderer-extensibility.md`
- [Screen color and depth effects](screen-effects.md) — `screen-effects.md`
- [Soft intersections for billboard trails](soft-trails.md) — `soft-trails.md`
- [Steam and Steam Deck integration](steamworks.md) — `steamworks.md`
- [3D heightfield terrain](terrain3d.md) — `terrain3d.md`
- [Palette and toon materials](toon-materials.md) — `toon-materials.md`
- [Trails and ribbons](trails.md) — `trails.md`
- [Unlit materials and selectable tone mapping](unlit-materials.md) — `unlit-materials.md`
- [Portable vertex programs](vertex-programs.md) — `vertex-programs.md`
- [Shaped emission and timed particle bursts](vfx-expansion.md) — `vfx-expansion.md`
- [Web shipping shell](web-shipping.md) — `web-shipping.md`

## AI / Agent Workflows

Agentic editing, guarded transactions, debugging, change plans, and evaluation trials.

- [Independent campaign authoring and repair observations](agent-campaign-evaluation.md) — `agent-campaign-evaluation.md`
- [Unfamiliar-agent authoring evaluation](agent-evaluation.md) — `agent-evaluation.md`
- [Development driven by coding agents](agent-first-architecture.md) — `agent-first-architecture.md`
- [Fresh-agent repair trial](agent-repair-evaluation.md) — `agent-repair-evaluation.md`
- [Agent workflow reference](agent-workflows.md) — `agent-workflows.md`
- [Executable change plans](changes.md) — `changes.md`
- [Character integration and repair evaluation](character-agent-evaluation.md) — `character-agent-evaluation.md`
- [Isolated runtime debugging](debugger.md) — `debugger.md`
- [Focused application discovery](discovery.md) — `discovery.md`
- [Fresh-agent interactive UI trial](interactive-ui-trial.md) — `interactive-ui-trial.md`
- [Native authoring feedback](native-authoring.md) — `native-authoring.md`
- [Agent authoring for 2D navigation](navigation2d-authoring.md) — `navigation2d-authoring.md`
- [Playtest recordings and regression cases](playtest-recording.md) — `playtest-recording.md`
- [Tested prefab rollouts](prefab-changes.md) — `prefab-changes.md`
- [Target-aware project checks](project-doctor.md) — `project-doctor.md`
- [Authored project queries](project-query.md) — `project-query.md`
- [Guarded project transactions](project-transactions.md) — `project-transactions.md`
- [Select scenario feedback](scenario-feedback.md) — `scenario-feedback.md`
- [Logical and device input scenarios](scenario-inputs.md) — `scenario-inputs.md`
- [Public project service lifecycle](serve-lifecycle.md) — `serve-lifecycle.md`
- [Fresh-agent styling trial](styling-authoring-trial.md) — `styling-authoring-trial.md`
- [Timed ability authoring trial](timed-ability-trial.md) — `timed-ability-trial.md`
- [Timed switch and gate: composing existing primitives](timed-gate-trial.md) — `timed-gate-trial.md`
- [Guarded trail authoring](trails-authoring.md) — `trails-authoring.md`
- [Inventory authoring trial](ui-inventory-trial.md) — `ui-inventory-trial.md`
- [Live visual tuning](visual-preview.md) — `visual-preview.md`
- [Warm gameplay edit feedback](warm-edit-feedback.md) — `warm-edit-feedback.md`
- [Workshop authoring-to-package trial](workshop-shipping-trial.md) — `workshop-shipping-trial.md`
- [World authoring development trials](world-evaluation.md) — `world-evaluation.md`

## Verification & Performance

Verification pipelines, build storage, profiling, hot-path work, and acceptance evidence.

- [Atomic batch staging measurements](atomic-staging-performance.md) — `atomic-staging-performance.md`
- [Fast headless replay and capture](batch-capture.md) — `batch-capture.md`
- [Dependency-aware builds and save compatibility](build-identities.md) — `build-identities.md`
- [Build storage and retention](build-storage.md) — `build-storage.md`
- [Runtime composition and scaling](composition-scaling.md) — `composition-scaling.md`
- [Decal scratch and receiver lookup](decal-work.md) — `decal-work.md`
- [Device lab and on-device profiling (design)](device-lab.md) — `device-lab.md`
- [Deferred environment diagnostic JSON](diagnostic-work.md) — `diagnostic-work.md`
- [Borrowed draw-list selection](draw-selection-work.md) — `draw-selection-work.md`
- [Engine capability expansion acceptance](engine-expansion-acceptance.md) — `engine-expansion-acceptance.md`
- [First project build measurements](first-run-builds.md) — `first-run-builds.md`
- [Verify a game from source to its target player](game-verification.md) — `game-verification.md`
- [Native feedback screenshots](native-feedback-capture.md) — `native-feedback-capture.md`
- [Native gameplay feedback](native-feedback.md) — `native-feedback.md`
- [Native offscreen capture](native-offscreen.md) — `native-offscreen.md`
- [2D navigation cache lookup work](navigation-cache-work.md) — `navigation-cache-work.md`
- [Scoped particle expansion scratch](particle-scratch-work.md) — `particle-scratch-work.md`
- [Native profiling through project operations](performance-api.md) — `performance-api.md`
- [Campaign performance milestone](performance-milestone.md) — `performance-milestone.md`
- [Web packaging and performance evidence](performance.md) — `performance.md`
- [Render submission work](render-hotpaths.md) — `render-hotpaths.md`
- [Runtime and rendering primitive verification](runtime-rendering-verification.md) — `runtime-rendering-verification.md`
- [Runtime hashing and sprite validation](runtime-validation-work.md) — `runtime-validation-work.md`
- [Capture an engine-only scene](scene-capture.md) — `scene-capture.md`
- [Stable draw sorting work](sorting-work.md) — `sorting-work.md`
- [CPU upload staging reuse](staging-work.md) — `staging-work.md`
- [Release validation policy](validation-policy.md) — `validation-policy.md`

## Audits & Drafts

Security/determinism audits, adversarial reviews, repair ledgers, and working drafts.

- [Adversarial Review of the Engine Design](adversarial-review.md) — `adversarial-review.md`
- [PS-10 exactly-once and determinism audit](audits/ps-10-exactly-once.md) — `audits/ps-10-exactly-once.md`
- [AGENTS.md mobile amendment (draft)](drafts/agents-mobile-amendment.md) — `drafts/agents-mobile-amendment.md`
- [World and multiplayer integration review](integration-review.md) — `integration-review.md`
- [Loot Goblins engine repair ledger](loot-goblins-repairs.md) — `loot-goblins-repairs.md`
