// Read-only engine fixture: complete Rust source validation, no gameplay startup.
import init, { initialize, WasmSimulation, ArenaRenderer } from '/pkg/engine_web.js';
import { resizeRenderer } from '/player-runtime.js';
const result = document.querySelector('#result');
const canvas = document.querySelector('#canvas');
const controls = document.querySelector('#controls');
const id = 'e7400000-0000-4000-8000-000000000001';
const samples = 33;
const heights = [];
const weights = [];
for (let z = 0; z < samples; z++) {
  for (let x = 0; x < samples; x++) {
    const h = 1.5 * Math.exp(-((x - 16) ** 2 + (z - 16) ** 2) / 100);
    heights.push(h);
    const snow = Math.min(1, Math.max(0, (h - 0.4) / 0.9));
    weights.push([1 - snow, snow, 0, 0]);
  }
}
const terrain = {
  samples: [samples, samples],
  size: [10, 10],
  heights,
  layers: [
    { color: [0.12, 0.5, 0.06], roughness: 0.9, metallic: 0 },
    { color: [0.95, 0.9, 0.75], roughness: 0.15, metallic: 0.4 },
  ],
  weights,
  lod_distances: [15, 30],
};
const scene = (source) => ({
  schema_version: 1,
  id: 'e7400000-0000-4000-8000-000000000000',
  label: 'Terrain fixture',
  entities: {
    [id]: {
      label: 'Heightfield',
      parent: null,
      components: {
        'engine.transform3d@1': {
          translation: [0, 0, 0],
          rotation: [0, 0, 0, 1],
          scale: [1, 1, 1],
        },
        'engine.terrain@1': source,
      },
    },
  },
});
try {
  await init();
  initialize();
  const renderer = await ArenaRenderer.create(
    canvas,
    new URL(location.href).searchParams.get('backend') || 'webgpu',
  );
  renderer.set_grid(false);
  renderer.set_gizmos(false);
  resizeRenderer(canvas, renderer, 1);
  renderer.set_environment(
    JSON.stringify({
      light_direction: [-0.4, 1, 0.3],
      light_color: [2, 2, 2],
      ambient: [0.3, 0.3, 0.3],
      fog_density: 0,
      shadows: true,
      exposure: 1,
    }),
  );
  async function render(name, distance, source = terrain) {
    const simulation = WasmSimulation.editor(JSON.stringify(scene(source)), 17);
    try {
      const before = simulation.state_json();
      renderer.set_camera(
        JSON.stringify({
          projection: 'orthographic',
          target: [0, 0.5, 0],
          yaw: 0.5,
          pitch: 0.75,
          distance,
          ortho_height: 13,
          fov_y: 0.8,
          near: 0.05,
          far: 100,
        }),
      );
      await renderer.prepare_scene_render_pipeline(simulation);
      renderer.draw(simulation);
      await new Promise(requestAnimationFrame);
      renderer.draw(simulation);
      const capabilities = JSON.parse(renderer.capabilities_json());
      const pick = renderer.pick(simulation, 0.5, 0.5);
      if (before !== simulation.state_json()) throw new Error('Rendering changed simulation');
      if (pick !== id) throw new Error(`Terrain picking failed: ${pick}`);
      const expected = distance < 15 ? 0 : distance < 30 ? 1 : 2;
      if (capabilities.terrain.draws[0]?.tier !== expected) throw new Error('Wrong terrain tier');
      result.textContent = JSON.stringify(
        {
          passed: true,
          name,
          backend: capabilities.backend,
          unchanged_state: true,
          pick,
          terrain: capabilities.terrain,
        },
        null,
        2,
      );
    } finally {
      simulation.free();
    }
  }
  for (const [name, distance, source] of [
    ['Full detail', 10, terrain],
    ['Medium detail', 20, terrain],
    ['Far detail', 40, terrain],
    ['Layer blend off', 10, { ...terrain, weights: [] }],
    ['Rejected source retains prior render', 10, { ...terrain, heights: [0] }],
  ]) {
    const button = document.createElement('button');
    button.textContent = name;
    button.addEventListener('click', () =>
      render(name, distance, source).catch((error) => {
        result.textContent = String(error);
      }),
    );
    controls.append(button);
  }
  await render('Full detail', 10);
} catch (error) {
  result.textContent = String(error);
  console.error(error);
}
