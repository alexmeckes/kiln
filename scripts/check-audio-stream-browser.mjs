import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdir, readFile, readdir, writeFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { argumentsMap, launchBrowser, staticServer } from './performance-browser.mjs';
const args = argumentsMap();
assert(args.has('output') && args.has('native'), 'Use --output NEW_DIR --native NATIVE_REPORT');
const output = resolve(String(args.get('output')));
await mkdir(output, { recursive: false });
const hash = (bytes) => createHash('sha256').update(bytes).digest('hex');
const root = 'scripts/fixtures/audio-stream';
const routes = new Map();
for (const file of await readdir(root)) {
  const body = await readFile(`${root}/${file}`);
  const type = file.endsWith('.mjs')
    ? 'text/javascript'
    : file.endsWith('.flac')
      ? 'audio/flac'
      : 'application/json';
  routes.set(`/${file}`, { body, type });
  if (file.endsWith('.flac') || file === 'stream.json')
    routes.set(`/assets/${hash(body)}`, { body, type });
}
routes.set('/proof.html', {
  type: 'text/html',
  body: '<!doctype html><link rel="icon" href="data:,"><script type="module" src="/probe.mjs"></script>',
});
const server = await staticServer('web', { routes });
let browser;
const report = {
  passed: false,
  wasm_sha256: hash(await readFile('web/pkg/engine_web_bg.wasm')),
  host_sha256: hash(await readFile('web/game-host-audio.js')),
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
  assert.equal(result.pcm.length, native.pcm.length);
  for (let index = 0; index < native.pcm.length; index++)
    assert.equal(result.pcm[index], native.pcm[index], `PCM bits at ${index}`);
  for (const key of ['metadata', 'final_state', 'continued'])
    assert.deepEqual(result[key], native[key], `Native/Wasm ${key}`);
  assert.deepEqual(errors, []);
  assert.deepEqual(result.device.audio_diagnostics, []);
  report.result = { ...result, pcm: { frames: result.pcm.length, exact_native_wasm_match: true } };
  report.requests = server.requests;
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
