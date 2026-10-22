// Bounded stock-runtime proof on actual WebGPU and WebGL devices. Requires current
// matching CLI/Wasm; cargo uses only the shared SDK target, never a copied cache.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { statfsSync } from 'node:fs';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { argumentsMap, launchBrowser, staticServer, withTimeout } from './performance-browser.mjs';

const root = fileURLToPath(new URL('../', import.meta.url));
const options = argumentsMap();
assert.ok(options.has('output'), 'Use --output NEW_DIRECTORY');
const output = resolve(String(options.get('output')));
await mkdir(dirname(output), { recursive: true });
await mkdir(output, { recursive: false });
const document = `<!doctype html><meta charset="utf-8"><link rel="icon" href="data:,">
<style>body{margin:0}canvas{display:block;width:640px;height:360px}</style>
<canvas width="640" height="360"></canvas><script type="module" src="/__transform.mjs"></script>`;
let browser;
let server;
const report = {
  passed: false,
  scope: 'Stock Rust/Wasm state and real WebGPU/WebGL pixels',
  runs: [],
};
try {
  const disk = statfsSync(root);
  assert.ok(disk.bavail * disk.bsize >= 12 * 1024 ** 3, 'At least 12 GiB free required');
  const proof = JSON.parse(
    execFileSync(
      'cargo',
      [
        'run',
        '--locked',
        '--quiet',
        '-p',
        'engine_runtime',
        '--example',
        'transform_constraints_proof',
      ],
      {
        cwd: root,
        encoding: 'utf8',
        env: { ...process.env, CARGO_BUILD_JOBS: '2', CARGO_TARGET_DIR: resolve(root, 'target') },
        stdio: ['ignore', 'pipe', 'inherit'],
        timeout: 600_000,
        maxBuffer: 32 * 1024 * 1024,
      },
    ),
  );
  const { target, turret, follow } = proof.ids;
  const state = (phase, id) => proof.phases[phase].observation.states[id];
  const transform = (phase, id) => proof.phases[phase].observation.transforms[id];
  for (const phase of ['initial', 'moving', 'reset']) {
    assert.equal(state(phase, turret).status, 'ready');
    assert.equal(state(phase, follow).status, 'ready');
    assert.equal(state(phase, turret).applied, true);
    assert.equal(state(phase, follow).applied, true);
  }
  assert.notDeepEqual(
    transform('initial', target),
    transform('moving', target),
    'Target must animate',
  );
  assert.notDeepEqual(
    transform('initial', turret).rotation,
    transform('moving', turret).rotation,
    'Aim must move',
  );
  assert.notDeepEqual(
    transform('initial', follow).translation,
    transform('moving', follow).translation,
    'Follower must move',
  );
  for (const phase of ['expired', 'recreated']) {
    for (const id of [turret, follow]) {
      assert.equal(state(phase, id).status, 'target_expired');
      assert.deepEqual(
        transform(phase, id),
        transform('moving', id),
        'Expiry must hold the accepted output',
      );
    }
  }
  assert.notEqual(
    state('reset', turret).target.generation,
    state('recreated', turret).target.generation,
  );
  assert.notDeepEqual(transform('reset', turret).rotation, transform('recreated', turret).rotation);
  await writeFile(resolve(output, 'native-proof.json'), JSON.stringify(proof) + '\n');
  server = await staticServer(resolve(root, 'web'), {
    routes: new Map([
      ['/__transform.html', { body: document, type: 'text/html' }],
      ['/__transform-proof.json', { body: JSON.stringify(proof), type: 'application/json' }],
      [
        '/__transform.mjs',
        {
          body: await readFile(resolve(root, 'scripts/fixtures/transform-constraints.mjs')),
          type: 'text/javascript',
        },
      ],
    ]),
  });
  browser = await launchBrowser({});
  for (const backend of ['webgpu', 'webgl']) {
    const page = await browser.newPage({
      viewport: { width: 640, height: 360 },
      deviceScaleFactor: 1,
    });
    page.setDefaultTimeout(60_000);
    const errors = [];
    page.on('pageerror', (error) => errors.push(String(error)));
    const observations = [];
    const pixels = new Map();
    const turretPixels = new Map();
    try {
      await page.goto(`${server.url}/__transform.html?backend=${backend}`);
      await withTimeout(
        page.waitForFunction(() => window.ready === true),
        60_000,
        `${backend} initialization`,
      );
      for (const phase of ['initial', 'moving', 'paused', 'expired', 'recreated', 'reset']) {
        const result = await withTimeout(
          page.evaluate((phase) => window.captureTransformConstraints(phase), phase),
          60_000,
          `${backend} ${phase}`,
        );
        assert.equal(result.draw_readonly, true);
        assert.equal(result.native_next, true);
        assert.equal(result.native_continuation, true);
        assert.equal(result.save_continuation, true);
        assert.ok(result.frame_count > 0);
        if (phase === 'paused') assert.equal(result.pause_frozen, true);
        pixels.set(
          phase,
          await page.screenshot({ path: resolve(output, `${backend}-${phase}.png`) }),
        );
        const point = result.projected_turret;
        assert.ok(
          point && Number.isFinite(point[0]) && Number.isFinite(point[1]),
          'Turret must project visibly',
        );
        const clip = {
          x: Math.max(0, Math.min(544, Math.floor(point[0] * 640 - 48))),
          y: Math.max(0, Math.min(250, Math.floor(point[1] * 360 - 70))),
          width: 96,
          height: 110,
        };
        turretPixels.set(
          phase,
          await page.screenshot({ clip, path: resolve(output, `${backend}-${phase}-turret.png`) }),
        );
        observations.push(result);
      }
      assert.notDeepEqual(
        pixels.get('initial'),
        pixels.get('moving'),
        'Moving constraints must change pixels',
      );
      assert.notDeepEqual(
        turretPixels.get('initial'),
        turretPixels.get('moving'),
        'Aim must change the visible turret geometry',
      );
      assert.deepEqual(
        pixels.get('moving'),
        pixels.get('paused'),
        'Host pause must preserve pixels',
      );
      assert.notDeepEqual(
        turretPixels.get('recreated'),
        turretPixels.get('reset'),
        'Explicit reset must change turret geometry',
      );
      assert.deepEqual(errors, []);
      report.runs.push({ backend, observations, passed: true });
    } finally {
      await page.close();
    }
  }
  report.passed = true;
} catch (error) {
  report.error = String(error.stack || error);
  throw error;
} finally {
  // Report emission still runs if an owned browser or server fails to close.
  try {
    await browser?.close();
  } finally {
    try {
      await server?.close();
    } finally {
      await writeFile(resolve(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
    }
  }
}
console.log(JSON.stringify({ passed: report.passed, report: resolve(output, 'report.json') }));
