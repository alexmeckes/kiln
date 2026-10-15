import init, { initialize, WasmSimulation, ArenaRenderer } from '/pkg/engine_web.js';
const check = (value, message) => {
  if (!value) throw new Error(message);
};
const id = (n) => `77100000-0000-4000-8000-${String(n).padStart(12, '0')}`;
const transform = (translation = [0, 0, 0], scale = [1, 1, 1]) => ({
  translation,
  scale,
  rotation: [0, 0, 0, 1],
});
async function run() {
  await init();
  initialize();
  const canvas = document.querySelector('canvas');
  const renderer = await ArenaRenderer.create(
    canvas,
    new URL(location.href).searchParams.get('backend'),
  );
  renderer.resize(640, 480);
  renderer.set_grid(false);
  renderer.set_gizmos(false);
  renderer.set_camera(
    JSON.stringify({
      projection: '2d',
      target: [0, 0, 0],
      yaw: 0,
      pitch: 0,
      distance: 10,
      ortho_height: 8,
      fov_y: 0.8,
      near: 0.05,
      far: 100,
    }),
  );
  renderer.set_environment(
    JSON.stringify({
      light_direction: [0, 0, 1],
      light_color: [0, 0, 0],
      ambient: [0, 0, 0],
      exposure: 1,
      fog_density: 0,
      fog_color: [0, 0, 0],
      clear_color: [0, 0, 0],
      shadows: false,
    }),
  );
  async function texture(rgb) {
    const c = document.createElement('canvas');
    c.width = c.height = 4;
    const ctx = c.getContext('2d');
    ctx.fillStyle = `rgb(${rgb.join(',')})`;
    ctx.fillRect(0, 0, 4, 4);
    const bytes = new Uint8Array(await (await new Promise((r) => c.toBlob(r))).arrayBuffer());
    const hash = [...new Uint8Array(await crypto.subtle.digest('SHA-256', bytes))]
      .map((b) => b.toString(16).padStart(2, '0'))
      .join('');
    renderer.import_texture(hash, bytes);
    return hash;
  }
  const white = await texture([255, 255, 255]),
    normal = await texture([255, 128, 128]);
  function scene(o = {}) {
    return {
      schema_version: 1,
      id: id(0),
      label: 'Lighting acceptance',
      entities: {
        [id(1)]: {
          label: 'Receiver',
          parent: null,
          components: {
            'engine.transform3d@1': transform(),
            'engine.sprite@1': {
              texture: white,
              size: [10, 8],
              tint: [0.6, 0.6, 0.6, 1],
              flip_x: !!o.flip,
            },
            'engine.light2d_receiver@1': { ...(o.normal ? { normal_texture: normal } : {}) },
          },
        },
        [id(2)]: {
          label: 'Lamp',
          parent: null,
          components: {
            'engine.transform3d@1': transform([-3, 0, 0]),
            'engine.light2d@1': {
              radius: 10,
              intensity: 1,
              height: 1,
              soft_radius: o.soft ? 0.8 : 0,
            },
            'engine.light2d_environment@1': { ambient: [0.02, 0.02, 0.02] },
          },
        },
        [id(3)]: {
          label: 'Physical shadow',
          parent: null,
          components: {
            'engine.transform3d@1': transform([0, 0, 0], [0.4, 2, 1]),
            'engine.rigid_body2d@1': { kind: 'kinematic', velocity: [0, 3] },
            'engine.collider2d@1': { shape: 'box' },
            'engine.collider_occluder2d@1': { enabled: o.shadow !== false },
          },
        },
      },
    };
  }
  const read = document.createElement('canvas');
  read.width = 640;
  read.height = 480;
  const ctx = read.getContext('2d', { willReadFrequently: true });
  async function capture(sim) {
    const before = sim.state_json();
    await renderer.prepare_scene_render_pipeline(sim);
    renderer.draw(sim);
    await new Promise(requestAnimationFrame);
    renderer.draw(sim);
    ctx.clearRect(0, 0, 640, 480);
    ctx.drawImage(canvas, 0, 0);
    const pixels = ctx.getImageData(0, 0, 640, 480).data;
    const point = (x, y) => [
      ...pixels.slice(
        (Math.round(240 - y * 60) * 640 + Math.round(320 + x * 60)) * 4,
        (Math.round(240 - y * 60) * 640 + Math.round(320 + x * 60)) * 4 + 4,
      ),
    ];
    check(renderer.pick(sim, 0.7, 0.5) === id(1), 'lighting changed geometric picking');
    check(before === sim.state_json(), 'lighting mutated runtime');
    return {
      center: point(2, 0),
      normal: point(2, 0),
      edge: Array.from({ length: 17 }, (_, i) => point(2, 1.1 + i * 0.07)[0]),
    };
  }
  const records = {};
  for (const [name, options] of Object.entries({
    hard: {},
    soft: { soft: true },
    clear: { shadow: false },
    normal: { normal: true, shadow: false },
    flipped: { normal: true, flip: true, shadow: false },
  })) {
    const sim = WasmSimulation.editor(JSON.stringify(scene(options)), 7);
    try {
      records[name] = await capture(sim);
    } finally {
      sim.free();
    }
  }
  check(records.hard.center[0] + 30 < records.clear.center[0], 'hard shadow missing');
  check(
    records.normal.normal[0] + 30 < records.flipped.normal[0],
    'normal direction/UV flip missing',
  );
  check(
    records.soft.edge.some((v, i) => v > records.hard.edge[i] + 5 && v < records.clear.edge[i] - 5),
    'soft penumbra missing',
  );
  const sim = new WasmSimulation(JSON.stringify(scene()), 7);
  const before = await capture(sim);
  sim.action_step(60, '{"actions":{}}');
  const after = await capture(sim);
  check(before.center[0] + 30 < after.center[0], 'physics collider shadow did not move');
  const restored = sim.saved_candidate(sim.save_game('lighting'));
  for (let i = 0; i < 10; i++) {
    sim.action_step(1, '{"actions":{}}');
    restored.action_step(1, '{"actions":{}}');
    check(sim.state_json() === restored.state_json(), 'lighting save diverged');
  }
  await capture(sim);
  restored.free();
  sim.free();
  return {
    passed: true,
    records,
    movement: { before, after },
    saved_continuation: true,
    renderer: JSON.parse(renderer.capabilities_json()),
  };
}
window.ready = run();
