import init, { initialize, WasmSimulation, ArenaRenderer } from '/pkg/engine_web.js';
import { resizeRenderer } from '/player-runtime.js';
const result = document.querySelector('#result');
const canvas = document.querySelector('#canvas');
const controls = document.querySelector('#controls');
const id = (n) => `e7600000-0000-4000-8000-${String(n).padStart(12, '0')}`;
const pose = (translation = [0, 0, 0], scale = [1, 1, 1]) => ({
  translation,
  rotation: [0, 0, 0, 1],
  scale,
});
async function hash(bytes) {
  return [...new Uint8Array(await crypto.subtle.digest('SHA-256', bytes))]
    .map((v) => v.toString(16).padStart(2, '0'))
    .join('');
}
async function mark() {
  const c = document.createElement('canvas');
  c.width = c.height = 128;
  const ctx = c.getContext('2d');
  ctx.fillStyle = '#ff5538';
  ctx.beginPath();
  ctx.arc(64, 64, 60, 0, Math.PI * 2);
  ctx.fill();
  ctx.strokeStyle = 'white';
  ctx.lineWidth = 12;
  ctx.beginPath();
  ctx.moveTo(35, 35);
  ctx.lineTo(93, 93);
  ctx.moveTo(93, 35);
  ctx.lineTo(35, 93);
  ctx.stroke();
  return new Uint8Array(
    await (await new Promise((resolve) => c.toBlob(resolve, 'image/png'))).arrayBuffer(),
  );
}
function tetrahedron() {
  const arrays = [
    [0, 1, 0, -0.7, -0.5, 0.5, 0.7, -0.5, 0.5, 0, -0.5, -0.7],
    [0, 1, 0, -0.7, -0.5, 0.5, 0.7, -0.5, 0.5, 0, -0.5, -0.7],
    [0, 1, 1, 1, 1, 0, 0, 0],
  ];

  const binary = new Uint8Array(arrays.reduce((n, a) => n + a.length * 4, 0) + 24);
  let offset = 0;
  const views = arrays.map((a) => {
    const data = new Uint8Array(new Float32Array(a).buffer);
    binary.set(data, offset);
    const view = { buffer: 0, byteOffset: offset, byteLength: data.length };
    offset += data.length;
    return view;
  });
  binary.set(new Uint8Array(new Uint16Array([0, 1, 2, 0, 2, 3, 0, 3, 1, 1, 3, 2]).buffer), offset);
  views.push({ buffer: 0, byteOffset: offset, byteLength: 24 });
  const accessors = arrays.map((a, i) => ({
    bufferView: i,
    componentType: 5126,
    count: 4,
    type: i < 2 ? 'VEC3' : 'VEC2',
    ...(i === 0 ? { min: [-0.7, -0.5, -0.7], max: [0.7, 1, 0.5] } : {}),
  }));
  accessors.push({ bufferView: arrays.length, componentType: 5123, count: 12, type: 'SCALAR' });
  const source = {
    asset: { version: '2.0' },
    scene: 0,
    scenes: [{ nodes: [0] }],
    nodes: [{ mesh: 0 }],
    meshes: [
      {
        primitives: [
          {
            attributes: {
              POSITION: 0,
              NORMAL: 1,
              TEXCOORD_0: 2,
            },
            indices: arrays.length,
          },
        ],
      },
    ],
    buffers: [{ byteLength: binary.length }],
    bufferViews: views,
    accessors,
  };
  const text = new TextEncoder().encode(JSON.stringify(source));
  const padded = Math.ceil(text.length / 4) * 4;
  const out = new Uint8Array(12 + 8 + padded + 8 + binary.length);
  const view = new DataView(out.buffer);
  view.setUint32(0, 0x46546c67, true);
  view.setUint32(4, 2, true);
  view.setUint32(8, out.length, true);
  view.setUint32(12, padded, true);
  view.setUint32(16, 0x4e4f534a, true);
  out.fill(32, 20, 20 + padded);
  out.set(text, 20);
  view.setUint32(20 + padded, binary.length, true);
  view.setUint32(24 + padded, 0x004e4942, true);
  out.set(binary, 28 + padded);
  return out;
}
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
  const textureBytes = await mark(),
    texture = await hash(textureBytes);
  renderer.import_texture(texture, textureBytes);
  const meshBytes = tetrahedron(),
    mesh = await hash(meshBytes);
  renderer.import_glb(mesh, meshBytes);
  renderer.set_camera(
    JSON.stringify({
      projection: 'orthographic',
      target: [0, 0, 0],
      yaw: 0,
      pitch: 0,
      distance: 9,
      ortho_height: 4.8,
      fov_y: 0.8,
      near: 0.05,
      far: 100,
    }),
  );
  renderer.set_environment(
    JSON.stringify({
      light_direction: [0.4, 0.7, 1],
      light_color: [1, 1, 1],
      ambient: [0.25, 0.25, 0.25],
      fog_density: 0,
      shadows: false,
      exposure: 1,
    }),
  );
  async function render(name, options = {}) {
    const sphere = (x) => ({
      label: 'Receiver',
      parent: null,
      components: {
        'engine.transform3d@1': pose([x, 0, 0], [2, 2, 2]),
        'engine.shape@1': { kind: 'sphere', color: [0.2, 0.3, 0.5] },
      },
    });
    const emitter = (point, source) => ({
      label: 'Effect',
      parent: null,
      components: {
        'engine.transform3d@1': pose(point),
        'engine.particle_emitter@1': {
          autoplay: true,
          capacity: 8,
          burst: 1,
          lifetime_ticks: [120, 120],
          velocity_min: [0, 0, 0],
          velocity_max: [0, 0, 0],
          acceleration: [0, 0, 0],
          size: [
            { time: 0, value: 2.4 },
            { time: 1, value: 2.4 },
          ],
          color: [
            { time: 0, value: [0.1, 1, 0.3, 0.8] },
            { time: 1, value: [0.1, 1, 0.3, 0.8] },
          ],
          ...source,
        },
      },
    });
    const entities = {
      [id(1)]: sphere(-2.4),
      [id(2)]: sphere(0),
      [id(3)]: {
        label: 'Projected mark',
        parent: null,
        components: {
          'engine.transform3d@1': pose([-2.4, options.move ? 0.5 : 0, 0.9]),
          'engine.presentation@1': { active: !options.off, role: 'object' },
          'engine.decal@1': {
            receiver: id(1),
            texture,
            size: [1.3, 1.3, 1],
            color: [1, 1, 1, 1],
            normal_cos: 0.2,
            offset: 0.002,
          },
        },
      },
      [id(4)]: emitter([0, 0, options.behind ? -1.5 : 0.8], {
        soft_distance: options.hard ? 0 : 0.5,
      }),
      [id(5)]: emitter([2.5, 0, 0], {
        mesh,
        rotation: [options.spin ? 1.1 : 0.2, options.spin ? 1.1 : 0.2],
        size: [
          { time: 0, value: 1 },
          { time: 1, value: 1 },
        ],
        color: [
          { time: 0, value: [1, 0.6, 0.1, 1] },
          { time: 1, value: [1, 0.6, 0.1, 1] },
        ],
      }),
    };
    if (options.invalid) entities[id(4)].components['engine.particle_emitter@1'].soft_distance = -1;
    const source = JSON.stringify({
      schema_version: 1,
      id: id(999),
      label: 'Engine effect capabilities',
      entities,
    });
    const simulation = new WasmSimulation(source, 17);
    try {
      simulation.action_step(1, JSON.stringify({ actions: {} }));
      const before = simulation.state_json(),
        checkpoint = simulation.checkpoint_json();
      const missing = JSON.parse(renderer.missing_assets(simulation));
      if (missing.length) throw new Error('Missing mesh ' + missing);
      const references = JSON.parse(renderer.render_asset_ids(simulation));
      if (!references.meshes.includes(mesh) || !references.textures.includes(texture))
        throw new Error('Incomplete render dependencies');
      await renderer.prepare_scene_render_pipeline(simulation);
      renderer.draw(simulation);
      await new Promise(requestAnimationFrame);
      renderer.draw(simulation);
      if (before !== simulation.state_json() || checkpoint !== simulation.checkpoint_json())
        throw new Error('Draw mutated simulation');
      const restored = WasmSimulation.from_checkpoint(source, checkpoint);
      try {
        for (let i = 0; i < 3; i++) {
          simulation.action_step(1, '{"actions":{}}');
          restored.action_step(1, '{"actions":{}}');
          if (simulation.checkpoint_json() !== restored.checkpoint_json())
            throw new Error('Effect save continuation differs');
        }
      } finally {
        restored.free();
      }
      const caps = JSON.parse(renderer.capabilities_json());
      result.textContent = JSON.stringify(
        {
          passed: true,
          name,
          backend: caps.backend,
          read_only: true,
          save_continuation: true,
          dependencies: references,
          effects: caps.effects_expansion,
          particles: caps.particles,
        },
        null,
        2,
      );
    } finally {
      simulation.free();
    }
  }
  for (const [name, options] of [
    ['Effects', {}],
    ['Hard intersection', { hard: true }],
    ['Move decal', { move: true }],
    ['Decal off', { off: true }],
    ['Rotate mesh', { spin: true }],
    ['Occluded particles', { behind: true }],
    ['Reject invalid fade', { invalid: true }],
  ]) {
    const button = document.createElement('button');
    button.textContent = name;
    button.addEventListener('click', () =>
      render(name, options).catch((error) => {
        result.textContent = String(error);
      }),
    );
    controls.append(button);
  }
  await render('Effects');
} catch (error) {
  result.textContent = String(error);
  console.error(error);
}
