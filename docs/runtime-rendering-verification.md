# Runtime and rendering primitive verification

These fixtures exercise small contracts, not a new game. Use the existing SDK
`target`; never copy compiler caches into evidence.

CPU and exact native/Wasm continuation:

```sh
cargo test -p engine_core --test procedural_geometry --test render_extensions --locked
cargo test -p engine_features --test runtime_tweens --test gpu_particles --locked
cargo test -p engine_assets --test material_program --locked
node crates/engine_core/examples/verify_procedural_geometry.mjs
node crates/engine_features/examples/verify_runtime_tweens.mjs
node crates/engine_features/examples/verify_gpu_particles.mjs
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
a named camera texture whose source is outside the primary view, saved-phase
GPU particles and a mid-burst save (`gpu_burst`: two 256-particle bursts at ages 25
and 5 in a 512-capacity burst emitter). The burst case must report mode `burst`,
`live` and `instances` 512 and `bursts` 2 in the renderer's `gpu_particles.draws`
receipt (the native example asserts it; the browser report keeps it because the
burst case is the last drawn) and must not render a blank frame. Rendering must not
mutate checkpoints. Redrawing a restored save
must produce identical pixels on the same device/backend. WebGL2 runs the portable
cases and must reject compute particles during admission. It does not silently
skip them or pretend to produce equivalent CPU effects.

These checks establish actual feature execution, not exact pixel equality across
GPUs, particle performance superiority, all host export/lifecycle behavior or
physical collision with shader-displaced geometry. Native/Wasm complete-state
parity is checked separately by the CPU fixtures.

Recorded results: [2026-10-22 acceptance](runtime-rendering-acceptance.json).
