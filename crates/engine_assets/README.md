# Shared asset decoding and validation

`CharacterAsset::parse(&bytes)` reads a self-contained glTF 2.0 GLB and returns
serializable import data or structured `{code, path, message}` diagnostics. It is
independent of the ECS, scene authoring and renderer. Native preparation and Wasm
rendering call this same parser. `asset.inspect()` returns counts, clip names and
lengths, warnings, and deformed rest-pose bounds for choosing scale and placement.

This crate also owns explicit local-rest retargeting, texture inspection and
portable material-program validation. It does not publish scenes, choose gameplay
policy or allocate GPU resources.

## Find the implementation

| Responsibility | Source | Contract |
| --- | --- | --- |
| GLB admission and source identities | [parse.rs](src/parse.rs), [lib.rs](src/lib.rs) | [Characters](../../docs/guides/characters.md) |
| Geometry, maps and embedded image decoding | [geometry.rs](src/geometry.rs), [textures.rs](src/textures.rs) | [Materials and lighting](../../docs/reference/materials-lighting.md) |
| Fixed-tick transform and morph resampling | [animation.rs](src/animation.rs), [morph_animation.rs](src/morph_animation.rs), [morph.rs](src/morph.rs) | [Animation modifiers](../../docs/reference/animation-modifiers.md) |
| Explicit node-map retargeting | [retarget.rs](src/retarget.rs) | [Retargeting](../../docs/reference/retargeting.md) |
| Bounded material programs and texture dependencies | [material_program.rs](src/material_program.rs) | [Material programs](../../docs/reference/material-programs.md) |

## Coordinate and identity contract

- glTF node, mesh, primitive, skin, texture and image indices remain source indices.
  Names are display labels; absent names receive deterministic index-based names.
- Vertex geometry stays in mesh-local coordinates. No root transform, unit scale,
  axis, origin or inverse-bind correction is guessed or applied.
- Nodes expose local TRS, parent/children and exact composed world matrices. A local
  matrix must decompose without shear or reflection into positive-scale TRS.
  Parent-induced world shear is preserved in the composed matrix.
- A skin's joint list and inverse-bind matrices have matching order. Vertex joints
  index this list, not the global node table. All four indices must be in range,
  including zero-weight influences. Positive weights are normalized; a zero sum,
  negative weight or nonfinite value is an error.
- Mesh-local skin matrices are `inverse(mesh_world) * joint_world * inverse_bind`.
  Matrices use column-major storage. Missing inverse binds become identity.
  Inverse binds must be finite, nonsingular affine matrices.
- `rest_bounds` includes actual skin deformation in the default glTF pose:
  skin vertices use weighted `joint_world * inverse_bind * position`; unskinned
  geometry uses its node world transform. It describes glTF scene coordinates,
  before a game-specific placement transform, and is not an animation-wide bound.
- The default scene (or first scene) is active. Referenced joints and animated
  targets must belong to it. Other nodes retain their indices and hierarchy.

## Animation contract

LINEAR translations/scales, shortest-arc quaternion slerp, STEP channels and glTF
CUBICSPLINE Hermite channels are baked at 60 Hz by the same Rust code on both
platforms. Cubic quaternion components and tangents retain their authored signs;
results are normalized after evaluation. A curve passing through a zero quaternion
is rejected. Morph position, normal and tangent deltas are supported; scalar weight
channels use the same LINEAR/STEP/CUBICSPLINE resampling clock. Their explicit
runtime playback lives in `engine_features`.

Transform tracks contain one four-float sample per integer tick, including tick
zero and the endpoint. XYZ channels reserve W=0. Morph tracks contain one weight
per target at each tick. Duration is `ceil(source_seconds * 60)` using
the exact decoded f32 source time promoted to f64; the final sample holds the source
endpoint. Channels clamp before their first key and after their last key. A zero-
duration clip occupies one tick. Source timestamps must increase strictly.

Consumers may reduce exactly constant tracks or exact redundant samples; they must
preserve every integer-tick result, including STEP discontinuities. Imported clips
contain no inferred looping, events, root-motion extraction, retargeting or IK.

## Limits and unsupported data

| Data | Limit |
| --- | --- |
| GLB / JSON chunk | 64 MiB / 8 MiB |
| Nodes / hierarchy depth | 2,048 / 64 |
| Skins / joints per skin | 32 / 64 |
| Active primitive instances | 2,048 |
| Active vertices / triangle indices | 500,000 / 1,500,000 |
| Morph targets per primitive / total target vertices | 32 / 2,000,000 |
| Clips / clip duration | 32 / 600 seconds |
| Source animation keys/weights / baked transform/weight samples | 250,000 / 1,000,000 |
| Sampled textures / decoded images | 128 / 64 |
| Encoded image / base RGBA image | 16 MiB / 16 MiB |
| Image dimension | 4,096 |
| Total reserved decoded mip pyramids | 128 MiB |

The parser accepts 8-bit PNG/JPEG base-color, normal, metallic/roughness, emissive
and occlusion maps, their factors, opaque/mask/blend alpha and double-sided flags.
UV0/UV1 selection and per-map `KHR_texture_transform` are retained. Raw decoded
RGBA is shared per image; consumers apply sRGB to color/emissive and linear
interpretation to normal/MR/occlusion data, including role-specific mipmaps. Each texture
retains its own sampler. FLOAT VEC4 tangents preserve unit XYZ and handedness W;
an absent tangent has zero XYZ so renderers can derive a frame from UV0.
Missing normals are generated with a structured warning. Extensions other than
`KHR_texture_transform`, sparse accessors, cameras, vertex colors, UV sets beyond
UV1 and additional skin influence sets produce errors rather than silent loss. See the shared
[material and lighting contract](../../docs/reference/materials-lighting.md).

These are parser bounds. An authoring/runtime consumer may have smaller scene,
component, rig or GPU limits and must report those before committing an import.

## Verification

Run these commands from the repository root. Focused integration targets include
`characters`, `materials`, `morph`, `retarget`, `validation` and `material_program`
under [tests/](tests).

```sh
cargo test -p engine_assets --locked
cargo clippy -p engine_assets --all-targets --locked -- -D warnings
node scripts/check-character-assets.mjs
```

The conformance runner builds the same example natively and for Wasm, checks exact
node/skin/baked-clip JSON and a SHA-256 digest of the complete parsed asset including
all decoded pixels and vertex data. Fixtures include licensed Khronos Fox and
CesiumMan plus a synthetic CUBICSPLINE channel. Full evidence is written to
`target/character-parser-conformance.json`; standard output is a compact summary.
