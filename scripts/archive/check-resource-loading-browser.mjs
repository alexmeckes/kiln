import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { readFile, mkdir, writeFile } from 'node:fs/promises';
import { createHash } from 'node:crypto';
import { resolve } from 'node:path';
import { argumentsMap, launchBrowser, staticServer } from './performance-browser.mjs';
const args = argumentsMap();
assert(
  args.has('output') && args.has('resources') && args.has('native'),
  'Use --output NEW_DIR --resources DIR --native REPORT',
);
const output = resolve(String(args.get('output'))),
  resources = resolve(String(args.get('resources')));
await mkdir(output, { recursive: false });
const native = JSON.parse(await readFile(String(args.get('native')), 'utf8'));
assert.equal(native.passed, true);
const hash = (bytes) => createHash('sha256').update(bytes).digest('hex');
const world = await readFile(`${resources}/player/world.json`);
const probe = await readFile('scripts/fixtures/resource-loading-browser.mjs');
const faultBytes = Buffer.alloc(8, 7),
  faultId = hash(faultBytes);
const routes = new Map([
  [
    '/__probe.html',
    {
      body: '<!doctype html><link rel="icon" href="data:,"><canvas width="640" height="360"></canvas><script type="module" src="/__probe.mjs"></script>',
      type: 'text/html',
    },
  ],
  ['/__probe.mjs', { body: probe, type: 'text/javascript' }],
  [
    '/__uploads.mjs',
    {
      body: await readFile('scripts/fixtures/resource-upload-browser.mjs'),
      type: 'text/javascript',
    },
  ],
  ['/world.json', { body: world, type: 'application/json' }],
  [`/assets/${faultId}`, { body: faultBytes, type: 'application/octet-stream' }],
]);
for (const asset of JSON.parse(await readFile(`${resources}/player/assets.index.json`, 'utf8')))
  routes.set(`/assets/${asset.asset_id}`, {
    body: await readFile(`${resources}/player/${asset.path}`),
    type: 'application/octet-stream',
  });
const server = await staticServer('web', { routes, compression: false });
let browser;
const report = {
  passed: false,
  scope:
    'Three-scene native/Wasm exact state and save continuation; real WebGPU/WebGL admission, shared ownership and cancelled/corrupt browser fetches. Budgets measure retained/reserved resources, not RSS.',
  wasm_sha256: hash(await readFile('web/pkg/engine_web_bg.wasm')),
  host_sha256: hash(await readFile('web/player-runtime.js')),
  fixture_sha256: hash(world),
  runs: [],
};
try {
  browser = await launchBrowser();
  for (const backend of ['webgl', 'webgpu']) {
    const page = await browser.newPage();
    const errors = [];

    page.on('pageerror', (e) => errors.push(e.message));
    try {
      await page.goto(`${server.url}/__probe.html?backend=${backend}`);
      await page.evaluate(() => ready);
      const replay = await page.evaluate((trace) => fixture.replay(trace), native.trace);
      assert.deepEqual(
        replay.states,
        native.trace.map((e) => e.state),
        `${backend} complete native/Wasm state`,
      );
      const uploads = await page.evaluate(() => fixture.uploads());
      let mode = 'delay',
        delayed = 0,
        corrupted = 0;
      const pendingRoutes = new Set();
      await page.route(
        (url) => new URL(url).pathname === `/assets/${faultId}`,
        (route) => {
          const task = (async () => {
            if (mode === 'corrupt') {
              corrupted++;
              await route.fulfill({ body: Buffer.alloc(8, 3) });
            } else {
              delayed++;
              await new Promise((resolve) => setTimeout(resolve, 100));
              await route.continue().catch(() => {});
            }
          })();
          pendingRoutes.add(task);
          task.finally(() => pendingRoutes.delete(task));
          return task;
        },
      );
      const faults = await page.evaluate((id) => fixture.faults(id), faultId);
      await Promise.all([...pendingRoutes]);
      assert(delayed > 0, 'Delayed HTTP response was not exercised');
      mode = 'corrupt';
      const failure = await page.evaluate((id) => fixture.failure(id), faultId);
      assert(corrupted > 0, 'Corrupt HTTP response was not exercised');
      await page.screenshot({ path: `${output}/${backend}.png` });
      assert.deepEqual(errors, []);
      report.runs.push({
        backend,
        states: replay.states.length,
        memory: replay.memory,
        renderer: replay.renderer,
        uploads,
        faults,
        failure,
      });
      await page.evaluate(() => fixture.dispose());
    } finally {
      await page.close();
    }
  }
  report.passed = true;
} catch (error) {
  report.error = error.stack || String(error);
  throw error;
} finally {
  const cleanup = await Promise.allSettled([browser?.close(), server.close()]);
  report.cleanup_errors = cleanup
    .filter((item) => item.status === 'rejected')
    .map((item) => String(item.reason));
  if (report.cleanup_errors.length === 0) {
    try {
      // This proof owns only its output, never the input package or SDK target.
      report.storage = JSON.parse(
        execFileSync(
          'python3',
          [
            '-c',
            'import json,sys; from build_storage import finish_proof; print(json.dumps(finish_proof(sys.argv[1])))',
            output,
          ],
          { cwd: resolve('scripts'), encoding: 'utf8' },
        ),
      );
      if (report.storage.cleanup_failed) report.cleanup_errors.push(report.storage.cleanup_failed);
    } catch (error) {
      report.cleanup_errors.push(String(error));
    }
  }
  if (report.cleanup_errors.length) report.passed = false;
  await writeFile(`${output}/report.json`, JSON.stringify(report, null, 2));
  assert.equal(report.cleanup_errors.length, 0, 'Proof cleanup failed');
}
console.log(JSON.stringify({ passed: true, report: `${output}/report.json` }));
