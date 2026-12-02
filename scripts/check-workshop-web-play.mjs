// Compare two launches of a prebuilt Workshop fixture using actual keyboard input.
import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync } from 'node:fs';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { fileURLToPath } from 'node:url';
import {
  argumentsMap,
  boundedInteger,
  launchBrowser,
  withTimeout,
} from './performance-browser.mjs';

const options = argumentsMap();
assert(
  options.has('project') && options.has('output'),
  'Supply --project WARM_WORKSHOP --output NEW_DIRECTORY',
);
const project = resolve(options.get('project'));
const output = resolve(options.get('output'));
const pairs = boundedInteger(options, 'pairs', 2, 1, 10);
const expectedLane = Number(options.get('expected-lane') ?? -2);
assert(
  [-2, 2].includes(expectedLane),
  'Expected -2 for Workshop or 2 for the missed-delivery regression',
);
const engine = fileURLToPath(new URL('../target/debug/engine', import.meta.url));
// An older launcher can drive the same current worker through its retained
// directory operation. This isolates the handoff while keeping Wasm identical.
const baselineEngine = options.has('baseline-engine')
  ? resolve(options.get('baseline-engine'))
  : null;
const engineDir = resolve(project, '.engine');
const status = (name) => readFile(resolve(engineDir, name), 'utf8');
const dev = JSON.parse(await status('build-status-dev.json'));
assert.equal(dev.status, 'ready');
assert.equal(
  JSON.parse(await status('build-status.json')).build_id,
  dev.build_id,
  'Select the current dev fixture first',
);
function checkReleaseAbsent() {
  for (const path of [
    'build-status-release.json',
    'target/release',
    'target/wasm32-unknown-unknown/release',
  ])
    assert(!existsSync(resolve(engineDir, path)), 'Use a dev-only Workshop fixture: ' + path);
}
checkReleaseAbsent();
await mkdir(output);
const report = { passed: false, build_id: dev.build_id, expected_lane: expectedLane, runs: [] };

async function exercise(page) {
  const wait = (field, value) =>
    page.waitForFunction(([key, expected]) => window.workshop()[key] === expected, [field, value]);
  async function hold(key, until) {
    await page.keyboard.down(key);
    try {
      await until();
    } finally {
      await page.keyboard.up(key);
    }
  }
  await hold('KeyA', () => page.waitForFunction(() => window.workshop().aim_x <= -1.9));
  await hold('Space', () => wait('misses', 1));
  const miss = await page.evaluate(() => window.workshop());
  assert.deepEqual([miss.shots, miss.score, miss.target_x], [1, 0, 0]);
  await hold('KeyD', () => page.waitForFunction(() => Math.abs(window.workshop().aim_x) < 0.15));
  await hold('Space', () => wait('score', 1));
  const delivery = await page.evaluate(() => window.workshop());
  assert.deepEqual([delivery.shots, delivery.misses, delivery.target_x], [2, 1, expectedLane]);
  return delivery.target_x;
}

// Include the generated documents and both asset URLs in the byte comparison.
async function packageInventory(url, manifest) {
  const index = await (await fetch(new URL('assets.index.json', url))).json();
  const paths = new Set(['export-manifest.json', 'assets.index.json', 'scene.json']);
  for (const payload of manifest.payloads) paths.add(payload.path);
  for (const asset of index) {
    paths.add(asset.path);
    paths.add('assets/' + asset.asset_id);
  }
  const inventory = {};
  for (const path of [...paths].sort()) {
    const response = await fetch(new URL(path, url));
    assert.equal(response.status, 200, path);
    const bytes = Buffer.from(await response.arrayBuffer());
    inventory[path] = createHash('sha256').update(bytes).digest('hex');
  }
  return inventory;
}

// Keep storage and reload checks outside the launch and first-delivery timings.
async function verifySavedDelivery(page) {
  await page.locator('#pause').click();
  await page.waitForFunction(() => !enginePlayer.progress().controls.running);
  const saved = await page.evaluate(() => enginePlayer.snapshot());
  assert.equal(saved.resources['workshop.state@1'].score, 1);
  const slot = 'workshop-delivery';
  await page.locator('#save-slot').fill(slot);
  await page.locator('#save').click();
  await page.waitForFunction(() =>
    document.querySelector('#save-status').textContent.startsWith('Saved'),
  );
  await page.locator('#restart').click();
  await page.waitForFunction(() => window.workshop().score === 0);

  await page.reload({ waitUntil: 'domcontentloaded' });
  await page.waitForFunction(() => window.enginePlayer?.progress().tick > 0);
  assert.equal(await page.evaluate(() => window.workshop().score), 0);
  await page.locator('#save-slot').fill(slot);
  await page.locator('#load').click();
  await page.waitForFunction(() =>
    document.querySelector('#save-status').textContent.startsWith('Loaded'),
  );
  assert.equal(await page.evaluate(() => enginePlayer.progress().controls.running), false);
  assert.deepEqual(await page.evaluate(() => enginePlayer.snapshot()), saved);
  await page.locator('#pause').click();
  await page.waitForFunction((tick) => enginePlayer.progress().tick > tick, saved.tick);
  assert.equal(await page.evaluate(() => window.workshop().score), 1);
  return { saved_tick: saved.tick, restored_after_reload: true, resumed: true };
}

async function measure(browser, mode, verifySave) {
  const studio = mode === 'studio';
  const args = studio ? ['dev'] : ['play', '--target', 'web', '--profile', 'dev', '--no-open'];
  const selected = await status('build-status.json');
  const page = await browser.newPage({ viewport: { width: 1280, height: 720 } });
  await page.addInitScript(() => {
    window.workshop = () =>
      (window.engineStudio?.state() ?? window.enginePlayer.snapshot()).resources[
        'workshop.state@1'
      ];
  });
  page.setDefaultTimeout(30000);
  const start = performance.now();
  const executable = mode === 'baseline' ? baselineEngine : engine;
  const child = spawn(executable, [...args, '--project', project, '--port', '0'], {
    detached: true,
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  let log = '';
  let buildPlan;
  child.stdout.on('data', (bytes) => {
    log = (log + bytes).slice(-16384);
  });
  const closed = new Promise((done) => child.once('close', done));
  try {
    const ready = new Promise((done, fail) => {
      child.once('error', fail);
      child.once('exit', (code) => fail(new Error(mode + ' exited ' + code + '\n' + log)));
      createInterface({ input: child.stderr }).on('line', (line) => {
        log = (log + line + '\n').slice(-16384);
        let event;
        try {
          event = JSON.parse(line);
        } catch {
          return;
        }
        if (event.phase === 'build_plan') buildPlan = event;
        if (event.event === (studio ? 'server_ready' : 'play_ready')) done(event);
      });
    });
    const event = await withTimeout(ready, 120000, mode + ' readiness');
    const readyTime = performance.now();
    await page.goto(new URL('/?backend=webgl&measure=1', event.url).href, {
      waitUntil: 'domcontentloaded',
    });
    let build;
    if (studio) {
      await page.waitForFunction(() => window.engineStudio?.progress().ready);
      const frames = await page.evaluate(() => engineStudio.progress().submitted_frames);
      await page.locator('#play-button').click();
      await page.waitForFunction((previous) => {
        const p = engineStudio.progress();
        return p.playing && p.submitted_frames > previous && engineStudio.state().tick > 0;
      }, frames);
      build = await page.evaluate(() => engineStudio.progress().loaded_build_id);
    } else {
      assert.equal(event.build_profile, 'dev');
      await page.waitForFunction(() => !!window.enginePlayer);
      const first = await withTimeout(
        page.evaluate(() => enginePlayer.ready),
        30000,
        'Standalone first frame',
      );
      await page.waitForFunction(() => enginePlayer.progress().tick > 0);
      build = first.build_id;
    }
    const playable = performance.now();
    assert.equal(build, dev.build_id);
    assert.equal(buildPlan?.status, 'reused', 'Expected a warm dev launch');
    assert.deepEqual(buildPlan.artifact_actions, {
      native: 'reused',
      wasm: 'reused',
      web: 'reused',
    });
    const lane = await exercise(page);
    const finished = performance.now();
    if (verifySave) report.save_continuation = await verifySavedDelivery(page);
    if (!studio) {
      const manifest = await (await fetch(new URL('/export-manifest.json', event.url))).json();
      assert.equal(manifest.application_build.build_id, build);
      assert.equal(manifest.application_build.provenance.profile, 'dev');
      const wasm = await fetch(new URL('/pkg/engine_web_bg.wasm', event.url));
      assert.equal(wasm.status, 200);
      const hash = createHash('sha256')
        .update(Buffer.from(await wasm.arrayBuffer()))
        .digest('hex');
      assert.equal(hash, dev.provenance.payloads.wasm);
      assert.equal(manifest.studio_included, false);
      if (baselineEngine && !report.packages?.[mode]) {
        const inventory = await packageInventory(event.url, manifest);
        report.packages ??= {};
        report.packages[mode] = inventory;
        if (report.packages.baseline && report.packages.standalone)
          assert.deepEqual(
            report.packages.standalone,
            report.packages.baseline,
            'Served package bytes differ',
          );
      }
      for (const path of ['/api/project', '/app.js'])
        assert.equal((await fetch(new URL(path, event.url))).status, 404);
      assert.equal(
        await status('build-status.json'),
        selected,
        'Standalone changed the selected preview',
      );
    }
    checkReleaseAbsent();
    return {
      mode,
      build_id: build,
      observed_lane: lane,
      ready_ms: Math.round(readyTime - start),
      command_to_playable_ms: Math.round(playable - start),
      url_to_playable_ms: Math.round(playable - readyTime),
      playable_to_delivery_ms: Math.round(finished - playable),
      total_ms: Math.round(finished - start),
    };
  } finally {
    if (child.pid && child.exitCode === null && child.signalCode === null)
      process.kill(-child.pid, 'SIGTERM');
    try {
      await withTimeout(closed, 10000, 'Server shutdown');
    } catch (error) {
      process.kill(-child.pid, 'SIGKILL');
      await withTimeout(closed, 10000, 'Forced shutdown');
      throw error;
    } finally {
      await page.close();
      await writeFile(resolve(output, mode + '-' + report.runs.length + '.log'), log);
    }
  }
}

const browser = await launchBrowser();
try {
  // A worker dispatched just before another build publishes must refuse the stale pin.
  const refusedOutput = resolve(output, 'stale-publication');
  for (const operation of ['dev_web_play', 'dev_web_play_package']) {
    const refused = spawnSync(
      engine,
      ['project-operation', '--project', project, '--operation', operation],
      {
        encoding: 'utf8',
        timeout: 10000,
        input: JSON.stringify({
          path: 'scenes/main.scene.json',
          output: refusedOutput,
          build_id: 'stale',
        }),
      },
    );
    if (refused.error) throw refused.error;
    assert.equal(JSON.parse(refused.stdout).error.code, 'build_inputs_changed');
    assert(!existsSync(refusedOutput));
  }
  report.browser = browser.version();
  for (let pair = 0; pair < pairs; pair++) {
    const other = baselineEngine ? 'baseline' : 'studio';
    for (const mode of pair % 2 ? ['standalone', other] : [other, 'standalone']) {
      const row = await measure(browser, mode, mode === 'standalone' && pair === pairs - 1);
      report.runs.push(row);
      console.log(JSON.stringify(row));
    }
  }
  report.passed = true;
} catch (error) {
  report.error = String(error);
  throw error;
} finally {
  await browser.close();
  await writeFile(resolve(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
}
