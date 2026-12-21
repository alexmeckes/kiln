# Kiln Documentation Index

This index organizes all **224** documentation guides under `docs/` into four focused subdirectories (`guides/`, `architecture/`, `reference/`, `history/`), plus `audits/`, `drafts/`, and [`evidence/`](evidence/README.md).

- Engineering map & crate layers: [`ARCHITECTURE.md`](../ARCHITECTURE.md) · machine-readable policy: [`architecture.json`](architecture.json)
- Project mission & non-negotiables: [`CONSTITUTION.md`](../CONSTITUTION.md) · contributor guide: [`AGENTS.md`](../AGENTS.md)
- Quickstart front door: [`README.md`](../README.md) · performance & verified benchmarks: [`reference/benchmarks.md`](reference/benchmarks.md)

## Contents

- [Guides](#guides) (36) — `guides/`: Human and AI-agent quickstarts, workflows, recipes, Studio/debugger usage, verification, and shipping guides.
- [Architecture & Contracts](#architecture--contracts) (35) — `architecture/`: Engine layering, determinism, ECS scheduling, persistence, multiplayer, rendering architecture, mobile ABI, and platform contracts.
- [Subsystem & Feature Reference](#subsystem--feature-reference) (118) — `reference/`: Component schemas, benchmarks, scripting, physics, navigation, animation, UI, audio, materials, lighting, and VFX references.
- [History, Status & Trials](#history-status--trials) (33) — `history/`: Implementation status, code map, performance logs, hot-path work notes, agent evaluation trials, and design reviews.
- [Audits & Drafts](#audits--drafts) (2) — `audits/`, `drafts/`: Security/determinism audits and working drafts.

## Guides

Human and AI-agent quickstarts, workflows, recipes, Studio/debugger usage, verification, and shipping guides.

- [Agent quickstart](guides/agent-quickstart.md) — `guides/agent-quickstart.md`
- [Agent workflow reference](guides/agent-workflows.md) — `guides/agent-workflows.md`
- [Build storage and retention](guides/build-storage.md) — `guides/build-storage.md`
- [Executable change plans](guides/changes.md) — `guides/changes.md`
- [Import and animate a character](guides/characters.md) — `guides/characters.md`
- [Controllable character recipe](guides/controllable-character.md) — `guides/controllable-character.md`
- [Isolated runtime debugging](guides/debugger.md) — `guides/debugger.md`
- [Windows, macOS and Linux game exports](guides/desktop-exports.md) — `guides/desktop-exports.md`
- [Focused application discovery](guides/discovery.md) — `guides/discovery.md`
- [Verify a game from source to its target player](guides/game-verification.md) — `guides/game-verification.md`
- [Local interaction recipe](guides/interaction-recipe.md) — `guides/interaction-recipe.md`
- [Wire an interactive game panel](guides/interactive-ui.md) — `guides/interactive-ui.md`
- [Native iOS host and export](guides/ios-exports.md) — `guides/ios-exports.md`
- [Native mobile exports](guides/mobile-exports.md) — `guides/mobile-exports.md`
- [Native authoring feedback](guides/native-authoring.md) — `guides/native-authoring.md`
- [Native feedback screenshots](guides/native-feedback-capture.md) — `guides/native-feedback-capture.md`
- [Native gameplay feedback](guides/native-feedback.md) — `guides/native-feedback.md`
- [Native offscreen capture](guides/native-offscreen.md) — `guides/native-offscreen.md`
- [Native desktop player](guides/native-player.md) — `guides/native-player.md`
- [Agent authoring for 2D navigation](guides/navigation2d-authoring.md) — `guides/navigation2d-authoring.md`
- [Objective and game-flow recipe](guides/objective-game-flow.md) — `guides/objective-game-flow.md`
- [Native profiling through project operations](guides/performance-api.md) — `guides/performance-api.md`
- [Playtest recordings and regression cases](guides/playtest-recording.md) — `guides/playtest-recording.md`
- [Tested prefab rollouts](guides/prefab-changes.md) — `guides/prefab-changes.md`
- [Target-aware project checks](guides/project-doctor.md) — `guides/project-doctor.md`
- [Authored project queries](guides/project-query.md) — `guides/project-query.md`
- [Guarded project transactions](guides/project-transactions.md) — `guides/project-transactions.md`
- [Select scenario feedback](guides/scenario-feedback.md) — `guides/scenario-feedback.md`
- [Logical and device input scenarios](guides/scenario-inputs.md) — `guides/scenario-inputs.md`
- [Capture an engine-only scene](guides/scene-capture.md) — `guides/scene-capture.md`
- [Public project service lifecycle](guides/serve-lifecycle.md) — `guides/serve-lifecycle.md`
- [Steam and Steam Deck integration](guides/steamworks.md) — `guides/steamworks.md`
- [Guarded trail authoring](guides/trails-authoring.md) — `guides/trails-authoring.md`
- [Live visual tuning](guides/visual-preview.md) — `guides/visual-preview.md`
- [Warm gameplay edit feedback](guides/warm-edit-feedback.md) — `guides/warm-edit-feedback.md`
- [Web shipping shell](guides/web-shipping.md) — `guides/web-shipping.md`

## Architecture & Contracts

Engine layering, determinism, ECS scheduling, persistence, multiplayer, rendering architecture, mobile ABI, and platform contracts.

- [Development driven by coding agents](architecture/agent-first-architecture.md) — `architecture/agent-first-architecture.md`
- [Primitives, composition and game policy](architecture/architecture.md) — `architecture/architecture.md`
- [Explicit arena compatibility](architecture/arena-isolation.md) — `architecture/arena-isolation.md`
- [Atomic runtime command batches](architecture/atomic-commands.md) — `architecture/atomic-commands.md`
- [Dependency-aware builds and save compatibility](architecture/build-identities.md) — `architecture/build-identities.md`
- [Incremental runtime change tracking](architecture/change-tracking.md) — `architecture/change-tracking.md`
- [Guarded cloud progress](architecture/cloud-progress.md) — `architecture/cloud-progress.md`
- [Messages, processing, activation, hierarchy and queries](architecture/core-primitives.md) — `architecture/core-primitives.md`
- [Rust Web Game Engine Design](architecture/design.md) — `architecture/design.md`
- [Device lab and on-device profiling (design)](architecture/device-lab.md) — `architecture/device-lab.md`
- [Recovering a presentation device](architecture/device-recovery.md) — `architecture/device-recovery.md`
- [Engine domain contracts](architecture/engine-contracts.md) — `architecture/engine-contracts.md`
- [Runtime entity lifecycle](architecture/entity-lifecycle.md) — `architecture/entity-lifecycle.md`
- [Bounded entity pools](architecture/entity-pools.md) — `architecture/entity-pools.md`
- [Typed entity relationships](architecture/entity-relationships.md) — `architecture/entity-relationships.md`
- [Focused feature composition](architecture/feature-bundles.md) — `architecture/feature-bundles.md`
- [Shipping mobile hosts (design)](architecture/mobile-hosts.md) — `architecture/mobile-hosts.md`
- [Authoritative multiplayer](architecture/multiplayer.md) — `architecture/multiplayer.md`
- [Ownership and cancellation scopes](architecture/ownership-scopes.md) — `architecture/ownership-scopes.md`
- [Pixel presentation for 3D scenes (design)](architecture/pixel-presentation.md) — `architecture/pixel-presentation.md`
- [Platform services](architecture/platform-services.md) — `architecture/platform-services.md`
- [Player pause, resume and saves](architecture/player-controls.md) — `architecture/player-controls.md`
- [Durable progress across game updates](architecture/progress-saves.md) — `architecture/progress-saves.md`
- [Release pipeline (design)](architecture/release-pipeline.md) — `architecture/release-pipeline.md`
- [Renderer capabilities and detail selection](architecture/render-capabilities.md) — `architecture/render-capabilities.md`
- [Renderer extensibility](architecture/renderer-extensibility.md) — `architecture/renderer-extensibility.md`
- [Ownership-scoped reservations](architecture/reservations.md) — `architecture/reservations.md`
- [Shared resource loading and lifetime](architecture/resource-loading.md) — `architecture/resource-loading.md`
- [Budgeted runtime computations](architecture/runtime-jobs.md) — `architecture/runtime-jobs.md`
- [Checked system access](architecture/system-access.md) — `architecture/system-access.md`
- [Time domains and reusable timers](architecture/time-domains.md) — `architecture/time-domains.md`
- [Typed component queries](architecture/typed-queries.md) — `architecture/typed-queries.md`
- [Release validation policy](architecture/validation-policy.md) — `architecture/validation-policy.md`
- [Scoped scalar value modifiers](architecture/value-modifiers.md) — `architecture/value-modifiers.md`
- [Worlds and campaign sessions](architecture/worlds.md) — `architecture/worlds.md`

## Subsystem & Feature Reference

Component schemas, benchmarks, scripting, physics, navigation, animation, UI, audio, materials, lighting, and VFX references.

- [Motion warping, shared-body IK and surface feet](reference/advanced-animation.md) — `reference/advanced-animation.md`
- [Animated tiles](reference/animated-tiles.md) — `reference/animated-tiles.md`
- [Animation blend graphs](reference/animation-blending.md) — `reference/animation-blending.md`
- [State-selected animation graphs](reference/animation-controller.md) — `reference/animation-controller.md`
- [Animation events, pose modifiers and morph weights](reference/animation-modifiers.md) — `reference/animation-modifiers.md`
- [Area lighting and weighted transparency](reference/area-transparency.md) — `reference/area-transparency.md`
- [Declared component asset dependencies](reference/asset-dependencies.md) — `reference/asset-dependencies.md`
- [Tracked assets and reviewed reimport](reference/asset-pipeline.md) — `reference/asset-pipeline.md`
- [Automatic sprite atlas preparation](reference/atlas-packing.md) — `reference/atlas-packing.md`
- [Audio cues, mixing and adaptive music](reference/audio.md) — `reference/audio.md`
- [Offscreen region models](reference/background-regions.md) — `reference/background-regions.md`
- [Gameplay behaviors](reference/behaviors.md) — `reference/behaviors.md`
- [Performance Architecture & Verified Benchmarks](reference/benchmarks.md) — `reference/benchmarks.md`
- [Big numbers](reference/big-numbers.md) — `reference/big-numbers.md`
- [Rigid-body forces and impulses](reference/body-controls.md) — `reference/body-controls.md`
- [Owned forces and per-body gravity](reference/body-influences.md) — `reference/body-influences.md`
- [Center of mass and rotational inertia](reference/body-mass-properties.md) — `reference/body-mass-properties.md`
- [Rigid-body motion settings](reference/body-motion-settings.md) — `reference/body-motion-settings.md`
- [Owned camera composition](reference/camera-composition.md) — `reference/camera-composition.md`
- [Final camera obstruction](reference/camera-obstruction.md) — `reference/camera-obstruction.md`
- [Authored follow cameras](reference/cameras.md) — `reference/cameras.md`
- [Character contacts, foot normals and balance](reference/character-environment.md) — `reference/character-environment.md`
- [Collision-aware animation locomotion](reference/character-root-motion.md) — `reference/character-root-motion.md`
- [Streamed 2D geometry](reference/chunked-worlds.md) — `reference/chunked-worlds.md`
- [Pairwise collision exceptions](reference/collision-exceptions.md) — `reference/collision-exceptions.md`
- [Contact-aware movement and explicit recovery](reference/contact-motion.md) — `reference/contact-motion.md`
- [Controllers, player ownership and input preferences](reference/controller-input.md) — `reference/controller-input.md`
- [Damped motion](reference/damping.md) — `reference/damping.md`
- [Runtime diagnostic geometry](reference/debug-draw.md) — `reference/debug-draw.md`
- [Material programs on CPU particles and trails](reference/effect-materials.md) — `reference/effect-materials.md`
- [Decals and particle interactions](reference/effects-expansion.md) — `reference/effects-expansion.md`
- [Complete-scene effects preview](reference/effects-preview.md) — `reference/effects-preview.md`
- [Image lighting, static probes and baked lightmaps](reference/environment-lighting.md) — `reference/environment-lighting.md`
- [Compute-driven visual particles](reference/gpu-particles.md) — `reference/gpu-particles.md`
- [Two-bone inverse kinematics](reference/ik.md) — `reference/ik.md`
- [Input contexts, shared action state and buffered presses](reference/input-contexts.md) — `reference/input-contexts.md`
- [Explicit instances and analytic bursts](reference/instance-rendering.md) — `reference/instance-rendering.md`
- [Reusable hold interactions](reference/interaction-patterns.md) — `reference/interaction-patterns.md`
- [2D jointed mechanisms](reference/joints2d.md) — `reference/joints2d.md`
- [Coordinated kinematic motion batches](reference/kinematic-batches.md) — `reference/kinematic-batches.md`
- [Kinematic movement commands](reference/kinematic-commands.md) — `reference/kinematic-commands.md`
- [2D lighting, normal maps and polygon shadows](reference/lighting2d.md) — `reference/lighting2d.md`
- [Bounded material silhouettes](reference/material-outlines.md) — `reference/material-outlines.md`
- [Material program authoring](reference/material-programs.md) — `reference/material-programs.md`
- [Materials and local lighting](reference/materials-lighting.md) — `reference/materials-lighting.md`
- [2D mechanisms and collision course](reference/mechanics2d.md) — `reference/mechanics2d.md`
- [Static mesh simplification and streamed detail](reference/mesh-lod.md) — `reference/mesh-lod.md`
- [Read-only body motion tests](reference/motion-tests.md) — `reference/motion-tests.md`
- [Budgeted 3D route planning](reference/navigation-budgeted.md) — `reference/navigation-budgeted.md`
- [Crowd steering: performance and congestion](reference/navigation-crowds.md) — `reference/navigation-crowds.md`
- [Tile stations, rotating carriers and dynamic XY crowds](reference/navigation-expansion.md) — `reference/navigation-expansion.md`
- [Reserved navigation passages](reference/navigation-passages.md) — `reference/navigation-passages.md`
- [Passage bindings in normal route following](reference/navigation-route-passages.md) — `reference/navigation-route-passages.md`
- [Shared 3D destination searches](reference/navigation-shared.md) — `reference/navigation-shared.md`
- [Bounded 3D corridor smoothing](reference/navigation-smoothing.md) — `reference/navigation-smoothing.md`
- [Entity-targeted navigation](reference/navigation-targets.md) — `reference/navigation-targets.md`
- [3D navigation, traversal and local avoidance](reference/navigation.md) — `reference/navigation.md`
- [Budgeted XY route planning](reference/navigation2d-budgeted.md) — `reference/navigation2d-budgeted.md`
- [Continuous XY navigation following](reference/navigation2d-following.md) — `reference/navigation2d-following.md`
- [Shared destination XY route planning](reference/navigation2d-shared.md) — `reference/navigation2d-shared.md`
- [World-XY grid navigation](reference/navigation2d.md) — `reference/navigation2d.md`
- [Particle quad alignment and stretching](reference/particle-billboards.md) — `reference/particle-billboards.md`
- [Particle-attached trails](reference/particle-trails.md) — `reference/particle-trails.md`
- [Particle effects](reference/particles.md) — `reference/particles.md`
- [Budgeted sight and explicit recent observations](reference/perception-budgeted.md) — `reference/perception-budgeted.md`
- [Sight, hearing and remembered targets](reference/perception.md) — `reference/perception.md`
- [Physical characters and vehicles](reference/physical-characters.md) — `reference/physical-characters.md`
- [Structured physics contacts](reference/physics-contacts.md) — `reference/physics-contacts.md`
- [Jointed mechanisms](reference/physics-joints.md) — `reference/physics-joints.md`
- [Physics materials](reference/physics-materials.md) — `reference/physics-materials.md`
- [Dedicated 2D physics](reference/physics2d.md) — `reference/physics2d.md`
- [3D collision geometry and spatial queries](reference/physics3d-geometry.md) — `reference/physics3d-geometry.md`
- [Collision-aware platform movement](reference/platform-moves.md) — `reference/platform-moves.md`
- [Explicit platformer routes and moving carriers](reference/platformer-navigation2d.md) — `reference/platformer-navigation2d.md`
- [Moving platforms and one-way ledges](reference/platforms2d.md) — `reference/platforms2d.md`
- [Pointer input and explicit world planes](reference/pointer-input.md) — `reference/pointer-input.md`
- [Prefab composition](reference/prefab-composition.md) — `reference/prefab-composition.md`
- [Procedural triangle geometry](reference/procedural-geometry.md) — `reference/procedural-geometry.md`
- [Read-only overlap recovery](reference/recovery-tests.md) — `reference/recovery-tests.md`
- [Two-body relative-motion queries](reference/relative-motion.md) — `reference/relative-motion.md`
- [Independent world render resolution](reference/render-resolution.md) — `reference/render-resolution.md`
- [Camera outputs as material textures](reference/render-textures.md) — `reference/render-textures.md`
- [Explicit animation retarget preparation](reference/retargeting.md) — `reference/retargeting.md`
- [Automatic rig correspondence proposals](reference/rig-mapping.md) — `reference/rig-mapping.md`
- [Translation, yaw and full rotation root motion](reference/root-motion.md) — `reference/root-motion.md`
- [Collision-aware kinematic rotation](reference/rotation-moves.md) — `reference/rotation-moves.md`
- [Rotation-aware body sweeps](reference/rotation-sweeps.md) — `reference/rotation-sweeps.md`
- [Runtime property tweens](reference/runtime-tweens.md) — `reference/runtime-tweens.md`
- [Screen color and depth effects](reference/screen-effects.md) — `reference/screen-effects.md`
- [Deterministic gameplay scripting & rules](reference/scripting.md) — `reference/scripting.md`
- [Scene sequences](reference/sequences.md) — `reference/sequences.md`
- [Skeletal 2D sprites](reference/skeletal2d.md) — `reference/skeletal2d.md`
- [Shared sweep-and-slide](reference/slide-tests.md) — `reference/slide-tests.md`
- [Soft intersections for billboard trails](reference/soft-trails.md) — `reference/soft-trails.md`
- [Tracked collider-free spatial overlaps](reference/spatial-overlaps.md) — `reference/spatial-overlaps.md`
- [Spatial paths and distance followers](reference/spatial-paths.md) — `reference/spatial-paths.md`
- [Collider-free spatial point queries](reference/spatial-queries.md) — `reference/spatial-queries.md`
- [Collider-free spatial volume overlaps](reference/spatial-volumes.md) — `reference/spatial-volumes.md`
- [Sprite animation](reference/sprites.md) — `reference/sprites.md`
- [Swept trigger observations](reference/swept-triggers.md) — `reference/swept-triggers.md`
- [3D heightfield terrain](reference/terrain3d.md) — `reference/terrain3d.md`
- [Authored fonts, shaping and plural text](reference/text-shaping.md) — `reference/text-shaping.md`
- [Tilesets and level maps](reference/tilesets.md) — `reference/tilesets.md`
- [Palette and toon materials](reference/toon-materials.md) — `reference/toon-materials.md`
- [Top-down XY movement](reference/top-down2d.md) — `reference/top-down2d.md`
- [Trails and ribbons](reference/trails.md) — `reference/trails.md`
- [Ordinary transform constraints](reference/transform-constraints.md) — `reference/transform-constraints.md`
- [Virtualized UI collections](reference/ui-collections.md) — `reference/ui-collections.md`
- [Typed UI controls and localization](reference/ui-controls.md) — `reference/ui-controls.md`
- [Shared UI drag and drop](reference/ui-drag.md) — `reference/ui-drag.md`
- [UI focus scopes and modal routing](reference/ui-focus.md) — `reference/ui-focus.md`
- [Anchored popups and tooltips](reference/ui-popups.md) — `reference/ui-popups.md`
- [Stylized pixel UI contract](reference/ui-stylized.md) — `reference/ui-stylized.md`
- [UI images, themes and native widgets](reference/ui-visuals.md) — `reference/ui-visuals.md`
- [Responsive authored UI](reference/ui.md) — `reference/ui.md`
- [Unlit materials and selectable tone mapping](reference/unlit-materials.md) — `reference/unlit-materials.md`
- [Portable vertex programs](reference/vertex-programs.md) — `reference/vertex-programs.md`
- [Shaped emission and timed particle bursts](reference/vfx-expansion.md) — `reference/vfx-expansion.md`

## History, Status & Trials

Implementation status, code map, performance logs, hot-path work notes, agent evaluation trials, and design reviews.

- [Adversarial Review of the Engine Design](history/adversarial-review.md) — `history/adversarial-review.md`
- [Independent campaign authoring and repair observations](history/agent-campaign-evaluation.md) — `history/agent-campaign-evaluation.md`
- [Unfamiliar-agent authoring evaluation](history/agent-evaluation.md) — `history/agent-evaluation.md`
- [Fresh-agent repair trial](history/agent-repair-evaluation.md) — `history/agent-repair-evaluation.md`
- [Atomic batch staging measurements](history/atomic-staging-performance.md) — `history/atomic-staging-performance.md`
- [Fast headless replay and capture](history/batch-capture.md) — `history/batch-capture.md`
- [Character integration and repair evaluation](history/character-agent-evaluation.md) — `history/character-agent-evaluation.md`
- [Code map for contributors and coding agents](history/code-map.md) — `history/code-map.md`
- [Runtime composition and scaling](history/composition-scaling.md) — `history/composition-scaling.md`
- [Decal scratch and receiver lookup](history/decal-work.md) — `history/decal-work.md`
- [Deferred environment diagnostic JSON](history/diagnostic-work.md) — `history/diagnostic-work.md`
- [Borrowed draw-list selection](history/draw-selection-work.md) — `history/draw-selection-work.md`
- [Engine capability expansion acceptance](history/engine-expansion-acceptance.md) — `history/engine-expansion-acceptance.md`
- [First project build measurements](history/first-run-builds.md) — `history/first-run-builds.md`
- [Implementation status](history/implementation-status.md) — `history/implementation-status.md`
- [World and multiplayer integration review](history/integration-review.md) — `history/integration-review.md`
- [Fresh-agent interactive UI trial](history/interactive-ui-trial.md) — `history/interactive-ui-trial.md`
- [Loot Goblins engine repair ledger](history/loot-goblins-repairs.md) — `history/loot-goblins-repairs.md`
- [2D navigation cache lookup work](history/navigation-cache-work.md) — `history/navigation-cache-work.md`
- [Scoped particle expansion scratch](history/particle-scratch-work.md) — `history/particle-scratch-work.md`
- [Campaign performance milestone](history/performance-milestone.md) — `history/performance-milestone.md`
- [Web packaging and performance evidence](history/performance.md) — `history/performance.md`
- [Render submission work](history/render-hotpaths.md) — `history/render-hotpaths.md`
- [Runtime and rendering primitive verification](history/runtime-rendering-verification.md) — `history/runtime-rendering-verification.md`
- [Runtime hashing and sprite validation](history/runtime-validation-work.md) — `history/runtime-validation-work.md`
- [Stable draw sorting work](history/sorting-work.md) — `history/sorting-work.md`
- [CPU upload staging reuse](history/staging-work.md) — `history/staging-work.md`
- [Fresh-agent styling trial](history/styling-authoring-trial.md) — `history/styling-authoring-trial.md`
- [Timed ability authoring trial](history/timed-ability-trial.md) — `history/timed-ability-trial.md`
- [Timed switch and gate: composing existing primitives](history/timed-gate-trial.md) — `history/timed-gate-trial.md`
- [Inventory authoring trial](history/ui-inventory-trial.md) — `history/ui-inventory-trial.md`
- [Workshop authoring-to-package trial](history/workshop-shipping-trial.md) — `history/workshop-shipping-trial.md`
- [World authoring development trials](history/world-evaluation.md) — `history/world-evaluation.md`

## Audits & Drafts

Security/determinism audits and working drafts.

- [PS-10 exactly-once and determinism audit](audits/ps-10-exactly-once.md) — `audits/ps-10-exactly-once.md`
- [AGENTS.md mobile amendment (draft)](drafts/agents-mobile-amendment.md) — `drafts/agents-mobile-amendment.md`
