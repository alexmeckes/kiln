import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { readFile, mkdir, writeFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { createHash } from 'node:crypto';
import { argumentsMap, launchBrowser, staticServer } from './performance-browser.mjs';
const args = argumentsMap();
assert(
  args.has('output') && args.has('fixture'),
  'Use --output NEW_DIR --fixture NATIVE_FIXTURE_DIR',
);
const output = resolve(String(args.get('output'))),
  fixture = resolve(String(args.get('fixture')));
await mkdir(output, { recursive: false });
const native = JSON.parse(await readFile(`${fixture}/native.json`, 'utf8'));
assert(native.passed);
const player = `${fixture}/resources/player`;
const routes = new Map([
  [
    '/proof.html',
    {
      type: 'text/html',
      body: '<!doctype html><link rel="icon" href="data:,"><canvas width="640" height="360"></canvas><script type="module" src="/probe.mjs"></script>',
    },
  ],
  [
    '/probe.mjs',
    { type: 'text/javascript', body: await readFile('scripts/fixtures/native-pages-browser.mjs') },
  ],
  ['/scene.json', { type: 'application/json', body: await readFile(`${player}/scene.json`) }],
]);
for (const asset of JSON.parse(await readFile(`${player}/assets.index.json`, 'utf8')))
  routes.set(`/assets/${asset.asset_id}`, {
    type: 'application/octet-stream',
    body: await readFile(`${player}/${asset.path}`),
  });
const server = await staticServer('web', { routes });
let browser;
const report = {
  passed: false,
  scope:
    'Headless native/Wasm exact saved page state and solver continuation, real WebGPU/WebGL draw admission. No native OS window evidence.',
  wasm_sha256: createHash('sha256')
    .update(await readFile('web/pkg/engine_web_bg.wasm'))
    .digest('hex'),
  runs: [],
};
try {
  browser = await launchBrowser();
  for (const backend of ['webgl', 'webgpu']) {
    const page = await browser.newPage();
    const errors = [];
    page.on('pageerror', (e) => errors.push(e.message));
    try {
      await page.goto(`${server.url}/proof.html?backend=${backend}`);
      await page.evaluate(() => ready);
      const result = await page.evaluate((records) => fixture.replay(records), native.records);
      assert.deepEqual(
        result.results[0].state,
        native.records[0].state,
        `${backend} initial page admission`,
      );
      for (let i = 0; i < native.records.length; i++) {
        assert.deepEqual(
          result.results[i + 1].before,
          native.records[i].state,
          `${backend} ${native.records[i].label} restoration`,
        );
        assert.deepEqual(
          result.results[i + 1].after,
          native.records[i].after,
          `${backend} ${native.records[i].label} continuation`,
        );
      }
      assert.deepEqual(errors, []);
      await page.screenshot({ path: `${output}/${backend}.png` });
      report.runs.push({
        backend,
        records: native.records.length,
        steps_per_record: 8,
        renderer: result.renderer,
        failed_fetch_preserved: result.failed_fetch_preserved,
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
    .filter((x) => x.status === 'rejected')
    .map((x) => String(x.reason));
  if (!report.cleanup_errors.length) {
    try {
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
