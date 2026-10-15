import init, { initialize, WasmSimulation, ArenaRenderer } from '/pkg/engine_web.js';
import { resizeRenderer } from '/player-runtime.js';
const result = document.querySelector('#result');
const canvas = document.querySelector('#canvas');
const controls = document.querySelector('#controls');
const id = (n) => `e7500000-0000-4000-8000-${String(n).padStart(12, '0')}`;
const pose = (translation = [0, 0, 0]) => ({
  translation,
  rotation: [0, 0, 0, 1],
  scale: [1, 1, 1],
});
async function hash(bytes) {
  return [...new Uint8Array(await crypto.subtle.digest('SHA-256', bytes))]
    .map((v) => v.toString(16).padStart(2, '0'))
    .join('');
}
async function image(kind) {
  const c = document.createElement('canvas');
  c.width = 256;
  c.height = kind === 'baked' ? 256 : 128;
  const ctx = c.getContext('2d');
  if (kind === 'baked') {
    ctx.fillStyle = '#183bd9';
    ctx.fillRect(0, 0, 128, 256);
    ctx.fillStyle = '#f0d52a';
    ctx.fillRect(128, 0, 128, 256);
  } else {
    const gradient = ctx.createLinearGradient(0, 0, 256, 0);
    gradient.addColorStop(0, kind === 'warm' ? '#db330a' : '#063ba3');
    gradient.addColorStop(0.45, kind === 'warm' ? '#f99030' : '#47adf5');
    gradient.addColorStop(0.55, '#ffffff');
    gradient.addColorStop(1, kind === 'warm' ? '#db330a' : '#063ba3');
    ctx.fillStyle = gradient;
    ctx.fillRect(0, 0, 256, 128);
  }
  return new Uint8Array(
    await (await new Promise((resolve) => c.toBlob(resolve, 'image/png'))).arrayBuffer(),
  );
}
function quad(withUv1) {
  const arrays = [
    [-1, -1, 0, 1, -1, 0, 1, 1, 0, -1, 1, 0],
    [0, 0, 1, 0, 0, 1, 0, 0, 1, 0, 0, 1],
    [0, 1, 1, 1, 1, 0, 0, 0],
  ];
  if (withUv1) arrays.push([0, 1, 0.5, 1, 0.5, 0, 0, 0]);
  const binary = new Uint8Array(arrays.reduce((n, a) => n + a.length * 4, 0) + 12);
  let offset = 0;
  const views = arrays.map((a) => {
    const data = new Uint8Array(new Float32Array(a).buffer);
    binary.set(data, offset);
    const view = { buffer: 0, byteOffset: offset, byteLength: data.length };
    offset += data.length;
    return view;
  });
  binary.set(new Uint8Array(new Uint16Array([0, 1, 2, 0, 2, 3]).buffer), offset);
  views.push({ buffer: 0, byteOffset: offset, byteLength: 12 });
  const accessors = arrays.map((a, i) => ({
    bufferView: i,
    componentType: 5126,
    count: 4,
    type: i < 2 ? 'VEC3' : 'VEC2',
    ...(i === 0 ? { min: [-1, -1, 0], max: [1, 1, 0] } : {}),
  }));
  accessors.push({ bufferView: arrays.length, componentType: 5123, count: 6, type: 'SCALAR' });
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
              ...(withUv1 ? { TEXCOORD_1: 3 } : {}),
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
  const textures = {};
  for (const kind of ['cool', 'warm', 'baked']) {
    const bytes = await image(kind);
    textures[kind] = await hash(bytes);
    renderer.import_texture(textures[kind], bytes);
  }
  const meshes = {};
  for (const present of [true, false]) {
    const bytes = quad(present);
    meshes[String(present)] = await hash(bytes);
    renderer.import_glb(meshes[String(present)], bytes);
  }
  renderer.set_camera(
    JSON.stringify({
      projection: 'orthographic',
      target: [0, 0, 0],
      yaw: 0,
      pitch: 0.15,
      distance: 9,
      ortho_height: 4,
      fov_y: 0.8,
      near: 0.05,
      far: 100,
    }),
  );
  renderer.set_environment(
    JSON.stringify({
      light_direction: [0, 1, 1],
      light_color: [0, 0, 0],
      ambient: [0.03, 0.03, 0.03],
      fog_density: 0,
      shadows: false,
      exposure: 1,
    }),
  );
  async function render(name, options = {}) {
    const entities = {
      [id(1)]: {
        label: 'Environment',
        parent: null,
        components: {
          'engine.environment_lighting@1': {
            texture: options.badImage ? textures.baked : textures.cool,
            enabled: !options.off,
          },
        },
      },
      [id(2)]: {
        label: 'Metal sphere',
        parent: null,
        components: {
          'engine.transform3d@1': { ...pose([-1.4, 0, 0]), scale: [1.8, 1.8, 1.8] },
          'engine.shape@1': { kind: 'sphere', color: [0.8, 0.8, 0.8] },
          'engine.material@1': {
            color: [0.8, 0.8, 0.8],
            roughness: options.rough ? 0.9 : 0.15,
            metallic: 1,
          },
        },
      },
      [id(3)]: {
        label: 'Lightmapped quad',
        parent: null,
        components: {
          'engine.transform3d@1': pose([1.2, 0, 0]),
          'engine.mesh@1': { asset: meshes[String(!options.badUv)] },
          'engine.material@1': { color: [0.8, 0.8, 0.8], roughness: 0.8, metallic: 0 },
          ...(options.baked
            ? {
                'engine.lightmap@1': {
                  texture: textures.baked,
                  transform: { tex_coord: options.uv1 ? 1 : 0 },
                },
              }
            : {}),
        },
      },
    };
    if (options.probe)
      entities[id(4)] = {
        label: 'Warm local probe',
        parent: null,
        components: {
          'engine.transform3d@1': pose([-1.4, 0, 0]),
          'engine.reflection_probe@1': { texture: textures.warm, radius: 1, priority: 3 },
        },
      };
    const simulation = WasmSimulation.editor(
      JSON.stringify({ schema_version: 1, id: id(999), label: 'Image lighting fixture', entities }),
      17,
    );
    try {
      const before = simulation.state_json();
      await renderer.prepare_scene_render_pipeline(simulation);
      renderer.draw(simulation);
      await new Promise(requestAnimationFrame);
      renderer.draw(simulation);
      const caps = JSON.parse(renderer.capabilities_json());
      if (before !== simulation.state_json()) throw new Error('Drawing mutated simulation');
      const draws = caps.environment_lighting.draws;
      const sphere = draws.find((d) => d.entity === id(2));
      const plane = draws.find((d) => d.entity === id(3));
      if (sphere.environment !== (options.probe ? id(4) : options.off ? null : id(1)))
        throw new Error('Wrong probe selection');
      if (plane.lightmap !== (options.baked ? textures.baked : null))
        throw new Error('Wrong lightmap selection');
      result.textContent = JSON.stringify(
        {
          passed: true,
          name,
          backend: caps.backend,
          unchanged_state: true,
          environment_lighting: caps.environment_lighting,
        },
        null,
        2,
      );
    } finally {
      simulation.free();
    }
  }
  for (const [name, options] of [
    ['Image lighting', {}],
    ['Image off', { off: true }],
    ['Rough reflection', { rough: true }],
    ['Local warm probe', { probe: true }],
    ['Lightmap UV0', { baked: true }],
    ['Lightmap UV1', { baked: true, uv1: true }],
    ['Reject missing UV1', { baked: true, uv1: true, badUv: true }],
    ['Reject non-equirectangular map', { badImage: true }],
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
  await render('Image lighting');
} catch (error) {
  result.textContent = String(error);
  console.error(error);
}
