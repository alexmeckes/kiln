# Owned camera composition

`CameraCompositionPlugin` adds runtime camera selection, interruptible blends and
additive impulses to [follow cameras](cameras.md). It keeps game policy in the
application: a trigger, aiming mode or dialogue system chooses when to request
control. The renderer only reads the completed view.

Install after `FeaturesPlugin`; install `PhysicsCameraPlugin` as well when authored
camera providers use obstruction. The stock `Simulation` composition includes the
plugin. Custom application factories opt in explicitly:

```rust
builder.add_plugin(FeaturesPlugin)?;
builder.add_plugin(CameraCompositionPlugin)?;
```

Order application control systems before `features.follow_camera` so a newly
selected provider samples movement in that same tick. Composition runs after
follow sampling and, when installed, `physics.camera_obstruction`.

There is still at most one enabled authored base camera. Other authored follow
cameras can remain disabled and act as explicit providers. Perspective and
orthographic follow cameras are supported. The separate `engine.camera2d@1`
framing system cannot coexist with active composition requests; admission rejects
that combination instead of silently ignoring requests.

## Overrides and ownership

```rust
use engine_features::{CameraOverrideRequest, CameraSource, request_camera_override};

let ticket = request_camera_override(world, CameraOverrideRequest {
    owner: world.entity_lifetime(requester_uuid).ok_or("missing requester")?,
    source: CameraSource::Follow {
        camera: world.entity_lifetime(camera_uuid).ok_or("missing camera")?,
    },
    priority: 10,
    blend_ticks: 12,
})?;
```

`CameraSource::View { view }` instead supplies an explicit captured
`FollowCameraView`. It has no implicit live target. Providers and requesters pin
separate entity incarnations. Recreating either UUID cannot revive its old ticket.
Higher priority wins; the newest ticket breaks equal-priority ties. Losing tickets
remain registered until released or expired. Only the winning disabled provider
updates its follow/orbit state; a newly selected provider resumes from its retained
state. The enabled base camera continues updating normally.

`release_camera_ticket(world, &ticket)` releases an override or impulse. It returns
false for an unknown or foreign-scene ticket. Store tickets in saved application
state for continued control. Tickets use a scene ID and monotonic serial; they do
not promise isolation between independently created runtimes of the same scene.

Selection, expired-owner/provider cleanup and release effects settle on the next
positive-time gameplay sample. Release does not rewrite the already completed
view. Global pause freezes selection, blends and impulse decay; zero-time edits
never advance these clocks. A paused save preserves pending control changes.

## Blends and cuts

A selection change captures the current **unshaken** resolved view. Compatible
projections interpolate toward the selected provider's current view over the
requested number of fixed ticks. Interrupting a blend starts from its current
result, not its original starting camera. Yaw uses the shortest angular path.
The first sample advances one tick; a zero-duration transition cuts immediately.

Releasing or expiring the winning request returns to the next winner, or to the
base camera. Returning to the base uses the departing request's blend duration.
Without any destination, composition clears and ordinary host camera behavior
resumes. Projection changes cut, including changes on an already selected
provider. A saved cut generation prevents presentation interpolation from
smoothing an explicit cut even when both projections are the same.

`follow_camera_view` returns the resolved result to native rendering, browser
rendering, pointer rays and camera-relative consumers. `base_follow_camera_view`
reads the authored base without composition; `follow_camera_view_for_entity`
reads a specific authored provider. These queries do not tick or mutate state.
`camera_composition_observation` exposes the saved state for inspection.

Source providers retain their ordinary physics obstruction result. A blend
between safe endpoint views, or an additive offset, is not a collision-free
camera path by itself. Opt into [final camera obstruction](camera-obstruction.md)
to resolve the completed blend and offsets against physics. Captured views have
no inferred obstruction policy.

## Impulses

```rust
use engine_features::{CameraImpulseRequest, CameraImpulseWave, add_camera_impulse};

let shake = add_camera_impulse(world, CameraImpulseRequest {
    owner: world.entity_lifetime(requester_uuid).ok_or("missing requester")?,
    translation: [0.15, 0.08, 0.0],
    yaw: 0.015,
    pitch: 0.01,
    duration_ticks: 24,
    wave: CameraImpulseWave::Oscillate { cycles: 4 },
})?;
```

Translation offsets the world-space look-at point (and hence the eye). Angular
offsets use the follow camera's yaw/pitch convention. Impulses never modify the
underlying camera component or target entity. Contributions accumulate in ticket
order and use a linear amplitude envelope. `Decay` produces directional recoil;
`Oscillate` multiplies that envelope by a deterministic cosine with 1–120 cycles.
Neither consumes gameplay RNG. An impulse's first sample has full amplitude;
its duration counts samples, after which the next sample has no contribution.
Impulses age even when no destination view exists.

At most 64 total override/impulse tickets are retained. Durations are bounded to
216,000 ticks; override duration may be zero. Each impulse permits at most 100
world units per translation axis and one radian per angular axis. Summed output
clamps to the bounded camera target/yaw/pitch range. These limits are not
recommended artistic values. Sampled offsets remain separate from the unshaken
base, so interruptions do not bake shake into subsequent blends.

## Saves, validation and verification

`engine.camera_composition@1` saves tickets, source/owner incarnations, selection,
blend start/progress, impulse progress, cut generation and the completed base,
offsets and output. State is bounded to 128 KiB. Restore checks shape, numeric,
identity and progress bounds and reconstructs output from the saved base/offsets.
It does not resample live providers or run cleanup. Historical expired references
and a released-but-not-yet-settled active ticket are valid pending states.
Failed request admission leaves tickets and serials unchanged.

Discovery includes `engine.camera_composition_contract@1` when the plugin is
installed. Runtime state is separate from authored scene components; previews
without this plugin continue using the ordinary authored camera.

```sh
cargo test -p engine_features --test it --locked -- camera_composition:: rig_camera::
node crates/engine_features/examples/verify_camera_composition.mjs NEW_DIRECTORY
node scripts/check-follow-camera-browser.mjs --output NEW_DIRECTORY
```

The parity fixture compares complete native/Node-Wasm checkpoint continuation.
The browser fixture consumes native-generated stock-runtime checkpoints, renders
actual WebGPU/WebGL frames, and checks interpolation, host suspension, drawing purity and
save continuation. Kernel pause is checked separately by the native/Wasm fixture.
Use matching native CLI and `web/pkg` builds. Both helpers
reuse the SDK target; no game or private compiler cache is created. See the
[acceptance record](../evidence/camera-composition-acceptance.json) for the exact tested build,
coverage and evidence limits.
