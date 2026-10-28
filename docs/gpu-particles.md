# Compute-driven visual particles

Install `FeaturesPlugin` and attach `engine.gpu_particle_emitter@1` to an entity
with `engine.transform3d@1`. This is an explicit compute-only visual effect with
two modes: the default local-space loop below, and [one-shot bursts](#burst-mode).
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
At each sampled saved phase the GPU computes ballistic motion, linear lifetime
alpha fade and a soft circular billboard. Positions follow the owner's complete
current world matrix. Size is in world metres. This local-space looping effect
repeats exactly every `lifetime_ticks`; it does not retain world-space birth
frames. Motion and per-particle instance data are computed in a GPU compute pass,
then its storage buffer is consumed directly as the billboard instance vertex
buffer. CPU work uploads one small source/camera uniform per owner, never an
expanded particle array.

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
output is 32 bytes per particle: at most 2 MiB, plus at most 32 small input buffers.
Buffers are cached by the complete sorted owner/count population and reused across
frames (a burst emitter's `count` is its capacity, so bursts never change the key).
The renderer retains the active population and the latest prepared
candidate; subsequent preparation releases obsolete candidate populations. The renderer validates complete inputs
and backend support before preparing the candidate render pipeline. Pipeline and buffer candidates are
created inside device validation/out-of-memory scopes; publication awaits both
target and particle admission. Cancellation releases reservations and superseded
candidates cannot replace current buffers. Retained plus pending output and input
buffers are bounded to 4 MiB + 49 KiB during staging (each emitter's input is a
784-byte uniform). At most two admissions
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
There are no textures, per-particle picking, collisions, trails, subemitters,
shadows, lighting, GPU readback or gameplay callbacks in this primitive. Use the
separate CPU particle contract when authoritative per-particle history is needed.
`capabilities_json().gpu_particles` reports support, bounds and the last view's
compute workgroups, saved phase and instance output bytes. These receipts never
enter checkpoints. Its `resources` record exposes retained and pending input/output
bytes, prepared population count, pending admission count and their bounds.

Run `node crates/engine_features/examples/verify_gpu_particles.mjs` for exact
native/Wasm saved-input, pause and checkpoint continuation evidence, including burst
emission, a mid-burst save and exact retirement. The combined
`runtime_rendering` renderer example separately executes compute and pixel readback.

## Burst mode

`"mode": "burst"` (default `"loop"`, omitted when default, so existing sources keep
their bytes, source hashes and pixels) turns the emitter into a pool for one-shot
bursts emitted by game code. `count` is the capacity (1–8,192, counted in the scene's
65,536 as in loop mode), `lifetime_ticks` is each burst's lifetime, and the motion and
colour fields mean what they mean in loop mode, applied in world axes (the owner's
rotation and scale do not turn them). A burst is world-space from its origin: later
owner motion does not drag it.

```rust,ignore
use engine_features::gpu_particles::{GpuParticleBurst, emit_gpu_particle_burst};
let emitted = emit_gpu_particle_burst(world, id, GpuParticleBurst { count: 256, origin: None })?;
```

`emit_gpu_particle_burst` returns the emitted count, `min(count, capacity - live)`, or
0 when the capacity is full or 16 bursts are already live. Overflow clips and never
errors; `Err` is only invalid input: no emitter, loop mode, `count` 0 or above the
capacity, or an origin that is not finite or lies beyond ±100,000 m. `origin`
defaults to the translation of `world.world_transform(id)` at the call. At serial
`u32::MAX` emission errors (serials never wrap) until `restart_gpu_particles`.

Each live burst saves `{age, count, serial, origin}` in `engine.gpu_particle_state@1.bursts`
(0–16, oldest first, omitted when empty) beside `next_serial` (omitted when 0);
`phase_tick` stays 0. On every accepted active tick `features.gpu_particles` adds one to
each live burst's `age` and drops those whose `age >= lifetime_ticks`, so a burst draws
for exactly `lifetime_ticks` ticks. Global pause, inherited activation and
`playing: false` freeze ages; zero-time reconciliation does not advance them. A
stopped emitter keeps drawing its frozen bursts unless its presentation is inactive.
**Order emitting systems after `features.gpu_particles`**: the burst then draws its
birth frame (`age` 0) on the tick it was emitted. A system ordered before it draws
`age` 1 first, which is also deterministic but retires a `lifetime_ticks: 1` burst
before it is ever drawn.

Restore validates `bursts.len() <= 16`, every `age < lifetime_ticks`, ages
non-increasing and serials strictly increasing in list order with every serial below
`next_serial`, counts of at least 1 summing to at most the capacity, finite bounded
origins, `phase_tick` 0, and no bursts or serial in loop mode. Changing `mode`
changes the source hash, so it needs `restart_gpu_particles` like any source field;
a restart also clears `bursts` and `next_serial`.

On the GPU, instances `0..live` hold the live bursts back to back, oldest first; the
compute pass and the draw cover only `live` particles (no work when none are alive).
The renderer uploads at most 16 prefix offsets with the burst's serial, age and
origin. Particle `i` finds its burst from those offsets, takes the burst-local index,
keys its randomness by `hash(local ^ seed ^ hash(serial))`, and computes
`origin + offset + v*a + acc*a^2/2` with `a = age / 60` and alpha scaled by
`1 - age / lifetime_ticks`. A particle therefore keeps its look when an earlier burst
retires and shifts the offsets. Output buffers stay sized by `count`. Each emitter's
receipt adds `mode`, `live`, `bursts` (live burst count) and `instances` (the draw's
instance count, equal to `live`); `workgroups` and `output_bytes` count only live
particles. There is no CPU fallback, WebGL2 still rejects compute particles at
admission, and there is no sequence cue for bursts.
