# Runtime diagnostic geometry

`engine.debug_draw@1` is explicit, persistent presentation data. Game systems can
write `engine_core::DebugDraw` through the ordinary typed world API; `add_line`,
`add_circle`, `replace` and `clear` validate local bounds. Geometry remains until
an explicit clear/replacement or destruction of its owner. Advancing, pausing,
rendering and restoring never expire it. Checkpoints retain the complete component;
this is independent of the lossy diagnostic event ring.

```json
{
  "lines": [{"start": [0, 0, 0], "end": [2, 1, 0], "color": [1, 0, 0]}],
  "circles": [{"center": [0, 1, 0], "normal": [0, 0, 1], "radius": 1, "color": [0, 1, 0]}],
  "local": false,
  "depth_test": true
}
```

The owner requires a transform. `local: false` uses world coordinates;
`local: true` follows the complete sampled owner matrix, so a scaled circle can
become an ellipse. Line/circle data itself is discrete; only the owner transform
interpolates. Circles use 32 segments and a normalized nonzero plane normal.
Positions are finite within ±100,000; normal components lie in −1..1 with length
at least 0.001; radius is 0.001..1,000. Opaque linear RGB lies in 0..1. Lines are
one framebuffer pixel wide. `depth_test: true` is the default and hides geometry
behind opaque depth; `false` draws over the scene. Both paths run after tone
mapping. Debug geometry is separate from editor selection/grid controls and has
no physics, lighting, picking or gameplay-query authority.

Each owner admits 64 lines and 16 circles. The **complete scene**, including
inactive owners, admits 4,096 generated segments. Scene validation and raw renderer
candidate admission reject overflow without truncating diagnostics. Typed local
edits cannot anticipate the aggregate contribution of other owners; keep the
complete candidate inside this budget. Invalid trusted gameplay writes retain the
engine's ordinary quarantine behavior.

```rust
let draw = world.get_mut::<engine_core::DebugDraw>(owner).unwrap();
draw.clear();
draw.add_line(engine_core::DebugLine {
    start: [0.0, 0.0, 0.0],
    end: [2.0, 1.0, 0.0],
    color: [1.0, 0.0, 0.0],
})?;
```

Checks: model `debug_draw`, core `render_extensions`, renderer geometry tests and
`render-extensibility.html` on WebGPU/WebGL. The GPU fixture distinguishes an
occluded line/circle inside a solid, visible overlay geometry and explicitly
cleared data, while preserving exact simulation state/checkpoints.
