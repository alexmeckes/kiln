// Depth-aware outline GPU pixels and unchanged legacy baselines; no project or build cache creation.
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
const outlineFixture = JSON.parse(await readFile('scripts/fixtures/outline-material.json', 'utf8'));
const toonCases = JSON.parse(await readFile('scripts/fixtures/toon-cases.json', 'utf8'));
const assetFiles = [
  'scripts/fixtures/toon-palette.png',
  'scripts/fixtures/outline-cutout.png',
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
const cutoutId = sha(await readFile('scripts/fixtures/outline-cutout.png'));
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
  asset_identity: Object.fromEntries(
    assetFiles.map((path, index) => [path, assetRoutes[index][0].slice(8)]),
  ),
  legacy_fixture_sha256: sha(await readFile('scripts/fixtures/unlit-material.json')),
  toon_fixture_sha256: sha(await readFile('scripts/fixtures/toon-cases.json')),
  fixture_sha256: sha(await readFile('scripts/fixtures/outline-material.json')),
  scope:
    'Actual GPU outward square-radius outlines measured in internal pixels; unchanged legacy PBR/unlit/toon/snap hashes, complete checkpoint equality and exact restored states. Outline colors linear before explicit post; screenshots compared within backend. No image-quality or performance claim.',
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
      let renderer = await wasm.ArenaRenderer.create(document.querySelector('canvas'), backend);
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
        async render({
          scene,
          instances,
          burst,
          camera = {},
          viewport = [192, 192],
          probe = [0.5, 0.5],
          reconstruct = false,
        }) {
          const canvas = document.querySelector('canvas');
          if (reconstruct) {
            renderer.free();
            renderer = await wasm.ArenaRenderer.create(canvas, backend);
            renderer.set_grid(false);
            renderer.set_gizmos(false);
          }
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
              probe_pick: renderer.pick(sim, ...probe),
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
      const toon = await render(
        'boundary',
        () => {},
        toonCases.cases.find((c) => c.name === 'boundary'),
      );
      const snapScene = structuredClone(fixture);
      const snapComponents = snapScene.entities[owner].components;
      snapComponents['engine.material@1'].shading = 'unlit';
      snapComponents['engine.render_pipeline@1'] = {
        hdr: 'required',
        resolution: { size: [48, 48], filter: 'nearest', fit: 'contain', snap_camera: true },
        post: { tone_mapping: 'none', fxaa: false },
        environment: { clear_color: [0, 0, 0], fog_density: 0 },
      };
      const snap = await render('snap-origin', () => {}, { scene: snapScene });
      if (reference)
        for (const capture of [toon, snap])
          assert.equal(
            capture.pixel_sha256,
            reference.results
              .find((r) => r.backend === backend)
              .cases.find((c) => c.name === capture.name).pixel_sha256,
            'Legacy toon/snap disabled outline image changed',
          );
      const outline = (c, width, color = [1, 0, 1]) => {
        c['engine.material@1'].outline = { color, width };
      };
      const pixel = (capture, x, y) =>
        capture.rgba.slice(
          (y * capture.viewport[0] + x) * 4,
          (y * capture.viewport[0] + x + 1) * 4,
        );
      const plain = await render('plain', () => {}, { scene: outlineFixture });
      const rowBounds = (capture) => {
        const xs = [];
        for (let x = 0; x < capture.viewport[0]; x++)
          if (
            pixel(capture, x, 96)
              .slice(0, 3)
              .some((v) => v !== 0)
          )
            xs.push(x);
        return [xs[0], xs.at(-1)];
      };
      const bounds = rowBounds(plain);
      const dilationOracle = (source, actual, radius) => {
        const mask = Array.from({ length: 4096 }, (_, index) =>
          pixel(source, (index % 64) * 3 + 1, Math.floor(index / 64) * 3 + 1)
            .slice(0, 3)
            .some((v) => v !== 0),
        );
        for (let y = 0; y < 64; y++)
          for (let x = 0; x < 64; x++) {
            let ring = false;
            if (!mask[y * 64 + x])
              for (let dy = -radius; dy <= radius; dy++)
                for (let dx = -radius; dx <= radius; dx++) {
                  const sx = x + dx,
                    sy = y + dy;
                  if (sx >= 0 && sx < 64 && sy >= 0 && sy < 64 && mask[sy * 64 + sx]) ring = true;
                }
            for (let dy = 0; dy < 3; dy++)
              for (let dx = 0; dx < 3; dx++)
                assert.deepEqual(
                  pixel(actual, x * 3 + dx, y * 3 + dy),
                  ring ? [255, 0, 255, 255] : pixel(source, x * 3 + dx, y * 3 + dy),
                  `Chebyshev oracle radius${radius} at${x},${y}`,
                );
          }
      };

      let allocationCount;
      let reconstructionReference;
      let width4Reference;
      for (const width of [1, 2, 4]) {
        const edged = await render(`width-${width}`, (c) => outline(c, width), {
          scene: outlineFixture,
          probe: [(bounds[0] - 0.5) / 192, 0.5],
        });
        assert.equal(
          edged.probe_pick,
          '',
          'Outline-only pixels cannot acquire geometric pick authority',
        );
        assert(
          edged.capabilities.render_pipeline.active_target_bytes >
            plain.capabilities.render_pipeline.active_target_bytes,
        );
        allocationCount ??= edged.capabilities.render_targets.target_allocations;
        assert.equal(
          edged.capabilities.render_targets.target_allocations,
          allocationCount,
          'Style changed target allocation',
        );
        if (width === 2) reconstructionReference = edged;
        if (width === 4) width4Reference = edged;
        dilationOracle(plain, edged, width);
        const outer = rowBounds(edged);
        assert.deepEqual(outer, [bounds[0] - width * 3, bounds[1] + width * 3]);
        for (let x = bounds[0]; x <= bounds[1]; x++)
          assert.deepEqual(
            pixel(edged, x, 96),
            pixel(plain, x, 96),
            'Outline must preserve surface interior',
          );
        for (let x = outer[0]; x < bounds[0]; x++)
          assert.deepEqual(pixel(edged, x, 96), [255, 0, 255, 255]);
        assert.equal(edged.pick, plain.pick);
        assert.deepEqual(edged.ray, plain.ray);
      }
      const reconstructed = await render('reconstructed-outline', (c) => outline(c, 2), {
        scene: outlineFixture,
        reconstruct: true,
      });
      assert.equal(
        reconstructed.pixel_sha256,
        reconstructionReference.pixel_sha256,
        'Reconstructed renderer must rebuild the same outline resources and pixels',
      );
      const withOccluder = (c, scene) => {
        const occluder = structuredClone(scene.entities[owner]);
        delete occluder.components['engine.render_pipeline@1'];
        occluder.components['engine.transform3d@1'].translation = [0.75, 0, 0.5];
        occluder.components['engine.transform3d@1'].scale = [1, 1, 0.1];
        occluder.components['engine.material@1'] = {
          color: [0.1, 0.1, 0.8],
          roughness: 0.8,
          metallic: 0,
          shading: 'unlit',
        };
        scene.entities['e5000000-0000-4000-8000-000000000002'] = occluder;
      };
      const occludedPlain = await render('occluded-plain', withOccluder, { scene: outlineFixture });
      const occludedEdge = await render(
        'occluded-edge',
        (c, scene) => {
          withOccluder(c, scene);
          outline(c, 4);
        },
        { scene: outlineFixture },
      );
      for (let y = 84; y < 108; y++)
        for (let x = 120; x < 144; x++)
          assert.deepEqual(
            pixel(occludedEdge, x, y),
            pixel(occludedPlain, x, y),
            'Outline leaked through closer opaque geometry',
          );
      assert.deepEqual(
        pixel(width4Reference, 150, 96),
        [255, 0, 255, 255],
        'Reference ROI must be outline-only',
      );
      assert(pixel(occludedPlain, 150, 96)[2] > 200, 'Reference ROI must contain foreground face');
      for (const mode of ['sorted', 'weighted']) {
        const blended = await render(
          `foreground-blend-${mode}`,
          (c, scene) => {
            withOccluder(c, scene);
            outline(c, 4);
            c['engine.render_pipeline@1'].transparency = mode;
            Object.assign(
              scene.entities['e5000000-0000-4000-8000-000000000002'].components[
                'engine.material@1'
              ],
              { alpha_mode: 'blend', opacity: 0.5 },
            );
          },
          { scene: outlineFixture },
        );
        const actual = pixel(blended, 150, 96);
        const errors = [0.55, 0.05, 0.9].map((value, channel) => {
          const expected = encode(value);
          const error = Math.abs(actual[channel] - expected);
          assert(
            error <= 1.6,
            `${backend} ${mode} foreground blend channel${channel}: ${actual[channel]} vs ${expected}`,
          );
          return { actual: actual[channel], expected, error, format_bound: 1.6 };
        });
        run.cases.at(-1).foreground_over_outline_errors = errors;
      }
      const overlapping = await render(
        'overlapping-styles',
        (c, scene) => {
          withOccluder(c, scene);
          outline(c, 2);
          scene.entities['e5000000-0000-4000-8000-000000000002'].components[
            'engine.material@1'
          ].color = [0.2, 0.4, 0.7];
          outline(scene.entities['e5000000-0000-4000-8000-000000000002'].components, 2, [0, 1, 1]);
        },
        { scene: outlineFixture },
      );
      let magenta = 0,
        cyan = 0;
      for (let i = 0; i < overlapping.rgba.length; i += 4) {
        if (
          overlapping.rgba[i] === 255 &&
          overlapping.rgba[i + 1] === 0 &&
          overlapping.rgba[i + 2] === 255
        )
          magenta++;
        if (
          overlapping.rgba[i] === 0 &&
          overlapping.rgba[i + 1] === 255 &&
          overlapping.rgba[i + 2] === 255
        )
          cyan++;
      }
      assert(magenta > 0 && cyan > 0, 'Distinct owner outline styles must coexist');
      const resizedPlain = await render('resized-plain', () => {}, {
        scene: outlineFixture,
        viewport: [256, 192],
      });
      const resized = await render('resized-low-resolution', (c) => outline(c, 2), {
        scene: outlineFixture,
        viewport: [256, 192],
      });
      assert.deepEqual(resized.mapping.internal, [64, 64]);
      const resizedBounds = rowBounds(resizedPlain);
      assert.deepEqual(rowBounds(resized), [resizedBounds[0] - 8, resizedBounds[1] + 8]);
      assert.equal(resized.projected_pick, owner);
      assert(resized.checkpoint_exact);
      for (const mode of ['mask', 'blend']) {
        const material = (c) => {
          Object.assign(c['engine.material@1'], {
            color_texture: cutoutId,
            alpha_mode: mode,
            alpha_cutoff: 0.5,
            opacity: mode === 'blend' ? 0.4 : 1,
          });
        };
        const without = await render(`${mode}-plain`, material, { scene: outlineFixture });
        const edged = await render(
          `${mode}-outline`,
          (c) => {
            material(c);
            outline(c, 2);
          },
          { scene: outlineFixture },
        );
        assert.equal(edged.pick, without.pick);
        assert.deepEqual(edged.ray, without.ray);
        if (mode === 'blend')
          assert.equal(edged.pixel_sha256, without.pixel_sha256, 'Blend outlines are dormant');
        else {
          assert.notEqual(edged.pixel_sha256, without.pixel_sha256);
          dilationOracle(without, edged, 2);
          assert.deepEqual(
            pixel(edged, 96, 96),
            pixel(without, 96, 96),
            'Mask hole center was filled',
          );
        }
      }
      const maskedOccluder = (c, scene) => {
        withOccluder(c, scene);
        Object.assign(
          scene.entities['e5000000-0000-4000-8000-000000000002'].components['engine.material@1'],
          { alpha_mode: 'mask', alpha_cutoff: 0.5, color_texture: cutoutId },
        );
      };
      const maskedPlain = await render('masked-occluder-plain', maskedOccluder, {
        scene: outlineFixture,
      });
      const maskedEdge = await render(
        'masked-occluder-edge',
        (c, scene) => {
          maskedOccluder(c, scene);
          outline(c, 4);
        },
        { scene: outlineFixture },
      );
      for (let y = 76; y < 80; y++)
        for (let x = 144; x < 150; x++) {
          assert(
            pixel(maskedPlain, x, y)[2] > 100,
            'Masked occluder reference ROI must contain opaque foreground',
          );
          assert.deepEqual(
            pixel(maskedEdge, x, y),
            pixel(maskedPlain, x, y),
            'Outline leaked through masked opaque fragment',
          );
        }
      const instanceSource = JSON.parse(
        await readFile('test-assets/instances/instances.scene.json', 'utf8'),
      );
      const instanceOwner = Object.keys(instanceSource.entities)[0];
      const instanceVariant = (mode, width, color = [1, 0, 1]) => {
        const scene = structuredClone(instanceSource);
        const c = scene.entities[instanceOwner].components;
        c['engine.render_pipeline@1'] = structuredClone(
          outlineFixture.entities[owner].components['engine.render_pipeline@1'],
        );
        c['engine.material@1'] = {
          color: [0.2, 0.4, 0.7],
          roughness: 0.8,
          metallic: 0,
          shading: 'unlit',
          ...(width ? { outline: { width, color } } : {}),
        };
        c['engine.instance_set@1'].outline_ids = mode;
        return { scene, instances: true };
      };
      const instancePlain = await render(
        'instances-plain',
        () => {},
        instanceVariant('instance', 0),
      );
      const instanceWidth1 = await render(
        'instances-width1',
        () => {},
        instanceVariant('instance', 1),
      );
      const instanceWidth2 = await render(
        'instances-width2-style',
        () => {},
        instanceVariant('instance', 2, [0, 1, 1]),
      );
      assert.notEqual(instancePlain.pixel_sha256, instanceWidth1.pixel_sha256);
      assert.notEqual(instanceWidth1.pixel_sha256, instanceWidth2.pixel_sha256);
      assert.equal(
        instanceWidth1.capabilities.instance_set_uploads,
        instanceWidth2.capabilities.instance_set_uploads,
        'Outline style edit reuploaded static transforms',
      );
      assert.equal(instanceWidth2.capabilities.mesh_batches.draw_batches, 1);
      const entityOutline = await render(
        'instances-entity',
        () => {},
        instanceVariant('entity', 2, [0, 1, 1]),
      );
      assert.notEqual(entityOutline.pixel_sha256, instanceWidth2.pixel_sha256);
      const noneOutline = await render('instances-none', () => {}, instanceVariant('none', 2));
      assert.equal(
        noneOutline.pixel_sha256,
        instancePlain.pixel_sha256,
        'outline_ids none must suppress source identity',
      );
      const view = (size) => ({
        id: 'proof',
        size: [size, size],
        rect: [0, 0, 1, 1],
        opacity: 1,
        camera: {
          projection: 'orthographic',
          target: [0, 0, 0],
          yaw: 0,
          pitch: 0,
          distance: 8,
          ortho_height: 4,
          fov_y: 0.8,
          near: 0.05,
          far: 100,
        },
      });
      const primary64 = await render('primary64-grid', (c) => outline(c, 1), {
        scene: outlineFixture,
        viewport: [64, 64],
      });
      const secondary64 = await render(
        'secondary64-grid',
        (c) => {
          outline(c, 1);
          c['engine.render_pipeline@1'].views = [view(64)];
        },
        { scene: outlineFixture, viewport: [64, 64] },
      );
      assert.equal(
        primary64.pixel_sha256,
        secondary64.pixel_sha256,
        'Secondary64 outline raster at1:1 must match primary',
      );
      const primary32 = await render(
        'primary32-linear',
        (c) => {
          outline(c, 1);
          c['engine.render_pipeline@1'].resolution = { size: [32, 32], filter: 'linear' };
        },
        { scene: outlineFixture, viewport: [64, 64] },
      );
      const secondary32 = await render(
        'secondary32-linear',
        (c) => {
          outline(c, 1);
          c['engine.render_pipeline@1'].views = [view(32)];
        },
        { scene: outlineFixture, viewport: [64, 64] },
      );
      assert.equal(
        primary32.pixel_sha256,
        secondary32.pixel_sha256,
        'Secondary32 outline grid must match primary32 under same linear composition',
      );
      // Palette-exact pixel scene (EI-284): rgba8unorm_srgb accumulation (pixel mode, hdr off,
      // tone_mapping none) must draw outlines and encode the linear style colour to the exact
      // sRGB byte triple; hdr auto accumulates in float and must give the same bytes.
      const paletteBytes = [0xf1, 0x2b, 0xea];
      const linear = (byte) => {
        const c = byte / 255;
        return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
      };
      const paletteCapture = {};
      for (const hdr of ['off', 'auto']) {
        const capture = await render(
          `palette-exact-hdr-${hdr}`,
          (c) => {
            outline(c, 1, paletteBytes.map(linear));
            const pipeline = c['engine.render_pipeline@1'];
            delete pipeline.resolution;
            pipeline.hdr = hdr;
            pipeline.pixel = {
              pixel_world_size: 0.0625,
              min_internal: [64, 64],
              max_internal: [64, 64],
            };
          },
          { scene: outlineFixture, viewport: [256, 256] },
        );
        assert.equal(
          capture.capabilities.tone.accumulation,
          hdr === 'off' ? 'rgba8unorm_srgb' : 'rgba16float',
        );
        // k = 4: the 2 m box spans surface x 64..192; the one-pixel outline is four columns.
        for (let x = 60; x < 64; x++) {
          assert.deepEqual(
            [...pixel(capture, x, 128).slice(0, 3)],
            paletteBytes,
            `${hdr} left ${x}`,
          );
          assert.deepEqual(
            [...pixel(capture, x + 132, 128).slice(0, 3)],
            paletteBytes,
            `${hdr} right ${x}`,
          );
        }
        assert.notDeepEqual([...pixel(capture, 59, 128).slice(0, 3)], paletteBytes);
        paletteCapture[hdr] = capture;
      }
      assert.equal(
        paletteCapture.off.pixel_sha256,
        paletteCapture.auto.pixel_sha256,
        'hdr auto must give the same palette-exact bytes as the sRGB scene',
      );
      run.outline_properties = {
        widths_internal_pixels: [1, 2, 4],
        exact_cpu_chebyshev_dilation_oracle: true,
        interior_unchanged: true,
        depth_occluder_preserved: true,
        reconstructed_outline_exact: true,
        secondary64_exact: true,
        secondary32_matched_filter_exact: true,
        resize: true,
        alpha_picking_unchanged: true,
        palette_exact_outline_bytes: paletteBytes,
        foreground_blend_sorted_and_weighted: true,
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
