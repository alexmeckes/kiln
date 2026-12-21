# Final camera obstruction

The optional final camera bridge resolves the requested view **after** camera
selection, blends and impulses. Game code still chooses its camera policy;
physics only produces a bounded placement observation. Rendering reads that
completed observation and never advances physics.

This is separate from a follow camera's source obstruction. Source obstruction
protects an individual provider before composition. Final obstruction protects
the composed request, including captured views and shake offsets.

## Installation and policy

Custom factories install `PhysicsCameraCompositionPlugin` after `PhysicsPlugin`,
`FeaturesPlugin`, `CameraCompositionPlugin` and `PhysicsCameraPlugin`:

```rust
builder.add_plugin(PhysicsPlugin)?;
builder.add_plugin(FeaturesPlugin)?;
builder.add_plugin(CameraCompositionPlugin)?;
builder.add_plugin(PhysicsCameraPlugin)?;
builder.add_plugin(PhysicsCameraCompositionPlugin)?;
```

The stock runtime installs the bridge when its scene enables 3D physics. It is
idle by default. Game code explicitly enables a policy through the shared API:

```rust
use engine_features::{
    CameraCompositionObstructionConfig, configure_camera_composition_obstruction,
};

configure_camera_composition_obstruction(world, Some(CameraCompositionObstructionConfig {
    radius: 0.2,
    margin: 0.03,
    min_distance: 0.05,
    exclude: vec![player_id.to_owned()],
    recovery_per_tick: 0.2,
}))?;
```

Controls run before `physics.camera_composition_obstruction`. The bridge samples
completed physics and the completed composition output, falling back to the
ordinary base follow camera when no override or impulse is active. Passing `None`
disables the policy. Changes settle at the next positive gameplay sample; an
already completed receipt remains visible until then. Global pause and zero-time
edits do not advance recovery or replace the sampled frame.

`camera_composition_obstruction_observation(world)` exposes pending configuration
and the completed receipt. `follow_camera_view(world)` returns its resolved view,
so rendering and camera-relative consumers share the same result. Raw composition
inspection continues to expose the uncorrected requested view.

## Placement, recovery and limits

The resolver sweeps a sphere from the requested target toward the requested eye,
then checks the movement from the prior resolved eye. It rechecks the resulting
sightline once and publishes final sightline, temporal and eye-overlap diagnostics.
At most five sphere casts and one overlap query run per sample; there is no
iterative camera path planner.
Inward correction is immediate; outward radial-candidate recovery is capped by
`recovery_per_tick` before temporal constraints are applied. A temporal clamp can
change the viewing angles and require
a greater distance from a moving target than the requested distance.

Cuts, projection changes and policy changes reset temporal/recovery history.
A moving obstacle that envelops the old eye is reported explicitly; the resolver
can attempt a radial escape, but does not promise depenetration. Minimum-distance
conflicts, unrepresentable follow-camera placements, and mutually obstructed
sightline/movement constraints remain observable in the receipt. Inspect
`sightline_unresolved`, `temporal_unresolved`, `minimum_limited` and
`unresolved_overlaps` rather than treating every receipt as a clear-path guarantee.

Geometry comes from the completed physics frame, not interpolated render meshes.
Obstacles are not swept from
their previous poses; a wall that crosses the camera entirely between ticks is
outside this contract. Protection covers the configured sphere, not the full
perspective near plane or orthographic rectangle. The separate camera2d system
is rejected while final protection is configured or retains a completed sample.

Radius is 0.001–10 meters, margin 0.001–10, minimum distance 0.001–500, and
recovery 0.001–500 meters per positive gameplay sample. The effective minimum
cannot exceed the radial distance being resolved in that pass. Target/eye samples must
remain within ±100,000 world meters, and individual casts within 100,000 meters.
At most 64 distinct explicit collider UUID exclusions are accepted. These are
persistent UUID selections: absent entities are ignored, and a new entity with
the same UUID is also excluded. Sensors are skipped.

The saved resource is `engine.camera_composition_obstruction@1`; discover the
contract through `engine.camera_composition_obstruction_contract@1`.
The complete resource is bounded to 32 KiB. Eye overlaps retain the first 64 UUIDs
in stable order plus a complete count and truncation flag. Each query shares the
physics backend's 2,048-body capacity. Failed admission or resolution does not
publish a partial receipt; it does not roll back preceding systems in the tick.

## Presentation and saves

The requested composition output remains intact. Corrected placement never feeds
back into the captured blend start, follow smoothing or impulse envelope. Saved
state retains the requested and resolved samples and recovery history. Restore
validates those historical observations without querying current geometry.

While final protection has a completed sample, camera presentation uses that
sample at every interpolation alpha. Two clear camera endpoints do not establish
a clear path between them, so the renderer does not interpolate the camera
through untested geometry. Entity animation still interpolates normally. Camera
motion consequently follows fixed simulation ticks while this protection is on.

## Verification

The small physics fixture exercises blocked blend midpoints, strong impulses,
moving obstacles, pause and saved continuation without creating a game. Native
and Node-Wasm compare complete checkpoint results. The browser fixture consumes
native-generated checkpoints and renders WebGPU and WebGL frames, checking that
presentation cannot undo the completed correction.

See the [acceptance record](../evidence/camera-obstruction-acceptance.json) for the tested
build and evidence limits.

```sh
cargo test -p engine_physics --test it --locked -- camera_composition_obstruction:: entity_lifecycle::
node crates/engine_physics/examples/verify_camera_composition_obstruction.mjs NEW_DIRECTORY
node scripts/check-follow-camera-browser.mjs --output NEW_DIRECTORY
```

The browser helper requires matching native/Wasm builds. Browser pause coverage
is host suspension; the native/Wasm fixture separately checks kernel pause.
