// Small authored-camera fixture using the current SDK runtime and real GPU backends.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { statfsSync } from 'node:fs';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { resolve, dirname } from 'node:path';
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
<canvas id="canvas" width="640" height="360"></canvas><script type="module" src="/__camera.mjs"></script>`;
let browser;
let server;
const report = { passed: false, runs: [] };
try {
  const disk = statfsSync(root);
  assert(disk.bavail * disk.bsize >= 12 * 1024 ** 3, 'At least 12 GiB free required');
  // Generate proof using the same stock runtime/catalog loaded by web/pkg. No compiler copy.
  const compositionProof = JSON.parse(
    execFileSync(
      'cargo',
      [
        'run',
        '--locked',
        '--quiet',
        '-p',
        'engine_runtime',
        // web/pkg ships the default engine_web features, which include the bundled arena
        // and so a different catalog fingerprint than a bare engine_runtime build.
        '--features',
        'bundled-arena',
        '--example',
        'camera_composition_proof',
      ],
      {
        cwd: root,
        encoding: 'utf8',
        stdio: ['ignore', 'pipe', 'inherit'],
        timeout: 600_000,
        maxBuffer: 64 * 1024 * 1024,
      },
    ),
  );
  const finalPhases = compositionProof.obstruction.phases;
  const blendReceipt = finalPhases.blend.observation.receipt;
  assert.equal(blendReceipt.sightline_hit.entity_id, compositionProof.obstruction.wall);
  assert.ok(blendReceipt.resolved_view.distance < blendReceipt.requested_view.distance);
  const shakeReceipt = finalPhases.shake.observation.receipt;
  assert.ok(shakeReceipt.requested_view.yaw > 0, 'Final sweep must include angular shake');
  assert.ok(
    shakeReceipt.requested_view.target[0] > 0,
    'Final sweep must include translation shake',
  );
  assert.equal(shakeReceipt.sightline_hit.entity_id, compositionProof.obstruction.wall);
  assert.ok(
    finalPhases.moving_obstacle.observation.receipt.sightline_hit.distance >
      shakeReceipt.sightline_hit.distance,
    'Final sweep must sample the moved physical obstacle',
  );
  assert.equal(finalPhases.recovery.observation.receipt.recovery_limited, true);
  assert.ok(finalPhases.clear.view.distance > finalPhases.recovery.view.distance);
  assert.equal(finalPhases.clear.observation.receipt.sightline_hit, null);
  assert.equal(finalPhases.disabled.protected, false);
  assert.equal(finalPhases.disabled.observation.receipt, null);
  assert.equal(finalPhases.cut.observation.receipt.previous_eye, null);
  await writeFile(resolve(output, 'native-proof.json'), JSON.stringify(compositionProof));
  server = await staticServer(resolve(root, 'web'), {
    routes: new Map([
      [
        '/__camera-proof.json',
        { body: JSON.stringify(compositionProof), type: 'application/json' },
      ],
      ['/__camera.html', { body: document, type: 'text/html' }],
      [
        '/__camera.mjs',
        {
          body: await readFile(resolve(root, 'scripts/fixtures/follow-camera.mjs')),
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
    const errors = [];
    page.on('pageerror', (error) => errors.push(String(error)));
    await page.goto(`${server.url}/__camera.html?backend=${backend}`);
    await withTimeout(
      page.waitForFunction(() => window.ready === true),
      60000,
      'Camera initialization',
    );
    const observations = [];
    for (const projection of ['orthographic', 'perspective']) {
      for (const distance of [7, 30]) {
        const result = await page.evaluate(
          ([projection, distance]) => window.capture(projection, distance),
          [projection, distance],
        );
        assert.equal(result.camera.projection, projection);
        assert.equal(result.camera.distance, distance);
        assert.equal(result.camera.ortho_height, 18);
        assert.ok(result.frame_count > 0);
        await page.screenshot({
          path: resolve(output, `${backend}-${projection}-${distance}.png`),
        });
        observations.push(result);
      }
    }
    // Orthographic footprint is independent of eye distance; perspective is not.
    assert.ok(Math.abs(observations[0].ground[0] - 8) < 0.001);
    assert.ok(Math.abs(observations[0].ground[0] - observations[1].ground[0]) < 0.001);
    assert.ok(Math.abs(observations[2].ground[0] - observations[3].ground[0]) > 1);
    const composition = [];
    const pixels = [];
    for (const phase of ['baseline', 'blend', 'interrupted', 'paused']) {
      const result = await page.evaluate((phase) => window.captureComposition(phase), phase);
      assert.equal(result.draw_readonly, true);
      assert.equal(result.continuation, true);
      if (phase === 'paused') assert.equal(result.pause_frozen, true);
      pixels.push(
        await page.screenshot({ path: resolve(output, `${backend}-composition-${phase}.png`) }),
      );
      composition.push(result);
    }
    assert.notDeepEqual(pixels[0], pixels[1], 'Blend must change rendered pixels');
    assert.notDeepEqual(pixels[1], pixels[2], 'Interrupted blend must change rendered pixels');
    assert.deepEqual(pixels[2], pixels[3], 'Paused camera must preserve rendered pixels');
    observations.push({ composition });
    const obstruction = [];
    const obstructionPixels = new Map();
    for (const phase of [
      'activation',
      'blend',
      'shake',
      'paused',
      'moving_obstacle',
      'recovery',
      'clear',
      'disabled',
      'cut',
    ]) {
      const result = await page.evaluate((phase) => window.captureObstruction(phase), phase);
      assert.equal(result.draw_readonly, true);
      assert.equal(result.native_continuation, true);
      assert.equal(result.save_continuation, true);
      assert.equal(result.protected, phase !== 'disabled');
      if (phase === 'paused') assert.equal(result.pause_frozen, true);
      obstructionPixels.set(
        phase,
        await page.screenshot({
          path: resolve(output, `${backend}-final-obstruction-${phase}.png`),
        }),
      );
      obstruction.push(result);
    }
    assert.deepEqual(
      obstructionPixels.get('shake'),
      obstructionPixels.get('paused'),
      'Host suspension must preserve protected camera pixels',
    );
    assert.notDeepEqual(
      obstructionPixels.get('shake'),
      obstructionPixels.get('clear'),
      'Obstruction recovery must change rendered pixels',
    );
    observations.push({ obstruction });
    await page.evaluate(() => window.beginInput());
    await page.mouse.move(480, 180);
    await page.mouse.click(480, 180);
    const pointer = await page.evaluate(() => window.sampleInput());
    assert.ok(Math.abs(pointer.mapped.actions.move_x - 0.5) < 0.001);
    assert.ok(Math.abs(pointer.mapped.actions.move_z) < 0.001);
    assert.deepEqual(pointer.sample.mouse_buttons, [0]);
    assert.equal(pointer.sample.pointer_world, null);
    assert.ok(pointer.sample.pointer_ray);
    assert.equal(pointer.advanced, true);
    await page.evaluate(() => window.panInput());
    const shifted = await page.evaluate(() => window.sampleInput());
    assert.notDeepEqual(shifted.sample.pointer_ray, pointer.sample.pointer_ray);
    assert.notEqual(shifted.mapped.actions.move_x, pointer.mapped.actions.move_x);
    assert.deepEqual(shifted.sample.mouse_buttons, []);
    await page.mouse.move(504, 174);
    const motion = await page.evaluate(() => window.sampleInput());
    assert.deepEqual(motion.sample.mouse_delta, [24, -6]);
    await page.mouse.wheel(0, 24);
    await page.waitForFunction(() => window.hasWheel());
    const wheel = await page.evaluate(() => window.sampleInput());
    assert.equal(wheel.sample.wheel, 24);
    assert.ok(Math.abs(wheel.mapped.actions.dash - 0.24) < 1e-6);
    assert.equal((await page.evaluate(() => window.sampleInput())).sample.wheel, 0);
    // Real pointer coordinates outside the canvas release the ray after capture.
    await page.mouse.move(480, 180);
    await page.mouse.down();
    await page.mouse.move(700, 400);
    const outside = await page.evaluate(() => window.sampleInput());
    await page.mouse.up();
    assert.equal(outside.sample.pointer_ray, null);
    assert.equal(outside.mapped.actions.move_x, 0);
    assert.equal(outside.mapped.actions.move_z, 0);
    await page.evaluate(() => window.enablePointerLock());
    await page.mouse.click(320, 180);
    await page.waitForFunction(() => window.pointerLockState().pointer_locked);
    const acquired = await page.evaluate(() => window.rawPointerSample());
    assert.deepEqual(acquired.mouse_buttons, [], 'Capture gesture must not fire gameplay');
    await page.mouse.move(950, 650);
    const locked = await page.evaluate(() => window.rawPointerSample());
    assert.ok(locked.mouse_delta.some((value) => Math.abs(value) > 0));
    assert.ok(locked.pointer_ray, 'Captured pointing uses viewport center beyond its edges');
    assert.deepEqual((await page.evaluate(() => window.rawPointerSample())).mouse_delta, [0, 0]);
    await page.keyboard.press('Escape');
    await page.waitForFunction(() => !window.pointerLockState().pointer_locked);
    assert.deepEqual((await page.evaluate(() => window.rawPointerSample())).mouse_delta, [0, 0]);
    await page.mouse.click(320, 180);
    await page.waitForFunction(() => window.pointerLockState().pointer_locked);
    await page.evaluate(() => window.pausePointerDevice(true));
    await page.waitForFunction(() => !window.pointerLockState().pointer_locked);
    await page.evaluate(() => window.pausePointerDevice(false));
    assert.equal((await page.evaluate(() => window.pointerLockState())).pointer_locked, false);
    await page.mouse.click(320, 180);
    await page.waitForFunction(() => window.pointerLockState().pointer_locked);
    await page.evaluate(() => window.clearPointerCapture());
    await page.waitForFunction(() => !window.pointerLockState().pointer_locked);
    observations.push({
      pointer_lock: {
        acquired: true,
        edge_motion: locked.mouse_delta,
        escape: true,
        pause: true,
        reset: true,
      },
    });
    assert.deepEqual(errors, []);
    report.runs.push({
      backend,
      observations,
      pointer,
      shifted,
      motion,
      wheel,
      outside,
      passed: true,
    });
    await page.close();
  }
  report.passed = true;
} catch (error) {
  report.error = String(error.stack || error);
  throw error;
} finally {
  await browser?.close();
  await server?.close();
  await writeFile(resolve(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
}
console.log(JSON.stringify({ passed: report.passed, report: resolve(output, 'report.json') }));
