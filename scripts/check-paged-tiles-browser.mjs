// Small engine fixture, no independent game build or retained compiler cache.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { argumentsMap, launchBrowser, staticServer } from './performance-browser.mjs';
const args = argumentsMap();
assert(args.has('output'), 'Use --output NEW_DIRECTORY');
const output = resolve(String(args.get('output')));
await mkdir(output, { recursive: false });
const hash = (bytes) => createHash('sha256').update(bytes).digest('hex');
const atlas = await readFile('test-assets/particles/atlas.png');
const texture = hash(atlas);
const routes = new Map([[`/assets/${texture}`, { type: 'image/png', body: atlas }]]);
const chunk_assets = {};
for (let x = -2; x <= 5; x++) {
  const page =
    JSON.stringify({
      format: 'engine-tile-chunk',
      version: 1,
      size: [2, 2],
      cells: ['ground', 'ground', 'ground', 'ground'],
    }) + ' '.repeat(x + 3);
  const id = hash(page);
  chunk_assets[`${x},0`] = id;
  routes.set(`/assets/${id}`, { type: 'application/json', body: page });
}
const owner = 'e5000000-0000-4000-8000-000000000001';
const source = {
  tileset: {
    texture,
    atlas_columns: 1,
    atlas_rows: 1,
    tiles: { ground: { frame: 0, solid: true, tags: [] } },
    frame_animations: [],
  },
  chunk_size: [2, 2],
  cell_size: [1, 1],
  chunks: {},
  chunk_assets,
  origin: [0, 0],
  initial_center: [0, 0],
  focus: null,
  load_radius: 0,
  keep_radius: 1,
  max_resident: 1,
  layer: 0,
  tint: [1, 1, 1, 1],
  filter: 'nearest',
  animation_autoplay: true,
};
const scene = {
  schema_version: 1,
  id: 'e5000000-0000-4000-8000-000000000000',
  label: 'Paged tile admission',
  entities: {
    [owner]: {
      label: 'Paged source',
      parent: null,
      components: {
        'engine.transform3d@1': {
          translation: [0, 0, 0],
          rotation: [0, 0, 0, 1],
          scale: [1, 1, 1],
        },
        'engine.chunked_level_map@1': source,
      },
    },
  },
};
routes.set('/fixture.json', { type: 'application/json', body: JSON.stringify({ scene, owner }) });
routes.set('/probe.mjs', {
  type: 'text/javascript',
  body: await readFile('scripts/fixtures/paged-tiles-browser.mjs'),
});
routes.set('/proof.html', {
  type: 'text/html',
  body: '<!doctype html><link rel="icon" href="data:,"><canvas width="512" height="256"></canvas><script type="module" src="/probe.mjs"></script>',
});
const server = await staticServer('web', { routes });
let browser;
const report = {
  passed: false,
  wasm_sha256: hash(await readFile('web/pkg/engine_web_bg.wasm')),
  backends: [],
};
try {
  browser = await launchBrowser();
  for (const backend of ['webgpu', 'webgl']) {
    const page = await browser.newPage();
    const errors = [];
    page.on('pageerror', (e) => errors.push(e.message));
    await page.goto(`${server.url}/proof.html?backend=${backend}`);
    const result = await page.evaluate(() => ready);
    assert.equal(result.passed, true);
    assert.deepEqual(errors, []);
    report.backends.push({ backend, ...result });
    await page.screenshot({ path: resolve(output, `${backend}.png`) });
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
