# Particle-attached trails

CPU `engine.particle_emitter@1` accepts an optional `trail` object. It records
completed particle positions at fixed ticks and projects them through the existing
[ribbon renderer](trails.md). No entity is spawned for a particle or its tail.
Omitting `trail` preserves the legacy source serialization and source pin.
GPU particle trails remain unsupported.

```json
{
  "trail": {
    "capacity": 32,
    "points_per_trail": 16,
    "lifetime_ticks": 30,
    "retain_after_death": true,
    "break_distance": 10,
    "width": [{ "time": 0, "value": 0.08 }, { "time": 1, "value": 0 }],
    "color": [{ "time": 0, "value": [1, 1, 1, 1] }, { "time": 1, "value": [1, 1, 1, 0] }],
    "texture": null
  }
}
```

These are the defaults. Discover the option through the particle component
catalog and publish it through the existing guarded particle/scene operations.
Changing the source while running requires `restart_particles`. The isolated
particle preview now includes `trails` alongside its particle instances; collision
and linked-emitter previews still require a complete runtime.

## Sampling and identity

A history belongs to the emitter generation and particle birth serial, never a
reused pool index. Birth records its initial point. Each playing update samples
after particle motion/collision, including the terminal position on death. A
bounce therefore changes the following segments; a collision kill records the
actual hit position, not a future analytic endpoint. The existing solver contract
still allows at most one point sweep/hit per particle per tick.

Exact duplicate positions are skipped. A displacement above `break_distance`
starts a new strip rather than drawing across a teleport. There is no sub-tick
sampling or invented intermediate geometry. Point serials are their particle ages;
trimming or expiration never renumbers surviving points. Rendering uses a separate
particle identity namespace, so a standalone trail on the same entity cannot
connect to a particle ribbon.

World particles retain world points. Local particles retain simulation-space
points and follow the current emitter frame, including detached tails. Moving a
local owner transports the history; it does not invent relative motion. Width
remains world metres independent of owner scale. Dimension, blend and layer come
from the particle source. The trail has its own whole-image texture and width/color
curves; it does not reuse the particle atlas or its soft-depth/billboard style.

## Lifetime, limits and saves

- `capacity` reserves 1–256 histories, including both live and detached tails.
- `points_per_trail` reserves 2–64 points per history. Oldest points are trimmed
  when that history fills.
- Up to 64 particle emitters and 32 standalone trail emitters retain their existing
  owner limits. Renderer capabilities report their bounds separately.
- The complete world reserves at most **4,096 points shared with standalone
  trails**, including dormant sources. Reservation is `capacity * points_per_trail`.
- `lifetime_ticks` is 2–3,600 playing ticks per point. Curves use each point's age
  divided by that lifetime, with the existing 2–16 keys, width 0–100 metres and
  linear RGBA 0–1 bounds. Break distance is finite, greater than zero and at most
  100,000 simulation-space metres. Position bounds are ±10,000,000 before and
  after projection.

When the history pool is full, a new particle still spawns but receives no trail
for its entire lifetime. `ParticleState.trails.dropped` records this cosmetic loss.
Existing tails are not stolen. Expired detached histories release slots before
new births are admitted. `retired + dropped + retained_histories = emitted`
accounts for every admitted particle; dropped particle births do not claim trails.

With `retain_after_death: true`, points fade and expire individually after their
parent dies. With `false`, death immediately removes the history. Pause freezes
both particles and tails; stop drains both. Restart clears all histories and
receipts with the new generation. Despawning the owner removes all tails and
releases its reservation. An inactive owner freezes its particle clock as before.

Checkpoint state retains the history, birth/death clocks, strip boundaries and
saturation receipts. Restoration validates ordering, source identity, parent/death
consistency, bounded points and accounting without sampling motion or issuing
callbacks. Historical positions are explicit saved observations, not authenticated
proof of a trajectory. `extract_trails` is read-only and supplies both standalone
and particle ribbons to existing native/browser/mobile adapters. Dormant trail
textures participate in declared assets and both texture discovery helpers.

## Verification

```sh
cargo test -p engine_features --test it --locked -j2 -- particle_trails:: trails::
node crates/engine_features/examples/verify_particles.mjs
cargo test -p engine_render --features native --lib --locked -j2
```

The complete native/Wasm particle report includes local/world histories, pause,
stop, restart, slot reuse, tail retention and collision bounce/kill continuation.
The collision trial uses a deterministic plane query adapter to isolate completed
motion sampling; it is not a new physics-solver certification. Renderer tests
cover separate identity namespaces and shared point limits.

The [existing rendering fixture](../history/runtime-rendering-verification.md) adds curved
and straight paths, disabled/broken trails, detached/cut/expired tails, local/world
frames, XY and perspective views. It compares full native/Wasm scene state and
exact same-runtime saved redraws on Metal, WebGPU and WebGL. No new game or
independent Cargo cache is required. These trails share the existing unlit ribbon
limitations: no trail collision or lighting. [Fragment material programs](effect-materials.md) use the particle emitter’s surface; vertex programs remain unsupported. Optional
[soft intersections](soft-trails.md) use the trail's own `soft_distance`, independent
of the particle quad.

The [recorded acceptance](../evidence/particle-trails-acceptance.json) pins the tested source
and local evidence. It does not certify later changes or other devices.
