# Deterministic game features

Animation, rig poses, cameras, audio transport, UI and input intent live in registered
components. Browser devices remain outside fixed-tick gameplay. Imported character
clips are represented by the same `Rig`/`Joint` data as authored clips.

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
