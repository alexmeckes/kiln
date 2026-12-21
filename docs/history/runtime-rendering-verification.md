# Runtime and rendering primitive verification

The effect-material cases add CPU quads, standalone and attached trails with typed tint/mask overrides, zero-alpha recovery, soft-depth ordering, XY/additive/weighted variants, animated parameters and fixed-tick shader time. Both browser backends compare complete native/Wasm initial and continued states, reject incompatible candidates without replacing pixels, and check retained buffer/target capacity.

These fixtures exercise small contracts, not a new game. Use the existing SDK
`target`; never copy compiler caches into evidence.

CPU and exact native/Wasm continuation:

```sh
cargo test -p engine_core --test procedural_geometry --test render_extensions --locked
cargo test -p engine_features --test it --locked -- runtime_tweens:: gpu_particles:: gpu_controls::
cargo test -p engine_assets --test it --locked -- material_program::
node crates/engine_core/examples/verify_procedural_geometry.mjs
node crates/engine_features/examples/verify_runtime_tweens.mjs
node crates/engine_features/examples/verify_gpu_particles.mjs
node crates/engine_features/examples/verify_controller_conformance.mjs
```

Actual GPU output and browser capability rejection:

```sh
cargo run -p engine_render --features native --example runtime_rendering --locked -- NEW_NATIVE_DIRECTORY
cargo build -p engine_cli --locked
./scripts/build-web.sh
python3 scripts/serve-render-capabilities.py --port 4197 --runtime-rendering-dir NEW_NATIVE_DIRECTORY
node scripts/check-runtime-rendering.mjs http://127.0.0.1:4197/runtime-rendering.html NEW_BROWSER_DIRECTORY
```

The native example uses a real offscreen graphics device without opening a window.
Its output includes exact material-program bytes, shared scenes, captures and a
report. The browser consumes those same source inputs with the current Wasm build.
The server and each test must use task-owned ports/fresh output directories.

The fixture checks changed procedural materials, vertex displacement over time,
a named camera texture whose source is outside the primary view, and saved-phase
GPU particles. Textured GPU cases independently check atlas frames, size/color/rotation
curves, exact restored pixels and cumulative buffer allocation stability during
phase/style changes. Texture discovery, retention and missing-image admission are
also checked. Finite cases check fixed world births versus moving local particles,
drain/stop/destruction/restart, serials crossing 32 bits, rejected birth matrices,
restored pixels and buffer reuse through live births and expiration. Depth/blend
cases compare moving opaque intersections, orthographic/perspective/named cameras,
reversed GPU identity order mixed with transparent meshes, additive routing and
shared triangle-limit rejection. `frame-cost.json` records warm native draw plus
blocking readback at 320×240 for 1,024 particles in four depth/blend modes; it is
not isolated GPU timing or an FPS guarantee. Timings are diagnostic, with no
latency pass/fail threshold; repeat on an otherwise idle target before attributing
a difference to a feature. The browser runner also verifies
the existing CPU soft-depth fixture on both backends. Rendering must not mutate checkpoints. Redrawing a restored save
must produce identical pixels on the same device/backend. WebGL2 runs the portable
cases and must reject compute particles during admission. It does not silently
skip them or pretend to produce equivalent CPU effects.

The UI cases add a named camera embedded in a nested rounded/elliptical mask,
view-specific picking, resize and owner replacement. Browser screenshots include
the DOM overlay to detect lower panels hiding GPU views. Real pointer clicks
check a masked toggle's corner and center, followed by exact save/load. Complete
native/Wasm layout reports are compared, including inherited mask geometry.
Controller conformance additionally checks live outgoing fade clocks, interrupted
fades, pause and checkpoint continuation; frozen fades remain the default.

The post-effect cases add distortion, opaque depth tint, ordered and four-pass
chains, secondary views, rejected shader/domain/dependency candidates, stable
target allocations across live edits, and resize/save redraw. The procedural
geometry helper compares complete native/Wasm state with one through four passes.
See [screen effects](../reference/screen-effects.md) for the depth and color contract.

These checks establish actual feature execution, not exact pixel equality across
GPUs, particle performance superiority, all host export/lifecycle behavior or
physical collision with shader-displaced geometry. Native/Wasm complete-state
parity is checked separately by the CPU fixtures.

Recorded results: [2026-10-22 acceptance](../evidence/runtime-rendering-acceptance.json).
The [2026-10-30 presentation acceptance](../evidence/presentation-surfaces-acceptance.json)
records the extended UI/live-fade fixtures, real browser input, native package
save/relaunch, and Android/iOS Simulator lifecycle and exact Wasm replay checks.

Recorded screen-effect results: [2026-10-30 acceptance](../evidence/screen-effects-acceptance.json).

Recorded GPU atlas/curve results: [2026-10-30 acceptance](../evidence/gpu-particle-style-acceptance.json).

Recorded finite-emission results: [2026-10-31 acceptance](../evidence/gpu-emission-acceptance.json).

Recorded GPU depth/transparency results: [2026-10-31 acceptance](../evidence/gpu-depth-acceptance.json).

GPU control composition adds three native Metal/WebGPU cases: empty preview,
animated burst with an audio cue request, and stopped output. Complete preview
components match native/Wasm; browser continuation checks saved state and restored
pixels without replaying cues. Unselected ambient GPU state stays frozen. WebGL
rejects these compute cases. The audio assertion covers mixer intent and receipts,
not speaker output. [Recorded acceptance](../evidence/gpu-controls-acceptance.json).

Visibility adds seven cases covering mixed/fully offscreen populations, detached
world/local births, a secondary camera, an offscreen weighted population above the
visible budget, and a rotated peak-size billboard at the camera edge. Camera-away
stepping and return must match restored continuation without buffer allocations;
complete initial/continued components and visibility receipts match native/Wasm.
The recorded visibility-only change retained existing case pixels. `visibility-cost.json` records 5 warmups
and 21 draw-plus-readback samples for eight 4,096-particle owners, with eight, one
and zero owners visible. Workgroups must be 512, 64 and 0 respectively; timing
has no latency threshold. Compare the same fixture against a pre-culling build
for timing context, and retain failed/noisy runs. The recorded baseline used the
same stress sources and timing loop before culling assertions were added. These
default native development-profile measurements do not establish an FPS
improvement. [Recorded visibility results](../evidence/gpu-visibility-acceptance.json).

GPU continuation cases use the live runtime, while selected sequence cases keep
the isolated sequence preview. Static `WasmSimulation.editor` instances have no
ticking feature systems and cannot establish particle aging. The browser now
asserts that GPU state actually changes before restoration; explicit authored
presentation roles keep native and bundled browser scene components identical.

Shaped emission adds ten cases: disk/ring, sphere/shell, zero/full cone and
transformed local/world births before and after owner movement. All ten run
camera-away continuation, exact native/Wasm component comparison, save redraw and
buffer-reuse checks. World births must retain pixels after owner movement; local
births must move. WebGL explicitly rejects each compute source.

`cargo test -p engine_render --features native --lib production_gpu_shape_distributions --locked -j2`
requires a real native compute adapter. It reads the production shader output for
8,192 samples per distribution, checking radial moments (uniform area/volume),
radius bounds, cone angle/speed, zero-radius/equal-radius/zero-angle/pi boundaries,
serial carry, independent position/velocity lanes and transformed ballistic motion.
GPU readback is test-only and never enters simulation. The feature conformance
helper additionally compares complete local/world shaped checkpoints, pending
bursts, pause, cancellation and continuation across native/Wasm.

[Shaped-emission acceptance](../evidence/gpu-shapes-acceptance.json) records the shaped-emission
shader revision and compatibility comparison. On Metal and WebGPU, 57 of 58 earlier captures
are bit-identical; the initial legacy loop differs at seven pixels by at most two
8-bit color levels. Its authored source and source pin are unchanged. This is
separate from the required exact save/redraw check within a build, which passes.
Do not interpret saved-input parity as a cross-revision GPU pixel guarantee.

Quad alignment adds 22 authored cases shared by native and browser: eleven CPU
and eleven GPU cases. Each advances the live runtime before saving. Native draws
now include extracted CPU particles as well as entity-owned GPU effects. Cases
check aspect/alignment/stretch counterfactuals, maximum length, zero/parallel
fallbacks, perspective cameras, nonuniform local/world frames, offscreen
continuation, native/Wasm scene equality and exact save redraw. WebGL runs the
CPU cases and explicitly rejects GPU cases. The CPU/GPU conformance helpers also
compare complete shaped/stretched saves and derived velocity. See
[quad geometry](../reference/particle-billboards.md) for units and fallback semantics.

Particle-tail cases exercise real fixed-tick CPU histories: curved/straight paths,
disabled/broken ribbons, detached/cut/expired tails, local/world frames, XY and
perspective views. All are portable to WebGL. Initial and camera-away continued
scene states match native/Wasm, and checkpoint redraw is exact within each runtime.
See [particle trails](../reference/particle-trails.md) for lifetime and memory bounds.

[Soft-trail cases](../reference/soft-trails.md) cover standalone/attached ribbons against moving
opaque geometry, empty/far counterfactuals, perspective and named cameras, weighted
and additive transparency, padded rendering and exact saved continuation. Paired
styles retain vertex-buffer capacity and render-target allocation receipts.
