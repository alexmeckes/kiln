// Immutable large-scene rendering probe. Timings measure CPU draw submission,
// not GPU completion or whole-game frame rate. Retain baseline before rebuilding.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFile, mkdir, writeFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import os from 'node:os';
import { argumentsMap, launchBrowser, staticServer } from './performance-browser.mjs';

const args = argumentsMap();
assert(
  args.has('output'),
  'Use --output NEW_DIR [--web DIR] [--reference BASELINE_DIR] [--cases center,pan,perspective,empty,overview]',
);
const output = resolve(String(args.get('output')));
const web = resolve(String(args.get('web') || 'web'));
const reference = args.has('reference') ? resolve(String(args.get('reference'))) : null;
const cases = String(args.get('cases') || 'center,pan,perspective,empty,overview').split(',');
assert(
  cases.length &&
    cases.every((name) => ['center', 'pan', 'perspective', 'empty', 'overview'].includes(name)),
);
await mkdir(output, { recursive: false });
const hash = (bytes) => createHash('sha256').update(bytes).digest('hex');
const html = `<!doctype html><meta charset="utf-8"><link rel="icon" href="data:,">
<style>html,body{margin:0;background:black}canvas{display:block;width:512px;height:512px}</style>
<canvas id="canvas" width="512" height="512"></canvas>
<script type="module" src="/__probe.mjs"></script>`;
const probe = await readFile(new URL('../fixtures/sprite-culling-browser.mjs', import.meta.url));
const server = await staticServer(web, {
  compression: false,
  routes: new Map([
    ['/__probe.html', { body: html, type: 'text/html' }],
    ['/__probe.mjs', { body: probe, type: 'text/javascript' }],
  ]),
});
const report = {
  passed: false,
  scope:
    'CPU draw submission and exact canvas screenshots; no GPU completion or game-frame-rate claim',
  wasm_sha256: hash(await readFile(resolve(web, 'pkg/engine_web_bg.wasm'))),
  fixture_sha256: hash(probe),
  host: { platform: os.platform(), arch: os.arch(), cpu: os.cpus()[0]?.model },
  contracts: [],
  runs: [],
};
let browser;
try {
  browser = await launchBrowser();
  report.browser = browser.version();
  const previous = reference
    ? JSON.parse(await readFile(resolve(reference, 'report.json'), 'utf8'))
    : null;
  for (const backend of ['webgl', 'webgpu']) {
    const page = await browser.newPage({
      viewport: { width: 512, height: 512 },
      deviceScaleFactor: 1,
    });
    const errors = [];
    page.on('pageerror', (error) => errors.push(error.message));
    await page.goto(`${server.url}/__probe.html?backend=${backend}`);
    await page.evaluate(() => ready);
    for (const name of cases) {
      const result = await page.evaluate((name) => probe(name), name);
      const png = await page.screenshot({ path: resolve(output, `${backend}-${name}.png`) });
      const ordered = [...result.times].sort((a, b) => a - b);
      const row = {
        backend,
        ...result,
        median_ms: ordered[25],
        p95_ms: ordered[47],
        png_sha256: hash(png),
      };
      report.runs.push(row);
      assert.equal(result.unchanged, true);
      assert.equal(result.renderer.backend, backend === 'webgpu' ? 'BrowserWebGpu' : 'Gl');
      const visibility = result.renderer.sprites.visibility;
      if (visibility) {
        assert.equal(visibility.source_cells, 50157);
        assert.equal(
          visibility.visited_tile_cells,
          name === 'empty' ? 0 : name === 'overview' ? 49152 : 1024,
        );
        assert.equal(visibility.visited_tile_cells + visibility.skipped_tile_cells, 49152);
        assert.equal(
          visibility.emitted_quads,
          { center: 201, pan: 203, perspective: 144, empty: 0, overview: 50157 }[name],
        );
        assert.equal(result.renderer.sprites.instance_upload_bytes, visibility.emitted_quads * 160);
      }
      if (previous) {
        const before = previous.runs.find((r) => r.backend === backend && r.name === name);
        assert(before, `Reference is missing ${backend}/${name}`);
        assert.equal(row.state_sha256, before.state_sha256, 'Simulation differs');
        assert.equal(row.checkpoint_sha256, before.checkpoint_sha256, 'Checkpoint differs');
        assert.equal(row.png_sha256, before.png_sha256, `${backend}/${name} pixels differ`);
        row.before_median_ms = before.median_ms;
      }
    }
    const contracts = await page.evaluate(() => checkContracts());
    assert.match(contracts.failures.texture, /texture.*not loaded/i);
    assert.match(contracts.failures.surface, /program.*not.*(?:loaded|admitted|ready)/i);
    if (contracts.primary.visibility) {
      assert.equal(contracts.primary.visibility.emitted_quads, 0);
      assert.equal(contracts.views[0].sprite_visibility.emitted_quads, 369);
    }
    report.contracts.push({ backend, ...contracts });
    assert.deepEqual(errors, []);
    await page.close();
  }
  report.passed = true;
} finally {
  await browser?.close();
  await server.close();
  await writeFile(resolve(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
}
console.log(
  JSON.stringify(
    {
      passed: report.passed,
      runs: report.runs.map((r) => ({
        backend: r.backend,
        name: r.name,
        median_ms: r.median_ms,
        quads: r.renderer.sprites.quad_count,
        batches: r.renderer.sprites.batch_count,
      })),
    },
    null,
    2,
  ),
);
