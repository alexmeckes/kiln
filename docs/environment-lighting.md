# Image lighting, static probes and baked lightmaps

The reusable renderer supports image-derived indirect illumination. Author
`engine.environment_lighting@1` with an equirectangular PNG/JPEG content ID:

```json
{"texture":"<sha256>","intensity":1,"rotation":0,"enabled":true}
```

One enabled active environment is admitted. `intensity` is within 0..100 and
`rotation` is world-Y yaw in radians within ±1000. A disabled environment uses the
existing ambient setting. An enabled environment at intensity 0 supplies black
indirect illumination, distinct from disabling it. Direct directional/local
lights, shadows and emission remain independent.

Images must be 2:1 with height at least 2 and obey the existing texture byte,
dimension and shared 128 MiB cache limits. Images decode from sRGB into linear
lighting; alpha is ignored for environment illumination. These are bounded LDR
PNG/JPEG sources with an explicit intensity multiplier, not Radiance HDR/EXR
imports. The renderer validates dimensions even for dormant declared maps, and
requires all declared images loaded before candidate admission.

Diffuse lighting integrates a fixed 64×32 spherical quadrature with exact cell
solid angles. Nine spherical-harmonic coefficients include Lambertian convolution
and its 1/pi factor. Integration uses an appropriate linear-light mip for larger
images and a fixed angular grid for small ones, so constant tiny images remain
approximately direction-independent. Specular lighting uses sixteen deterministic
GGX half-vector importance samples around the reflection direction, filtered image
mips and a Schlick Fresnel approximation. This is a bounded presentation
approximation, with no sampling RNG or temporal state. It is not an offline GGX
cubemap convolution or a calibrated energy-conserving integrator. Low sample
counts, image resolution and equirectangular poles can limit reflection quality.

## Local reflection probes

`engine.reflection_probe@1` requires a transform:

```json
{"texture":"<sha256>","radius":10,"intensity":1,"rotation":0,"priority":0,"enabled":true}
```

Up to eight enabled active probes are admitted. Radius is within 0.001..100000
world metres; transform scale does not change it. The sphere center follows the
composed transform origin. Priority is a signed 16-bit integer. Each 3D geometry
owner selects a containing probe by descending priority, ascending squared
center distance, then ascending UUID. Selection is deterministic and independent
of input entity ordering. Outside every probe, the global environment applies.

A selected probe replaces both diffuse and specular image lighting for that
owner. Selection uses the owner's origin, including for a multi-primitive imported
asset, and does not blend across fragments or probe boundaries. These are explicit
static images, not live scene capture. There is no box parallax correction,
cubemap capture, automatic probe placement or transition blending. Moving an
object may switch its selected probe abruptly; use appropriate probe bounds.

## Baked irradiance

Attach `engine.lightmap@1` to one mesh, primitive or terrain:

```json
{"texture":"<sha256>","intensity":1,"transform":{"tex_coord":1,"offset":[0,0],"scale":[1,1],"rotation":0}}
```

The image is sRGB-encoded baked diffuse irradiance. It replaces that owner's
ambient/diffuse image illumination; direct lights and specular image reflections
remain active. Material base color, metallic factor and ambient occlusion still
modulate the diffuse term. Intensity is within 0..100. The UV transform uses the
same bounded texture-transform contract as ordinary material maps.

Imported GLB primitives must actually contain the selected UV set. Generated
boxes, spheres and terrain support UV0 only. Every selected imported primitive
must have the UV set; missing data rejects the candidate before drawing. The
lightmap samples original geometry UVs, independent of a material program's
animated UV output. Texture alpha does not affect baked irradiance. The engine
consumes authored/baked images; it does not bake light transport or generate UV
unwraps. Atlas padding and UV nonoverlap remain authoring responsibilities.

## Dependencies, admission and saves

All three components declare typed texture references. Source validation,
project queries, asset preparation and export use the existing registry resolver;
disabled probes still ship their images. No image IDs are inferred from arbitrary
strings. Publish through original revision/catalog guarded scene operations.
Missing images reject publication, and renderer admission additionally checks
loaded image shape and mesh UV availability. Asset retention includes the complete
environment/probe/lightmap set during candidate replacement.

Rendering is read-only. Components and their selections' source inputs survive
ordinary exact checkpoints; GPU bindings, SH integration and selected probe
receipts are presentation caches. `capabilities_json().environment_lighting`
reports each geometry owner's selected environment/probe UUID and lightmap ID.
These diagnostics are not gameplay signals. Uniforms and map bindings are
immutable per material draw; both WebGPU and WebGL2 share the same shader path.

## Verification

```sh
cargo test -p engine_model --test it --locked -- environment::
cargo test -p engine_cli --test it --locked -- environment::
cargo test -p engine_render --lib --locked
cargo clippy -p engine_render --target wasm32-unknown-unknown --features webgl --locked -- -D warnings
node scripts/check-environment.mjs test-results/environment-acceptance
```

The public CLI fixture proves declared/dormant export dependencies and atomic
missing-asset rejection. Its fake player files establish package contents only.
The native/Wasm helper compares component checkpoints, presentation and exact
continuation; it does not establish GPU behavior.

After matching native/Web builds, serve `scripts/serve-render-capabilities.py
--port 4197 --web web` and open `/environment-capabilities.html?backend=webgpu`,
then `?backend=webgl`. Check image on/off, rough reflections, a local warm probe,
baked UV0/UV1, missing UV1 rejection and non-equirectangular map rejection. Retain
actual backend readouts/screenshots and confirm complete simulation stays unchanged.
