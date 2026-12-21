# Deterministic game features

Reusable gameplay behaviors, animation, cameras, audio, UI, input, navigation and
content composition live here. Fixed-tick intent belongs in registered components
and resources; browser devices remain in the host. Game-specific rules belong in
game plugins. Imported character clips use the same `Rig`/`Joint` data as authored
clips.

Install `FeaturesPlugin` for the registered types and scheduled runtime systems.
`FeaturesTypesPlugin` registers authoring contracts without running the feature
schedule. [lib.rs](src/lib.rs) owns registration, system ordering and shared scene
validation; start with the relevant module below before changing that composition.

## Find the implementation

| Capability | Source entry point | Contract |
| --- | --- | --- |
| Gameplay state machines and typed capabilities | [behavior/](src/behavior/mod.rs) | [Behaviors](../../docs/reference/behaviors.md) |
| UI values, fixed-tick edits and localization | [ui_widgets.rs](src/ui_widgets.rs), [ui_locale.rs](src/ui_locale.rs) | [UI controls](../../docs/reference/ui-controls.md) |
| UI layout, measured text and virtual controls | [ui_layout.rs](src/ui_layout.rs), [ui_text.rs](src/ui_text.rs), [ui_control.rs](src/ui_control.rs) | [UI](../../docs/reference/ui.md) |
| Skeletal playback, controllers and blend graphs | [rig.rs](src/rig.rs), [animation_controller.rs](src/animation_controller.rs), [animation_blend.rs](src/animation_blend.rs) | [Animation blending](../../docs/reference/animation-blending.md) |
| IK, pose constraints, foot locks and morph playback | [ik.rs](src/ik.rs), [pose_constraints.rs](src/pose_constraints.rs), [foot_plant.rs](src/foot_plant.rs), [morph_animation.rs](src/morph_animation.rs) | [Animation modifiers](../../docs/reference/animation-modifiers.md) |
| Typed property sequences and previews | [sequence.rs](src/sequence.rs), [sequence_targets/](src/sequence_targets/mod.rs) | [Sequences](../../docs/reference/sequences.md) |
| Prefab expansion and source composition | [prefab.rs](src/prefab.rs), [prefab/composition/](src/prefab/composition/mod.rs) | [Prefab composition](../../docs/reference/prefab-composition.md) |
| World layers and persistent groups | [world.rs](src/world.rs), [scene_layers.rs](src/scene_layers.rs) | [Worlds](../../docs/architecture/worlds.md) |
| Navigation surfaces and route preparation | [navigation.rs](src/navigation.rs), [navigation_prepare.rs](src/navigation_prepare.rs) | [Navigation](../../docs/reference/navigation.md) |
| Sprites, tiles and semantic terrain | [sprite_animation.rs](src/sprite_animation.rs), [tiles.rs](src/tiles.rs) | [Sprites](../../docs/reference/sprites.md), [tilesets](../../docs/reference/tilesets.md) |
| Particle pools and sampled presentation | [particles.rs](src/particles.rs) | [Particles](../../docs/reference/particles.md) |
| Audio transport, mixing and synchronized music | [audio.rs](src/audio.rs), [audio_mixer.rs](src/audio_mixer.rs) | [Audio](../../docs/reference/audio.md) |

Keep neighboring responsibilities with their owners: generic ordered input messages
are in `engine_core`; browser forms are in [game-host-widgets.js](../../web/game-host-widgets.js).
[2D lighting](../../docs/reference/lighting2d.md) uses authored types in
[engine_model](../engine_model/src/lighting2d.rs), sampled state in
[engine_core](../engine_core/src/lighting2d.rs), and GPU admission in
[engine_render](../engine_render/src/renderer_lighting2d.rs). It does not add a
gameplay lighting system to this crate. Physics bridges live in
[engine_physics](../engine_physics/README.md).

## Behaviors and UI integration

`engine.behavior@1` is a bounded flat state machine over registered typed Rust
commands and conditions. Install a custom `BehaviorRegistry` before the feature
plugin; preserve versioned descriptors and explicit UUID binding tables. Commands
must use subsystem control APIs rather than bypassing movement or animation
authority. Inspect `engine.behavior_state@1` for current state, timers and ordered
transition decisions. Queued signals, input edges and decisions survive checkpoints.
The shared `engine behavior` authoring operation inspects and prepares graphs
without executing their commands; see the [behavior guide](../../docs/reference/behaviors.md).

`engine.ui_widget@1` supplies typed text, toggle, slider, select and list values.
`engine.ui_locale@1` and `engine.ui_localized@1` supply explicit locale selection,
fallbacks and literal label interpolation. Device edits carry an observed revision
through `InputState.messages`. Widget/locale input runs before `features.behavior`,
which runs before sequence, animation, audio, particle and resolved UI consumers.
Deliver messages only on the first tick of a multi-tick advance; held actions repeat.
Consumer systems must filter retained events to the current tick. DOM focus and IME
composition remain device state, outside checkpointed values and locale selection.

Localization does not provide plural rules, translated option labels, complex-script
shaping or bidi layout. Behaviors do not provide hierarchical statecharts, behavior
trees or arbitrary scripts. The linked contracts define the supported bounds.

## Focused verification

Run commands from the repository root. Select the affected target first; the
[code map](../../docs/history/code-map.md#where-to-make-a-change) and
[scripts guide](../../scripts/README.md) define broader checks and prerequisites.

```sh
cargo test -p engine_features --test it --locked -- behavior::
node crates/engine_features/examples/verify_behavior.mjs
cargo test -p engine_features --test it --locked -- ui_widgets:: ui_layout:: ui_world_view::
node crates/engine_features/examples/verify_ui_widgets.mjs
node scripts/check-ui-widgets-host.mjs
```

The native/Wasm helpers compare complete deterministic results and restored
continuation. Host harnesses exercise device contracts; neither establishes real
browser or GPU behavior. The [UI controls guide](../../docs/reference/ui-controls.md#verification)
defines the isolated browser fixture, and the
[2D lighting guide](../../docs/reference/lighting2d.md#verification) defines its renderer checks.
For crate-wide checks, run `cargo test -p engine_features --locked` and
`cargo clippy -p engine_features --all-targets --locked -- -D warnings`.

## Animation state machines

Attach `engine.animation_parameters@1` and `engine.animation_machine@1` to a rig:

```json
{
  "engine.animation_parameters@1": {"values":{"motion":"idle"}},
  "engine.animation_machine@1": {
    "initial":"idle", "blend_ticks":6,
    "states":{"idle":{"clip":"Survey"},"run":{"clip":"Run"}},
    "transitions":[
      {"from":"*","to":"run","priority":10,"conditions":[{"parameter":"motion","op":"eq","value":"run"}]},
      {"from":"*","to":"idle","priority":0,"conditions":[]}
    ]
  }
}
```

A game system writes `AnimationParameters.values` before `features.animation_machine`;
that system runs before `features.rig`. Parameters are explicit bools, finite numbers
or bounded strings. Equality accepts matching scalar types; ordered comparisons
require numbers. Up to 64 states, 64 parameters, 256 transitions and 16 conditions
per transition are supported. Every mapped clip and referenced parameter is validated
at authoring/startup and after updates. Clip names come from the actual imported or
authored `Rig`; the engine contains no game-specific state names.

The greatest matching priority wins; equal priorities use authored transition order.
`from:"*"` matches any state and empty conditions are unconditional. At most one
transition occurs per tick. Selecting the current state preserves clip time; entering
a different state restarts its clip with the configured fade. Set parameters rather
than also calling `play_rig` on a machine-owned rig. `engine.animation_machine_state@1`
exposes the selected/previous state, changed tick, transition index and reason, all
checkpointed alongside the existing rig playback/pose state.

A rig supports at most 131,072 keys across its clips, at most 4,096 keys per channel,
128 joints and 32 clips. The authored scene's 8 MiB input limit still applies. Sampling
borrows source keys; validation and tick advancement do not clone whole clip tracks.
Crossfades retain only the current local pose. No implicit state cache is required.

## Follow-camera obstruction

`FollowCamera.obstruction` is opt-in. Install `PhysicsPlugin`, then `FeaturesPlugin`,
then `engine_physics::PhysicsCameraPlugin`. Example configuration:

```json
{"radius":0.2,"margin":0.03,"min_distance":0.05,"exclude":["30000000-0000-4000-8000-000000000001"]}
```

Each fixed tick sweeps a sphere from the saved follow target toward the desired orbit
position after physics and camera updates. Sensors are excluded. Exclusions name
individual collider UUIDs explicitly; include the player collider. The saved
`engine.camera_obstruction_state@1` exposes resolved distance and hit ID. Restore
checks its agreement with camera intent and physical geometry.

The camera retracts immediately and returns immediately when clear; this is not a
spring/occlusion-fade system. If the target sphere starts inside an obstacle or the
available clearance is less than `min_distance`, the camera uses that minimum and
reports `minimum_limited:true`. It does not depenetrate an obstructed target or promise
a collision-free position when none exists. Authoring previews skip physics and use
authored distance when resolved state is absent. Playing worlds require the bridge.

Prefab declared references support UUID strings, null scalar references and flat
arrays of UUID strings, including skin joint palettes and camera exclusions. Nested
arrays and nonstring array entries fail; arbitrary UUID-looking strings are untouched.
