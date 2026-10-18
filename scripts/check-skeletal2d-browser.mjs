// GPU acceptance for one SDK mesh fixture; no independent game or build cache.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { argumentsMap, launchBrowser, staticServer } from './performance-browser.mjs';
const args = argumentsMap();
assert(
  args.has('output') && args.has('fixture'),
  'Use --output NEW_DIRECTORY --fixture native.json from check-skeletal2d',
);
const output = resolve(String(args.get('output')));
await mkdir(output, { recursive: false });
const hash = (b) => createHash('sha256').update(b).digest('hex');
const native = JSON.parse(await readFile(String(args.get('fixture')), 'utf8'));
assert.equal(native.ok, true);
const scene = native.result.scene;
const owner = '76000000-0000-4000-8000-000000000001';
const atlas = await readFile('test-assets/particles/atlas.png');
const texture = hash(atlas);
scene.entities[owner].components['engine.sprite@1'].texture = texture;
scene.entities[owner].components['engine.sprite@1'].tint = [1, 0.03, 0.03, 1];
const routes = new Map([
  [`/assets/${texture}`, { type: 'image/png', body: atlas }],
  ['/fixture.json', { type: 'application/json', body: JSON.stringify({ scene, owner }) }],
  [
    '/probe.mjs',
    { type: 'text/javascript', body: await readFile('scripts/fixtures/skeletal2d-browser.mjs') },
  ],
  [
    '/proof.html',
    {
      type: 'text/html',
      body: '<!doctype html><style>body{margin:0}canvas{display:block}</style><link rel="icon" href="data:,"><canvas width="512" height="256"></canvas><script type="module" src="/probe.mjs"></script>',
    },
  ],
]);
const server = await staticServer('web', { routes });
let browser;
const report = {
  passed: false,
  wasm_sha256: hash(await readFile('web/pkg/engine_web_bg.wasm')),
  backends: [],
};
async function capture(page, name) {
  const png = await page.locator('canvas').screenshot({ path: resolve(output, name) });
  return page.evaluate(async (base64) => {
    const img = new Image();
    img.src = `data:image/png;base64,${base64}`;
    await img.decode();
    const c = document.createElement('canvas');
    c.width = img.width;
    c.height = img.height;
    const ctx = c.getContext('2d');
    ctx.drawImage(img, 0, 0);
    const at = (x, y) =>
      Array.from(
        ctx.getImageData(
          Math.floor(((x - 0.7) / 6 + 0.5) * c.width),
          Math.floor((0.5 - (y - 0.4) / 3) * c.height),
          1,
          1,
        ).data,
      );
    return { old: at(1.7, 0), bent: at(1.5, 0.6) };
  }, png.toString('base64'));
}
const red = (p) => p[0] > p[1] + 50 && p[0] > p[2] + 50;
try {
  browser = await launchBrowser();
  for (const backend of ['webgpu', 'webgl']) {
    const page = await browser.newPage({ viewport: { width: 512, height: 256 } });
    const errors = [];
    page.on('pageerror', (e) => errors.push(e.message));
    await page.goto(`${server.url}/proof.html?backend=${backend}`);
    const initial = await page.evaluate(() => ready);
    const before = await capture(page, `${backend}-rest.png`);
    assert.equal(initial.pose.old, owner);
    assert.equal(initial.pose.bent, '');
    assert(red(before.old));
    assert(!red(before.bent));
    const bent = await page.evaluate(() => renderPose(30));
    const after = await capture(page, `${backend}-bent.png`);
    assert.equal(bent.old, '');
    assert.equal(bent.bent, owner);
    assert(!red(after.old));
    assert(red(after.bent));
    assert.notDeepEqual(bent.bounds, initial.pose.bounds);
    assert.equal(await page.evaluate(() => checkContinuation()), true);
    assert.deepEqual(errors, []);
    report.backends.push({
      backend,
      renderer: initial.renderer,
      before,
      after,
      rest_bounds: initial.pose.bounds,
      bent_bounds: bent.bounds,
      saved_continuation: true,
      picking_matches_pixels: true,
    });
    await page.close();
  }
  report.passed = true;
} catch (error) {
  report.error = String(error.stack || error).slice(0, 8000);
  throw error;
} finally {
  await browser?.close();
  await server.close();
  await writeFile(resolve(output, 'report.json'), JSON.stringify(report, null, 2));
}
console.log(JSON.stringify({ passed: true, report: resolve(output, 'report.json') }));
