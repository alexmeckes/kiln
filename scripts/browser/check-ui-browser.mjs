// Actual shared GameHost + renderer acceptance. Device synthesis is explicit;
// the simulation/input/layout implementation comes from the matched Wasm pair.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { argumentsMap, launchBrowser, staticServer, withTimeout } from './performance-browser.mjs';

const root = fileURLToPath(new URL('../../', import.meta.url));
const options = argumentsMap();
assert.ok(options.has('output'), 'Use --output NEW_DIRECTORY [--backend all|webgpu|webgl]');
const selected = String(options.get('backend') || 'all');
assert.ok(['all', 'webgpu', 'webgl'].includes(selected));
const backends = selected === 'all' ? ['webgpu', 'webgl'] : [selected];
const project = resolve(String(options.get('project') || root));
const web = resolve(String(options.get('web') || resolve(root, 'web')));
const scenePath = resolve(project, String(options.get('scene') || 'examples/ui.scene.json'));
const lab = !options.has('smoke-only');
const output = resolve(String(options.get('output')));
await mkdir(dirname(output), { recursive: true });
await mkdir(output, { recursive: false });
const hash = (bytes) => createHash('sha256').update(bytes).digest('hex');
const sceneBytes = await readFile(scenePath);
const id = (number) => `41000000-0000-4000-8000-${String(number).padStart(12, '0')}`;
const document = `<!doctype html>
<meta charset="utf-8">
<title>Responsive UI acceptance</title>
<link rel="icon" href="data:,">
<link rel="stylesheet" href="/player.css">
<style>
  html, body { margin: 0; width: 100%; height: 100%; overflow: hidden; }
  body { display: block; }
</style>
<canvas id="canvas"></canvas>
<div id="game-ui"></div>
<script type="module">
  import init, { initialize, WasmSimulation, ArenaRenderer } from '/pkg/engine_web.js';
  import { GameHost } from '/game-host.js';
  import { configureGameCamera, resizeRenderer, loadRenderAssets } from '/player-runtime.js';

  let pads = [];
  Object.defineProperty(navigator, 'getGamepads', { value: () => pads });
  window.ready = (async () => {
    await init();
    initialize();
    const source = await (await fetch('/__scene.json')).text();
    const sim = new WasmSimulation(source, 17);
    const canvas = document.getElementById('canvas');
    const renderer = await ArenaRenderer.create(canvas, new URL(location.href).searchParams.get('backend'));
    const host = new GameHost(canvas, document.getElementById('game-ui'), {
      onError: (error) => { window.hostErrors.push(String(error)); },
    });
    host.audioEnabled = false;
    host.configure(JSON.parse(source));
    await loadRenderAssets(renderer, sim);
    const draw = () => {
      resizeRenderer(canvas, renderer, 1);
      configureGameCamera(renderer, sim);
      renderer.draw(sim);
      host.update(JSON.parse(sim.game_host_state_json()), {
        simulation: sim, running: true, playing: true,
        camera: JSON.parse(renderer.camera_json()),
      });
    };
    draw();
    window.lab = {
      observation: () => ({ ui: host.uiState(), renderer: JSON.parse(renderer.capabilities_json()),
        snapshot: JSON.parse(sim.state_json()), errors: [...window.hostErrors] }),
      input: () => host.input(sim),
      setPad: (buttons) => {
        pads = [{ index: 0, connected: true, mapping: 'standard', axes: [0, 0],
          buttons: Array.from({ length: 17 }, (_, index) => ({ pressed: buttons.includes(index), value: buttons.includes(index) ? 1 : 0 })) }];
      },
      redraw: draw,
    };
    window.addEventListener('resize', draw);
    return true;
  })();
  window.hostErrors = [];
  window.ready.catch(() => {});
</script>`;
const server = await staticServer(web, {
  compression: false,
  assets: resolve(project, 'assets'),
  verifyAssetHashes: true,
  routes: new Map([
    ['/__ui.html', { body: document, type: 'text/html' }],
    ['/__scene.json', { body: sceneBytes, type: 'application/json' }],
  ]),
});
const report = {
  format: 'responsive-ui-browser-v1',
  started_at: new Date().toISOString(),
  passed: false,
  scene: scenePath,
  scene_sha256: hash(sceneBytes),
  harness_sha256: hash(await readFile(fileURLToPath(import.meta.url))),
  player_css_sha256: hash(await readFile(resolve(web, 'player.css'))),
  wasm_sha256: hash(await readFile(resolve(web, 'pkg/engine_web_bg.wasm'))),
  requested_backends: backends,
  software_forced: options.has('software'),
  scope: lab
    ? 'Real shared host/renderer: resolved geometry, keyboard focus, wheel scroll, two simultaneous CDP touch contacts, cancellation and mocked standard-gamepad navigation. Queries/input sampling do not advance simulation. No physical-device or performance claim.'
    : 'Real shared host/renderer at three viewports; authored sample UI geometry and captures, without gameplay completion or device-control claims.',
  runs: [],
};
let browser;
const save = () =>
  writeFile(resolve(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
try {
  browser = await launchBrowser({
    software: options.has('software'),
    headed: options.has('headed'),
  });
  report.browser = browser.version();
  for (const backend of backends) {
    const context = await browser.newContext({
      viewport: { width: 1280, height: 800 },
      deviceScaleFactor: 1,
      hasTouch: true,
    });
    const page = await context.newPage();
    const run = {
      backend,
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
    const capture = async (name) => {
      const state = await page.evaluate(() => window.lab.observation());
      const imagePath = resolve(output, `${backend}-${name}.png`);
      const statePath = resolve(output, `${backend}-${name}.json`);
      await page.screenshot({ path: imagePath });
      await writeFile(statePath, JSON.stringify(state, null, 2) + '\n');
      run.captures.push({
        name,
        image: imagePath,
        image_sha256: hash(await readFile(imagePath)),
        state: statePath,
        state_sha256: hash(await readFile(statePath)),
        state_hash: state.snapshot.state_hash,
      });
      return state;
    };
    try {
      await page.goto(`${server.url}/__ui.html?backend=${backend}`, { waitUntil: 'networkidle' });
      await withTimeout(
        page.evaluate(() => window.ready),
        120000,
        'Responsive UI startup',
      );
      const initial = await page.evaluate(() => window.lab.observation());
      assert.equal(initial.renderer.backend, backend === 'webgpu' ? 'BrowserWebGpu' : 'Gl');
      run.actual_backend = initial.renderer.backend;
      run.reported_adapter = initial.renderer.adapter;
      for (const viewport of [
        { width: 1280, height: 800 },
        { width: 320, height: 568 },
        { width: 740, height: 390 },
      ]) {
        await page.setViewportSize(viewport);
        await page.evaluate(() => window.lab.redraw());
        const state = await capture(`${viewport.width}x${viewport.height}`);
        assert.deepEqual(state.ui.viewport, [viewport.width, viewport.height]);
        assert.deepEqual(
          state.snapshot,
          initial.snapshot,
          'Layout observation must preserve full state',
        );
        for (const [entity, element] of Object.entries(state.ui.elements)) {
          if (!element.visible) continue;
          const box = await page.locator(`[data-entity-id="${entity}"]`).boundingBox();
          assert.ok(box, `Missing visible DOM entity ${entity}`);
          for (const [axis, value] of [box.x, box.y, box.width, box.height].entries())
            assert.ok(
              Math.abs(value - element.rect[axis]) < 0.05,
              `DOM rectangle diverged from Rust for ${entity}`,
            );
        }
      }
      run.checks.push(
        'Three viewport reports and DOM rectangles match; complete simulation unchanged',
      );
      if (lab) {
        await page.setViewportSize({ width: 320, height: 568 });
        await page.evaluate(() => window.lab.redraw());
        await page.keyboard.press('Tab');
        let observed = await page.evaluate(() => window.lab.observation());
        assert.equal(observed.ui.focused, observed.ui.focus_order[0]);
        await page.keyboard.press('Enter');
        assert.equal((await page.evaluate(() => window.lab.input())).actions.dash, 1);
        await page.keyboard.press('End');
        observed = await page.evaluate(() => window.lab.observation());
        assert.ok(observed.ui.elements[id(10)].scroll[1] > 0);
        assert.equal(observed.ui.elements[id(27)].visible, true);
        await capture('keyboard-scroll');
        await page.keyboard.press('Home');
        const list = observed.ui.elements[id(10)].rect;
        await page.mouse.move(list[0] + 20, list[1] + 20);
        await page.mouse.wheel(0, 90);
        await page.waitForFunction(
          (entity) => window.lab.observation().ui.elements[entity].scroll[1] > 0,
          id(10),
        );
        run.checks.push('Tab/Enter focus activation and End/Home/wheel Rust-clamped scrolling');
        await page.keyboard.press('Escape');
        await page.evaluate(() => {
          window.lab.setPad([8]);
          window.lab.input();
        });
        assert.equal(
          (await page.evaluate(() => window.lab.observation())).ui.focused,
          null,
          'A button held at connection must wait for neutral',
        );
        await page.evaluate(() => {
          window.lab.setPad([]);
          window.lab.input();
          window.lab.setPad([8]);
          window.lab.input();
        });
        assert.ok((await page.evaluate(() => window.lab.observation())).ui.focused);
        await page.evaluate(() => {
          window.lab.setPad([]);
          window.lab.input();
          window.lab.setPad([0]);
        });
        assert.equal((await page.evaluate(() => window.lab.input())).actions.dash, 1);
        await page.evaluate(() => {
          window.lab.setPad([]);
          window.lab.input();
        });
        run.checks.push(
          'Held connection input waits for neutral; fresh View focuses UI and A activates',
        );
        await page.keyboard.press('Escape');
        const ui = (await page.evaluate(() => window.lab.observation())).ui;
        const stick = ui.elements[id(41)].rect,
          hold = ui.elements[id(42)].rect;
        const touches = [
          { id: 1, x: stick[0] + stick[2] * 0.85, y: stick[1] + stick[3] * 0.3 },
          { id: 2, x: hold[0] + hold[2] * 0.5, y: hold[1] + hold[3] * 0.5 },
        ];
        const cdp = await context.newCDPSession(page);
        await cdp.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: touches });
        let input = await page.evaluate(() => window.lab.input());
        assert.ok(input.actions.move_x > 0 && input.actions.move_z < 0);
        assert.equal(input.actions.dash, 1);
        assert.equal((await page.evaluate(() => window.lab.observation())).ui.active_pointers, 2);
        await capture('two-touches');
        await cdp.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [touches[1]] });
        input = await page.evaluate(() => window.lab.input());
        assert.ok(input.actions.move_x > 0);
        assert.equal(
          input.actions.dash || 0,
          0,
          'Releasing hold must not release stick or retain hold',
        );
        await cdp.send('Input.dispatchTouchEvent', { type: 'touchCancel', touchPoints: [] });
        input = await page.evaluate(() => window.lab.input());
        assert.equal(input.actions.move_x || 0, 0);
        assert.equal((await page.evaluate(() => window.lab.observation())).ui.active_pointers, 0);
        await cdp.send('Input.dispatchTouchEvent', {
          type: 'touchStart',
          touchPoints: [touches[1]],
        });
        await cdp.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] });
        assert.equal(
          (await page.evaluate(() => window.lab.input())).actions.dash,
          1,
          'Quick tap survives until one sample',
        );
        assert.equal((await page.evaluate(() => window.lab.input())).actions.dash || 0, 0);
        await cdp.detach();
        run.checks.push(
          'Two captured touch owners: stick+hold, independent release, cancel and one-sample short tap',
        );
      }
      const final = await page.evaluate(() => window.lab.observation());
      assert.deepEqual(final.snapshot, initial.snapshot);
      assert.deepEqual(final.errors, []);
      assert.deepEqual(run.errors, []);
      assert.deepEqual(run.request_failures, []);
      run.passed = true;
    } catch (error) {
      run.failure = String(error.stack || error);
      await capture('failure').catch(() => {});
    } finally {
      await context.close();
      await save();
    }
  }
  report.passed = report.runs.length === backends.length && report.runs.every((run) => run.passed);
} catch (error) {
  report.failure = String(error.stack || error);
} finally {
  await browser?.close();
  await server.close();
  report.completed_at = new Date().toISOString();
  await save();
}
console.log(JSON.stringify({ passed: report.passed, output }));
if (!report.passed) process.exitCode = 1;
