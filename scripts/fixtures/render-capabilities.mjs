// Isolated public-API GPU fixtures. No game factory startup or project mutation.
import init, { initialize, WasmSimulation, ArenaRenderer } from '/pkg/engine_web.js';
import { resizeRenderer } from '/player-runtime.js';

const result = document.querySelector('#result');
const controls = document.querySelector('#controls');
const canvas = document.querySelector('#canvas');
const uuid = (number) => `91000000-0000-4000-8000-${String(number).padStart(12, '0')}`;
const transform = (translation = [0, 0, 0], scale = [1, 1, 1], rotation = [0, 0, 0, 1]) => ({
  translation,
  scale,
  rotation,
});
const entity = (number, components) => [
  uuid(number),
  { label: `Diagnostic ${number}`, parent: null, components },
];
const material = (extra = {}) => ({
  color: [0.8, 0.8, 0.8],
  roughness: 0.65,
  metallic: 0,
  ...extra,
});
const shape = (number, position, scale, extra = {}) =>
  entity(number, {
    'engine.transform3d@1': transform(position, scale),
    'engine.shape@1': { kind: 'box', color: [0.8, 0.8, 0.8] },
    'engine.material@1': material(),
    ...extra,
  });
const scene = (entries) => ({
  schema_version: 1,
  id: uuid(999),
  label: 'Renderer fixture',
  entities: Object.fromEntries(entries),
});
async function hash(bytes) {
  const digest = new Uint8Array(await crypto.subtle.digest('SHA-256', bytes));
  return [...digest].map((byte) => byte.toString(16).padStart(2, '0')).join('');
}
function diagnosticMesh() {
  const values = [
    [-2, -2, 0, 2, -2, 0, 2, 2, 0, -2, 2, 0],
    [0, 0, 1, 0, 0, 1, 0, 0, 1, 0, 0, 1],
    [0, 1, 1, 1, 1, 0, 0, 0],
    [0, 1, 0.5, 1, 0.5, 0, 0, 0],
    [0, 0, 0, 2, 0, 0, 2, 0, 0, 0, 0, 0],
  ];
  const byteLength = values.reduce((sum, value) => sum + value.length * 4, 0) + 12;
  const binary = new Uint8Array(byteLength);
  let offset = 0;
  const views = values.map((value) => {
    const bytes = new Uint8Array(new Float32Array(value).buffer);
    binary.set(bytes, offset);
    const view = { buffer: 0, byteOffset: offset, byteLength: bytes.length };
    offset += bytes.length;
    return view;
  });
  binary.set(new Uint8Array(new Uint16Array([0, 1, 2, 0, 2, 3]).buffer), offset);
  views.push({ buffer: 0, byteOffset: offset, byteLength: 12 });
  const json = {
    asset: { version: '2.0' },
    scene: 0,
    scenes: [{ nodes: [0] }],
    nodes: [{ mesh: 0 }],
    meshes: [
      {
        weights: [0],
        primitives: [
          {
            attributes: { POSITION: 0, NORMAL: 1, TEXCOORD_0: 2, TEXCOORD_1: 3 },
            indices: 5,
            targets: [{ POSITION: 4 }],
          },
        ],
      },
    ],
    buffers: [{ byteLength }],
    bufferViews: views,
    accessors: [
      {
        bufferView: 0,
        componentType: 5126,
        count: 4,
        type: 'VEC3',
        min: [-2, -2, 0],
        max: [2, 2, 0],
      },
      { bufferView: 1, componentType: 5126, count: 4, type: 'VEC3' },
      { bufferView: 2, componentType: 5126, count: 4, type: 'VEC2' },
      { bufferView: 3, componentType: 5126, count: 4, type: 'VEC2' },
      {
        bufferView: 4,
        componentType: 5126,
        count: 4,
        type: 'VEC3',
        min: [0, 0, 0],
        max: [2, 0, 0],
      },
      { bufferView: 5, componentType: 5123, count: 6, type: 'SCALAR' },
    ],
  };
  const encoded = new TextEncoder().encode(JSON.stringify(json));
  const padded = new Uint8Array(Math.ceil(encoded.length / 4) * 4).fill(32);
  padded.set(encoded);
  const output = new Uint8Array(28 + padded.length + binary.length);
  const header = new DataView(output.buffer);
  [0x46546c67, 2, output.length, padded.length, 0x4e4f534a].forEach((value, i) =>
    header.setUint32(i * 4, value, true),
  );
  output.set(padded, 20);
  header.setUint32(20 + padded.length, binary.length, true);
  header.setUint32(24 + padded.length, 0x004e4942, true);
  output.set(binary, 28 + padded.length);
  return output;
}
async function checkerTexture() {
  const source = document.createElement('canvas');
  source.width = 32;
  source.height = 32;
  const context = source.getContext('2d');
  context.fillStyle = '#ffffff';
  context.fillRect(0, 0, 32, 32);
  context.fillStyle = '#15294a';
  context.fillRect(0, 0, 16, 16);
  context.fillRect(16, 16, 16, 16);
  const blob = await new Promise((resolve) => source.toBlob(resolve, 'image/png'));
  return new Uint8Array(await blob.arrayBuffer());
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
  const meshBytes = diagnosticMesh();
  const mesh = await hash(meshBytes);
  renderer.import_glb(mesh, meshBytes);
  const textureBytes = await checkerTexture();
  const texture = await hash(textureBytes);
  renderer.import_texture(texture, textureBytes);
  const camera = {
    projection: 'orthographic',
    target: [0, 0, 0],
    yaw: 0,
    pitch: 0,
    distance: 12,
    ortho_height: 7,
    fov_y: 0.8,
    near: 0.05,
    far: 100,
  };
  const environment = {
    light_direction: [0, 0, 1],
    light_color: [2, 2, 2],
    ambient: [0.2, 0.2, 0.2],
    fog_density: 0,
    shadows: true,
    exposure: 1,
  };
  const meshEntity = (extra = {}) =>
    entity(1, {
      'engine.transform3d@1': transform(),
      'engine.mesh@1': { asset: mesh, node_index: 0 },
      'engine.material@1': material({ color_texture: texture }),
      ...extra,
    });
  const cases = [];
  for (const kind of ['point', 'spot'])
    for (const shadow of [false, true]) {
      const rotation = kind === 'spot' ? [-Math.SQRT1_2, 0, 0, Math.SQRT1_2] : [0, 0, 0, 1];
      cases.push({
        name: `${kind} shadows ${shadow ? 'on' : 'off'}`,
        entries: [
          shape(1, [0, -1.1, 0], [12, 0.2, 10]),
          shape(2, [0, 0, 0], [2, 2, 2]),
          entity(3, {
            'engine.transform3d@1': transform(
              kind === 'spot' ? [0, 5, 0] : [-3, 4, 2],
              [1, 1, 1],
              rotation,
            ),
            'engine.light@1': {
              kind,
              color: [1, 0.8, 0.6],
              intensity: 120,
              range: 20,
              inner_cone: 0.3,
              outer_cone: 0.85,
              cast_shadows: shadow,
            },
          }),
        ],
        camera: { ...camera, yaw: 0.5, pitch: 0.55, ortho_height: 10 },
        environment: { ...environment, light_color: [0, 0, 0], ambient: [0.04, 0.04, 0.04] },
      });
    }
  for (const coordinate of [0, 1])
    cases.push({
      name: `UV${coordinate}`,
      entries: [
        meshEntity({
          'engine.material@1': material({
            color_texture: texture,
            texture_transforms: { color: { tex_coord: coordinate } },
          }),
        }),
      ],
    });
  cases.push({
    name: 'UV transform',
    entries: [
      meshEntity({
        'engine.material@1': material({
          color_texture: texture,
          texture_transforms: { color: { rotation: 0.6, scale: [2, 1], offset: [0.2, 0] } },
        }),
      }),
    ],
  });
  for (const strength of [0, 1])
    cases.push({
      name: `Occlusion ${strength}`,
      entries: [
        meshEntity({
          'engine.material@1': material({
            occlusion_texture: texture,
            occlusion_strength: strength,
          }),
        }),
      ],
      environment: { ...environment, light_color: [0, 0, 0], ambient: [1, 1, 1] },
    });
  for (const weight of [0, 1])
    cases.push({
      name: `Morph ${weight}`,
      entries: [meshEntity({ 'engine.morph_weights@1': { weights: [weight] } })],
    });
  for (const distance of [8, 14])
    cases.push({
      name: `LOD distance ${distance}`,
      camera: { ...camera, distance },
      entries: [
        shape(1, [0, 0, 0], [3, 3, 3], { 'engine.lod@1': { min_distance: 0, max_distance: 10 } }),
        shape(2, [0, 0, 0], [3, 3, 3], {
          'engine.lod@1': { min_distance: 10 },
          'engine.shape@1': { kind: 'sphere', color: [0.2, 0.7, 1] },
          'engine.material@1': material({ color: [0.2, 0.7, 1] }),
        }),
      ],
    });
  cases.push({
    name: '64 shared instances',
    entries: Array.from({ length: 64 }, (_, index) =>
      shape(index + 1, [(index % 8) - 3.5, Math.floor(index / 8) - 3.5, 0], [0.7, 0.7, 0.7]),
    ),
    camera: { ...camera, ortho_height: 9 },
  });
  async function render(test) {
    const simulation = WasmSimulation.editor(JSON.stringify(scene(test.entries)), 17);
    try {
      const before = simulation.state_json();
      renderer.set_camera(JSON.stringify(test.camera || camera));
      renderer.set_environment(JSON.stringify(test.environment || environment));
      renderer.draw(simulation);
      await new Promise(requestAnimationFrame);
      renderer.draw(simulation);
      const capabilities = JSON.parse(renderer.capabilities_json());
      const pick = renderer.pick(simulation, 0.5, 0.5);
      const after = simulation.state_json();
      if (before !== after) throw new Error('Rendering changed authoritative state');
      result.textContent = JSON.stringify(
        {
          test: test.name,
          passed: true,
          backend: capabilities.backend,
          unchanged_state: true,
          pick,
          mesh_batches: capabilities.mesh_batches,
          local_shadows: capabilities.local_shadows,
          morphs: capabilities.morphs,
        },
        null,
        2,
      );
    } finally {
      simulation.free();
    }
  }
  for (const test of cases) {
    const button = document.createElement('button');
    button.textContent = test.name;
    button.addEventListener('click', () =>
      render(test).catch((error) => {
        result.textContent = String(error);
      }),
    );
    controls.append(button);
  }
  await render(cases[1]);
} catch (error) {
  result.textContent = String(error);
  console.error(error);
}
