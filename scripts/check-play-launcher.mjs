// Real standalone play through the CLI, using the existing bundled physics scene.
// No project compilation/cache, export retention, Studio or simulated device input.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { mkdir, writeFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { argumentsMap, launchBrowser, withTimeout } from './performance-browser.mjs';

const root = fileURLToPath(new URL('../', import.meta.url));
const options = argumentsMap();
assert(options.has('output'), 'Usage: node scripts/check-play-launcher.mjs --output NEW_DIRECTORY');
const output = resolve(String(options.get('output')));
await mkdir(output, { recursive: false });
const report = {
  passed: false,
  scope:
    'Bundled physics fixture through engine play; real browser rendering and player controls on WebGL/WebGPU. No native desktop or custom-project build claim.',
  backends: [],
};
let browser, child;
let log = '',
  stdout = '';
let exited;
try {
  child = spawn(
    resolve(root, 'target/debug/engine'),
    [
      'play',
      '--target',
      'web',
      '--project',
      root,
      '--scene',
      'examples/physics.scene.json',
      '--no-open',
      '--port',
      '0',
    ],
    { cwd: root, stdio: ['ignore', 'pipe', 'pipe'] },
  );
  exited = new Promise((resolveExit) =>
    child.once('exit', (code, signal) => resolveExit({ code, signal })),
  );
  const ready = new Promise((resolveReady, reject) => {
    let lines = '';
    child.once('error', reject);
    child.once('exit', (code) =>
      reject(new Error(`Launcher exited before readiness: ${code}: ${log}`)),
    );
    child.stdout.on('data', (bytes) => {
      stdout = (stdout + bytes).slice(-131072);
    });
    child.stderr.on('data', (bytes) => {
      log = (log + bytes).slice(-131072);
      lines += bytes;
      const rows = lines.split('\n');
      lines = rows.pop();
      for (const row of rows) {
        let event;
        try {
          event = JSON.parse(row);
        } catch {
          continue;
        }
        if (event.event === 'play_ready') resolveReady(event);
      }
    });
  });
  report.launch = await withTimeout(ready, 120000, 'Standalone launcher readiness');
  assert.equal(report.launch.studio_included, false);
  assert.equal(report.launch.staging_removed, true);
  assert.equal(report.launch.scene, 'examples/physics.scene.json');
  const url = report.launch.url;
  for (const path of ['api/project', 'app.js', 'Cargo.toml', 'engine.toml']) {
    assert.equal((await fetch(new URL(path, url))).status, 404, `Exposed ${path}`);
  }
  const manifest = await (await fetch(new URL('export-manifest.json', url))).json();
  assert.equal(manifest.package_kind, 'standalone_player');
  assert.equal(manifest.studio_included, false);
  browser = await launchBrowser();
  for (const backend of ['webgl', 'webgpu']) {
    const row = { backend, passed: false, errors: [] };
    report.backends.push(row);
    const context = await browser.newContext({ viewport: { width: 1280, height: 800 } });
    const page = await context.newPage();
    page.setDefaultTimeout(60000);
    page.on('pageerror', (error) => row.errors.push(String(error)));
    try {
      await page.goto(`${url}?backend=${backend}&measure=1`, { waitUntil: 'domcontentloaded' });
      await page.waitForFunction(() => !!window.enginePlayer);
      row.ready = await withTimeout(
        page.evaluate(() => enginePlayer.ready),
        60000,
        'First frame',
      );
      assert.equal(row.ready.backend, backend === 'webgl' ? 'Gl' : 'BrowserWebGpu');
      assert.equal(await page.evaluate(() => typeof window.engineStudio), 'undefined');
      await page.waitForFunction(() => enginePlayer.progress().tick >= 4);
      await page.locator('#pause').click();
      await page.waitForFunction(() => !enginePlayer.progress().controls.running);
      const saved = await page.evaluate(() => enginePlayer.snapshot());
      await page.locator('#save-slot').fill('launcher-proof');
      await page.locator('#save').click();
      await page.waitForFunction(() =>
        document.querySelector('#save-status').textContent.startsWith('Saved'),
      );
      await page.locator('#pause').click();
      await page.waitForFunction((tick) => enginePlayer.progress().tick >= tick + 3, saved.tick);
      await page.locator('#load').click();
      await page.waitForFunction(() =>
        document.querySelector('#save-status').textContent.startsWith('Loaded'),
      );
      assert.equal(await page.evaluate(() => enginePlayer.progress().controls.running), false);
      assert.deepEqual(await page.evaluate(() => enginePlayer.snapshot()), saved);
      row.saved_tick = saved.tick;
      await page.locator('#pause').click();
      await page.waitForFunction((tick) => enginePlayer.progress().tick > tick, saved.tick);
      await page.locator('#restart').click();
      await page.waitForFunction(() => enginePlayer.progress().runtime_generation >= 3);
      assert.equal(await page.locator('#error').isVisible(), false);
      assert.deepEqual(row.errors, []);
      await page.screenshot({ path: resolve(output, `${backend}.png`) });
      row.passed = true;
    } finally {
      await context.close();
    }
  }
  report.passed = true;
} finally {
  if (browser) await browser.close();
  if (child && child.exitCode === null && child.signalCode === null) child.kill('SIGTERM');
  if (exited) report.launcher_exit = await withTimeout(exited, 10000, 'Launcher exit');
  if (report.launch) {
    let reachable = false;
    try {
      await fetch(report.launch.url, { signal: AbortSignal.timeout(2000) });
      reachable = true;
    } catch {}
    report.port_released = !reachable;
    report.passed &&= !reachable;
  }
  await writeFile(resolve(output, 'launcher.log'), log);
  await writeFile(resolve(output, 'launcher.stdout'), stdout);
  await writeFile(resolve(output, 'report.json'), JSON.stringify(report, null, 2));
}
assert(report.passed, 'Standalone play failed; inspect report.json');
console.log(JSON.stringify({ passed: true, output }));
