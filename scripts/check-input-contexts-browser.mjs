// Actual browser keyboard events + shipped GameHost + Rust device mapping/routing.
// Gamepad samples are controlled; this does not claim physical controller testing.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { launchBrowser, staticServer } from './performance-browser.mjs';
assert.equal(
  process.argv.length,
  3,
  'Usage: node scripts/check-input-contexts-browser.mjs NEW_DIRECTORY (run --input-contexts parity first)',
);
const output = resolve(process.argv[2]);
await mkdir(output, { recursive: false });
execFileSync(resolve('.tools/bin/wasm-bindgen'), [
  'target/wasm32-unknown-unknown/release/examples/input_contexts.wasm',
  '--target',
  'web',
  '--out-dir',
  output,
]);
const html = `<!doctype html><link rel="icon" href="data:,"><canvas id="canvas" width="200" height="100"></canvas><div id="layer"></div><button id="save">Save</button><button id="load">Load</button><button id="consume">Consume</button><script type="module" src="/__probe.mjs"></script>`;
const probe = `import init, { InputProbe } from '/__probe.js';
import { GameHost } from '/game-host.js';
await init({ module_or_path: '/__probe_bg.wasm' });
let runtime = new InputProbe();
const host = new GameHost(
  document.getElementById('canvas'),
  document.getElementById('layer'),
);
host.configure(JSON.parse(runtime.scene_json()));
host.enabled = true;
window.padValue = 0;
Object.defineProperty(navigator, 'getGamepads', {
  value: () => [{ index: 0, connected: true, id: 'fixture', mapping: 'standard', buttons: [{ value: window.padValue }], axes: [] }],
});
window.tape = [];
window.state = () => JSON.parse(runtime.state_json());
window.counts = () => state().resources['fixture.input_observations@1'];
const record = (op, extra = {}) => tape.push({ op, ...extra, state: state() });
window.sample = () => {
  const input = host.input(runtime);
  runtime.step(JSON.stringify(input));
  record('step', { input });
};
document.getElementById('save').onclick = () => {
  localStorage.setItem('input-context-fixture', runtime.save_json());
  record('save');
};
document.getElementById('load').onclick = () => {
  runtime.free();
  runtime = new InputProbe();
  runtime.load_json(localStorage.getItem('input-context-fixture'));
  host.configure(JSON.parse(runtime.scene_json()));
  record('load');
};
document.getElementById('consume').onclick = () => {
  const result = runtime.consume();
  record('consume', { result });
};
window.ready = true;
`;
const routes = new Map([
  ['/__probe.html', { body: html, type: 'text/html' }],
  ['/__probe.mjs', { body: probe, type: 'text/javascript' }],
  [
    '/__probe.js',
    { body: await readFile(resolve(output, 'input_contexts.js')), type: 'text/javascript' },
  ],
  [
    '/__probe_bg.wasm',
    { body: await readFile(resolve(output, 'input_contexts_bg.wasm')), type: 'application/wasm' },
  ],
]);
let browser, server;
const report = {
  passed: false,
  scope:
    'Real Chromium keyboard events, shipped GameHost, Rust mapping/routing, modal hold barriers and localStorage save/load; controlled Gamepad API samples, not a physical controller; exact native replay of every captured state',
};
try {
  server = await staticServer('web', { routes, compression: false });
  browser = await launchBrowser();
  const page = await browser.newPage();
  const errors = [];
  page.on('pageerror', (e) => errors.push(e.message));
  await page.goto(server.url + '/__probe.html');
  await page.waitForFunction(() => window.ready);
  const sample = () => page.evaluate(() => sample());
  await sample();
  await page.keyboard.down('KeyW');
  await sample();
  await page.keyboard.down('KeyM');
  await sample();
  await page.keyboard.up('KeyM');
  await sample();
  assert.equal((await page.evaluate(() => counts())).move_samples, 2);
  await page.keyboard.down('Enter');
  await sample();
  await sample();
  let observed = await page.evaluate(() => counts());
  assert.equal(observed.menu_confirm, 1);
  assert.equal(observed.game_confirm, 0);
  assert.equal(observed.move_samples, 2);
  await page.keyboard.up('Enter');
  await page.keyboard.up('KeyW');
  await sample();
  await page.keyboard.down('Enter');
  await sample();
  assert.equal((await page.evaluate(() => counts())).game_confirm, 1);
  await page.keyboard.down('KeyW');
  await sample();
  const savedMovement = (await page.evaluate(() => counts())).move_samples;
  await page.click('#save');
  await page.keyboard.up('Enter');
  await sample();
  await page.evaluate(() => (window.padValue = 1));
  await page.click('#load');
  await sample();
  await sample();
  assert.equal(
    (await page.evaluate(() => counts())).game_confirm,
    1,
    'Held gamepad after load must rearm',
  );
  await page.keyboard.down('KeyW'); // Real repeated keydown after host capture reset.
  await sample();
  assert.equal((await page.evaluate(() => counts())).move_samples, savedMovement);
  await page.keyboard.up('KeyW');
  await page.click('#consume');
  await page.click('#consume');
  const consumption = await page.evaluate(() =>
    tape.filter((e) => e.op === 'consume').map((e) => e.result),
  );
  assert.deepEqual(consumption, [true, false]);
  await page.evaluate(() => (window.padValue = 0));
  await sample();
  await page.evaluate(() => (window.padValue = 1));
  await sample();
  await sample();
  assert.equal(
    (await page.evaluate(() => counts())).game_confirm,
    2,
    'Fresh gamepad edge is delivered once',
  );
  assert.deepEqual(errors, []);
  const tape = await page.evaluate(() => window.tape);
  const trace = resolve(output, 'input-tape.json');
  await writeFile(trace, JSON.stringify(tape));
  const native = JSON.parse(
    execFileSync(resolve('target/debug/examples/input_contexts'), [trace], {
      encoding: 'utf8',
      maxBuffer: 16 * 1024 * 1024,
    }),
  );
  assert.equal(native.passed, true);
  // Compare JSON transport numbers exactly, just like the native/Wasm verifier:
  // Rust's integer/float JSON variants differ even for 1 versus 1.0.
  assert.deepEqual(
    native.states,
    tape.map((event) => event.state),
  );
  await writeFile(resolve(output, 'native-replay.json'), JSON.stringify(native));
  report.frames = tape.filter((e) => e.op === 'step').length;
  report.operations = tape.length;
  report.native_replay = { passed: true, states: native.states.length };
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
