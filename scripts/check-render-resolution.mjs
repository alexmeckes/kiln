// Real GPU proof against the existing instance fixture; no builds or private cache.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { argumentsMap, launchBrowser, staticServer } from './performance-browser.mjs';
const options = argumentsMap();
assert(options.has('output'), 'Use --output NEW_DIRECTORY [--software] [--headed]');
const output = resolve(String(options.get('output')));
await mkdir(output, { recursive: false });
const scene = JSON.parse(await readFile('test-assets/instances/instances.scene.json', 'utf8'));
scene.entities['d1000000-0000-4000-8000-000000000099'] = {
  label: 'Surface pixel UI',
  parent: null,
  components: {
    'engine.ui@1': {
      kind: 'panel',
      text: '',
      rect: [1, 1, 1, 20],
      background: [0, 1, 0, 1],
      visible: true,
    },
  },
};
const mesh = await readFile('test-assets/instances/cube.glb');
const table = await readFile('test-assets/instances/pile.instances');
const hash = (bytes) => createHash('sha256').update(bytes).digest('hex');
const webRoot = resolve(String(options.get('web') || 'web'));
const identityFiles = [
  'pkg/engine_web_bg.wasm',
  'pkg/engine_web.js',
  'player-runtime.js',
  'renderer-recovery.js',
  'game-host-ui.js',
  'game-host-ui-masks.js',
  'game-host-ui-stylized.js',
  'game-host-ui-images.js',
  'game-host-widgets.js',
  'player.css',
];
const identities = async () =>
  Object.fromEntries(
    await Promise.all(
      identityFiles.map(async (path) => [path, hash(await readFile(resolve(webRoot, path)))]),
    ),
  );
const identity = await identities();
const server = await staticServer(webRoot, {
  routes: new Map([
    [
      '/__resolution.html',
      {
        type: 'text/html',
        body: '<!doctype html><meta charset="utf-8"><link rel="icon" href="data:,"><link rel="stylesheet" href="/player.css"><style>body{margin:0}canvas{display:block}#surface{position:relative;width:240px;height:180px}#layer{position:absolute;inset:0;display:none}</style><div id="surface"><canvas width="240" height="180"></canvas><div id="layer"></div></div>',
      },
    ],
    [`/assets/${hash(mesh)}`, { type: 'application/octet-stream', body: mesh }],
    [`/assets/${hash(table)}`, { type: 'application/octet-stream', body: table }],
  ]),
});
let browser;
try {
  browser = await launchBrowser({
    headed: options.has('headed'),
    software: options.has('software'),
  });
  const results = [];
  for (const backend of ['webgpu', 'webgl']) {
    const page = await browser.newPage();
    const errors = [];
    page.on('pageerror', (error) => errors.push(error.message));
    await page.goto(server.url + '/__resolution.html');
    await page.evaluate(
      async ({ backend, scene }) => {
        const wasm = await import('/pkg/engine_web.js');
        await wasm.default();
        wasm.initialize();
        const { loadRenderAssets } = await import('/player-runtime.js');
        const canvas = document.querySelector('canvas');
        const { RendererRecovery } = await import('/renderer-recovery.js');
        const recovery = new RendererRecovery(canvas);
        const { GameHostUi } = await import('/game-host-ui.js');
        const uiHost = new GameHostUi(document.querySelector('#layer'), {
          pulse() {},
          unlock() {},
          onError(error) {
            throw error;
          },
        });
        const simulation = wasm.WasmSimulation.editor(JSON.stringify(scene), 7);
        const checkpoint = simulation.checkpoint_json();
        const camera = JSON.stringify({
          projection: 'orthographic',
          target: [0, 0, 0],
          yaw: 0.5,
          pitch: 0.3,
          distance: 8,
          ortho_height: 4,
          fov_y: 0.8,
          near: 0.05,
          far: 100,
        });
        let renderer;
        let configuration;
        window.pointerReceipts = [];
        canvas.addEventListener('pointerdown', (event) => {
          const rect = canvas.getBoundingClientRect();
          const x = (event.clientX - rect.left) / rect.width;
          const y = (event.clientY - rect.top) / rect.height;
          window.pointerReceipts.push({
            x,
            y,
            pick: renderer.pick(simulation, x, y),
            ray: JSON.parse(renderer.pointer_ray(x, y)),
          });
        });
        const pure = () => {
          if (checkpoint !== simulation.checkpoint_json())
            throw Error('Rendering changed complete checkpoint');
        };
        async function admit(candidate) {
          candidate.resize(canvas.width, canvas.height);
          candidate.set_grid(false);
          candidate.set_gizmos(false);
          candidate.set_camera(camera);
          await loadRenderAssets(candidate, simulation);
          if (configuration)
            await candidate.configure_render_pipeline(JSON.stringify(configuration));
        }
        renderer = await wasm.ArenaRenderer.create(canvas, backend);
        await admit(renderer);
        window.resolutionLab = {
          async configure(resolution) {
            const candidate = { hdr: 'off', post: { fxaa: false }, resolution };
            await renderer.configure_render_pipeline(JSON.stringify(candidate));
            configuration = candidate;
            const admitted = renderer.viewport_mapping_json();
            const beforeRay = renderer.pointer_ray(0.01, 0.5);
            renderer.draw(simulation);
            if (admitted !== renderer.viewport_mapping_json())
              throw Error('Admitted viewport mapping changed at first draw');
            if (beforeRay !== renderer.pointer_ray(0.01, 0.5))
              throw Error('Admitted pointer mapping changed at first draw');
            pure();
            return JSON.parse(renderer.capabilities_json());
          },
          async reject(resolution) {
            const before = renderer.viewport_mapping_json();
            const ray = renderer.pointer_ray(0.5, 0.5);
            let rejected = false;
            try {
              await this.configure(resolution);
            } catch {
              rejected = true;
            }
            if (!rejected) throw Error('Invalid pipeline was accepted');
            if (
              before !== renderer.viewport_mapping_json() ||
              ray !== renderer.pointer_ray(0.5, 0.5)
            )
              throw Error('Rejected pipeline replaced active mapping');
            renderer.draw(simulation);
            pure();
          },
          ui() {
            const layer = document.querySelector('#layer');
            layer.style.display = 'block';
            uiHost.render(JSON.parse(simulation.game_host_state_json()).scene, simulation);
            pure();
            const element = layer.querySelector(
              '[data-entity-id="d1000000-0000-4000-8000-000000000099"]',
            );
            return {
              rect: element.getBoundingClientRect().toJSON(),
              layout: JSON.parse(
                simulation.ui_layout(
                  JSON.stringify({ viewport: [canvas.width, canvas.height], scroll: {} }),
                ),
              ),
            };
          },
          mapping() {
            return JSON.parse(renderer.viewport_mapping_json());
          },
          geometryPick() {
            for (let y = 1; y < 20; y++)
              for (let x = 1; x < 20; x++) {
                const id = renderer.pick(simulation, x / 20, y / 20);
                if (id)
                  return {
                    id,
                    x: x / 20,
                    y: y / 20,
                    ray: JSON.parse(renderer.pointer_ray(x / 20, y / 20)),
                  };
              }
            throw Error('No fixture geometry pick inside world viewport');
          },
          rays() {
            return {
              bar: JSON.parse(renderer.pointer_ray(0.01, 0.5)),
              center: JSON.parse(renderer.pointer_ray(0.5, 0.5)),
              pick: renderer.pick(simulation, 0.01, 0.5),
            };
          },
          resize(width, height) {
            canvas.width = width;
            canvas.height = height;
            Object.assign(document.querySelector('#surface').style, {
              width: width + 'px',
              height: height + 'px',
            });
            renderer.resize(width, height);
            renderer.draw(simulation);
            pure();
            return this.mapping();
          },
          measure() {
            for (let i = 0; i < 5; i++) renderer.draw(simulation);
            const samples = [];
            for (let i = 0; i < 20; i++) {
              const start = performance.now();
              renderer.draw(simulation);
              samples.push(performance.now() - start);
            }
            pure();
            return {
              cpu_draw_submission_ms: samples,
              capabilities: JSON.parse(renderer.capabilities_json()),
            };
          },
          async restore() {
            simulation.restore_checkpoint(checkpoint);
            renderer.draw(simulation);
            pure();
          },
          async reconstruct() {
            if (backend === 'webgl') {
              const extension = canvas.getContext('webgl2').getExtension('WEBGL_lose_context');
              if (!extension) throw Error('WEBGL_lose_context unavailable');
              await new Promise((resolve, reject) => {
                const timer = setTimeout(() => reject(Error('context loss timed out')), 2000);
                canvas.addEventListener(
                  'webglcontextlost',
                  () =>
                    setTimeout(() => {
                      clearTimeout(timer);
                      extension.restoreContext();
                      resolve();
                    }, 50),
                  { once: true },
                );
                extension.loseContext();
              });
            } else {
              renderer.simulate_device_loss();
              const deadline = performance.now() + 2000;
              while (!recovery.lost(renderer)) {
                if (performance.now() > deadline) throw Error('device loss callback timed out');
                await new Promise((resolve) => setTimeout(resolve, 10));
              }
            }
            const previous = renderer;
            await recovery.recover({
              create: () => wasm.ArenaRenderer.create(canvas, backend),
              admit,
              publish: (candidate) => {
                renderer = candidate;
                previous.free();
              },
            });
            renderer.draw(simulation);
            pure();
            return this.mapping();
          },
          free() {
            renderer.free();
            simulation.free();
          },
        };
      },
      { backend, scene },
    );
    const capture = async (name, selector = 'canvas') => {
      const png = await page
        .locator(selector)
        .screenshot({ path: resolve(output, `${backend}-${name}.png`) });
      const pixels = await page.evaluate(async (encoded) => {
        const image = await createImageBitmap(
          await (await fetch('data:image/png;base64,' + encoded)).blob(),
        );
        const canvas = document.createElement('canvas');
        canvas.width = image.width;
        canvas.height = image.height;
        const context = canvas.getContext('2d');
        context.drawImage(image, 0, 0);
        return {
          width: image.width,
          height: image.height,
          rgba: [...context.getImageData(0, 0, image.width, image.height).data],
        };
      }, png.toString('base64'));
      return { ...pixels, hash: hash(png) };
    };
    await page.evaluate(() => resolutionLab.configure({ scale: 1 }));
    const full = await page.evaluate(() => resolutionLab.measure());
    await page.evaluate(() => resolutionLab.configure({ size: [80, 60], filter: 'nearest' }));
    const reduced = await page.evaluate(() => resolutionLab.measure());
    assert(
      reduced.capabilities.render_pipeline.active_target_bytes <
        full.capabilities.render_pipeline.active_target_bytes,
      'Lower world resolution must reduce active target bytes',
    );
    const nearest = await capture('nearest');
    const pixel = (frame, x, y) =>
      frame.rgba.slice((y * frame.width + x) * 4, (y * frame.width + x + 1) * 4);
    for (let y = 0; y < 180; y += 3)
      for (let x = 0; x < 240; x += 3)
        for (let dy = 0; dy < 3; dy++)
          for (let dx = 0; dx < 3; dx++)
            assert.deepEqual(
              pixel(nearest, x, y),
              pixel(nearest, x + dx, y + dy),
              'Nearest must replicate exact internal pixel blocks',
            );
    await page.evaluate(() => resolutionLab.configure({ size: [80, 60], filter: 'linear' }));
    const linear = await capture('linear');
    assert.notDeepEqual(linear.rgba, nearest.rgba, 'Linear must interpolate visible edges');
    await page.evaluate(() =>
      resolutionLab.configure({
        size: [80, 80],
        filter: 'nearest',
        fit: 'contain',
        backdrop: [1, 0, 1],
      }),
    );
    const contain = await capture('contain');
    assert.deepEqual(pixel(contain, 0, 90), [255, 0, 255, 255]);
    for (const invalid of [{ scale: 0 }, { size: [4096, 4096] }]) {
      await page.evaluate((resolution) => resolutionLab.reject(resolution), invalid);
      assert.deepEqual(
        (await capture(invalid.scale === 0 ? 'reject-scale' : 'reject-budget')).rgba,
        contain.rgba,
      );
    }
    const rays = await page.evaluate(() => resolutionLab.rays());
    assert.equal(rays.bar, null);
    assert.equal(rays.pick, '');
    assert(rays.center);
    const geometryPick = await page.evaluate(() => resolutionLab.geometryPick());
    assert(geometryPick.ray);
    await page.mouse.click(2, 90);
    await page.mouse.click(geometryPick.x * 240, geometryPick.y * 180);
    const pointerReceipts = await page.evaluate(() => window.pointerReceipts);
    assert.equal(pointerReceipts.length, 2);
    assert.equal(pointerReceipts[0].pick, '');
    assert.equal(pointerReceipts[0].ray, null);
    assert.equal(pointerReceipts[1].pick, geometryPick.id);
    assert.deepEqual(pointerReceipts[1].ray, geometryPick.ray);
    const mapping = await page.evaluate(() => resolutionLab.mapping());
    assert.deepEqual(mapping.internal, [80, 80]);
    assert.deepEqual(mapping.viewport, [30, 0, 180, 180]);
    await page.evaluate(() => resolutionLab.restore());
    assert.deepEqual((await capture('restored')).rgba, contain.rgba);
    const resized = await page.evaluate(() => resolutionLab.resize(320, 180));
    assert.deepEqual((await page.evaluate(() => resolutionLab.rays())).center, rays.center);
    const beforeRecovery = await capture('resized');
    const reconstructed = await page.evaluate(() => resolutionLab.reconstruct());
    assert.deepEqual(resized.viewport, [70, 0, 180, 180]);
    assert.deepEqual(reconstructed, resized);
    assert.deepEqual((await capture('reconstructed')).rgba, beforeRecovery.rgba);
    await page.evaluate(() =>
      resolutionLab.configure({ size: [80, 80], filter: 'nearest', fit: 'integer' }),
    );
    const integer = await page.evaluate(() => resolutionLab.mapping());
    await capture('integer');
    await page.evaluate(() => resolutionLab.configure({ scale: 0.5 }));
    const scale = await page.evaluate(() => resolutionLab.mapping());
    assert.deepEqual(integer.viewport, [80, 10, 160, 160]);
    assert.deepEqual(scale.internal, [160, 90]);
    assert.deepEqual(scale.viewport, [0, 0, 320, 180]);
    await page.evaluate(() => resolutionLab.resize(1024, 768));
    await page.evaluate(() => resolutionLab.configure({ scale: 1 }));
    const largeFull = await page.evaluate(() => resolutionLab.measure());
    await page.evaluate(() => resolutionLab.configure({ scale: 0.5 }));
    const largeReduced = await page.evaluate(() => resolutionLab.measure());
    assert(
      largeReduced.capabilities.render_pipeline.active_target_bytes <
        largeFull.capabilities.render_pipeline.active_target_bytes,
    );
    await page.evaluate(() => resolutionLab.resize(320, 180));
    const ui = await page.evaluate(() => resolutionLab.ui());
    assert.equal(ui.rect.x, 1);
    assert.equal(ui.rect.width, 1);
    assert.equal(ui.rect.height, 20);
    const uiPixels = await capture('ui-surface', '#surface');
    assert.deepEqual(pixel(uiPixels, 1, 10), [0, 255, 0, 255]);
    assert.notDeepEqual(pixel(uiPixels, 2, 10), [0, 255, 0, 255]);
    assert.deepEqual(errors, []);
    results.push({
      backend,
      full,
      largeFull,
      largeReduced,
      reduced,
      mapping,
      geometryPick,
      pointerReceipts,
      resized,
      reconstructed,
      integer,
      scale,
      ui,
      rejected_candidates_preserve_pixels_and_mapping: true,
      nearest_blocks_exact: true,
      linear_changes_pixels: true,
      bar_rejects_pick_and_ray: true,
      checkpoint_unchanged: true,
      restore_pixels_exact: true,
      reconstruction_pixels_exact: true,
    });
    await page.evaluate(() => resolutionLab.free());
    await page.close();
  }
  assert.deepEqual(await identities(), identity, 'Artifacts changed during proof');
  await writeFile(
    resolve(output, 'report.json'),
    JSON.stringify(
      {
        passed: true,
        build_identity: identity,
        scope:
          'Real WebGPU/WebGL2 pixels. Warm CPU wall draw/submission samples include host work and possible queue pressure; no GPU timestamps or driver residency measurement. Injected WebGPU device loss/WebGL2 context loss recovers the same config and pixels. Shared GameHostUi renders a one CSS pixel panel at full surface coordinates.',
        results,
      },
      null,
      2,
    ) + '\n',
  );
  console.log(JSON.stringify({ passed: true, output }));
} finally {
  await browser?.close();
  await server.close();
}
