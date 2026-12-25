// Real renderer/host acceptance for the authored joint lab. No project writes.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { argumentsMap, launchBrowser, staticServer, withTimeout } from './performance-browser.mjs';

const root = fileURLToPath(new URL('../../', import.meta.url));
const options = argumentsMap();
assert.ok(options.has('output'), 'Use --output NEW_DIRECTORY [--backend all|webgpu|webgl]');
const backend = String(options.get('backend') || 'all');
assert.ok(['all', 'webgpu', 'webgl'].includes(backend));
const backends = backend === 'all' ? ['webgpu', 'webgl'] : [backend];
const output = resolve(String(options.get('output')));
await mkdir(dirname(output), { recursive: true });
await mkdir(output, { recursive: false });
const hash = (bytes) => createHash('sha256').update(bytes).digest('hex');
const scenePath = resolve(root, 'examples/physics-joints.scene.json');
const sceneBytes = await readFile(scenePath);
const nativePath = resolve(root, 'target/debug/engine');
const ticks = [0, 60, 180, 600];
const expected = new Map();
for (const tick of ticks) {
  const result = JSON.parse(
    execFileSync(nativePath, ['simulate', scenePath, '--ticks', String(tick), '--seed', '17'], {
      maxBuffer: 32 * 1024 * 1024,
      timeout: 120000,
    }),
  );
  assert.equal(result.ok, true, `Native joint lab failed at tick ${tick}`);
  expected.set(tick, result.result);
}
const document = `<!doctype html>
<meta charset="utf-8">
<title>Physics Joint Lab</title>
<link rel="icon" href="data:,">
<style>
  html, body { margin: 0; width: 100%; height: 100%; overflow: hidden; background: #111b2b; }
  canvas { display: block; width: 100%; height: 100%; }
  #ui { position: absolute; inset: 0; pointer-events: none; }
  .game-ui-element {
    position: absolute; white-space: pre-wrap; font-family: system-ui, sans-serif;
    line-height: 1.1; border: 0; padding: 0; margin: 0;
  }
  [hidden] { display: none !important; }
</style>
<canvas id="canvas"></canvas>
<div id="ui"></div>
<script type="module">
  import init, { initialize, WasmSimulation, ArenaRenderer } from '/pkg/engine_web.js';
  import { GameHost } from '/game-host.js';
  import { configureGameCamera, resizeRenderer } from '/player-runtime.js';

  window.ready = (async () => {
    await init();
    initialize();
    const source = await (await fetch('/__scene.json')).text();
    const sim = new WasmSimulation(source, 17);
    const canvas = document.getElementById('canvas');
    const params = new URL(location.href).searchParams;
    const backend = params.get('backend');
    // CPU rasterizers cannot draw every tick in bounded time. The simulation still
    // steps every tick, and every retained cut is drawn before it is observed.
    const drawEvery = params.get('software') === '1' ? 30 : 1;
    const renderer = await ArenaRenderer.create(canvas, backend);
    resizeRenderer(canvas, renderer, 1);
    configureGameCamera(renderer, sim);

    const host = new GameHost(canvas, document.getElementById('ui'));
    host.audioEnabled = false;
    host.configure(JSON.parse(source));
    const draw = () => {
      configureGameCamera(renderer, sim);
      host.update(JSON.parse(sim.game_host_state_json()), {
        simulation: sim,
        running: false,
        playing: true,
        camera: JSON.parse(renderer.camera_json()),
      });
      renderer.draw(sim);
    };
    draw();

    window.advanceTo = async (tick) => {
      while (sim.current_tick() < tick) {
        const next = sim.current_tick() + 1;
        const shouldDraw = next === tick || next % drawEvery === 0;
        if (shouldDraw) await new Promise(requestAnimationFrame);
        sim.action_step(1, '{"actions":{}}');
        if (shouldDraw) draw();
      }
      await new Promise(requestAnimationFrame);
      return {
        checkpoint: JSON.parse(sim.checkpoint_json()),
        snapshot: JSON.parse(sim.snapshot_json()),
        state: JSON.parse(sim.state_json()),
        renderer: JSON.parse(renderer.capabilities_json()),
        camera: JSON.parse(renderer.camera_json()),
      };
    };
    return true;
  })();
  window.ready.catch(() => {});
</script>`;
const server = await staticServer(resolve(root, 'web'), {
  compression: false,
  routes: new Map([
    ['/__joints.html', { body: document, type: 'text/html' }],
    ['/__scene.json', { body: sceneBytes, type: 'application/json' }],
  ]),
});
const report = {
  format: 'physics-joints-browser-v1',
  started_at: new Date().toISOString(),
  passed: false,
  scene_sha256: hash(sceneBytes),
  native_sha256: hash(await readFile(nativePath)),
  wasm_sha256: hash(await readFile(resolve(root, 'web/pkg/engine_web_bg.wasm'))),
  backends,
  software_forced: options.has('software'),
  viewport: { width: 1280, height: 800, device_scale_factor: 1 },
  draw_every_ticks: options.has('software') ? 30 : 1,
  scope:
    'Actual renderer and GameHost preview; one simulation tick per drawn RAF (software runs skip intermediate draws), exact native checkpoints at retained cuts. No performance, Studio authoring, or human artistic claim.',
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
      viewport: { width: 1280, height: 800 },
      deviceScaleFactor: 1,
    });
    const page = await context.newPage();
    const run = {
      backend: selected,
      passed: false,
      errors: [],
      request_failures: [],
      captures: [],
    };
    report.runs.push(run);
    page.on('pageerror', (error) => run.errors.push(String(error)));
    page.on('console', (message) => {
      if (message.type() === 'error') run.errors.push(message.text());
    });
    page.on('requestfailed', (request) =>
      run.request_failures.push({ url: request.url(), error: request.failure() }),
    );
    try {
      const software = options.has('software') ? '1' : '0';
      await page.goto(`${server.url}/__joints.html?backend=${selected}&software=${software}`, {
        waitUntil: 'networkidle',
      });
      await withTimeout(
        page.evaluate(() => window.ready),
        120000,
        'Joint preview startup',
      );
      const tickTimeoutMs = options.has('software') ? 360000 : 120000;
      for (const tick of ticks) {
        const actual = await withTimeout(
          page.evaluate((tick) => window.advanceTo(tick), tick),
          tickTimeoutMs,
          `Joint preview tick ${tick}`,
        );
        assert.equal(actual.renderer.backend, selected === 'webgpu' ? 'BrowserWebGpu' : 'Gl');
        run.reported_adapter = actual.renderer.adapter;
        run.actual_backend = actual.renderer.backend;
        assert.deepEqual(
          actual.checkpoint,
          expected.get(tick).checkpoint,
          `Actual browser checkpoint mismatch at ${tick}`,
        );
        assert.deepEqual(
          actual.snapshot,
          expected.get(tick).snapshot,
          `Actual browser snapshot mismatch at ${tick}`,
        );
        const imagePath = resolve(output, `${selected}-${tick}.png`);
        const statePath = resolve(output, `${selected}-${tick}.json`);
        await page.screenshot({ path: imagePath });
        await writeFile(statePath, JSON.stringify(actual, null, 2) + '\n');
        run.captures.push({
          tick,
          image: imagePath,
          image_sha256: hash(await readFile(imagePath)),
          state: statePath,
          state_sha256: hash(await readFile(statePath)),
          state_hash: actual.state.state_hash,
        });
      }
      assert.deepEqual(run.errors, []);
      assert.deepEqual(run.request_failures, []);
      run.passed = true;
    } catch (error) {
      run.failure = String(error.stack || error);
      console.error(`[physics-joints-browser:${selected}] ${run.failure}`);
    } finally {
      await context.close();
      await writeFile(resolve(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
    }
  }
  report.passed = report.runs.length === backends.length && report.runs.every((run) => run.passed);
} catch (error) {
  report.failure = String(error.stack || error);
  console.error(`[physics-joints-browser] ${report.failure}`);
} finally {
  await browser?.close();
  await server.close();
  report.completed_at = new Date().toISOString();
  await writeFile(resolve(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
}
console.log(JSON.stringify({ passed: report.passed, output }));
if (!report.passed) process.exitCode = 1;
