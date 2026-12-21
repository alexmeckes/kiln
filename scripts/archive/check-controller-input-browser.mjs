import assert from 'node:assert/strict';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { launchBrowser, staticServer } from './performance-browser.mjs';
assert.equal(
  process.argv.length,
  3,
  'Usage: node scripts/check-controller-input-browser.mjs NEW_DIRECTORY (requires fresh bundled Wasm)',
);
const output = resolve(process.argv[2]);
await mkdir(output, { recursive: false });
const routes = new Map([
  [
    '/__controllers.html',
    {
      body: '<!doctype html><link rel="icon" href="data:,"><canvas width="640" height="480"></canvas><div id="ui" style="width:640px;height:480px"></div><script type="module" src="/__controllers.mjs"></script>',
      type: 'text/html',
    },
  ],
  [
    '/__controllers.mjs',
    {
      body: await readFile('scripts/fixtures/controller-input-browser.mjs'),
      type: 'text/javascript',
    },
  ],
]);
let server, browser;
const errors = [];
let result = { passed: false };
try {
  server = await staticServer('web', { routes, compression: false });
  browser = await launchBrowser();
  const page = await browser.newPage();
  page.on('pageerror', (error) => errors.push(error.stack || error.message));
  await page.goto(server.url + '/__controllers.html');
  await Promise.race([
    page.waitForFunction(() => window.controllerResult),
    new Promise((_, reject) => page.once('pageerror', reject)),
  ]);
  assert.deepEqual(errors, []);
  result = await page.evaluate(() => window.controllerResult);
  assert.equal(result.passed, true);
  await writeFile(resolve(output, 'report.json'), JSON.stringify(result, null, 2) + '\n');
  console.log(JSON.stringify(result, null, 2));
} catch (error) {
  result = { passed: false, error: String(error.message || error), page_errors: errors };
  throw new Error(JSON.stringify(result));
} finally {
  await writeFile(resolve(output, 'report.json'), JSON.stringify(result, null, 2) + '\n');
  await browser?.close();
  await server?.close();
}
