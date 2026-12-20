// Actual WebGPU/WebGL2 draws of immutable table prefixes and restorable bursts.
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
const burst = JSON.parse(await readFile('test-assets/instances/burst.json', 'utf8'));
const mesh = await readFile('test-assets/instances/cube.glb');
const table = await readFile('test-assets/instances/pile.instances');
const hash = (bytes) => createHash('sha256').update(bytes).digest('hex');
const webRoot = resolve(String(options.get('web') || 'web'));
const identityFiles = [
  'pkg/engine_web_bg.wasm',
  'pkg/engine_web.js',
  'player-runtime.js',
  'game-host-ui.js',
  'game-host-ui-masks.js',
  'game-host-ui-images.js',
];
const identities = async () =>
  Object.fromEntries(
    await Promise.all(
      identityFiles.map(async (path) => [path, hash(await readFile(resolve(webRoot, path)))]),
    ),
  );
const buildIdentity = await identities();
const server = await staticServer(webRoot, {
  routes: new Map([
    [
      '/__instances.html',
      {
        type: 'text/html',
        body: '<!doctype html><meta charset="utf-8"><link rel="icon" href="data:,"><style>body{margin:0}canvas{display:block}</style><canvas width="240" height="180"></canvas>',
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
    await page.goto(server.url + '/__instances.html');
    await page.evaluate(
      async ({ backend, scene, burst }) => {
        const wasm = await import('/pkg/engine_web.js');
        await wasm.default();
        wasm.initialize();
        const { loadRenderAssets } = await import('/player-runtime.js');
        const renderer = await wasm.ArenaRenderer.create(document.querySelector('canvas'), backend);
        renderer.resize(240, 180);
        renderer.set_grid(false);
        renderer.set_gizmos(false);
        renderer.set_camera(
          JSON.stringify({
            projection: 'orthographic',
            target: [0, 0, 0],
            yaw: 0.5,
            pitch: 0.3,
            distance: 8,
            ortho_height: 4,
            fov_y: 0.8,
            near: 0.05,
            far: 100,
          }),
        );
        let simulation;
        const owner = Object.keys(scene.entities)[0];
        window.instanceLab = {
          async draw(count) {
            simulation?.free();
            const candidate = structuredClone(scene);
            candidate.entities[owner].components['engine.instance_set@1'].visible = [0, count];
            simulation = wasm.WasmSimulation.editor(JSON.stringify(candidate), 7);
            await loadRenderAssets(renderer, simulation);
            const before = simulation.checkpoint_json();
            renderer.draw(simulation);
            if (before !== simulation.checkpoint_json()) throw Error('Draw mutated checkpoint');
            return JSON.parse(renderer.capabilities_json());
          },
          async burst(restore = false) {
            if (!restore) {
              simulation?.free();
              const candidate = structuredClone(scene);
              delete candidate.entities[owner].components['engine.instance_set@1'];
              const source = structuredClone(burst);
              source.bursts[0].start_tick = 0;
              candidate.entities[owner].components['engine.instance_burst@1'] = source;
              simulation = wasm.WasmSimulation.editor(JSON.stringify(candidate), 7);
              await loadRenderAssets(renderer, simulation);
              simulation.action_step(20, '{"actions":{}}');
            }
            renderer.set_camera(
              JSON.stringify({
                projection: 'orthographic',
                target: [0, 2, 0],
                yaw: 0.5,
                pitch: 0.3,
                distance: 8,
                ortho_height: 8,
                fov_y: 0.8,
                near: 0.05,
                far: 100,
              }),
            );
            const before = simulation.checkpoint_json();
            if (restore) simulation.restore_checkpoint(before);
            renderer.draw(simulation);
            if (before !== simulation.checkpoint_json())
              throw Error('Burst draw/restore mutated checkpoint');
            return JSON.parse(renderer.capabilities_json());
          },
          free() {
            simulation?.free();
            renderer.free();
          },
        };
      },
      { backend, scene, burst },
    );
    const full = await page.evaluate(() => instanceLab.draw(1300));
    assert.equal(full.mesh_batches.instances, 1300);
    assert.equal(full.mesh_batches.draw_batches, 1);
    assert.equal(full.instance_set_uploads, 1);
    const fullPng = await page
      .locator('canvas')
      .screenshot({ path: resolve(output, backend + '-1300.png') });
    const prefix = await page.evaluate(() => instanceLab.draw(13));
    assert.equal(prefix.mesh_batches.instances, 13);
    assert.equal(prefix.instance_set_uploads, 1);
    const prefixPng = await page
      .locator('canvas')
      .screenshot({ path: resolve(output, backend + '-13.png') });
    assert.notEqual(hash(fullPng), hash(prefixPng));
    const repeat = await page.evaluate(() => instanceLab.draw(13));
    assert.equal(repeat.instance_set_uploads, 1);
    assert.equal(hash(prefixPng), hash(await page.locator('canvas').screenshot()));
    await page.evaluate(() => instanceLab.draw(0));
    const emptyPng = await page.locator('canvas').screenshot();
    const flight = await page.evaluate(() => instanceLab.burst());
    assert.equal(flight.instance_bursts[0].live, 24);
    const flightPng = await page
      .locator('canvas')
      .screenshot({ path: resolve(output, backend + '-burst.png') });
    assert.notEqual(hash(flightPng), hash(emptyPng), 'Burst capture must contain visible geometry');
    await page.evaluate(() => instanceLab.burst(true));
    assert.equal(hash(flightPng), hash(await page.locator('canvas').screenshot()));
    assert.deepEqual(errors, []);
    results.push({
      backend: full.backend,
      full,
      prefix,
      flight,
      prefix_changed_pixels: true,
      repeat_exact: true,
      burst_restore_exact: true,
      draw_preserved_checkpoint: true,
    });
    await page.evaluate(() => instanceLab.free());
    await page.close();
  }
  assert.deepEqual(
    await identities(),
    buildIdentity,
    'Renderer artifacts changed during the proof',
  );
  await writeFile(
    resolve(output, 'report.json'),
    JSON.stringify(
      {
        passed: true,
        build_identity: buildIdentity,
        scope:
          'Actual WebGPU/WebGL2 table prefix and burst captures; pixels compared only within each backend',
        results,
      },
      null,
      2,
    ) + '\n',
  );
  console.log(JSON.stringify({ passed: true, output, backends: results.map((r) => r.backend) }));
} finally {
  await browser?.close();
  await server.close();
}
