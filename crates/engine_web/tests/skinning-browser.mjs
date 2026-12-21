// Real GPU regression: two independently deformed actors share one GLB and receive shadows.
// Run after scripts/build-web.sh. Uses the installed Chrome/GPU by default; no software fallback.
import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
import { createHash } from 'node:crypto';
import { resolve } from 'node:path';
import { launchBrowser, staticServer } from '../../../scripts/browser/performance-browser.mjs';

const output = resolve(process.env.SKIN_TEST_OUTPUT || 'test-results/characters/gpu');
await mkdir(output, { recursive: true });
const chunks = [],
  views = [],
  accessors = [];
let size = 0;
function accessor(values, Type, type, componentType, extra = {}) {
  const bytes = Buffer.from(new Type(values).buffer);
  views.push({ buffer: 0, byteOffset: size, byteLength: bytes.length });
  chunks.push(bytes);
  size += bytes.length;
  const padding = (4 - (size % 4)) % 4;
  chunks.push(Buffer.alloc(padding));
  size += padding;
  const width = { SCALAR: 1, VEC3: 3, VEC4: 4 }[type];
  accessors.push({
    bufferView: views.length - 1,
    componentType,
    type,
    count: values.length / width,
    ...extra,
  });
  return accessors.length - 1;
}
const position = accessor(
  [-0.5, 0, 0, 0.5, 0, 0, 0.5, 2, 0, -0.5, 2, 0],
  Float32Array,
  'VEC3',
  5126,
  { min: [-0.5, 0, 0], max: [0.5, 2, 0] },
);
const normal = accessor([0, 0, 1, 0, 0, 1, 0, 0, 1, 0, 0, 1], Float32Array, 'VEC3', 5126);
const joints = accessor(
  [0, 1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0],
  Uint16Array,
  'VEC4',
  5123,
);
const weights = accessor(
  [0.75, 0.25, 0, 0, 0.75, 0.25, 0, 0, 0.25, 0.75, 0, 0, 0.25, 0.75, 0, 0],
  Float32Array,
  'VEC4',
  5126,
);
const indices = accessor([0, 1, 2, 0, 2, 3], Uint16Array, 'SCALAR', 5123);
const document = {
  asset: { version: '2.0' },
  scene: 0,
  scenes: [{ nodes: [0, 1, 2] }],
  nodes: [{ mesh: 0, skin: 0 }, {}, {}],
  skins: [{ joints: [1, 2] }],
  meshes: [
    {
      primitives: [
        {
          attributes: { POSITION: position, NORMAL: normal, JOINTS_0: joints, WEIGHTS_0: weights },
          indices,
          material: 0,
        },
      ],
    },
  ],
  materials: [
    { doubleSided: true, pbrMetallicRoughness: { metallicFactor: 0, roughnessFactor: 0.6 } },
  ],
  buffers: [{ byteLength: size }],
  bufferViews: views,
  accessors,
};
let json = Buffer.from(JSON.stringify(document));
json = Buffer.concat([json, Buffer.alloc((4 - (json.length % 4)) % 4, 32)]);
const binary = Buffer.concat(chunks),
  glb = Buffer.alloc(28 + json.length + binary.length);
glb.write('glTF');
glb.writeUInt32LE(2, 4);
glb.writeUInt32LE(glb.length, 8);
glb.writeUInt32LE(json.length, 12);
glb.write('JSON', 16);
json.copy(glb, 20);
glb.writeUInt32LE(binary.length, 20 + json.length);
glb.write('BIN\0', 24 + json.length);
binary.copy(glb, 28 + json.length);
const id = createHash('sha256').update(glb).digest('hex');
const routes = new Map([
  [
    '/skin-test.html',
    {
      type: 'text/html',
      body: '<html><head><link rel="icon" href="data:,"></head><body style="margin:0"><canvas width="800" height="600" style="display:block;width:800px;height:600px"></canvas></body></html>',
    },
  ],
]);
const server = await staticServer(resolve('web'), { routes, compression: false });
const browser = await launchBrowser();
const results = [];
try {
  for (const backend of ['webgpu', 'webgl']) {
    const page = await browser.newPage({
      viewport: { width: 800, height: 600 },
      deviceScaleFactor: 1,
    });
    const errors = [];
    page.on('pageerror', (e) => errors.push(String(e)));
    page.on('console', (m) => {
      if (m.type() === 'error') errors.push(m.text());
    });
    await page.goto(server.url + '/skin-test.html');
    const result = await page.evaluate(
      async ({ backend, bytes, id }) => {
        const wasm = await import('/pkg/engine_web.js');
        await wasm.default();
        const canvas = document.querySelector('canvas');
        const renderer = await wasm.ArenaRenderer.create(canvas, backend);
        renderer.set_grid(false);
        renderer.set_gizmos(false);
        const metadata = JSON.parse(renderer.import_glb(id, new Uint8Array(bytes)));
        const uuid = (n) => '40000000-0000-4000-8000-' + n.toString().padStart(12, '0');
        const transform = (translation) => ({
          translation,
          rotation: [0, 0, 0, 1],
          scale: [1, 1, 1],
        });
        const scene = {
          schema_version: 1,
          id: uuid(99),
          label: 'GPU skin palette test',
          entities: {},
        };
        const entity = (n, parent, components) => {
          scene.entities[uuid(n)] = {
            label: 'Entity ' + n,
            parent: parent ? uuid(parent) : null,
            components,
          };
        };
        for (const [n, x, offset, color] of [
          [1, -3, 2, [0.9, 0.04, 0.01]],
          [11, 3, -2, [0.01, 0.12, 0.95]],
        ]) {
          entity(n + 3, null, { 'engine.transform3d@1': transform([x, 0, 0]) });
          entity(n, n + 3, {
            'engine.transform3d@1': transform([0, 0, 0]),
            'engine.mesh@1': { asset: id, node_index: 0 },
            'engine.skin@1': { skin_index: 0, joints: [uuid(n + 1), uuid(n + 2)] },
            'engine.material@1': { color, roughness: 0.6, metallic: 0 },
          });
          entity(n + 1, n + 3, { 'engine.transform3d@1': transform([0, 0, 0]) });
          entity(n + 2, n + 3, { 'engine.transform3d@1': transform([offset, 0, 0]) });
        }
        entity(30, null, {
          'engine.transform3d@1': { ...transform([0, -0.1, 0]), scale: [14, 0.1, 8] },
          'engine.shape@1': { kind: 'box', color: [0.6, 0.6, 0.6] },
        });
        const simulation = new wasm.WasmSimulation(JSON.stringify(scene), 17);
        const camera = {
          ...JSON.parse(renderer.camera_json()),
          target: [0, 1, 0],
          yaw: 0,
          pitch: 0.55,
          projection: 'orthographic',
          ortho_height: 6,
          distance: 12,
        };
        renderer.frame_entity(simulation, uuid(4));
        const rootFrame = JSON.parse(renderer.camera_json());
        renderer.set_camera(JSON.stringify(camera));
        const capture = () => {
          renderer.draw(simulation);
          const copy = document.createElement('canvas');
          copy.width = 800;
          copy.height = 600;
          const ctx = copy.getContext('2d');
          ctx.drawImage(canvas, 0, 0);
          return ctx.getImageData(0, 0, 800, 600).data;
        };
        capture();
        await new Promise((r) => setTimeout(r, 120));
        const pixels = capture();
        const colors = {
          red: { min: 800, max: 0, count: 0 },
          blue: { min: 800, max: 0, count: 0 },
        };
        for (let p = 0; p < pixels.length; p += 4) {
          const [r, g, b] = pixels.slice(p, p + 3),
            x = (p / 4) % 800;
          const color =
            r > 70 && r > g * 1.5 && r > b * 1.5
              ? colors.red
              : b > 70 && b > r * 1.5 && b > g * 1.3
                ? colors.blue
                : null;
          if (color) {
            color.min = Math.min(color.min, x);
            color.max = Math.max(color.max, x);
            color.count++;
          }
        }
        renderer.set_environment('{"shadows":false}');
        const unshadowed = capture();
        let shadowPixels = 0;
        const shadowProbes = { left: 0, right: 0 };
        for (let p = 0; p < pixels.length; p += 4) {
          if (
            Math.abs(pixels[p] - unshadowed[p]) +
              Math.abs(pixels[p + 1] - unshadowed[p + 1]) +
              Math.abs(pixels[p + 2] - unshadowed[p + 2]) <=
            30
          )
            continue;
          shadowPixels++;
          const x = (p / 4) % 800,
            y = Math.floor(p / 4 / 800);
          // These ground-only regions follow the opposite skinned top-vertex translations.
          // Rest-pose shadows or reuse of the other actor's palette cannot reach both probes.
          if (x >= 330 && x <= 400 && y >= 342 && y <= 355) shadowProbes.left++;
          if (x >= 710 && x <= 725 && y >= 342 && y <= 350) shadowProbes.right++;
        }
        renderer.set_environment('{"shadows":true}');
        capture();
        const pickY = 0.5; // At target height1; each deformed panel's center has X=+-2.
        const result = {
          backend,
          metadata,
          colors,
          shadowPixels,
          shadowProbes,
          rootFrame,
          bounds: [
            JSON.parse(renderer.entity_bounds_json(simulation, uuid(1))),
            JSON.parse(renderer.entity_bounds_json(simulation, uuid(11))),
          ],
          picks: [renderer.pick(simulation, 0.25, pickY), renderer.pick(simulation, 0.75, pickY)],
          caps: JSON.parse(renderer.capabilities_json()),
        };
        window.skinTest = { renderer, simulation };
        return result;
      },
      { backend, bytes: [...glb], id },
    );
    await page.screenshot({ path: resolve(output, backend + '.png') });
    await writeFile(
      resolve(output, backend + '.json'),
      JSON.stringify({ result, errors }, null, 2) + '\n',
    );
    assert.deepEqual(errors, [], 'GPU validation/browser errors');
    assert.equal(result.metadata.skins, 1);
    assert.equal(result.caps.skinning.last_draws, 2);
    assert.deepEqual(result.bounds[0].min, [-3, 0, 0]);
    assert.deepEqual(result.bounds[0].max, [-1, 2, 0]);
    assert.deepEqual(result.bounds[1].min, [1, 0, 0]);
    assert.deepEqual(result.bounds[1].max, [3, 2, 0]);
    assert.equal(result.picks[0], '40000000-0000-4000-8000-000000000001');
    assert.equal(result.picks[1], '40000000-0000-4000-8000-000000000011');
    assert.ok(
      result.colors.red.count > 500 &&
        result.colors.red.min >= 95 &&
        result.colors.red.max <= 305 &&
        result.colors.red.max - result.colors.red.min > 170,
      JSON.stringify(result.colors),
    );
    assert.ok(
      result.colors.blue.count > 500 &&
        result.colors.blue.min >= 495 &&
        result.colors.blue.max <= 705 &&
        result.colors.blue.max - result.colors.blue.min > 170,
      JSON.stringify(result.colors),
    );
    assert.ok(result.shadowPixels > 100, 'Skinned actors must cast visible shadows');
    assert.ok(
      result.shadowProbes.left > 40 && result.shadowProbes.right > 10,
      JSON.stringify(result.shadowProbes),
    );
    assert.ok(
      Math.abs(result.rootFrame.target[0] + 2) < 0.01,
      'Root framing must include skinned descendants',
    );
    results.push(result);
    await page.close();
  }
  await writeFile(
    resolve(output, 'report.json'),
    JSON.stringify({ ok: true, browser: browser.version(), results }, null, 2) + '\n',
  );
  console.log(JSON.stringify({ ok: true, output, results }, null, 2));
} finally {
  await browser.close();
  await server.close();
}
