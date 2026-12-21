# Materials and local lighting

The 3D renderer uses metallic-roughness GGX shading with an existing directional
light and ambient term, plus up to sixteen authored point, spot or rectangular lights. The same
material, skinning, alpha and light paths run on WebGPU and WebGL2. Renderer work
is presentation only: drawing, framing and geometric picking do not change the
complete simulation state or checkpoints.

## Authoring contracts

`engine.material@1` keeps its required `color`, `roughness` and `metallic` fields.
Its optional channels are (see [unlit and tone mapping](unlit-materials.md) for color-space semantics):

| Field                        | Default   | Meaning                                                                             |
| ---------------------------- | --------- | ----------------------------------------------------------------------------------- |
| `shading` | `pbr` | `pbr` or `unlit`; the latter bypasses 3D lighting, retaining alpha/depth, fog and post |
| `color_texture`              | null      | PNG/JPEG content ID; RGB decoded from sRGB, alpha linear                            |
| `normal_texture`             | null      | Linear tangent-space normal map, positive green along the tangent frame's bitangent |
| `normal_scale`               | 1         | Scales the sampled normal's X/Y before normalization; 0–16                          |
| `metallic_roughness_texture` | null      | Linear data: green multiplies roughness, blue multiplies metallic                   |
| `emissive`                   | `[0,0,0]` | Linear emission factor, each channel 0–100                                          |
| `emissive_texture`           | null      | RGB decoded from sRGB and multiplied by `emissive`                                  |
| `opacity`                    | 1         | Linear alpha factor, 0–1                                                            |
| `alpha_mode`                 | `opaque`  | `opaque`, `mask` or `blend`                                                         |
| `alpha_cutoff`               | 0.5       | Mask discards when texture alpha × opacity is below this value                      |
| `double_sided`               | false     | Draw both sides, flipping the shading normal on the back face                       |

An authored material replaces the complete imported primitive material. Each texture selects UV0 or UV1 and an optional independent transform;
generated primitives provide UV0 only. Mapped imported primitives must
supply the selected coordinate set. Discover field diagnostics and bounds with `engine schema`, import
image bytes through the project asset operation, then use guarded scene edits.

`engine.light@1` requires `engine.transform3d@1`:

```json
{
  "kind": "spot",
  "color": [0.2, 0.5, 1.0],
  "intensity": 40,
  "range": 12,
  "inner_cone": 0.2,
  "outer_cone": 0.6,
  "enabled": true
}
```

`kind` is `point`, `spot` or `rect`. Rectangles use explicit metre dimensions, four samples and optional four-view shadows; see [area lighting](area-transparency.md). Position follows the composed world transform; a
spot points along its normalized world local **−Z** axis. Scale does not multiply
range. Cone angles are radians, with `0 <= inner_cone <= outer_cone <= pi/2`.
Equal angles produce a hard cone edge. Intensity is a nonnegative renderer-relative
factor, not a calibrated lumen claim. Attenuation uses inverse squared distance,
a 0.1 metre near-distance floor, and a smooth finite-range window. Spots add a
squared cone ramp. Set optional `cast_shadows: true` for point/spot shadows. The shared local atlas
admits twelve faces (six per point light, one per spot); the directional light
retains its separate four-tap shadow map. See [renderer capabilities](../architecture/render-capabilities.md)
for projection limits, material UV transforms/occlusion and distance LOD.

## Imported GLB materials

The shared parser preserves base color factors and alpha, metallic/roughness,
normal scale, emissive factors, double-sidedness and all five texture roles (including linear red-channel ambient occlusion).
Embedded PNG/JPEG textures keep their individual clamp/repeat/mirror and
nearest/linear/mipmap sampler policies, including when two samplers share one
image. Imported emissive factors follow glTF's 0–1 bounds; authored factors may
be brighter.

`TANGENT` may be FLOAT VEC4 with a unit XYZ direction and W of ±1. The GPU
transforms its tangent with the skin/model linear transform and its normal with
the inverse transpose, then orthogonalizes the frame. Without tangents, the GPU
constructs a frame from world-position and UV derivatives. Degenerate UV
parameterizations fall back to the geometric normal. Four-weight skinning, joint
palette order, exact deformed CPU bounds and triangle picking are unchanged.

UV0 and UV1, occlusion maps, `KHR_texture_transform`, and bounded morph targets
are supported. Other unsupported material extensions and external image URIs
remain explicit import errors. The legacy
static reflected/sheared-node compatibility path retains its previous narrower
material support; it cannot silently bypass shared-parser material failures.

## Alpha, depth and picking

Opaque materials ignore texture/factor alpha. Masks write depth for retained
pixels and apply the same transformed-UV cutoff in directional and local shadow rendering. Blend surfaces
use straight alpha, test opaque/masked depth, and do not write depth or cast
shadows. Transparent primitive instances are sorted far to near by their bounds
center's camera depth, with stable ties. They are drawn after opaque/masked 3D and
before 2D overlays.

The default sorting can show ordering artifacts for intersecting, concave or mutually overlapping triangles. Opt-in [weighted transparency](area-transparency.md) blends 3D mesh/effect fragments independently of primitive sorting, subject to documented approximation and device/budget bounds.
Fog remains a surface operation. Lighting, emission and transparency now accumulate
in the selected linear scene target before final exposure and the selected tone mapping
(ACES by default; `post.tone_mapping: "none"` bypasses ACES only).
See [renderer extensibility](../architecture/renderer-extensibility.md) for HDR capability fallback,
bloom, color adjustment, FXAA and authored fragment programs. Picking remains
geometric, including through visually transparent or masked pixels. It does not
sample texture alpha.

## Budgets and resource ownership

The authored scene and renderer both enforce at most sixteen enabled, active local lights.
A frame admits at most 2,048 material bindings. Bindings have immutable uniforms
and retain the independent texture samplers; the cache drops bindings no longer
used by the frame and clears them before asset replacement/removal/retention.

Each decoded image currently uploads two representations: sRGB color mips and
linear data mips. Sharing a source across roles is therefore correct rather than
reinterpreting an sRGB image as data. Both allocations count toward the existing
128 MiB texture cache admission budget, including staged replacements. Reported
texture bytes are tracked allocations, not a device-driver residency measurement.
Source/image/dimension, mesh, skin and instance budgets remain in force.

## Verification and demonstration

`examples/engine-lab/scenes/materials.scene.json` presents base color, normal,
metallic/roughness and emissive surfaces, cutout shadows, overlapping transparent
panels, warm/cool local lights and a weighted GLB using embedded maps and tangents.
`material_lab_fixture.py` generates deterministic diagnostic image/GLB bytes and a
draft only; the lab authoring tool imports and publishes through public operations.

```sh
cargo test -p engine_render --locked
cargo clippy -p engine_web --target wasm32-unknown-unknown --features webgl --locked -- -D warnings
node scripts/check-material-browser.mjs --output test-results/materials-browser --backend all
```

Use freshly matching native/Wasm factories. Native tests validate map adaptation,
linear versus color mip generation, light extraction and budgets, stable sorting,
and WGSL-to-WebGL translation. The real-browser check records both actual backends,
pixel counterfactuals, unchanged complete states, screenshots and raw browser errors.
Its isolated scenes use public Wasm constructors and renderer methods; it does not
add a production mutation bridge or claim artistic quality or performance.

The retained [acceptance record](../evidence/materials-lighting-acceptance.json) includes both
actual backends, 44 material/gallery captures plus two bootstrap captures, exact
unchanged state pairs, the corrected derivative-frame defect, and all prior runs.

## Scene environment and visual primitives

Set `engine.render_pipeline@1.environment` on the scene's single active pipeline
owner to author the directional sun, ambient term, fog, background and shadows:

```json
{"environment":{"light_direction":[-0.5,0.8,0.35],"light_color":[4.8,4.5,4.1],"ambient":[0.25,0.3,0.38],"fog_color":[0.08,0.12,0.18],"fog_density":0.003,"clear_color":[0.04,0.055,0.08],"exposure":1,"shadows":true}}
```

Fields default independently to those shown. Direction points toward the sun and
is normalized by the renderer; its finite components lie in -1..1 and its length
must be at least 0.001. Light and ambient RGB are linear 0..100. Fog RGB is linear
0..1; clear RGB is sRGB 0..1. Fog density is 0..1, exposure is 0.01..20 and multiplies
`post.exposure`. `shadows` controls directional and local shadow sampling. An optional
`shadow` block `{"bounds":{"center":[0,0,0],"radius":9},"map_size":1024,"snap":true}`
fixes the directional light box (centre within ±10,000 m, radius 0.1..1000 m, `map_size`
512, 1024 or 2048, `snap` default true) instead of refitting it to the scene each frame; see
[pixel presentation stability](../architecture/pixel-presentation.md#stability). Shadow maps are created by the
first frame that needs them (`capabilities_json().shadows`). These
settings affect every authored view. Omitting `environment` preserves the host's
editor settings; removing an authored owner cannot leak its settings into another
scene. Settings are presentation data and do not alter simulation lighting queries.

`engine.shape@1.kind` additionally accepts `capsule`, `cylinder` and `ring`.
All are centered at their entity origin and use local Y as their axis. Cylinder
radius is 0.5 and height is 1. Capsule radius is 0.25 with a 0.5 straight section
(total height 1). Ring is a torus with major radius 0.35 and tube radius 0.15
(outer diameter 1, inner diameter 0.4, height 0.3). Entity transforms set size and
orientation. Fixed bounded tessellation supplies normals and UV0; these shapes
support the same material, shadow, decal and lightmap paths as boxes/spheres.
Picking intersects their actual triangles, including the ring's empty center.
Visual shapes do not create colliders; author physics components separately.
