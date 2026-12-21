# Soft intersections for billboard trails

Standalone `engine.trail_emitter@1.soft_distance` and CPU particle
`engine.particle_emitter@1.trail.soft_distance` accept a finite distance from 0 to
100 view-space metres. Zero is the default and is omitted from serialized source
and ribbon projections, preserving the existing source pins and disabled pixels.
Positive values require billboard dimension; XY painter-ordered ribbons reject
this option. The particle's quad fade and its trail fade are independent.

```json
{ "soft_distance": 0.8 }
```

Apply this field to the standalone trail source or the particle's `trail` object
through the existing guarded authoring operations. Discovery exposes the same
bounds. Live source changes require the existing explicit trail/particle restart;
changing presentation style does not silently repin retained history.

## Shared rendering path

The ribbon shader passes its fade distance to the existing sprite/particle
fragment path. That path reconstructs the nearest opaque surface from the view's
packed depth and fades alpha by the clamped gap divided by `soft_distance`.
Transparent meshes, particles, sprites and other ribbons do not contribute depth.
Empty background retains full alpha. Ordinary depth testing still hides geometry
behind an opaque surface. This is visual blending, not collision response.

The same fade runs before sorted alpha blending, additive blending, and weighted
transparency accumulation/revealage. Textures and width/color curves remain
unchanged. Primary, named secondary and padded/compensated views use their own
camera, dimensions and existing depth reconstruction.

Only a surviving, visible soft ribbon requests the opaque prepass. Hidden,
transparent or degenerate strips do not request it; another depth consumer can
still require the pass. No new depth target, history or shader variant is added.
The existing trail vertex buffer now stores one additional float (40 rather than
36 bytes per vertex), up to 1,310,720 bytes at its 32,768-vertex allocated capacity.
Changing fade distance alone does not grow that buffer or reallocate render targets.
This does not claim zero per-frame allocation in the existing depth-binding path.

Sampling, clocks, serial identities, tail lifetime and source ownership keep the
[standalone](trails.md) and [particle-attached](particle-trails.md) contracts.
Saves retain authored fade settings with existing histories; extraction and
rendering never step the simulation. GPU particle trails remain unsupported.

## Verification

```sh
cargo test -p engine_features --test it --locked -j2 -- trails:: particle_trails::
node crates/engine_features/examples/verify_trails.mjs
node crates/engine_features/examples/verify_particles.mjs
cargo test -p engine_render --features native --lib --locked -j2
```

The [shared rendering fixture](../history/runtime-rendering-verification.md) adds 30 cases:
standalone and attached ribbons with hard/soft intersections, distant or absent
opaque geometry, perspective cameras, weighted and additive transparency, named
views, and padded orthographic rendering. An authored sequence moves the wall;
center-pixel checks require fading to respond. Both browser backends compare
complete initial/continued native/Wasm scene state and exact same-runtime restored
pixels. Paired hard/soft cases check stable render-target and ribbon-buffer capacity.

The [recorded acceptance](../evidence/soft-trails-acceptance.json) pins the checked sources,
builds and local evidence. It describes that run, not later changes or untested GPUs.
