# Compute-driven visual particles

Install `FeaturesPlugin` and attach `engine.gpu_particle_emitter@1` to an entity
with `engine.transform3d@1`. This is an explicit compute-only visual effect.
WebGPU and native adapters must expose the bounded compute/storage capabilities;
WebGL2 rejects candidate admission with an explicit unsupported error. There is
no CPU particle fallback.

```json
{
  "count": 512,
  "lifetime_ticks": 120,
  "seed": 42,
  "position_extent": [0.5, 0.1, 0.5],
  "velocity_min": [-0.3, 1, -0.3],
  "velocity_max": [0.3, 2, 0.3],
  "acceleration": [0, -1, 0],
  "size": 0.08,
  "color": [1, 0.4, 0.1, 0.8],
  "additive": true,
  "playing": true
}
```

Every particle has a seeded local birth position, velocity and stable age offset.
At each sampled saved phase the GPU computes ballistic motion and, by default,
linear lifetime alpha fade and a soft circular billboard. Positions follow the owner's complete
current world matrix. Size is in world metres. This local-space looping effect
repeats exactly every `lifetime_ticks`; it does not retain world-space birth
frames. Motion and per-particle instance data are computed in a GPU compute pass,
then its storage buffer is consumed directly as the billboard instance vertex
buffer. CPU work uploads one bounded source/camera uniform per owner, never an
expanded particle array.

Optional styling uses the same saved phase and seeded per-particle age offset:

```json
{
  "texture": {"asset": "<lowercase SHA256 of imported PNG/JPEG>", "columns": 4, "rows": 2, "frame_ticks": 6, "looped": true},
  "size_curve": [{"time": 0, "value": 0}, {"time": 0.25, "value": 0.3}, {"time": 1, "value": 0}],
  "color_curve": [{"time": 0, "value": [1, 0.5, 0.1, 1]}, {"time": 1, "value": [0.2, 0.1, 1, 0]}],
  "rotation_curve": [{"time": 0, "value": 0}, {"time": 1, "value": 3.1415927}]
}
```

Merge these fields into the emitter above. Each curve is empty or has 2–8 keys,
with finite strictly increasing normalized ages and endpoints exactly 0 and 1.
Interpolation is piecewise linear. Size is absolute world metres (0–100), color
is absolute linear RGBA (0–1), and rotation is absolute billboard radians
(−1,000–1,000). Values replace the base field; they are not multipliers. An empty
size curve uses `size`; an empty color curve uses `color` with the original linear
alpha fade. An authored color curve supplies its own alpha and receives no extra
fade. Empty rotation means zero. Omitted options serialize exactly as before and
preserve the old source hash; adding styling requires explicit restart.

A texture replaces the circular mask with a square, camera-facing sprite. Texture
RGB is decoded from sRGB and multiplied by the evaluated linear color; texture
alpha multiplies evaluated alpha. Sampling is nearest, with no mip selection and
UVs clamped inside the selected cell. Columns/rows are 1–64 and must divide the
imported image dimensions exactly. Frames run left-to-right, then top-to-bottom,
using integer particle age divided by `frame_ticks` (1–3,600). `looped: true`
wraps frames; false holds the last frame until the particle's lifetime loops.
The texture is a declared asset dependency for project validation, resource loading,
retention and exports. Missing textures or incompatible grid dimensions reject
renderer admission, including dormant sources. Import uses the existing shared
texture cache and budget; frames and style changes create no texture bindings.

The feature owns `engine.gpu_particle_state@1` with a source hash and integer
`phase_tick` in `[0,lifetime_ticks)`. Only accepted active simulation ticks advance
the phase. Global pause, inherited activation and `playing: false` freeze it;
zero-time candidate reconciliation does not advance it. Playing controls can
change without repinning the source. After changing other source fields, call
`engine_features::gpu_particles::restart_gpu_particles(world, entity)` explicitly.
It validates and pins the source and resets phase to zero. Restore validates
saved source/phase without executing GPU work or rerunning emission callbacks.
Recreating a device reconstructs the same inputs. Floating-point GPU outputs and
pixels are presentation observations, not deterministic gameplay state.

A scene admits 32 emitters and 65,536 particles, with 1–8,192 particles per emitter
and lifetimes of 1–3,600 ticks. Inactive sources reserve capacity too. Instance
output is 32 bytes per particle: at most 2 MiB, plus at most 32 input buffers of 800 bytes.
Buffers are cached by the complete sorted owner/count population and reused across
frames. The renderer retains the active population and the latest prepared
candidate; subsequent preparation releases obsolete candidate populations. The renderer validates complete inputs
and backend support before preparing the candidate render pipeline. Pipeline and buffer candidates are
created inside device validation/out-of-memory scopes; publication awaits both
target and particle admission. Cancellation releases reservations and superseded
candidates cannot replace current buffers. Retained plus pending output and input
buffers are bounded to 4 MiB + 50 KiB during staging. At most two admissions
may be pending, bounding candidate pipeline and metadata overhead too. Draws
reject unprepared populations and never allocate particle buffers.

Position extents are 0–10,000 metres; velocities and acceleration are finite within
±1,000; size is 0.0001–100 metres and RGBA is 0–1. Explicit seed and phase keep
long-running loops free of an accumulating float clock. Owner transforms are
finite and bounded before GPU admission.

The dedicated billboard pass runs after ordinary scene transparency and before
post-processing, depth-tests against scene geometry, and never writes depth.
Blend is alpha or additive. Particle order is stable owner/slot order; alpha
particles are not sorted individually and are not part of weighted transparency.
This primitive provides no per-particle picking, collisions, trails, subemitters,
shadows, lighting, GPU readback or gameplay callbacks. Use the
separate CPU particle contract when authoritative per-particle history is needed.
`capabilities_json().gpu_particles` reports support, bounds and the last view's
compute workgroups, saved phase and instance output bytes. These receipts never
enter checkpoints. Its `resources` record exposes retained and pending input/output
bytes, prepared population count, pending admission count and their bounds. It also
reports cumulative owner-buffer creation attempts (including canceled admissions)
and input bytes per emitter so a
steady-state check can detect allocation churn rather than only retained size.

Run `node crates/engine_features/examples/verify_gpu_particles.mjs` for exact
native/Wasm saved-input, pause and checkpoint continuation evidence. The combined
`runtime_rendering` renderer example separately executes compute and pixel readback.
