# Camera outputs as material textures

`engine.view_texture@1` binds a named secondary view from the active authored
`engine.render_pipeline@1` to the base-color texture of a static or skinned mesh,
procedural mesh or built-in primitive:

```json
{"engine.view_texture@1":{"view":"portrait"}}
```

Define `portrait` in the pipeline's `views` array. The source camera renders first,
then its tone-mapped output (including FXAA when enabled) is sampled by the main
view's material. Set the source view's `opacity` to zero to suppress its ordinary
screen overlay while retaining the texture. UV0 and the existing base-color UV
transform select its coordinates. The texture is sRGB-decoded before lighting;
material color multiplies it. Set an imported mesh's authored material explicitly
when overriding its original texture/tint is desired.

All entities with view-texture bindings are excluded from every secondary view,
including shadow submission there. This deliberate one-way graph prevents
self-sampling, recursive cameras and previous-frame feedback. They remain visible
in the primary view, and retain ordinary geometric picking and physics.

The component cannot coexist with an authored base-color image, sprite, tilemap,
sprite skin or terrain. Missing source names reject scene validation and renderer
candidate admission. It does not introduce image asset dependencies: the active
pipeline owns its output textures. Existing four-view, pixel, active-byte and
candidate-byte budgets apply. Per-draw bindings are released after submission so
failed or replaced configurations cannot keep unaccounted target views alive.

Saves retain the named binding and camera configuration, never GPU handles or
pixels. A restored renderer redraws source views before consumers. Device loss and
resize recreate the same dependency order. DOM UI images and arbitrary shader
texture slots are outside this first contract; use mesh geometry for in-world
screens.

Validation: core `render_extensions` tests and model `view_texture` tests. The
`runtime_rendering` native example and `runtime-rendering.html` browser fixture
change a source outside the primary camera and assert changed screen pixels,
then check identical pixels after save restoration. This distinguishes texture
sampling from the secondary view's ordinary overlay (disabled in the fixture).
