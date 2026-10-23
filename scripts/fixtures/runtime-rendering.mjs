// Same scenes as the native offscreen proof. Device pixels are compared within
// each backend; native/Wasm simulation parity is verified by the CPU fixtures.
import init, {
  initialize,
  default_scene_json,
  WasmSimulation,
  ArenaRenderer,
} from '/pkg/engine_web.js';
const check = (ok, message) => {
  if (!ok) throw new Error(message);
};
const hash = async (bytes) =>
  [...new Uint8Array(await crypto.subtle.digest('SHA-256', bytes))]
    .map((b) => b.toString(16).padStart(2, '0'))
    .join('');
try {
  await init();
  initialize();
  const catalogSimulation = WasmSimulation.editor(default_scene_json(), 17);
  try {
    window.fixtureCatalog = JSON.parse(catalogSimulation.catalog_json());
  } finally {
    catalogSimulation.free();
  }
  const fixture = await (await fetch('/runtime-rendering-data.json')).json();
  const backend = new URL(location.href).searchParams.get('backend') || 'webgpu';
  const canvas = document.querySelector('#canvas');
  const renderer = await ArenaRenderer.create(canvas, backend);
  renderer.resize(320, 240);
  renderer.set_grid(false);
  renderer.set_gizmos(false);
  renderer.set_camera(JSON.stringify(fixture.camera));
  // JSON whitespace differs across Rust/JS serializers; import the exact bytes
  // served with the native fixture, not a reconstructed hash-addressed document.
  const program = new Uint8Array(
    await (await fetch('/runtime-rendering-program.json')).arrayBuffer(),
  );
  check((await hash(program)) === fixture.program_id, 'Program content hash differs');
  await renderer.import_material_program(fixture.program_id, program);
  const readback = document.createElement('canvas');
  readback.width = 320;
  readback.height = 240;
  const context = readback.getContext('2d', { willReadFrequently: true });
  async function capture(simulation) {
    return new Promise((resolve, reject) =>
      requestAnimationFrame(() => {
        try {
          renderer.draw(simulation);
          context.clearRect(0, 0, 320, 240);
          context.drawImage(canvas, 0, 0);
          resolve(context.getImageData(0, 0, 320, 240).data);
        } catch (error) {
          reject(error);
        }
      }),
    );
  }
  const observations = [];
  for (const item of fixture.cases) {
    window.fixtureCase = item.name;
    const simulation = WasmSimulation.editor(JSON.stringify(item.scene), 17);
    try {
      if (item.time) simulation.step(Math.round(item.time * 60), '{}');
      const checkpoint = simulation.checkpoint_json();
      if (item.requires_compute && backend === 'webgl') {
        let rejected = false;
        try {
          await renderer.prepare_scene_render_pipeline(simulation);
        } catch (error) {
          rejected = /compute|GPU particle/i.test(String(error));
        }
        check(rejected, 'Unsupported compute particles must reject during admission');
        observations.push({ name: item.name, unsupported_rejected: true });
        continue;
      }
      await renderer.prepare_scene_render_pipeline(simulation);
      const pixels = await capture(simulation);
      check(simulation.checkpoint_json() === checkpoint, `${item.name}: draw mutated checkpoint`);
      simulation.restore_checkpoint(checkpoint);
      const restored = await capture(simulation);
      check(
        (await hash(pixels)) === (await hash(restored)),
        `${item.name}: restored pixels differ`,
      );
      observations.push({
        name: item.name,
        pixel_sha256: await hash(pixels),
        exact_restore_pixels: true,
      });
    } finally {
      simulation.free();
    }
  }
  for (const [a, b] of [
    [0, 1],
    [2, 3],
    [4, 5],
    [0, 8],
  ])
    check(
      observations[a].pixel_sha256 !== observations[b].pixel_sha256,
      `Expected visual difference ${a}/${b}`,
    );
  if (backend !== 'webgl')
    check(
      observations[6].pixel_sha256 !== observations[7].pixel_sha256,
      'GPU particle phase did not change pixels',
    );
  window.fixtureReport = {
    passed: true,
    backend,
    cases: observations,
    capabilities: JSON.parse(renderer.capabilities_json()),
  };
  document.querySelector('#report').textContent = JSON.stringify(window.fixtureReport, null, 2);
} catch (error) {
  window.fixtureReport = {
    passed: false,
    case: window.fixtureCase,
    error: String(error),
    stack: error?.stack,
  };
  document.querySelector('#report').textContent = JSON.stringify(window.fixtureReport, null, 2);
}
