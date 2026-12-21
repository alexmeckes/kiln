// Real GPU material comparisons using public Wasm/renderer APIs and immutable scene inputs.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { argumentsMap, launchBrowser, staticServer, withTimeout } from './performance-browser.mjs';

const root = fileURLToPath(new URL('../../', import.meta.url));
const options = argumentsMap();
assert.ok(
  options.has('output'),
  'Use --output NEW_DIRECTORY [--project PATH] [--web PATH] [--backend all|webgpu|webgl]',
);
const project = resolve(String(options.get('project') || resolve(root, 'examples/engine-lab')));
const web = resolve(String(options.get('web') || resolve(root, 'web')));
const output = resolve(String(options.get('output')));
const backend = String(options.get('backend') || 'all');
assert.ok(['all', 'webgpu', 'webgl'].includes(backend));
const backends = backend === 'all' ? ['webgpu', 'webgl'] : [backend];
await mkdir(dirname(output), { recursive: true });
await mkdir(output, { recursive: false });
const sha = (bytes) => createHash('sha256').update(bytes).digest('hex');
const sceneBytes = await readFile(resolve(project, 'scenes/materials.scene.json'));
const gallery = JSON.parse(sceneBytes);
const id = (number) => `73000000-0000-4000-8000-${String(number).padStart(12, '0')}`;
const component = (number, name) => gallery.entities[id(number)].components[name];
const maps = {
  color: component(10, 'engine.material@1').color_texture,
  normal: component(11, 'engine.material@1').normal_texture,
  mr: component(12, 'engine.material@1').metallic_roughness_texture,
  emissive: component(13, 'engine.material@1').emissive_texture,
  cutout: component(20, 'engine.material@1').color_texture,
  weighted: component(30, 'engine.mesh@1').asset,
};
const camera = {
  projection: 'orthographic',
  target: [0, 0, 0],
  yaw: 0,
  pitch: 0,
  distance: 12,
  ortho_height: 8,
  fov_y: 0.8,
  near: 0.05,
  far: 100,
};
const environment = {
  light_direction: [0, 0, 1],
  light_color: [2, 2, 2],
  ambient: [0.05, 0.05, 0.05],
  fog_density: 0,
  shadows: false,
  exposure: 1,
};
const transform = (position = [0, 0, 0], scale = [1, 1, 1], rotation = [0, 0, 0, 1]) => ({
  translation: position,
  scale,
  rotation,
});
function box(number, position = [0, 0, 0], material = {}, scale = [4, 4, 0.1]) {
  return [
    id(number),
    {
      label: `Material ${number}`,
      parent: null,
      components: {
        'engine.transform3d@1': transform(position, scale),
        'engine.shape@1': { kind: 'box', color: [1, 1, 1] },
        'engine.material@1': { color: [0.6, 0.6, 0.6], roughness: 0.6, metallic: 0, ...material },
      },
    },
  ];
}
function light(number, definition, rotation = [0, 0, 0, 1]) {
  return [
    id(number),
    {
      label: 'Test light',
      parent: null,
      components: {
        'engine.transform3d@1': transform([0, 0, 3], [1, 1, 1], rotation),
        'engine.light@1': {
          kind: 'point',
          color: [1, 1, 1],
          intensity: 20,
          range: 10,
          ...definition,
        },
      },
    },
  ];
}
const scene = (...entries) => ({
  schema_version: 1,
  id: id(900),
  label: 'Immutable GPU material test',
  entities: Object.fromEntries(entries),
});
const document = `<!doctype html>
<meta charset="utf-8"><title>Material GPU acceptance</title><link rel="icon" href="data:,">
<style>html,body { margin:0; width:100%; height:100%; overflow:hidden; } canvas { width:100%; height:100%; display:block; }</style>
<canvas id="canvas"></canvas>
<script type="module">
  import init, { initialize, WasmSimulation, ArenaRenderer } from '/pkg/engine_web.js';
  import { loadRenderAssets, configureGameCamera, resizeRenderer } from '/player-runtime.js';
  window.ready = (async () => {
    await init();
    initialize();
    const canvas = document.getElementById('canvas');
    const renderer = await ArenaRenderer.create(canvas, new URL(location.href).searchParams.get('backend'));
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    resizeRenderer(canvas, renderer, 1);
    window.materialLab = {
      async render({ scene, camera, environment, authoredCamera = false }) {
        const sim = WasmSimulation.editor(JSON.stringify(scene), 17);
        try {
          const before = sim.state_json();
          await loadRenderAssets(renderer, sim);
          renderer.set_environment(JSON.stringify(environment));
          if (authoredCamera) configureGameCamera(renderer, sim);
          else renderer.set_camera(JSON.stringify(camera));
          renderer.draw(sim);
          await new Promise(requestAnimationFrame);
          renderer.draw(sim);
          const result = {
            before: JSON.parse(before), after: JSON.parse(sim.state_json()),
            renderer: JSON.parse(renderer.capabilities_json()),
            pick: renderer.pick(sim,0.5,0.5), camera: JSON.parse(renderer.camera_json()),
          };
          return result;
        } finally { sim.free(); }
      },
      clear() {
        renderer.retain_render_assets(JSON.stringify({ meshes: [], textures: [] }));
        return JSON.parse(renderer.capabilities_json());
      },
    };
  })();
  window.ready.catch(() => {});
</script>`;
const server = await staticServer(web, {
  compression: false,
  assets: resolve(project, 'assets'),
  verifyAssetHashes: true,
  routes: new Map([['/__materials.html', { body: document, type: 'text/html' }]]),
});
const report = {
  format: 'materials-browser-v1',
  started_at: new Date().toISOString(),
  passed: false,
  scene_sha256: sha(sceneBytes),
  wasm_sha256: sha(await readFile(resolve(web, 'pkg/engine_web_bg.wasm'))),
  harness_sha256: sha(await readFile(fileURLToPath(import.meta.url))),
  backends,
  viewport: [512, 512],
  scope:
    'Actual GPU pixels and exact unchanged authoritative states. Ephemeral scene variants use the public Wasm constructor, with no project mutations. Primitive transparency, directional mask shadows, map roles, skinning and bounded local lights; not physical photometry or a performance benchmark.',
  runs: [],
};
let browser;
try {
  browser = await launchBrowser({
    software: options.has('software'),
    headed: options.has('headed'),
  });
  report.browser = browser.version();
  for (const selected of backends) {
    const context = await browser.newContext({
      viewport: { width: 512, height: 512 },
      deviceScaleFactor: 1,
    });
    const page = await context.newPage();
    const run = {
      backend: selected,
      passed: false,
      errors: [],
      request_failures: [],
      captures: [],
      checks: [],
    };
    report.runs.push(run);
    page.on('pageerror', (error) => run.errors.push(String(error)));
    page.on('console', (message) => {
      if (message.type() === 'error') run.errors.push(message.text());
    });
    page.on('requestfailed', (request) =>
      run.request_failures.push({ url: request.url(), error: request.failure() }),
    );
    async function render(name, source, settings = {}) {
      const result = await page.evaluate((input) => window.materialLab.render(input), {
        scene: source,
        camera,
        environment,
        ...settings,
      });
      assert.deepEqual(
        result.after,
        result.before,
        `${name}: rendering/picking must preserve every state field`,
      );
      assert.equal(result.renderer.backend, selected === 'webgpu' ? 'BrowserWebGpu' : 'Gl');
      run.adapter = result.renderer.adapter;
      const image = await page.screenshot();
      const imagePath = resolve(output, `${selected}-${name}.png`);
      const statePath = resolve(output, `${selected}-${name}.json`);
      await writeFile(imagePath, image);
      await writeFile(statePath, JSON.stringify(result, null, 2) + '\n');
      run.captures.push({
        name,
        image: imagePath,
        image_sha256: sha(image),
        state: statePath,
        state_sha256: sha(await readFile(statePath)),
        capabilities: result.renderer,
      });
      const pixels = await page.evaluate(async (encoded) => {
        const image = new Image();
        image.src = 'data:image/png;base64,' + encoded;
        await image.decode();
        const canvas = document.createElement('canvas');
        canvas.width = image.width;
        canvas.height = image.height;
        const context = canvas.getContext('2d');
        context.drawImage(image, 0, 0);
        return Array.from(context.getImageData(0, 0, image.width, image.height).data);
      }, image.toString('base64'));
      return { pixels, result };
    }
    function difference(a, b, rect = [160, 160, 192, 192]) {
      let sum = 0,
        count = 0;
      for (let y = rect[1]; y < rect[1] + rect[3]; y++)
        for (let x = rect[0]; x < rect[0] + rect[2]; x++)
          for (let c = 0; c < 3; c++) {
            sum += Math.abs(a.pixels[(y * 512 + x) * 4 + c] - b.pixels[(y * 512 + x) * 4 + c]);
            count++;
          }
      return sum / count;
    }
    function changed(name, a, b, minimum = 3, rect) {
      const mean_absolute_rgb_difference = difference(a, b, rect);
      run.checks.push({ name, mean_absolute_rgb_difference, minimum });
      assert.ok(
        mean_absolute_rgb_difference > minimum,
        `${name}: visible difference ${mean_absolute_rgb_difference} <= ${minimum}`,
      );
    }
    try {
      await page.goto(`${server.url}/__materials.html?backend=${selected}`, {
        waitUntil: 'networkidle',
      });
      await withTimeout(
        page.evaluate(() => window.ready),
        120000,
        'Material renderer startup',
      );
      // Renderer creation submits an initial empty frame. Retain that bootstrap
      // observation separately, then require a visibly painted reference surface
      // before using any pixel counterfactual. No failed material gate is retried.
      await render('bootstrap', scene(box(1)));
      const plain = await render('plain', scene(box(1)));
      const center = (256 * 512 + 256) * 4;
      assert.ok(
        plain.pixels[center] > 80 && plain.pixels[center + 1] > 80,
        'Plain material reference must be visibly painted after bootstrap',
      );
      const color = await render(
        'color-map',
        scene(box(1, [0, 0, 0], { color_texture: maps.color })),
      );
      changed('Base color map', plain, color);
      const normal = await render(
        'normal-map',
        scene(box(1, [0, 0, 0], { normal_texture: maps.normal, normal_scale: 2 })),
      );
      changed('Linear normal map and derivative tangent frame', plain, normal);
      const metal = await render(
        'metal-factor',
        scene(box(1, [0, 0, 0], { metallic: 1, roughness: 1 })),
      );
      const mr = await render(
        'mr-map',
        scene(
          box(1, [0, 0, 0], { metallic: 1, roughness: 1, metallic_roughness_texture: maps.mr }),
        ),
      );
      changed('Linear G roughness / B metallic map', metal, mr);
      const dark = { ...environment, light_color: [0, 0, 0], ambient: [0, 0, 0] };
      const unlit = await render('unlit', scene(box(1)), { environment: dark });
      const emissive = await render(
        'emissive-map',
        scene(box(1, [0, 0, 0], { emissive: [3, 1, 1], emissive_texture: maps.emissive })),
        { environment: dark },
      );
      changed('sRGB emissive survives absent illumination', unlit, emissive);
      const point = await render('point', scene(box(1), light(2, {})), { environment: dark });
      changed('Authored point light', unlit, point);
      const ranged = await render('point-outside-range', scene(box(1), light(2, { range: 1 })), {
        environment: dark,
      });
      assert.equal(difference(unlit, ranged), 0, 'Outside light range must be dark');
      const spot = await render(
        'spot',
        scene(box(1), light(2, { kind: 'spot', inner_cone: 0.1, outer_cone: 0.5 })),
        { environment: dark },
      );
      const away = await render(
        'spot-away',
        scene(box(1), light(2, { kind: 'spot', inner_cone: 0.1, outer_cone: 0.5 }, [0, 1, 0, 0])),
        { environment: dark },
      );
      changed('World -Z spot direction and cone', spot, away);
      const opaque = await render(
        'alpha-opaque',
        scene(box(1, [0, 0, 0], { color_texture: maps.cutout })),
      );
      const mask = await render(
        'alpha-mask',
        scene(box(1, [0, 0, 0], { color_texture: maps.cutout, alpha_mode: 'mask' })),
      );
      changed('Opaque ignores alpha while mask cuts holes', opaque, mask);
      assert.equal(opaque.result.pick, id(1));
      assert.equal(
        mask.result.pick,
        opaque.result.pick,
        'Picking remains geometric through masked pixels',
      );
      const receiver = box(3, [0, 0, 0], { color: [0.8, 0.8, 0.8] }, [7, 7, 0.1]);
      const shadowEnvironment = { ...environment, light_direction: [1, 0, 1], shadows: true };
      const solidShadow = await render(
        'shadow-solid',
        scene(receiver, box(1, [0, 0, 2], { color_texture: maps.cutout }, [2, 2, 0.1])),
        { environment: shadowEnvironment },
      );
      const maskShadow = await render(
        'shadow-mask',
        scene(
          receiver,
          box(1, [0, 0, 2], { color_texture: maps.cutout, alpha_mode: 'mask' }, [2, 2, 0.1]),
        ),
        { environment: shadowEnvironment },
      );
      changed(
        'Mask holes reach receiver-only shadow pixels',
        solidShadow,
        maskShadow,
        2,
        [75, 205, 90, 100],
      );
      const red = { color: [1, 0, 0], alpha_mode: 'blend', opacity: 0.5 };
      const blue = { color: [0, 0, 1], alpha_mode: 'blend', opacity: 0.5 };
      const blendA = await render(
        'blend-order-a',
        scene(box(1, [0, 0, 1], red), box(2, [0, 0, 0], blue)),
      );
      const blendB = await render(
        'blend-order-b',
        scene(box(2, [0, 0, 1], red), box(1, [0, 0, 0], blue)),
      );
      assert.equal(
        difference(blendA, blendB),
        0,
        'View-depth transparency order must not depend on UUID',
      );
      const opaqueFront = box(3, [0, 0, 2], { color: [0, 1, 0] });
      const foreground = await render('opaque-front', scene(opaqueFront));
      const occluded = await render(
        'blend-behind-opaque',
        scene(opaqueFront, box(1, [0, 0, 1], red), box(2, [0, 0, 0], blue)),
      );
      assert.equal(
        difference(foreground, occluded),
        0,
        'Transparent draws test existing opaque depth',
      );
      run.checks.push({ name: 'Sorted transparent depth and opaque occlusion', passed: true });
      const weighted = scene(
        [
          id(30),
          {
            label: 'Weighted maps',
            parent: null,
            components: {
              'engine.transform3d@1': transform([0, 0, 0], [2, 2, 2]),
              'engine.mesh@1': { asset: maps.weighted, node_index: 0 },
              'engine.skin@1': { skin_index: 0, joints: [id(31)] },
            },
          },
        ],
        [
          id(31),
          {
            label: 'Joint',
            parent: null,
            components: { 'engine.transform3d@1': transform([0, 0, 0], [2, 2, 2]) },
          },
        ],
      );
      const rest = await render('weighted-tangent-maps', weighted);
      const moved = structuredClone(weighted);
      moved.entities[id(31)].components['engine.transform3d@1'].translation = [1, 0, 0];
      const displaced = await render('weighted-displaced', moved);
      changed('Embedded four-map tangent material follows GPU skinning', rest, displaced);
      assert.equal(displaced.result.renderer.skinning.last_draws, 1);
      await render('gallery', gallery, { authoredCamera: true });
      const cleared = await page.evaluate(() => window.materialLab.clear());
      assert.equal(cleared.cached_meshes, 0);
      assert.equal(cleared.cached_textures, 0);
      assert.equal(cleared.texture_resident_bytes, 0);
      assert.equal(cleared.materials.active_bindings, 0);
      run.checks.push({ name: 'Asset release also releases all material bindings', passed: true });
      assert.deepEqual(run.errors, []);
      assert.deepEqual(run.request_failures, []);
      run.passed = true;
    } catch (error) {
      run.failure = String(error.stack || error);
    } finally {
      await context.close();
      await writeFile(resolve(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
    }
  }
  assert.deepEqual(server.integrityErrors, []);
  report.passed = report.runs.length === backends.length && report.runs.every((run) => run.passed);
} catch (error) {
  report.failure = String(error.stack || error);
} finally {
  await browser?.close();
  await server.close();
  report.completed_at = new Date().toISOString();
  await writeFile(resolve(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
}
console.log(JSON.stringify({ passed: report.passed, output }));
if (!report.passed) process.exitCode = 1;
