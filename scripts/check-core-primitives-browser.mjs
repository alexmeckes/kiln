// Real browser + real fixture Wasm, sharing the shipped host clock accounting.
// No renderer change or GPU claim; uses the SDK build and retains small evidence.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { launchBrowser, staticServer } from './performance-browser.mjs';
assert.equal(
  process.argv.length,
  4,
  'Usage: node scripts/check-core-primitives-browser.mjs NEW_OUTPUT NATIVE_REPORT',
);
const output = resolve(process.argv[2]);
await mkdir(output, { recursive: false });
const expected = JSON.parse(await readFile(process.argv[3], 'utf8')).browser_expected;
assert(expected, 'Current native core_primitives report required');
execFileSync(
  resolve('.tools/bin/wasm-bindgen'),
  [
    'target/wasm32-unknown-unknown/release/examples/core_primitives.wasm',
    '--target',
    'web',
    '--out-dir',
    output,
  ],
  { stdio: 'inherit' },
);
const html = `<!doctype html><link rel="icon" href="data:,"><button id="pause">Pause</button><button id="save">Save</button><button id="load">Load</button><button id="resume">Resume</button><script type="module" src="/__probe.mjs"></script>`;
const probe = `import init, { PrimitiveProbe } from '/__probe.js';
import { FixedStepAccounting, observeFixedTick } from '/player-runtime.js';
await init({ module_or_path: '/__probe_bg.wasm' });
let runtime = new PrimitiveProbe();
const clock = new FixedStepAccounting();
window.sample = (n) => {
  for (let i = 0; i < n; i++) {
    const paused = runtime.needs_paused_steps();
    clock.admit(1 / 60, 1 / 60);
    observeFixedTick(
      runtime,
      () => runtime.action_step(1, '{"actions":{}}'),
      () => clock.consume(paused),
      paused,
    );
  }
};
window.state = () => JSON.parse(runtime.state_json());
window.ledger = () => clock.report(0);
document.getElementById('pause').onclick = () =>
  runtime.set_player_paused(true);
document.getElementById('resume').onclick = () =>
  runtime.set_player_paused(false);
document.getElementById('save').onclick = () =>
  localStorage.setItem('core-primitives', runtime.save_json());
document.getElementById('load').onclick = () => {
  runtime.free();
  runtime = new PrimitiveProbe();
  runtime.load_json(localStorage.getItem('core-primitives'));
};
window.ready = true;
`;
const routes = new Map([
  ['/__probe.html', { body: html, type: 'text/html' }],
  ['/__probe.mjs', { body: probe, type: 'text/javascript' }],
  [
    '/__probe.js',
    { body: await readFile(resolve(output, 'core_primitives.js')), type: 'text/javascript' },
  ],
  [
    '/__probe_bg.wasm',
    { body: await readFile(resolve(output, 'core_primitives_bg.wasm')), type: 'application/wasm' },
  ],
]);
let browser;
let server;
const report = {
  passed: false,
  scope:
    'Real browser DOM pause/save/load/resume with actual fixture Wasm and shipped clock helper; no GPU claim',
};
try {
  server = await staticServer('web', { routes, compression: false });
  browser = await launchBrowser();
  const page = await browser.newPage();
  const errors = [];
  page.on('pageerror', (e) => errors.push(e.message));
  await page.goto(server.url + '/__probe.html');
  await page.waitForFunction(() => window.ready);
  await page.evaluate(() => sample(2));
  await page.click('#pause');
  await page.evaluate(() => sample(3));
  assert.equal((await page.evaluate(() => state())).tick, 2);
  await page.click('#save');
  await page.evaluate(() => sample(2));
  const continued = await page.evaluate(() => state());
  await page.click('#load');
  await page.evaluate(() => sample(2));
  assert.deepEqual(await page.evaluate(() => state()), continued);
  await page.click('#resume');
  await page.evaluate(() => sample(1));
  assert.deepEqual(await page.evaluate(() => state()), expected);
  report.clock = await page.evaluate(() => ledger());
  assert.equal(report.clock.simulated_ticks, 3);
  assert.equal(report.clock.paused_domain_samples, 7);
  assert(Math.abs(report.clock.reconciliation_error_seconds) < 1e-12);
  assert.deepEqual(errors, []);
  report.browser = browser.version();
  report.passed = true;
} catch (error) {
  report.error = String(error.stack || error);
  throw error;
} finally {
  await browser?.close();
  await server?.close();
  await writeFile(resolve(output, 'report.json'), JSON.stringify(report, null, 2));
}
console.log(JSON.stringify(report));
