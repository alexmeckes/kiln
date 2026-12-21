# Material programs on CPU particles and trails

Attach the existing `engine.surface@1` component to an entity with
`engine.particle_emitter@1` or `engine.trail_emitter@1`. The immutable surface-domain
program and typed parameter overrides use the same [material authoring](material-programs.md)
operations, compiler, texture declarations and asset ownership as mesh/sprite materials.

```json
{
  "program": "<SHA256 of the material asset>",
  "parameters": { "tint": [0.1, 0.2, 1], "cut": 0.4 }
}
```

A particle emitter's surface applies to both its quads and attached trails,
including retained tails. A standalone trail uses its own owner's surface.
Omitting the surface preserves the original rendering and emitter source pins.
The surface is separate checkpointed data: changing its parameters does not restart
emission, repin sources, resample births or change retained history. Existing
`surface.parameter` sequence tracks animate explicitly authored scalar/vector
overrides. Shader time comes from the saved simulation tick, not wall-clock time
or the number of frames rendered.

## Fragment behavior

Use the existing `material_effect` interface for noise masks, dissolve, UV changes,
tint and emission. `input.base_color` is the sampled particle/trail color curve;
`input.uv` is the particle atlas coordinate or normalized ribbon arc-length/side
coordinate. The primary atlas samples the resulting UV, clamped to its frame at
mip zero. Additional declared color/data textures use the material program's
normal sampling interface. Fragment inputs contain world position and fixed-tick
time, but no particle age, serial or mutable simulation access. Ribbons expose
a conventional +Z normal rather than a reconstructed geometric normal; they
do not receive lighting or normal maps.

Effects remain unlit. Geometry, width, alignment, stretch and culling bounds stay
with the existing particle/trail contracts. A program may restore source alpha
from zero, so zero-alpha geometry is retained when a surface is present; zero-size
or degenerate geometry and inactive owners still draw nothing. Program emission
and final alpha pass through the existing additive, sorted or weighted blending
paths. Soft intersection fading runs **after** the material program, so setting
alpha to one cannot bypass opaque-depth fading. XY effects keep painter ordering;
billboards keep depth testing without depth writes. No material regrouping may
change that order, and adjacent batches merge only when their surface overrides
also match.

## Admission, ownership and bounds

This adapter supports CPU quads, standalone trails and CPU attached trails.
Vertex hooks, mesh particles and compute particles are unsupported. Programs cannot
change effect geometry, physics, shadows or picking. Project admission rejects
unsupported bindings, wrong domains and unknown/mistyped parameters. Renderer
admission checks loaded program/texture dependencies and parameters even when an
owner is inactive or has no live particles. Rejected candidates retain the current
working scene and pixels.

Dormant surface assets and their complete declared texture closure remain part of
query, export, loading and retention through `engine.surface@1`; there is no parallel
effect-specific asset registry. GPU program admission compiles effect variants
alongside the existing mesh/sprite variants under the same bounded ticket and
failure handling. The existing 32-program/512 KiB source cache and 2,048 active
material-binding limit still apply. This adds pipeline variants per admitted
surface program, not per particle. Parameter-only changes reuse compatible retired
material bindings and upload changed uniform blocks; they do not rebuild programs,
grow geometry buffers solely because the parameters changed, or allocate new render
targets. New texture resources and changing visible working sets can still allocate.
See [render submission work](../history/render-hotpaths.md) for reuse, invalidation and measured
scope; this is not a zero-allocation renderer.

Use [complete-scene effects preview](effects-preview.md) for these effects. Detached
single-emitter previews reject a surface-bearing owner because their projection-only
viewer has no material owner/asset context; they must not silently show a different
appearance. `material preview` remains a generic sphere descriptor, not a particle
simulation.

## Verification

```sh
cargo test -p engine_features --test it --locked -j2 -- trails:: particle_trails::
cargo test -p engine_cli --test it --locked -j2 -- material::
cargo test -p engine_render --features native --lib --locked -j2
```

The [shared rendering fixture](../history/runtime-rendering-verification.md) covers quads,
standalone trails and attached trails with parameter changes, texture-driven masks,
zero-alpha recovery, soft intersections, XY/additive/weighted paths and saved shader
time. Complete initial/continued scenes compare between native and Wasm; each
backend checks its own restored pixels. Failed parameter/vertex candidates preserve
pixels, and continuation checks retain geometry-buffer capacities and render targets.

[Recorded acceptance](../evidence/effect-materials-acceptance.json) pins the checked sources,
build artifacts and local evidence; it does not certify later revisions or untested devices.
