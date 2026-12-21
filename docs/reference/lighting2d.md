# 2D lighting, normal maps and polygon shadows

Sprites and tilemaps can opt into dedicated XY point lighting. Physics bodies,
3D lights, UI and particles remain independent. The renderer receives sampled
presentation and cannot advance a game or change a checkpoint. Lighting follows
both the main camera and additional render views on WebGPU and WebGL2.

## Authoring

Attach `engine.light2d_receiver@1` to an entity containing `engine.sprite@1` or
`engine.tilemap@1`. Its `mask` is a 16-bit unsigned integer, default `1`. Geometry
without this component preserves the existing unlit appearance. A receiver with
mask `0` receives ambient only.

`engine.light2d@1` requires `engine.transform3d@1`:

```json
{
  "color": [1, 0.8, 0.6],
  "intensity": 2,
  "radius": 10,
  "receiver_mask": 1,
  "shadow_mask": 1,
  "min_layer": -32768,
  "max_layer": 32767,
  "enabled": true,
  "direction": [1, 0],
  "cone_angle_deg": 60,
  "inner_cone_angle_deg": 35,
  "falloff": 1.0
}
```

The composed world origin is the light center. `radius` is a world-space distance;
parent scale does not multiply it. Each receiver is selected when its mask shares
at least one bit with `receiver_mask` and its sprite/tilemap painter layer falls
inside the inclusive layer interval. Light defaults are white, intensity `1`,
radius `5`, both masks `1`, all layers, enabled. Intensity is within `[0,100]`,
radius within `[0.001,10000]`; color uses linear `[0,1]` RGB. Light strength is an
engine-relative value, not a photometric unit.

Optional spot-cone and falloff fields default to full 360° quadratic point lighting
(and are omitted on serialization at defaults for legacy JSON parity):

- `direction: Option<[f32; 2]>` (finite nonzero local XY vector in `[-1, 1]`,
  transformed through the entity's planar XY matrix; `null`/omitted = 360° point light).
- `cone_angle_deg: f32` (default `360.0`, validated `[1.0, 360.0]`) and
  `inner_cone_angle_deg: f32` (default `360.0`, validated `[0.0, cone_angle_deg]`):
  smooth penumbra attenuation across `[cos(outer/2), cos(inner/2)]` with early-out
  before shadow raycasts when outside the outer cone.
- `falloff: f32` (default `1.0`, validated `[0.25, 8.0]`): radial attenuation
  exponent `pow(max(1 - (distance/radius)², 0), 2 * falloff)` (using the exact
  quadratic fast path when `falloff == 1.0`).

One active `engine.light2d_environment@1` can specify:

```json
{ "ambient": [0.03, 0.04, 0.05] }
```

The default, including when this component is absent, is `[0.1,0.1,0.1]` linear
RGB. Ambient is within `[0,1]` and affects only opted-in receivers.

An independent polygon entity casts shadows with `engine.light2d_occluder@1`:

```json
{
  "vertices": [[-0.2, -1], [0.2, -1], [0.2, 1], [-0.2, 1]],
  "mask": 1,
  "enabled": true
}
```

Its transform is required. Vertices form a simple closed local XY polygon;
3–16 vertices, either winding and concave outlines are supported. Repeated,
degenerate, crossing or touching nonadjacent edges are rejected. Coordinates are
bounded to ±10,000 locally and ±1,000,000 after composition. An occluder affects
a light when its `mask` intersects that light's `shadow_mask`. Set shadow mask
`0` to disable that light's shadows. Occluders are independent of physics,
receiver ownership, painter layers and world Z; they need no visible geometry.

All light, receiver and occluder transforms must compose into a finite,
nonsingular XY affine matrix without tilting into Z. Z translation, Z rotation,
XY nonuniform scale, reflection and shear are supported. Admission validates
composed matrices and polygon vertices, including their parents. The final f32
world polygon must remain simple and retain nonzero area after rounding. Arbitrary 3D
rotations require the existing 3D renderer instead. `engine.presentation@1.active`
controls each entity's participation; active light/occluder declarations also
honor their own `enabled` field.

Discover these contracts through `engine discover` or `engine schema`, author
with guarded scene operations, and include them in prefabs normally. Components
are typed core state and participate in snapshots, checkpoint validation and
restore. Receiver normal textures are typed asset dependencies; these components contain no gameplay policy. Custom Rust code
can modify the public `engine_core::Light2d`, `Light2dEnvironment`,
`Light2dReceiver` and `Light2dOccluder` wrappers.

## Rendering and limits

Linear receiver RGB is multiplied by ambient plus selected unoccluded lights.
A point light contributes `color × intensity × (1 - (distance/radius)²)²` inside
its radius and zero outside. Each fragment tests the open light-to-fragment
segment against polygon edges. A small endpoint bias avoids boundary self-shadow.
Parallel edges do not intersect this segment test; finite precision and the
endpoint bias define behavior directly on shadow boundaries.

Portable material programs run before lighting: their atlas-modulated base color
is lit, while their emission is added independently. Alpha, UV evaluation,
painter order, shared batching and geometric picking are unchanged. Lighting
accumulates before existing HDR/bloom/tone-mapping. Optional normal textures and bounded soft shadows are described below. Cookie textures and physically integrated area lighting are outside this contract.

A frame permits **32 active point/spot lights, 32 active occluders, 128 total active
polygon edges and one active environment**. Disabled/inactive declarations do
not consume slots. Source validation and raw renderer admission reject overflow;
lights and edges are never silently dropped. A 6,688-byte uniform carries the
complete frame, staying well within the 16 KiB WebGL2 uniform-block minimum. No shadow texture or
extra render pass is allocated. The shader's worst-case work scales with covered
pixels × selected lights × eligible polygon edges; these bounds are resource
limits, not a frame-rate guarantee.

`ArenaRenderer.capabilities_json().lighting2d` reports active and maximum counts,
the shadow method and uniform bytes. Candidate lighting validates before
render-target preparation. Failure preserves the previous prepared targets.
Device counters and GPU uniforms are presentation state, excluded from saves.

## Verification

```sh
cargo test -p engine_model lighting2d --lib --locked
cargo test -p engine_render --lib --locked
node crates/engine_core/examples/verify_lighting2d.mjs
cargo clippy -p engine_web --target wasm32-unknown-unknown --features webgl --locked -- -D warnings
```

The exact native/Wasm helper compares complete sampled presentation, composed
world polygon vertices, checkpoints and uninterrupted/restored continuation. It
writes reports to `target/lighting2d-*`; it does not establish GPU behavior.

After rebuilding native and Wasm together, serve the existing isolated fixture
server on a task-owned port and open `/lighting2d-capabilities.html?backend=webgpu`
and `?backend=webgl`. The fixture checks illuminated and shadowed sprite/tile
pixels, disabled/moved occluders, masks, layer filtering, composed parents,
legacy unlit sprites and material-program emission. It compares complete runtime
state before and after rendering/picking, imports original procedural texture
bytes directly into the isolated renderer, and never creates an audio device or
writes a project. Retain actual backend/readout/screenshots under `test-results/`;
shader translation and native tests alone do not prove either browser backend.

## Soft shadows and surface normals

`engine.light2d@1.soft_radius` defaults to zero (the original hard visibility).
A positive world-space value up to `radius` averages eight fixed visibility rays
from cardinal and diagonal points on a source disc. Center distance still controls
falloff. This is a deterministic eight-level penumbra approximation, not stochastic
sampling or physically integrated area lighting. Worst-case shadow work increases
by eight; masks, the 128-edge ceiling and admission failure remain unchanged.

`engine.light2d_receiver@1.normal_texture` optionally names an immutable texture hash.
It is a declared dependency, including on hidden receivers, and participates in
asset admission, reimport and export. Sprite and tile atlas frames, flips and
weighted sprite triangles use the same UVs for base color and normals; use matching
atlas layouts. Normal bytes are linear data, never sRGB. RGB maps from [0,1] to
[-1,1]; +X follows increasing U, +Y opposes increasing V, and +Z faces the viewer.
Fragment derivatives rotate the tangent frame with geometry and UV flips. Degenerate
UVs use +Z. Texture samples stay within the selected frame at mip zero. A normal
texture does not change geometry, alpha picking or physics.

Mapped receivers multiply direct light by clamped Lambert response using the
light's positive `height` (default 1, range 0.001..10000) above the XY plane. Legacy
receivers without a normal texture retain their previous flat response. Ambient
is independent of the normal. Portable material programs receive the mapped normal
and may replace it; their UV changes affect base color, not the normal-atlas lookup.
Emission remains unlit. Adjacent batches also require equal normal texture identity.

### Normal relief, specular glint, selective emissive masks & HDR bloom

`engine.light2d_receiver@1` also supports optional `#[serde(default)]` material
response fields (omitted on serialization at defaults; `sprites::Instance` remains
at its exact 160-byte browser culling stride):

- `normal_strength: f32` (default `1.0`, range `[0.0, 4.0]`): scales tangent-space
  XY normal relief before re-normalization.
- `specular_intensity: f32` (default `0.0`, range `[0.0, 4.0]`) and
  `shininess: f32` (default `32.0`, range `[1.0, 256.0]`): adds Blinn-Phong 2D
  specular highlights from active point and spot lights.
- `emissive_color: [f32; 3]` (default `[0, 0, 0]`, linear `[0, 1]`),
  `emissive_intensity: f32` (default `0.0`, range `[0.0, 20.0]`), and optional
  `emissive_texture: Option<String>` (lowercase SHA-256 asset ID tracked as a
  declared asset dependency, falling back to 1×1 white when omitted): adds
  selective unlit HDR emission (`emissive_color * emissive_intensity * mask.rgb`).
  HDR values above `1.0` from either `Light2dReceiver` or custom
  `ProgramDomain::Sprite` `SpriteOutput.emission` flow directly into the post
  HDR bloom pass when bloom is enabled.

## Physics-derived outlines

With `Physics2dTypesPlugin` or `Physics2dPlugin`, attach
`engine.collider_occluder2d@1` (`mask`:1, `enabled`:true) to a 2D rigid body/collider.
It projects the collider into `RenderEntity.light2d_occluder` without inserting an
explicit occluder component into source or save state. Physics movement and live
collider edits therefore change shadows; rendering never steps physics. Editor
previews, checkpoint restore and normal runtime sampling use the same projection.

Boxes and convex polygons up to 16 vertices have exact silhouettes. Circles and
vertical capsules use inscribed 16-vertex outlines. Compounds, larger polygons and
tile collision require explicit separately authored polygons; unsupported geometry
is rejected, never silently replaced by a hull. Sensors may cast when explicitly
opted in. A collider-derived and explicit polygon cannot own the same entity.
All generated and authored polygons share the 32-occluder/128-edge budget, including
scene validation and runtime candidate admission. Bounds and planar composition
checks apply after generation. The declaration and collider are save state;
there is no separately restored shadow cache.

Expansion acceptance uses `cargo test -p engine_physics2d --test it --locked -- lighting::`,
`node scripts/check-lighting-expansion.mjs test-results/NEW-PROOF`, and, after
matching CLI/release Wasm builds, `node scripts/check-lighting-expansion-browser.mjs
--output test-results/NEW-BROWSER-PROOF`. These SDK fixtures create no new game.
They cover exact native/Wasm moving outlines and saved continuation, actual soft
penumbra pixels, normal-map UV flips, moving physical shadows, geometric picking
and render immutability on WebGPU and WebGL2.
