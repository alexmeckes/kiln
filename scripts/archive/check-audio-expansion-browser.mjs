import assert from 'node:assert/strict';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { createHash } from 'node:crypto';
import { argumentsMap, launchBrowser, staticServer } from './performance-browser.mjs';
const args = argumentsMap();
assert(
  args.has('output') && args.has('fixture'),
  'Use --output NEW_DIRECTORY --fixture native.json',
);
const output = resolve(String(args.get('output')));
await mkdir(output, { recursive: false });
const fixture = await readFile(String(args.get('fixture')));
const routes = new Map([
  [
    '/proof.html',
    {
      type: 'text/html',
      body: '<!doctype html><link rel="icon" href="data:,"><pre>Rendering bounded audio effects…</pre><script type="module" src="/probe.mjs"></script>',
    },
  ],
  [
    '/probe.mjs',
    {
      type: 'text/javascript',
      body: await readFile('scripts/fixtures/audio-expansion-browser.mjs'),
    },
  ],
  ['/fixture.json', { type: 'application/json', body: fixture }],
]);
const server = await staticServer('web', { routes });
let browser;
const report = {
  passed: false,
  fixture_sha256: createHash('sha256').update(fixture).digest('hex'),
  host_sha256: createHash('sha256')
    .update(await readFile('web/game-host-audio.js'))
    .digest('hex'),
};
try {
  browser = await launchBrowser();
  const page = await browser.newPage();
  const errors = [];
  page.on('pageerror', (e) => errors.push(e.message));
  await page.goto(`${server.url}/proof.html`);
  const result = await page.evaluate(() => ready);
  assert.equal(result.passed, true);
  assert.deepEqual(errors, []);
  Object.assign(report, result);
} catch (error) {
  report.error = String(error.stack || error).slice(0, 8000);
  throw error;
} finally {
  await browser?.close();
  await server.close();
  await writeFile(resolve(output, 'report.json'), JSON.stringify(report, null, 2));
}
console.log(JSON.stringify({ passed: true, report: resolve(output, 'report.json') }));
