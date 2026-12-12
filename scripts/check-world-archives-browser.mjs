// Requires current SDK native report and matching web/pkg; no game builds.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { argumentsMap, launchBrowser, staticServer } from './performance-browser.mjs';
const args = argumentsMap();
assert(args.has('output') && args.has('native'), 'Use --output NEW_DIR --native NATIVE_REPORT');
const output = resolve(String(args.get('output')));
await mkdir(output, { recursive: false });
const hash = (bytes) => createHash('sha256').update(bytes).digest('hex');
const routes = new Map([
  [
    '/world.json',
    { type: 'application/json', body: await readFile('scripts/fixtures/world-archives.json') },
  ],
  [
    '/probe.mjs',
    {
      type: 'text/javascript',
      body: await readFile('scripts/fixtures/world-archives-browser.mjs'),
    },
  ],
  [
    '/proof.html',
    {
      type: 'text/html',
      body: '<!doctype html><link rel="icon" href="data:,"><script type="module" src="/probe.mjs"></script>',
    },
  ],
]);
const server = await staticServer('web', { routes });
let browser;
const report = {
  passed: false,
  wasm_sha256: hash(await readFile('web/pkg/engine_web_bg.wasm')),
  fixture_sha256: hash(await readFile('scripts/fixtures/world-archives.json')),
};
try {
  browser = await launchBrowser();
  report.browser = browser.version();
  const page = await browser.newPage();
  const errors = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.goto(`${server.url}/proof.html`);
  const result = await page.evaluate(() => ready);
  const native = JSON.parse(await readFile(String(args.get('native')), 'utf8'));
  assert.deepEqual(
    result,
    native,
    'Archived physics, clocks, snapshots or continuation differ. Match the SDK web build with cargo run -p engine_runtime --features bundled-arena --example world_archives --locked.',
  );
  assert.deepEqual(errors, []);
  report.result = result;
  report.passed = true;
} catch (error) {
  report.error = (error.stack || String(error)).slice(0, 8000);
  throw error;
} finally {
  await browser?.close();
  await server.close();
  await writeFile(`${output}/report.json`, JSON.stringify(report, null, 2));
}
console.log(JSON.stringify({ passed: true, report: `${output}/report.json` }));
