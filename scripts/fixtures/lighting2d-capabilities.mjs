// Public isolated editor/renderer APIs. No live game, authored writes or audio device.
import init, { initialize, WasmSimulation, ArenaRenderer } from '/pkg/engine_web.js';
const canvas = document.querySelector('#canvas');
const result = document.querySelector('#result');
const id = (n) => `e4200000-0000-4000-8000-${String(n).padStart(12, '0')}`;
const transform = (translation = [0, 0, 0], rotation = [0, 0, 0, 1], scale = [1, 1, 1]) => ({
  translation,
  rotation,
  scale,
});
const entity = (n, components, parent = null) => [
  id(n),
  { label: `Lighting fixture ${n}`, parent, components },
];
const polygon = [
  [-0.2, -1.2],
  [0.2, -1.2],
  [0.2, 1.2],
  [-0.2, 1.2],
];
const check = (value, message) => {
  if (!value) throw new Error(message);
};
const records = [];
let reportMetadata = {};
let reportUrl;
function publishReport(metadata) {
  reportMetadata = metadata;
  const complete = { ...metadata, records };
  const compact = {
    ...metadata,
    records: records.map((record) => ({
      name: record.name,
      samples: record.samples,
      before_state_hash: record.before.state_hash,
      after_state_hash: record.after.state_hash,
      exact_unchanged: record.exact_unchanged,
    })),
  };
  result.textContent = JSON.stringify(compact, null, 2);
  const download = document.querySelector('#download');
  const nextUrl = URL.createObjectURL(
    new Blob([JSON.stringify(complete, null, 2)], { type: 'application/json' }),
  );
  download.href = nextUrl;
  download.download = `lighting2d-${metadata.backend || 'failed'}-complete.json`;
  download.hidden = false;
  if (reportUrl) URL.revokeObjectURL(reportUrl);
  reportUrl = nextUrl;
}
async function hash(bytes) {
  return [...new Uint8Array(await crypto.subtle.digest('SHA-256', bytes))]
    .map((byte) => byte.toString(16).padStart(2, '0'))
    .join('');
}
try {
  await init();
  initialize();
  const backend = new URL(location.href).searchParams.get('backend') || 'webgpu';
  const renderer = await ArenaRenderer.create(canvas, backend);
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
      fog_density: 0,
      shadows: false,
      exposure: 1,
    }),
  );
  const textureCanvas = document.createElement('canvas');
  textureCanvas.width = textureCanvas.height = 4;
  const painter = textureCanvas.getContext('2d');
  painter.fillStyle = '#ffffff';
  painter.fillRect(0, 0, 4, 4);
  const bytes = new Uint8Array(
    await (await new Promise((resolve) => textureCanvas.toBlob(resolve))).arrayBuffer(),
  );
  const texture = await hash(bytes);
  renderer.import_texture(texture, bytes);
  const program = new TextEncoder().encode(
    JSON.stringify({
      format: 'engine-material-program',
      version: 1,
      label: 'Unlit red emission',
      parameters: {},
      textures: {},
      source:
        'fn material_effect(input: MaterialInput) -> MaterialOutput { var output = material_default(input); output.emission = vec3<f32>(0.3, 0.0, 0.0); return output; }',
    }),
  );
  const programId = await hash(program);
  await renderer.import_material_program(programId, program);
  function scene(options = {}) {
    const receiver = options.legacy
      ? {}
      : { 'engine.light2d_receiver@1': { mask: options.receiverMask ?? 1 } };
    const entries = [
      entity(1, {
        'engine.transform3d@1': transform(),
        'engine.sprite@1': { texture, size: [10, 7], tint: [0.6, 0.6, 0.6, 1] },
        ...receiver,
        ...(options.emission ? { 'engine.surface@1': { program: programId } } : {}),
      }),
      entity(2, {
        'engine.transform3d@1': transform([-3, 0, 0]),
        'engine.light2d@1': {
          color: [1, 0.8, 0.6],
          intensity: 2,
          radius: 10,
          enabled: options.light ?? true,
          receiver_mask: 1,
          shadow_mask: options.shadowMask ?? 1,
          min_layer: options.minLayer ?? -32768,
          max_layer: 32767,
        },
      }),
      entity(3, {
        'engine.light2d_environment@1': { ambient: options.ambient ?? [0.03, 0.03, 0.03] },
      }),
      entity(4, {
        'engine.transform3d@1': transform(options.moved ? [0, 4, 0] : [0, 0, 0]),
        'engine.light2d_occluder@1': {
          vertices: polygon,
          enabled: options.occluder ?? true,
          mask: options.occluderMask ?? 1,
        },
      }),
      entity(5, {
        'engine.transform3d@1': transform([-3, 2.8, 1]),
        'engine.sprite@1': { texture, size: [2, 0.8], tint: [0.2, 0.4, 0.7, 1], layer: 2 },
      }),
      entity(6, {
        'engine.transform3d@1': transform([1, 3, 0]),
        'engine.tilemap@1': {
          texture,
          tile_size: [2, 1],
          atlas_columns: 1,
          atlas_rows: 1,
          columns: 1,
          tiles: [0],
          layer: 1,
          tint: [0.6, 0.6, 0.6, 1],
        },
        ...receiver,
      }),
    ];
    if (options.parent || options.baked) {
      const angle = 0.25;
      const sx = 1.5,
        sy = 0.8;
      if (options.parent) {
        entries.push(
          entity(7, {
            'engine.transform3d@1': transform(
              [0.2, 0.1, 0],
              [0, 0, Math.sin(angle / 2), Math.cos(angle / 2)],
              [sx, sy, 1],
            ),
          }),
        );
        entries[3][1].parent = id(7);
      } else {
        entries[3][1].components['engine.light2d_occluder@1'].vertices = polygon.map(([x, y]) => [
          0.2 + Math.cos(angle) * x * sx - Math.sin(angle) * y * sy,
          0.1 + Math.sin(angle) * x * sx + Math.cos(angle) * y * sy,
        ]);
      }
    }
    return {
      schema_version: 1,
      id: id(999),
      label: 'Isolated 2D lighting',
      entities: Object.fromEntries(entries),
    };
  }
  const readback = document.createElement('canvas');
  readback.width = 640;
  readback.height = 480;
  const context = readback.getContext('2d', { willReadFrequently: true });
  async function capture(name, options) {
    const sim = WasmSimulation.editor(JSON.stringify(scene(options)), 17);
    try {
      const before = sim.state_json();
      await renderer.prepare_scene_render_pipeline(sim);
      renderer.draw(sim);
      await new Promise(requestAnimationFrame);
      renderer.draw(sim);
      context.clearRect(0, 0, 640, 480);
      context.drawImage(canvas, 0, 0);
      const pixels = context.getImageData(0, 0, 640, 480).data;
      function point(x, y) {
        const at = (Math.round(240 - y * 60) * 640 + Math.round(320 + x * 60)) * 4;
        return [...pixels.slice(at, at + 4)];
      }
      const samples = {
        shadow: point(2, 0),
        lit: point(-2, 0),
        tile: point(2, 2.5),
        legacy: point(-3, 2.8),
        emission: point(2, 0),
      };
      const after = sim.state_json();
      check(before === after, `${name}: draw/pick mutated complete simulation state`);
      const pick = renderer.pick(sim, 0.5, 0.5);
      const afterPicking = sim.state_json();
      check(before === afterPicking, `${name}: picking mutated state`);
      const record = {
        name,
        samples,
        before: JSON.parse(before),
        after: JSON.parse(after),
        exact_unchanged: before === after && before === afterPicking,
        pick,
        capabilities: JSON.parse(renderer.capabilities_json()),
      };
      records.push(record);
      return record;
    } finally {
      sim.free();
    }
  }
  const shadow = await capture('shadow', {});
  const clear = await capture('disabled occluder', { occluder: false });
  const moved = await capture('moved occluder', { moved: true });
  const mask = await capture('occluder mask excluded', { occluderMask: 2 });
  const noShadows = await capture('light shadow mask zero', { shadowMask: 0 });
  const dark = await capture('disabled light', { light: false });
  const excluded = await capture('receiver mask excluded', { receiverMask: 2 });
  const layer = await capture('layer excluded', { minLayer: 2 });
  const legacy = await capture('legacy bright environment', { ambient: [1, 1, 1] });
  const parent = await capture('composed parent', { parent: true });
  const baked = await capture('equivalent world polygon', { baked: true });
  const emission = await capture('program emission in shadow', {
    emission: true,
    light: false,
    ambient: [0, 0, 0],
  });
  const brightness = (sample) => sample.slice(0, 3).reduce((sum, value) => sum + value, 0);
  const same = (a, b) => a.every((value, index) => Math.abs(value - b[index]) <= 2);
  check(
    brightness(clear.samples.shadow) > brightness(shadow.samples.shadow) + 100,
    'Polygon did not darken receiver',
  );
  check(
    brightness(shadow.samples.lit) > brightness(dark.samples.lit) + 100,
    'Point light did not illuminate sprite',
  );
  check(
    brightness(shadow.samples.tile) > brightness(dark.samples.tile) + 100,
    'Point light did not illuminate tilemap',
  );
  for (const record of [moved, mask, noShadows])
    check(
      same(record.samples.shadow, clear.samples.shadow),
      `${record.name}: shadow filtering failed`,
    );
  for (const record of [excluded, layer])
    check(same(record.samples.lit, dark.samples.lit), `${record.name}: receiver filtering failed`);
  check(
    same(legacy.samples.legacy, shadow.samples.legacy),
    'Legacy unlit sprite changed with ambient',
  );
  check(
    same(parent.samples.shadow, baked.samples.shadow),
    'Composed polygon differs from world-space equivalent',
  );
  check(
    emission.samples.emission[0] > 60 &&
      emission.samples.emission[1] < 5 &&
      emission.samples.emission[2] < 5,
    'Material program emission was attenuated by lighting',
  );
  check(shadow.capabilities.lighting2d.active_edges === 4, 'Occluder count not reported');
  for (const [label, options] of [
    ['Shadows', {}],
    ['Occluder disabled', { occluder: false }],
    ['Parent transform', { parent: true }],
    ['Emission', { emission: true }],
  ]) {
    const button = document.createElement('button');
    button.textContent = label;
    button.onclick = async () => {
      try {
        await capture(label, options);
        publishReport(reportMetadata);
      } catch (error) {
        publishReport({ ...reportMetadata, passed: false, error: String(error.stack || error) });
      }
    };
    document.querySelector('#controls').append(button);
  }
  await capture('display', {});
  publishReport({ passed: true, backend, actualBackend: shadow.capabilities.backend, checks: 12 });
} catch (error) {
  publishReport({ passed: false, error: String(error.stack || error) });
  console.error(error);
}
