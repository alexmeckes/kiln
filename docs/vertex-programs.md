# Portable vertex programs

Material-program version 1 accepts an optional `vertex` declaration. Existing
fragment-only assets retain identity geometry. The same immutable source contains
both hooks:

```json
{
  "format": "engine-material-program",
  "version": 1,
  "vertex": { "max_displacement": 0.5 },
  "parameters": { "amount": { "type": "float", "default": 0.25 } },
  "source": "fn vertex_effect(input: VertexInput) -> VertexOutput { var result = vertex_default(input); result.position.y += sin(input.position.x + input.time_seconds) * param_amount(); return result; } fn material_effect(input: MaterialInput) -> MaterialOutput { return material_default(input); }"
}
```

`VertexInput` exposes mesh-local `position`, `normal`, `uv`, and fixed-tick
`time_seconds` (the fragment clock, including its wrap). `VertexOutput` exposes
`position` and `normal`; `vertex_default` preserves both. Typed `param_NAME()`
accessors share fragment parameter slots and overrides. Vertex texture sampling
is rejected. Both hooks share the existing bounded function/expression/call
expansion budgets, recursion/loop/resource restrictions and immutable asset
publication workflow. The compiler validates both stages and translates both to
GLSL ES 3.00; successful compilation does not establish device execution.

The renderer currently admits vertex programs on static imported/procedural meshes and built-in box, sphere,
capsule, cylinder and ring primitives. Skeletal/morph animation,
terrain, sprites and tilemaps reject this combination explicitly. Normal output
changes the lighting normal; deformation does not reconstruct a differential
tangent frame for normal maps.

`max_displacement` must be finite, positive and at most 10,000 local meters.
The shader clamps the position delta to this spherical radius and replaces
nonfinite output with the original position/normal. Conservative local bounds
expand by the radius, conservatively transformed through each imported part
frame, before conversion to world space. This is an enforced bound,
not an unenforced author promise. Color, soft-depth and all directional/local
shadow passes invoke the same hook with the same parameters and simulation clock.

Deformation is presentation only. Geometric picking still intersects the original
mesh triangles or primitive geometry, and physics/collision/navigation never consume displaced
vertices. Camera framing and shadow fitting use conservative presentation bounds.
Saves retain the authored surface reference and overrides; GPU compilation and
resources remain transient device state. The material inspect/prepare/import/apply
workflow in [material programs](material-programs.md) applies unchanged.

Focused checks: `cargo test -p engine_assets --test it --locked -- material_program::` and
`cargo test -p engine_render --lib vertex_program --locked`. These exercise bounds,
required hook/declaration pairing, typed parameter access, Naga validation and
portable shader assembly. Real GPU pixel evidence remains separate.
