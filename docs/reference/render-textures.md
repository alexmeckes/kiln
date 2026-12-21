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
resize recreate the same dependency order. Arbitrary shader texture slots are outside this contract. UI camera images use
the explicit viewport binding below.

Validation: core `render_extensions` tests and model `view_texture` tests. The
`runtime_rendering` native example and `runtime-rendering.html` browser fixture
change a source outside the primary camera and assert changed screen pixels,
then check identical pixels after save restoration. This distinguishes texture
sampling from the secondary view's ordinary overlay (disabled in the fixture).

## Interactive UI viewports

Add `engine.ui_viewport@1` beside a UI element and name an authored secondary view:

```json
{
  "engine.ui@1":{"kind":"panel","rect":[20,20,128,128]},
  "engine.ui_viewport@1":{"view":"portrait"},
  "engine.ui_mask@1":{"kind":"ellipse"}
}
```

The live, tone-mapped view fills the UI rectangle. Set its ordinary pipeline
`opacity` to zero if it should appear only in UI. At most four UI viewports are
allowed per scene, including hidden bindings; each source must exist in the one
authored render pipeline. Multiple UI surfaces can share a source. Existing view
pixel/target budgets still apply. The compositor adds four fixed uniform slots
(about 18 KiB), with no CPU readback, extra camera render or duplicate target.

View images are opaque and follow `(z_index, UUID)` UI paint order. Lower panels
are removed only inside the visible view shape; higher controls paint normally.
The source image is stretched, not aspect-fitted. Use separate child elements for
styles, image faces, form widgets and progress; these cannot share the viewport
entity. Its image remains on the resolved layout rectangle. UI masks and clips
apply to the image and its pointer mapping. A panel without an action remains a
passive image; add an ordinary UI action/control or explicit host handling for
interaction policy.

`UiLayoutReport::view_surfaces(scale)` gives bounded surface-pixel rectangles and
masks. Hosts submit them with `SceneRenderer::set_ui_views`. The web adapter takes
the host's existing layout report, scale and safe-area offset; the native host
uses the same report and integer-grid mapping. Each render samples the existing
GPU output directly. Resize and device recovery rebuild targets; saves contain
only the binding and authored camera, never texture handles or pixels.

Picking is explicit:

- `SceneRenderer::pick_view(entities, name, nx, ny)` and browser
  `ArenaRenderer.pick_view(simulation, name, nx, ny)` use top-left normalized view
  coordinates. The named camera's aspect, LOD selection and producer exclusions
  apply. Unknown/unadmitted views reject; outside coordinates return no hit.
- `UiViewSurface::point(surface_point)` maps a visible point to those coordinates,
  returning `None` at clipped/masked corners.
- `pick_ui_view(entities, owner, point)` (browser: simulation, owner, x, y) combines
  the submitted UI surface and named-view pick, returning `{view,point,entity}`
  or `null` outside the shape. This is a read-only observation: it does not send
  actions or change game state. Ordinary `pick` still addresses the primary view.

A replaced browser runtime discards previous UI surface ownership before drawing.
Use fresh reports after restoration, layout changes or switching scenes. Drawing
or picking cannot advance animation, physics or save state.

The extended `runtime_rendering` fixture and `check-runtime-rendering.mjs` cover
colored camera sources, masked UI, explicit picking, resized surfaces and restore.
The controller conformance helper also compares complete UI fixture state, reports
and checkpoints between native and Wasm. Native UI tests cover masked pixels and
control hits; the browser helper exercises real pointer events and DOM screenshots.
