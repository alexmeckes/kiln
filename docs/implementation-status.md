# Implementation status

Date: October 4, 2026. Stage: independent game projects and reusable game systems integrated with the agent authoring loop and browser Studio. The full public-preview design gates remain open.

## Implemented architecture

Eight Rust crates separate generic engine behavior from example-game rules. `engine_core` wraps Bevy ECS storage with stable UUIDs, typed component/resource registration, plugins, ordered startup/tick systems, logical actions, entity lifecycle, hierarchy matrices, snapshots and checkpoints. `game_arena` owns the legacy arena rules. `engine_runtime` installs the application factory selected by a game project and provides validated save envelopes.

An `engine.toml` project has its own game crate and matching native/Wasm applications. `engine new --template game`, `build`, `dev` and `test` cover scaffolding, compilation, watch/reload and verification. Builds collect Cargo JSON diagnostics with source spans, fingerprint project/SDK source, lockfiles and declared compiler environment, stage payloads, and publish only coherent successful builds. The fingerprint does not discover arbitrary external inputs read by trusted build scripts. Compiled artifacts stay in each project’s `.engine/target`; sharing the SDK target can overwrite the unhashed `engine_web.rlib` and link two runtime registries. Cargo downloads remain shared, but a project’s first compile is cold. Code changes invalidate prior save compatibility. A failed compile leaves the previous successful application available. CLI/MCP project operations dispatch to the compiled native application, so discovery, validation and scenarios see custom types without modifying the engine.

`engine_physics` integrates Rapier 0.36 with fixed/dynamic/kinematic bodies, rotated box/sphere colliders, gravity, mass, friction, restitution, CCD, contacts, sensors and ray queries. Checkpoints retain solver state. Bodies may be children of nonphysical prefab anchors with positive uniform composed scale and no shear. Physics updates local transforms from world poses and validates the cached relationship on restore.

`engine_features` provides anchored prefabs, fixed-tick transform/material animation, resource-bound game UI, deterministic audio transport, and keyboard/mouse/gamepad input maps. Prefab child identities derive from instance and template-local UUIDs. Explicit overrides survive compatible source updates. Source archives and durable operation decisions make retries recoverable; rebase rejects untracked edits and stale override targets. Source updates and instance propagation remain separate guarded operations.

The Rust wgpu renderer supports WebGPU/WebGL2, perspective/orthographic cameras, depth, GGX directional lighting, shadows, fog and tone mapping. Primitive and imported GLB UVs sample PNG/JPEG base-color textures with sRGB decoding and linear-light mipmaps. Embedded GLB textures retain supported sampler/filter/wrap semantics. Picking, bounds and translation gizmos use exact world matrices, including visual hierarchy shear.

Studio connects these systems: persistent scene/component edits, raw custom-component JSON with discovered schemas, mesh/texture/audio import, prefab capture/placement/update, undo/redo, separate edit/play worlds, build diagnostics/reload, native scenario comparison, UI, Web Audio and IndexedDB save slots. Game input mapping executes in Rust. Save files and slots restore complete validated state, including physics and feature transports, then pause for inspection. A static export runs the same compiled game factory and assets.

`examples/workshop-game` is an independent Kinetic Workshop game with its own Rust gameplay plugin, parented marble prefab instances, physics launch/scoring, animated gate/beacon, UI counters/button, keyboard/gamepad bindings, textured assets and an original WAV chime. It exercises the project boundary rather than adding more game rules to the engine.

## Agent-first contracts

CLI, loopback HTTP, MCP and Studio share project operations. Agents can discover custom schemas/catalogs/actions, edit stable entity/component addresses, import assets, author/version prefabs, compile game code, inspect diagnostics, run assertions, undo and export. Browser `engineStudio` adds development-only controlled stepping, physical-input mapping, host-state observation and validated save/load; standalone play does not expose this bridge.

Scene edits supply exact-byte document revisions, the authoring-schema catalog identity and operation preconditions. The separate runtime catalog includes compiled source identity for checkpoint/save compatibility. Full candidate validation precedes commit. The scene journal retains before/after bytes and a durable decision; retries return the same receipt and undo uses a guard. Prefab source operations similarly preserve request identity and reject ambiguous third-party changes. Pending browser transactions retain the original request and known receipt in project-scoped session storage.

Scenarios apply named actions and evaluate JSON-pointer assertions over registered state. Reports include actual/expected values, pass/fail, completed tick, seed, revisions, catalog, state hash and faults. Check `passed`, independently of transport `ok`. Code compilation errors expose source spans; they are not represented as gameplay assertion failures.

## Current boundaries

| Area | Current contract and limit |
| --- | --- |
| Game projects | Trusted Rust, scaffold layout `game/`, linked into matching native/Wasm applications. No binary plugin loader or live state migration. Code reload starts a fresh runtime. |
| Scheduling | Fixed 60 Hz, serial ordered systems. Access declarations are advisory. No parallel scheduler or render interpolation. |
| Failures | Returned system errors quarantine the runtime. Callback writes are not rolled back. Rust panic containment is not implemented. |
| Physics | Box/sphere colliders; at most 2,048 bodies. Nested rigid-body authority and nonuniform/sheared physical parents are rejected. Sphere size uses the largest scale axis. No joints, mesh colliders or general character controller. |
| Animation | Self-targeted translation/rotation/scale/color/roughness/metallic keyframes, looping, markers and playback controls. Rotation uses normalized shortest-arc interpolation. No skeletons, blending trees or glTF animation import. |
| Prefabs | Stable anchored instances, explicit property/component/label overrides, archived revisions and guarded rebase. No nested prefab authoring, automatic cross-scene propagation or multi-document atomic transaction. Custom entity references must be declared. |
| UI/input | Up to 256 pixel-layout UI elements and 256 input maps. Text/panel/button, five anchors, scalar resource binding. Keyboard, mouse buttons/axes/wheel and up to eight gamepads. No flex layout, rich text, touch gesture system or dedicated 2D renderer. |
| Audio | PCM/float WAV host playback, gain, looping, spatial panning and serialized play/pause/seek transport. User gesture required to enable browser audio. Host cache capped at 128 MiB, per-sound decoded budget 32 MiB, four concurrent loads and 64 voices. Authored `duration_ticks` drives deterministic end/loop events; decoded duration never drives simulation. |
| Saves | Format/version/checksum plus complete checkpoint; same compiled source identity, catalog and initial scene required. Browser slots use IndexedDB, file import is capped at 8 MiB. No save migrations or cloud sync. Checksums detect corruption, not authenticity. |
| Determinism | Same-build replay and concrete native/Wasm workloads are checked. No universal guarantee across arbitrary plugins, architectures or future compiler/engine versions. |
| Numeric transport | Roundtrip float parsing and semantic hashes preserve accepted values. Signed zero is normalized. Numeric magnitudes beyond JavaScript's safe range require string/binary serde adapters. |
| Scene model | 4,096 entities, 64 components/entity, 8 MiB input. Unknown built-in fields, invalid ranges and hierarchy cycles fail. Custom unknown-field policies follow registered serde/validators. |
| Persistence | Cooperative advisory locks and same-directory replacements. Uncontrolled writers can race paths. Network filesystems, Windows durability and physical power-loss behavior remain unverified. |
| Service | Loopback, Host/Origin checks, bounded requests and confined project paths. Trusted local workspace; the HTTP service is serial. Builds execute trusted Cargo code. |
| Assets | Content-addressed GLB/PNG/JPEG/WAV storage and integrity checks. Project imports capped at 32 MiB. Native store validates containers; renderer/host performs detailed decode validation. |
| Textures | Opaque base color, UV0, 8-bit PNG/JPEG. Maximum 4,096 axis and 4,194,304 pixels; 128 MiB texture cache. No normal/metallic/roughness/emissive maps, alpha blending, skins or morphs. Unsupported glTF features fail explicitly. |
| Export | Selected scene, referenced mesh/texture/audio assets, compiled runtime and hash manifest; fresh output only, 256 MiB payload cap. Editor code is still packaged. No automatic hosting/compression configuration. |
| Performance/platforms | Explicit resource bounds; no mobile loading/frame-time SLO. Full snapshots still include physics bytes; host UI/audio observations omit opaque resources. Broader mobile, Safari/Firefox, accessibility and GPU-loss testing remain open. |

## Verification

Run the checks in [README](../README.md). They cover registration/scheduling, numeric transport, physics replay, parented bodies, save corruption/compatibility, prefab expansion/reference remapping/overrides/rebase/recovery, animation/audio/UI/input contracts, transaction journals, HTTP/MCP operations, asset paths and export integrity.

Renderer tests validate shader entry points and GLSL ES translation, actual imported transforms/materials/UVs/images/samplers, bounds/picking, malformed assets, allocation limits and linear-light mipmaps. Native tests do not establish real GPU/browser behavior.

`check-editor-recovery.mjs` exercises real editor transaction functions with faulted mock transports. `check-game-host.mjs` exercises the actual host module with mocked DOM/audio devices, including keyboard unlock, input isolation, pitched camera audio, WAV allocation checks, retry bounds and transport generations. Real Web Audio, IndexedDB and rendering require browser acceptance.

Project acceptance is separate from the legacy arena/physics/MotionPlugin conformance scripts: a fresh project must compile its custom registry into both applications, expose it through agent operations, produce matching simulation evidence, retain a working build after deliberate compile failure, recover, and export a runnable package. See `scripts/check-project-workflow.py` and the independent workshop game's tests.

## Remaining roadmap

1. Measure browser/mobile load and frame budgets; add query projections and performance evidence useful to coding agents.
2. Broaden complete reference games, including a dedicated 2D workload, to test engine reuse beyond the current 3D workshop.
3. Add richer physics, skeletal animation, UI layout and migration/versioning only with executable compatibility contracts.
4. Run held-out agent tasks, measure completion/repair costs, and close platform/accessibility/packaging gates before public preview.
