// Replays the native pixel-presentation fixture on real browser GPU backends.
//
//   node scripts/browser/check-pixel-presentation-browser.mjs --output NEW_DIR --fixture NATIVE_DIR
//     [--backend all|webgpu|webgl] [--web web] [--port N] [--case PREFIX]
//
// NATIVE_DIR is the output of the pixel_presentation example (fixture.json, native.json
// and the PNGs). Chrome runs with --force-color-profile=srgb at device scale 1; every
// frame is the screenshot of the canvas element, decoded with getImageData, and the
// page runs the same assertions as the native example (scripts/pixel-presentation/cases)
// plus a check that drawing never changes the simulation state. Bytes are compared with
// native and the maximum channel delta is reported, never tolerated. Needs web/pkg
// (scripts/build-web.sh) and the Playwright packages (npm ci).
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdir, readdir, readFile, writeFile } from 'node:fs/promises';
import { dirname, join, relative, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { argumentsMap, launchBrowser, staticServer, withTimeout } from './performance-browser.mjs';

const root = fileURLToPath(new URL('../../', import.meta.url));
const options = argumentsMap();
assert.ok(
  options.has('output') && options.has('fixture'),
  'Use --output NEW_DIR --fixture NATIVE_DIR [--backend all|webgpu|webgl] [--web web] [--port N] [--case PREFIX]',
);
const output = resolve(String(options.get('output')));
const fixtureDirectory = resolve(String(options.get('fixture')));
const web = resolve(String(options.get('web') || resolve(root, 'web')));
const selected = String(options.get('backend') || 'all');
assert.ok(['all', 'webgpu', 'webgl'].includes(selected), '--backend must be all, webgpu or webgl');
const backends = selected === 'all' ? ['webgpu', 'webgl'] : [selected];
const port = options.has('port') ? Number(options.get('port')) : 0;
assert.ok(Number.isInteger(port) && port >= 0 && port < 65536, '--port must be 0..65535');
const prefix = options.has('case') ? String(options.get('case')) : '';
await mkdir(dirname(output), { recursive: true });
await mkdir(output, { recursive: false }); // Refuse to overwrite existing evidence.

const readJson = async (path) => JSON.parse(await readFile(path, 'utf8'));
const fixture = await readJson(resolve(fixtureDirectory, 'fixture.json'));
const native = await readJson(resolve(fixtureDirectory, 'native.json'));
assert.equal(fixture.format, 'pixel-presentation-fixture-v1', 'Unsupported fixture format');
const items = fixture.cases.filter((item) => item.name.startsWith(prefix));
assert.ok(items.length, `No fixture case starts with "${prefix}"`);
const nativeCaptures = new Map(native.cases.map((item) => [item.name, item.captures]));

// The page, its modules and the case registry are served from memory; web/pkg and
// the Wasm come from the web directory.
const routes = new Map([
  [
    '/',
    {
      body: await readFile(resolve(root, 'scripts/fixtures/pixel-presentation.html')),
      type: 'text/html',
    },
  ],
  [
    '/pixel-presentation.mjs',
    {
      body: await readFile(resolve(root, 'scripts/fixtures/pixel-presentation.mjs')),
      type: 'text/javascript',
    },
  ],
]);
async function addModules(directory) {
  for (const entry of await readdir(directory, { withFileTypes: true })) {
    const path = join(directory, entry.name);
    if (entry.isDirectory()) await addModules(path);
    else if (entry.name.endsWith('.mjs'))
      routes.set('/' + relative(resolve(root, 'scripts'), path).split('\\').join('/'), {
        body: await readFile(path),
        type: 'text/javascript',
      });
  }
}
await addModules(resolve(root, 'scripts/pixel-presentation'));

const sha256 = (bytes) => createHash('sha256').update(bytes).digest('hex');
const server = await staticServer(web, { compression: false, routes, port });
const report = {
  format: 'pixel-presentation-browser-v1',
  started_at: new Date().toISOString(),
  passed: false,
  fixture: fixtureDirectory,
  wasm_sha256: sha256(await readFile(resolve(web, 'pkg/engine_web_bg.wasm'))),
  bindings_sha256: sha256(await readFile(resolve(web, 'pkg/engine_web.js'))),
  backends: [],
};
const persist = () =>
  writeFile(resolve(output, 'browser.json'), JSON.stringify(report, null, 2) + '\n');
const say = (status, text) => console.log(`${status} ${text}`);

let browser;
let failures = 0;
try {
  browser = await launchBrowser({ args: ['--force-color-profile=srgb'] });
  report.browser = browser.version();
  for (const backend of backends) {
    const context = await browser.newContext({
      viewport: { width: 1080, height: 1920 },
      deviceScaleFactor: 1,
    });
    const page = await context.newPage();
    const run = { backend, cases: [], page_errors: [], request_failures: [] };
    report.backends.push(run);
    page.on('pageerror', (error) => run.page_errors.push(String(error)));
    page.on(
      'console',
      (message) => message.type() === 'error' && run.page_errors.push(message.text()),
    );
    page.on('requestfailed', (request) =>
      run.request_failures.push({ url: request.url(), error: request.failure() }),
    );
    await page.exposeFunction('__viewport', (width, height) =>
      page.setViewportSize({ width, height }),
    );
    await page.exposeFunction('__screenshot', async (name, label) => {
      const bytes = await page.locator('#case-canvas').screenshot();
      const stem = `${backend}-${name.replaceAll('/', '-')}${label ? '-' + label : ''}`;
      await writeFile(resolve(output, `${stem}.png`), bytes);
      return bytes.toString('base64');
    });
    await page.exposeFunction('__nativePng', async (png) =>
      (await readFile(resolve(fixtureDirectory, png))).toString('base64'),
    );
    await page.goto(`${server.url}/?backend=${backend}`);
    await withTimeout(
      page.evaluate(() => window.pixelLab.ready),
      120000,
      `${backend} startup`,
    );
    for (const item of items) {
      const result = await withTimeout(
        page.evaluate(
          ([f, i, c]) => window.pixelLab.runCase(f, i, c),
          [{ camera: fixture.camera }, item, nativeCaptures.get(item.name) ?? []],
        ),
        180000,
        `${backend} ${item.name}`,
      );
      run.cases.push(result);
      say(result.passed ? 'PASS' : 'FAIL', `${backend} ${item.name}`);
      for (const check of result.assertions) {
        if (!check.passed) {
          failures++;
          say('FAIL', `${backend} ${item.name}: ${check.name} (${check.detail})`);
        }
      }
      for (const capture of result.captures) {
        const same = capture.native_comparison;
        if (same && !same.identical)
          say(
            'NOTE',
            `${backend} ${item.name}${capture.label ? ' ' + capture.label : ''} differs from native: ${JSON.stringify(same)}`,
          );
      }
      if (!result.passed && !result.assertions.some((check) => !check.passed)) failures++;
    }
    if (run.page_errors.length) {
      failures++;
      say('FAIL', `${backend}: page errors ${JSON.stringify(run.page_errors)}`);
    }
    await context.close();
  }
  report.passed = failures === 0;
} finally {
  await persist();
  await browser?.close();
  await server.close();
}
console.log(
  `${report.passed ? 'PASS' : 'FAIL'} pixel presentation browser check: ${failures} failure(s), ${resolve(output, 'browser.json')}`,
);
process.exit(report.passed ? 0 : 1);
