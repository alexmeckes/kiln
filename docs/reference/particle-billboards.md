# Particle quad alignment and stretching

CPU `engine.particle_emitter@1` and GPU `engine.gpu_particle_emitter@1` accept the
same optional `billboard` object, defined by `engine_model::ParticleBillboard`
and reexported through `engine_features`. Discover it with the normal component
catalog. Omit it to preserve the original square geometry, source serialization
and source pin. Changing it requires the emitter's existing explicit restart.

```json
{
  "billboard": {
    "aspect_ratio": 0.25,
    "velocity_aligned": true,
    "stretch_seconds": 0.2,
    "max_length": 2.0
  }
}
```

`size` remains the base height in world metres, independent of emitter scale.
The current size curve supplies that height when present. Width is
`size * aspect_ratio`. Height is `min(size + world_speed * stretch_seconds,
max_length)`. Stretch changes height only; it does not widen the effect.

| Field | Default | Bounds |
| --- | --- | --- |
| `aspect_ratio` | 1 | 0.0625–16; width divided by base height |
| `velocity_aligned` | false | Boolean |
| `stretch_seconds` | 0 | 0–10 seconds of travel |
| `max_length` | 100 | 0.0001–100 metres; at least every source size key (and GPU base size) |

The cap must accommodate the base size even when stretching is disabled. Width
is bounded by 16 times the existing 100-metre size limit. A zero base size still
has zero width and remains invisible. These settings are for quads; CPU mesh
particles reject the object. CPU XY particles use the world XY plane; billboard
particles face the current view. GPU particles remain camera-facing.

## Direction and velocity

With alignment enabled, local +Y follows velocity projected into that plane.
Authored rotation (and CPU angular velocity or GPU rotation curves) is applied
as an offset from that direction. For zero or nearly camera-parallel velocity,
retain the authored rotation. The shared fallback threshold is projected squared
speed greater than `1e-12 * max(world_speed_squared, 1)`; it avoids normalizing an
unstable direction. Stretch uses full world speed, including out-of-plane motion,
even when direction falls back. No camera-dependent orientation is saved.

Velocity is the derivative of the existing particle trajectory at its saved age.
It includes acceleration and the selected birth/current frame's rotation and
scale. CPU colliding particles use their completed collision velocity, including
bounces. Opt-in CPU derived velocity must be finite with components within ±10,000,000;
world-state admission validates this presentation bound. Changing a world-space emitter's transform leaves old births unchanged;
local particles use its current frame. Motion of the emitter transform itself is
excluded: teleporting an emitter does not create a sampled velocity or long streak.
CPU world acceleration and GPU birth-frame acceleration retain their existing,
documented coordinate-space rules.

## Bounds, saves and verification

CPU quad culling tests all transformed corners. GPU owner bounds include maximum
width and the declared maximum stretched height for any camera and rotation.
Narrow or slow effects may be conservatively retained; changing the view never
changes simulation, saved inputs or buffer ownership. GPU output remains 48 bytes
per particle, reusing unused age-vector lanes for transient dimensions/orientation; the input
uniform grows by 16 bytes per owner. WebGL supports CPU geometry and continues to
reject compute effects explicitly.

Native/Wasm particle conformance compares complete saves, derived velocity,
pause and continuation. The existing rendering fixture adds square/aspect/aligned
counterfactuals, capped motion, stationary and camera-parallel fallbacks,
nonuniform local/world frames, perspective camera changes and offscreen
continuation. Alignment and stretch are computed once per particle/view, then reused by all six
vertices. Native shader readback checks the resulting dimensions, direction and caps.
See [the rendering verification guide](../history/runtime-rendering-verification.md).

The [recorded acceptance](../evidence/particle-billboards-acceptance.json) pins the tested
source and local evidence; it is not evidence for later revisions.
