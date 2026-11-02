// Palette/toon runtime triangle and existing instance GPU pixels; no project or build cache creation.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { argumentsMap, launchBrowser, staticServer } from './performance-browser.mjs';
const options = argumentsMap();
assert(
  options.has('output'),
  'Use --output NEW_DIRECTORY [--baseline] [--reference BASELINE/report.json]',
);
const output = resolve(String(options.get('output')));
await mkdir(output, { recursive: false });
const toonCases = JSON.parse(await readFile('scripts/fixtures/toon-cases.json', 'utf8'));
const assetFiles = [
  'scripts/fixtures/toon-palette.png',
  'test-assets/environment/warm.png',
  'test-assets/instances/cube.glb',
  'test-assets/instances/pile.instances',
];
const assetRoutes = await Promise.all(
  assetFiles.map(async (p) => {
    const bytes = await readFile(p);
    return [`/assets/${shaAsset(bytes)}`, { type: 'application/octet-stream', body: bytes }];
  }),
);
function shaAsset(bytes) {
  return createHash('sha256').update(bytes).digest('hex');
}
const fixture = JSON.parse(await readFile('scripts/fixtures/unlit-material.json', 'utf8'));
const owner = Object.keys(fixture.entities)[0];
const sha = (bytes) => createHash('sha256').update(bytes).digest('hex');
const web = resolve(String(options.get('web') || 'web'));
const artifacts = ['pkg/engine_web.js', 'pkg/engine_web_bg.wasm', 'player-runtime.js'];
const identities = async () =>
  Object.fromEntries(
    await Promise.all(artifacts.map(async (p) => [p, sha(await readFile(resolve(web, p)))])),
  );
const identity = await identities();
const reference = options.has('reference')
  ? JSON.parse(await readFile(String(options.get('reference')), 'utf8'))
  : null;
const texture = await readFile('test-assets/environment/warm.png');
const textureId = sha(texture);
const coolTexture = await readFile('test-assets/environment/cool.png');
const coolId = sha(coolTexture);
const server = await staticServer(web, {
  routes: new Map([
    ...assetRoutes,
    [`/assets/${coolId}`, { type: 'image/png', body: coolTexture }],
    [`/assets/${textureId}`, { type: 'image/png', body: texture }],
    [
      '/__unlit.html',
      {
        type: 'text/html',
        body: '<!doctype html><link rel="icon" href="data:,"><style>body{margin:0}canvas{display:block}</style><canvas width="192" height="192"></canvas>',
      },
    ],
  ]),
});
const colors = [
  [0.001, 0.004, 0.01],
  [0.03, 0.18, 0.5],
  [0.8, 0.02, 0.01],
  [0.01, 0.8, 0.02],
  [0.02, 0.01, 0.8],
  [0.2, 0.4, 0.7],
];
const encode = (x) => 255 * (x <= 0.0031308 ? 12.92 * x : 1.055 * x ** (1 / 2.4) - 0.055);
let browser;
const report = {
  passed: false,
  harness_sha256: sha(await readFile(new URL(import.meta.url))),
  build_identity: identity,
  texture_identity: { warm: textureId, cool: coolId },
  fixture_sha256: sha(await readFile('scripts/fixtures/toon-cases.json')),
  scope:
    'Actual GPU triangle pixels and checkpoint equality. Toon authored bands linear; palette textures sRGB decoded with alpha ignored. Center tolerance1.6 output codes covers binary16 radiance rounding and final sRGB8 conversion; all pixel comparisons within backend. HDR error budget includes binary16 radiance rounding plus final8-bit sRGB rounding; LDR error additionally includes linear UNORM8 rounding. No photometry or GPU timing claim.',
  results: [],
};
try {
  browser = await launchBrowser({
    software: options.has('software'),
    headed: options.has('headed'),
  });
  for (const backend of ['webgpu', 'webgl']) {
    const page = await browser.newPage();
    const errors = [];
    page.on('pageerror', (e) => errors.push(e.message));
    await page.goto(server.url + '/__unlit.html');
    await page.evaluate(async (backend) => {
      const wasm = await import('/pkg/engine_web.js');
      await wasm.default();
      wasm.initialize();
      const { loadRenderAssets } = await import('/player-runtime.js');
      const renderer = await wasm.ArenaRenderer.create(document.querySelector('canvas'), backend);
      renderer.resize(192, 192);
      renderer.set_grid(false);
      renderer.set_gizmos(false);
      renderer.set_camera(
        JSON.stringify({
          projection: 'orthographic',
          target: [0, 0, 0],
          yaw: 0,
          pitch: 0,
          distance: 8,
          ortho_height: 4,
          fov_y: 0.8,
          near: 0.05,
          far: 100,
        }),
      );
      window.lab = {
        async render({ scene, instances, burst, camera = {}, viewport = [192, 192] }) {
          const canvas = document.querySelector('canvas');
          canvas.width = viewport[0];
          canvas.height = viewport[1];
          renderer.resize(...viewport);
          const sim = wasm.WasmSimulation.editor(JSON.stringify(scene), 17);
          try {
            await loadRenderAssets(renderer, sim);
            renderer.set_camera(
              JSON.stringify({
                projection: 'orthographic',
                target: burst ? [0, 2, 0] : [0, 0, 0],
                yaw: instances || burst ? 0.5 : 0,
                pitch: instances || burst ? 0.3 : 0,
                distance: 8,
                ortho_height: burst ? 8 : 4,
                fov_y: 0.8,
                near: 0.05,
                far: 100,
                ...camera,
              }),
            );
            if (burst) sim.action_step(20, '{"actions":{}}');
            const saved = sim.checkpoint_json();
            const state = sim.state_json();
            renderer.draw(sim);
            const pick = renderer.pick(sim, 0.5, 0.5);
            const ray = renderer.pointer_ray(0.5, 0.5);
            if (saved !== sim.checkpoint_json() || state !== sim.state_json())
              throw Error('Draw/pick changed authoritative state');
            sim.restore_checkpoint(saved);
            renderer.draw(sim);
            if (saved !== sim.checkpoint_json()) throw Error('Restore changed checkpoint');
            const projected = JSON.parse(renderer.project_world_points('[[0,0,0]]'))[0];
            return {
              viewport,
              projected,
              projected_pick: renderer.pick(sim, projected[0], projected[1]),
              projected_ray: JSON.parse(renderer.pointer_ray(projected[0], projected[1])),
              mapping: JSON.parse(renderer.viewport_mapping_json()),
              camera: JSON.parse(renderer.camera_json()),
              pick,
              ray: JSON.parse(ray),
              capabilities: JSON.parse(renderer.capabilities_json()),
              checkpoint_exact: true,
            };
          } finally {
            sim.free();
          }
        },
        free() {
          renderer.free();
        },
      };
    }, backend);
    const run = { backend, cases: [] };
    report.results.push(run);
    async function render(name, mutate = () => {}, variant = {}) {
      const scene = structuredClone(variant.scene || fixture);
      mutate(
        scene.entities[owner]?.components || Object.values(scene.entities)[0].components,
        scene,
      );
      const result = await page.evaluate((input) => lab.render(input), { ...variant, scene });
      const png = await page
        .locator('canvas')
        .screenshot({ path: resolve(output, `${backend}-${name}.png`) });
      const rgba = await page.evaluate(async (bytes) => {
        const image = await createImageBitmap(
          await (await fetch('data:image/png;base64,' + bytes)).blob(),
        );
        const c = document.createElement('canvas');
        c.width = image.width;
        c.height = image.height;
        const ctx = c.getContext('2d');
        ctx.drawImage(image, 0, 0);
        return [...ctx.getImageData(0, 0, image.width, image.height).data];
      }, png.toString('base64'));
      const midpoint =
        (Math.floor(result.viewport[1] / 2) * result.viewport[0] +
          Math.floor(result.viewport[0] / 2)) *
        4;
      const center = rgba.slice(midpoint, midpoint + 3);
      const entry = { name, center, pixel_sha256: sha(Buffer.from(rgba)), ...result };
      run.cases.push(entry);
      return { rgba, ...entry };
    }
    const baseline = await render('default-omitted');
    if (reference)
      assert.equal(
        baseline.pixel_sha256,
        reference.results.find((r) => r.backend === backend).cases[0].pixel_sha256,
        'Omitted legacy rendering changed from pre-feature baseline',
      );
    const unlitBaseline = await render('unlit-baseline', (c) => {
      c['engine.material@1'].shading = 'unlit';
    });
    if (reference)
      assert.equal(
        unlitBaseline.pixel_sha256,
        reference.results.find((r) => r.backend === backend).cases[1].pixel_sha256,
        'Pre-toon unlit pixels changed',
      );
    if (!options.has('baseline')) {
      const captures = new Map();
      let uploadCount;
      for (const test of toonCases.cases) {
        const capture = await render(test.name, () => {}, test);
        captures.set(test.name, capture);
        const expected = test.expected_linear?.map(encode) || test.expected_srgb;
        if (expected)
          for (let channel = 0; channel < 3; channel++)
            assert(
              Math.abs(capture.center[channel] - expected[channel]) <= 1.6,
              `${backend} ${test.name} channel${channel}: ${capture.center[channel]} vs ${expected[channel]}`,
            );
        if (test.same) assert.equal(capture.pixel_sha256, captures.get(test.same).pixel_sha256);
        if (test.different)
          assert.notEqual(capture.pixel_sha256, captures.get(test.different).pixel_sha256);
        if (test.center_different)
          assert.notDeepEqual(capture.center, captures.get(test.center_different).center);
        if (test.instances) {
          assert.equal(capture.capabilities.mesh_batches.instances, 1300);
          assert.equal(capture.capabilities.mesh_batches.draw_batches, 1);
          uploadCount ??= capture.capabilities.instance_set_uploads;
          assert.equal(
            capture.capabilities.instance_set_uploads,
            uploadCount,
            'Material row edits must reuse immutable instance transform buffer',
          );
        } else if (test.burst) assert.equal(capture.capabilities.instance_bursts[0].live, 24);
        else {
          assert.equal(capture.pick, owner);
          assert.deepEqual(capture.ray, baseline.ray);
        }
      }
      assert.notEqual(
        captures.get('instances-row0').pixel_sha256,
        captures.get('instances-row1').pixel_sha256,
      );
      run.static_transform_uploads = uploadCount;
      const snap = (c, enabled = true) => {
        enabled = typeof enabled === 'boolean' ? enabled : true;
        c['engine.material@1'].shading = 'unlit';
        c['engine.render_pipeline@1'] = {
          hdr: 'required',
          resolution: { size: [48, 48], filter: 'nearest', fit: 'contain', snap_camera: enabled },
          post: { tone_mapping: 'none', fxaa: false },
          environment: { clear_color: [0, 0, 0], fog_density: 0 },
        };
      };
      const origin = await render('snap-origin', snap);
      const subpixel = await render('snap-subpixel', snap, { camera: { target: [0.01, 0, 0] } });
      const boundary = await render('snap-one-pixel', snap, { camera: { target: [0.09, 0, 0] } });
      assert.equal(origin.pixel_sha256, subpixel.pixel_sha256);
      assert(Math.abs(subpixel.camera.target[0] - 0.01) < 1e-8);
      assert.equal(subpixel.mapping.camera_snap.applied, true);
      assert(Math.abs(subpixel.mapping.camera_snap.world_step - 4 / 48) < 1e-6);
      for (let y = 0; y < 192; y++)
        for (let x = 0; x < 188; x++)
          for (let channel = 0; channel < 4; channel++)
            assert.equal(
              boundary.rgba[(y * 192 + x) * 4 + channel],
              origin.rgba[(y * 192 + x + 4) * 4 + channel],
            );
      assert(Math.abs(boundary.projected[0] - (0.5 - 1 / 48)) < 1e-6);
      assert.deepEqual(origin.capabilities.render_targets, subpixel.capabilities.render_targets);
      const resized = await render('snap-resized', snap, {
        camera: { target: [0.09, 0, 0] },
        viewport: [240, 192],
      });
      assert.equal(resized.projected_pick, owner);
      assert(Math.abs(resized.projected_ray.origin[0]) < 1e-5);
      assert(Math.abs(resized.projected_ray.origin[1]) < 1e-5);
      const moved = await render('snap-moving-object', (c) => {
        snap(c);
        c['engine.transform3d@1'].translation = [0.013, 0, 0];
      });
      assert(moved.checkpoint_exact);
      const perspective = await render('snap-perspective', snap, {
        camera: { projection: 'perspective', target: [0.013, 0, 0] },
      });
      const perspectiveOff = await render('snap-perspective-disabled', (c) => snap(c, false), {
        camera: { projection: 'perspective', target: [0.013, 0, 0] },
      });
      assert.equal(perspective.pixel_sha256, perspectiveOff.pixel_sha256);
      assert.deepEqual(perspective.projected, perspectiveOff.projected);
      assert.deepEqual(perspective.ray, perspectiveOff.ray);
      assert.equal(perspective.mapping.camera_snap.reason, 'unsupported_projection');
      run.camera_snap = {
        subpixel_exact: true,
        boundary_one_internal_pixel: true,
        resize_project_pick_ray_agree: true,
        perspective_noop: true,
        authored_transform_checkpoint_unchanged: true,
      };
    }
    assert.deepEqual(errors, []);
    await page.evaluate(() => lab.free());
    await page.close();
  }
  assert.deepEqual(await identities(), identity, 'Artifacts changed during proof');
  report.passed = true;
  await writeFile(resolve(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
  console.log(JSON.stringify({ passed: true, output, baseline: options.has('baseline') }));
} finally {
  await browser?.close();
  await server.close();
}
