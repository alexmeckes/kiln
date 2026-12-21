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

Without `emission`, every particle has a seeded local birth position, velocity and stable age offset.
At each sampled saved phase the GPU computes ballistic motion and, by default,
linear lifetime alpha fade and a soft circular billboard. Positions follow the owner's complete
current world matrix. Size is in world metres. This local-space looping effect
repeats exactly every `lifetime_ticks`; it does not retain world-space birth
frames. Motion and per-particle instance data are computed in a GPU compute pass,
then its storage buffer is consumed directly as the billboard instance vertex
buffer. CPU work uploads one bounded source/camera uniform per owner, never an
expanded particle array.

Optional [quad alignment and stretching](particle-billboards.md) adds aspect ratio,
velocity alignment and capped speed-based height through a shared `billboard` object.

## Finite emission and world-space births

Merge this optional emission object into the source above:

```json
{
  "emission": {"space": "world", "burst": 24, "rate_per_second": 60, "autoplay": true}
}
```

In this mode, `count` is live capacity rather than a permanently looping population.
`burst` (0–8,192) is queued on initialization/restart when `autoplay` is true.
`rate_per_second` (0–12,000) uses an integer remainder at 60 fixed ticks per second.
A zero rate gives a one-shot effect. Defaults are local space, zero burst/rate and
autoplay enabled. Omitting `emission` preserves legacy serialization and looping.

Each accepted tick first ages and retires old particles, then admits queued and
rate-generated births as one batch. World-space batches capture the owner's
complete affine world matrix after movement; later emitter motion does not move
those particles. That saved frame transforms the seeded birth position, velocity
and acceleration. Local-space batches use the owner's current matrix instead.
No CPU per-particle positions or GPU readback are stored.

Use these functions from `engine_features::gpu_particles` in an ordered game system:

| Function | Effect |
| --- | --- |
| `emit_gpu_particles(world, entity, count)` | Queue 1–8,192 births for the next accepted tick; does not resume automatic emission. |
| `drain_gpu_particles(world, entity)` | Stop the rate, discard pending requests and let live particles expire. |
| `stop_gpu_particles(world, entity)` | Stop the rate and immediately clear pending and live particles. |
| `restart_gpu_particles(world, entity)` | Repin the source, reset counters and age, and reapply autoplay/initial burst. |
| `gpu_particles_finished(world, entity)` | True when no pending/live particles or future automatic births remain; false for legacy looping sources. |

Queue requests before `features.gpu_particles` to emit in the same accepted tick.
Initialization/restart does not sample a birth frame: it is captured when the
request is consumed. Global pause, inherited inactivity and `playing: false`
freeze pending requests, rate remainder and batch ages. Explicit bursts after
stop/drain work without restarting the rate. Destroying the effect entity cancels
all its batches. To let an effect outlive a character, spawn it on an independent
effect entity and drain it before destroying that entity.

Each owner allows **64 live birth batches and 16 queued requests**, separately from
particle capacity. A full batch table drops new births even when particle slots
remain. Capacity drops consume their requested serial range; they are counted and
never retried. A rejected queue request does not mutate state. Serial counters are
bounded to the exact JSON integer range (2^53−1); restart resets them. Saved state
contains batch ages, counts, seed ranges, world birth frames, pending requests,
rate remainder and dropped/retired counters. Restore validates bounds, ordering,
source pins and accounting without reissuing births. GPU reconstruction mixes both
halves of the serial, including ranges crossing 32 bits.

## Shaped births

Both CPU and GPU emitters use `ParticleShape` and `ParticleVelocityShape` from
`engine_model` (also reexported through the existing CPU particle API). GPU
`shape` and `velocity_shape` default to `{"kind":"box"}`; omitted and explicit
box modes serialize identically to the original source, preserve its source pin,
and use the original random lanes.

```json
{
  "shape": {"kind":"disk", "inner_radius":0.3, "outer_radius":0.8},
  "velocity_shape": {
    "kind":"cone", "axis":[0,1,0], "half_angle_radians":0.6, "speed":[0.4,1.2]
  }
}
```

This fragment augments a complete GPU emitter. `disk` samples uniform area in
local XY; `sphere` samples uniform volume. Radii are finite, ordered and within
0..1000. Equal radii give a ring or spherical surface; zero radii give a point.
Cone direction is uniform in solid angle and independent of birth position;
`sphere` does not imply radial velocity. Cone axes have components -1..1 and
length at least 0.001, half angles span 0..pi, and speed is uniform in the ordered
range 0..100. Zero angle gives one direction; pi gives a full sphere.

Shaped positions require zero `position_extent`; cone velocity requires zero
`velocity_min` and `velocity_max`. These GPU fields default to zero when omitted.
CPU emitters retain their existing defaults and inactive-range rules. Reject
conflicting fields instead of choosing an implicit precedence. Changing a shape
changes the source pin and requires the same explicit restart as other source edits.

Positions, velocities and acceleration use the existing local/current or saved
world-birth frame, including its rotation and scale. Distribution guarantees
apply before that transform. Per-view bounds include outer radius and a
conservative maximum-speed cube for cones. They may retain an offscreen narrow
cone, but cannot discard a visible particle merely because the box fields are zero.
Only saved inputs are exactly portable across native/Wasm; GPU transcendental
rounding and rendered pixels need not match across devices.

## Behavior and sequence controls

The same finite transport is available without custom Rust gameplay code. Bind an
effect UUID in `engine.behavior@1`, then discover these builtin capabilities through
`engine behavior` inspection or `engine discover`:

| Capability | Arguments | Result |
| --- | --- | --- |
| `gpu_particles.burst` | Integer `count`, 1–8,192 | Queue births without resuming the rate. |
| `gpu_particles.drain` | None | Cancel future/pending births; retain live batches. |
| `gpu_particles.stop` | None | Cancel pending and live particles. |
| `gpu_particles.restart` | None | Repin current source and reapply autoplay. |
| `gpu_particles.finished` | None; condition | Read completed state: no pending/live particles or future automatic births. |

Commands and conditions require a finite `emission` source; legacy loops are rejected
at authoring admission. Commands lazily initialize a newly spawned emitter's state.
The finished condition requires initialized state. It sees already-applied controls
and the prior completed aging update, so a behavior normally observes natural
particle expiration on the next tick.
The standalone Rust restart helper still supports legacy loops.

A sequence uses an explicit typed control:

```json
{"tick":12,"action":{"kind":"gpu_particles","entity_id":"<effect UUID>","control":{"kind":"burst","count":24}}}
```

Other controls are `{"kind":"drain"}`, `{"kind":"stop"}` and
`{"kind":"restart"}`. Unknown fields, invalid counts and incompatible targets
reject before playback. Bindings and cue targets use registered entity references,
so prefabs remap them and deleting a referenced target requires retiring its authored
references too. Historical cue receipts do not keep destroyed targets alive.

Behavior commands precede sequences, which precede the GPU consumer. Controls in a
sequence preserve authored order, including loop end before new entry. Preflight
simulates the complete ordered cue batch across all playing owners against the
existing 16-request queue, including autoplay requests. Stop/drain/restart can clear
earlier requests; overflow rejects before property sampling or cue delivery.
This is bounded intent validation, not rollback of arbitrary plugin callbacks.

A forward seek queues controls but never invents skipped births or ages. The next
real GPU update captures the final completed pose, not each intermediate cue pose.
Suppressed seeks leave GPU transport unchanged. Pausing or completing a sequence
does not implicitly pause or drain its effect; author that control explicitly.
Global player pause still freezes both. Save restoration preserves pending requests,
live batches and sequence receipts without reissuing commands or audio requests.

[Isolated sequence preview](sequences.md) advances GPU emitters named
by the selected sequence's cues only. Unselected GPU phases, batches and requests
remain frozen; game/behavior callbacks do not run. This preserves visual context
without starting ambient effects.

## Appearance

Optional styling uses particle age: seeded phase offsets for legacy loops and
saved batch ages for finite emission:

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
wraps frames; false holds the last frame until the particle expires or its legacy
lifetime loops.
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
output is 48 bytes per particle: at most 3 MiB, plus at most 32 input buffers of 7,024 bytes.
The storage binding requirement is 393,216 bytes; each owner still uses two buffers.
Buffers are cached by the complete sorted owner/count population and reused across
frames. The renderer retains the active population and the latest prepared
candidate; subsequent preparation releases obsolete candidate populations. The renderer validates complete inputs
and backend support before preparing the candidate render pipeline. Pipeline and buffer candidates are
created inside device validation/out-of-memory scopes; publication awaits both
target and particle admission. Cancellation releases reservations and superseded
candidates cannot replace current buffers. Retained plus pending output and input
buffers are bounded to 6 MiB + 435 KiB (6,736,896 bytes) during staging. At most two admissions
may be pending, bounding candidate pipeline and metadata overhead too. Draws
reject unprepared populations and never allocate particle buffers.

Position extents are 0–10,000 metres; velocities and acceleration are finite within
±1,000; size is 0.0001–100 metres and RGBA is 0–1. Explicit seed and phase keep
long-running loops free of an accumulating float clock. Owner transforms are
finite and bounded before GPU admission.

## Depth and transparency

`soft_distance` defaults to zero and is omitted from legacy source serialization.
Set it to a positive distance up to 100 view-space metres to fade billboard alpha
near opaque geometry. It multiplies both the circular mask and textured/curved
alpha. Changing it changes the source pin and requires explicit restart.

Compute particles share the CPU billboard depth reconstruction and each view's
packed opaque-depth target. Opaque and alpha-masked geometry contribute; transparent
meshes, sprites and other particles do not. Moving geometry is sampled at its
current rendered pose. Orthographic, perspective and named cameras use their own
depth/projection. The prepass is requested only for active live soft particles
(or another feature requiring opaque depth). Zero distance retains ordinary depth
testing. Particle rendering never writes depth or changes collision/gameplay.

The default pipeline mode retains GPU owner/slot alpha order after ordinary
transparency and XY overlays. For overlapping smoke, set
`engine.render_pipeline@1.transparency` to `"weighted"`: nonadditive GPU billboards
join the existing mesh/CPU-particle/trail accumulation and revealage passes.
Compute runs once per view; both passes reuse its output. Additive GPU effects
stay outside accumulation and render afterward. Tone mapping and post effects
still follow. This is bounded approximate blending, not exact sorting/refraction.

The shared **4,096 transparent-triangle limit per view** includes two triangles
per live GPU particle, including additive particles. Thus a GPU-only weighted
view can draw at most 2,048 live particles; meshes and other effects reduce that
allowance. Inactive/offscreen owners and unoccupied finite slots do not consume triangle
budget, but still reserve particle buffers. Over-budget draws reject before the
view is encoded. Weighted targets require float blending and use the existing
per-view memory budget; unsupported devices reject rather than silently falling
back. WebGL still rejects all compute particle sources.

## Per-view visibility

The renderer conservatively culls whole GPU emitters outside each camera's clip
volume. Culled and empty emitters skip uniform uploads, compute dispatch and draws.
The primary camera uses its actual padded/snapped projection; named secondary
views compute their own visibility before the primary view runs.

Legacy loops use an envelope over the complete lifetime, including velocity and
acceleration between endpoints. Finite cohorts use their current saved age and
birth frame (world space) or the current composed emitter matrix (local space).
Any potentially visible cohort retains the whole emitter. Bounds include the
maximum size-curve key and every billboard rotation, with world-unit size independent
of emitter scale. Conservative roundoff margins retain uncertain edge cases.
There is no per-particle culling or occlusion query; loose bounds can retain work.

This changes presentation work only. Offscreen clocks, pending bursts, emission,
retirement and saves continue normally. On camera re-entry, the renderer uploads
current saved inputs and reconstructs particles without replaying births. Culling
does not release or allocate buffers and cannot hide invalid sources, unsupported
compute, missing textures or incompatible atlases during complete admission.

Only potentially visible GPU quads count toward the per-view weighted triangle
limit; offscreen and empty owners still reserve their full particle capacity and
buffer memory. The normal visible limit remains enforced.

`capabilities_json().gpu_particles.draws` retains an observation for each active
owner, including `culled`, `reason` (`visible`, `outside_view`, or `empty`) and zero
`workgroups` for culled owners. `particles` remains live population and
`output_bytes` remains reserved output capacity, not bytes written this frame.
The top-level list describes the last (normally primary) view; secondary lists
are retained in `render_pipeline.views[].gpu_particles`.

The [visibility fixture](../history/runtime-rendering-verification.md) measures 32,768 particles
across eight owners and checks workgroups, camera return, unchanged buffers, saved
continuation, detached world-space births, peak-size edge particles and independent
secondary views. Timing includes blocking readback and is diagnostic; workgroup
counts are hard assertions. [Recorded results](../evidence/gpu-visibility-acceptance.json).

This primitive provides no per-particle picking, collisions, trails, subemitters,
shadows, lighting, GPU readback or gameplay callbacks. Use the
separate CPU particle contract when authoritative per-particle history is needed.
`capabilities_json().gpu_particles` reports support, bounds and the last view's
compute workgroups, saved phase and reserved instance output bytes. These receipts never
enter checkpoints. Its `resources` record exposes retained and pending input/output
bytes, prepared population count, pending admission count and their bounds. It also
reports cumulative owner-buffer creation attempts (including canceled admissions)
and input bytes per emitter so a
steady-state check can detect allocation churn rather than only retained size.

Run `node crates/engine_features/examples/verify_gpu_particles.mjs` for exact
native/Wasm saved-input, pause, pending-burst, drain, stop, restart, destruction and
checkpoint continuation evidence in both finite coordinate spaces. The combined
`runtime_rendering` renderer example separately executes compute and pixel readback.
