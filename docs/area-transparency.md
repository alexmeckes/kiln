# Area lighting and weighted transparency

Both are read-only presentation features. Native/Wasm state, physics, geometric
picking and authored material alpha remain independent of the selected GPU pass.

## Rectangular area emitters

`engine.light@1` accepts `kind: "rect"` and `area_size: [width,height]` in metres
(default `[1,1]`, each dimension 0.01–100). Position and normalized local X/Y/−Z
follow the composed transform; scale does not resize the rectangle. Rectangles
require a positive, nonsheared, noncollapsed composed basis. Emission is one-sided
along −Z, with cosine falloff. Intensity is a renderer-relative total-strength
factor, averaged across four fixed two-point Gauss samples on the rectangle. It
is not calibrated luminous flux. Finite range and near-distance floors match the
point/spot path, applied separately at each sample.

Optional `cast_shadows: true` allocates four distinct views in the existing
12-face local atlas. Three shadowed rectangles fit; a point costs six faces and
a spot costs one. Each rectangle sample has a 3.10-radian perspective frustum and
four-tap clamped PCF. Averaging the independently shadowed lighting produces a
bounded soft-shadow approximation. Four samples can show separate penumbra steps;
this is not analytic area integration, ray tracing or temporal denoising. Tiny
grazing angles outside the sample frustum remain unshadowed. Opaque/masked
geometry casts; blended geometry receives shadows only. Disabled lights consume
no slots. The shared sixteen-emitter cap remains.

## Weighted order-independent transparency

Opt in through `engine.render_pipeline@1`:

```json
{ "transparency": "weighted", "hdr": "auto" }
```

The default `sorted` mode preserves stable far-to-near primitive sorting. Weighted
mode accumulates nonadditive 3D mesh fragments, mesh particles, billboard
particles/decals, compute-driven GPU particles and billboard trails into a half-float weighted-color attachment
and an 8-bit multiplicative revealage attachment. Separate geometry passes use identical equations on WebGPU and WebGL, avoiding independent MRT blending. A fullscreen resolve composites
them over opaque depth-tested geometry before tone mapping. Additive billboard
particles/trails render afterward and are not attenuated by the weighted layer.
XY sprites, particles and trails retain their explicit painter order afterward.
Custom fragment programs, transformed texture alpha, skin/morph/detail sampling,
soft particles and material lighting use the same fragment path in both modes.

The blend is approximately independent of primitive submission order, including
intersecting triangles; half-float summation and 8-bit revealage can introduce
small order-dependent rounding. It is weighted blending, not exact sorted
transmission, refraction or depth peeling. Layers mix according to alpha and
bounded camera-depth weights; highly opaque intersections may look different
from physically ordered compositing. Picking remains geometric.

Weighted mode requires adapter support for rendering and blending RGBA16Float,
even when the final scene selects LDR. Unsupported devices reject preparation
explicitly, retaining the previous targets; there is no silent sorting fallback.
Each view admits at most 4,096 submitted transparent triangles, conservatively
including additive effects and two triangles per live GPU particle (at most 2,048
GPU particles when no other transparent geometry is submitted). The complete count is checked before encoding the
view. Fragment radiance clamps to 64 and weights to 1/8, bounding accumulated
half-float values even at maximum overlap. This is a safety bound, not a frame-time
promise. Each view adds 12 bytes per pixel; targets participate in the existing
256 MiB active / 512 MiB staged-plus-retained admission budgets. Named views use
the same mode and their own targets.

`capabilities_json()` reports selected transparency, support, triangle/radiance
bounds, target bytes, local shadow face counts and rectangle sample cost. These
are observations, never simulation or checkpoint fields.

## Verification

Run model contract tests, renderer tests (including every shader's WGSL and GLSL
ES translation) and Wasm renderer Clippy. Rebuild matching native CLI and Web.
Serve `scripts/serve-render-capabilities.py --port 4197 --web web`, then open
`/render-expansion.html?backend=webgpu` and `?backend=webgl` and run the fixture.
It exercises emitter width/front/back/shadow counterfactuals, reversed transparent
identity order, custom shaders, billboard blending, budget rejection and exact
unchanged full states/checkpoints. It creates isolated diagnostic scenes, no game
or authored project. Save the readout and screenshots for the recorded build.
