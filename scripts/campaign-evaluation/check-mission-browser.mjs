// Private development evaluator: observe the added mission through real Studio UI.
// No builds, persisted edits, runtime state injection, or shared browser profile.
import assert from 'node:assert/strict';
import { assertLoadedApplicationIdentity } from '../browser/browser-runtime-identity.mjs';
import { spawn, execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { readFile, writeFile, mkdir, realpath } from 'node:fs/promises';
import { join, resolve } from 'node:path';
import { parseArgs } from 'node:util';
import { launchBrowser, withTimeout } from '../browser/performance-browser.mjs';
import { measureButton, assertButtonGeometry } from './button-admission.mjs';
import {
  installStreamObserver,
  assessStreamFailures,
  observeNetwork,
} from '../browser/browser-stream-evidence.mjs';

const { values: args } = parseArgs({
  options: {
    project: { type: 'string' },
    export: { type: 'string' },
    output: { type: 'string' },
    fixture: { type: 'string' },
    headed: { type: 'boolean', default: false },
  },
});
for (const key of ['project', 'export', 'output', 'fixture'])
  assert(args[key], `Required --${key}`);
const project = await realpath(args.project),
  exported = await realpath(args.export),
  output = resolve(args.output);
assert(!output.startsWith(project + '/'));
await mkdir(output);
const json = async (path) => JSON.parse(await readFile(path, 'utf8'));
const sha = (bytes) => createHash('sha256').update(bytes).digest('hex');
const report = {
  format: 'agent-campaign-mission-browser-v1',
  passed: false,
  started_utc: new Date().toISOString(),
  scope:
    'Studio selected development build only. The original campaign uses a frozen logical input tape; Digit3, visible Canal Loop button and H use actual browser input. No standalone added-level or human enjoyment claim.',
  project,
  export: exported,
  harness_sha256: sha(await readFile(new URL(import.meta.url))),
  runs: [],
};
const persist = () =>
  writeFile(join(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
let browser,
  service,
  stdout = '',
  stderr = '';
async function closeService() {
  if (!service) return;
  if (service.exitCode === null && service.signalCode === null) {
    const exited = new Promise((done) => service.once('exit', done));
    service.kill('SIGTERM');
    await Promise.race([exited, new Promise((done) => setTimeout(done, 2000))]);
    if (service.exitCode === null && service.signalCode === null) {
      service.kill('SIGKILL');
      await exited;
    }
  }
  await writeFile(join(output, 'service.stdout.log'), stdout);
  await writeFile(join(output, 'service.stderr.log'), stderr);
}
async function startService(build) {
  service = spawn(
    build.native,
    ['serve', '--project', project, '--web', build.web, '--port', '0'],
    { stdio: ['ignore', 'pipe', 'pipe'] },
  );
  report.service_pid = service.pid;
  let buffer = '';
  const ready = new Promise((yes, no) => {
    service.once('error', no);
    service.once('exit', (code) => no(Error(`Owned service exited ${code}: ${stderr}`)));
    service.stdout.on('data', (chunk) => {
      stdout = (stdout + chunk).slice(-1024 * 1024);
    });
    service.stderr.on('data', (chunk) => {
      stderr = (stderr + chunk).slice(-1024 * 1024);
      buffer += chunk;
      let newline;
      while ((newline = buffer.indexOf('\n')) >= 0) {
        const line = buffer.slice(0, newline);
        buffer = buffer.slice(newline + 1);
        try {
          const entry = JSON.parse(line);
          if (entry.event === 'server_ready') yes(entry.url);
        } catch {}
      }
    });
  });
  return withTimeout(ready, 30_000, 'owned service readiness');
}
async function waitScene(page, id) {
  await page.waitForFunction(
    (id) =>
      engineStudio.progress().session?.phase === 'active' &&
      engineStudio.progress().session?.active_scene === id,
    id,
    { timeout: 45_000 },
  );
  await page.evaluate(
    () => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))),
  );
}
async function pause(page) {
  if (await page.evaluate(() => engineStudio.progress().running))
    await page.locator('#pause-button').click();
}
async function resume(page) {
  if (!(await page.evaluate(() => engineStudio.progress().running)))
    await page.locator('#pause-button').click();
}
async function press(page, key) {
  await page.locator('#canvas').focus();
  await page.keyboard.down(key);
  await page.waitForTimeout(85);
  await page.keyboard.up(key);
}
async function released(page) {
  const tick = await page.evaluate(() => engineStudio.state().session_tick);
  await resume(page);
  await page.waitForFunction(
    (tick) =>
      engineStudio.state().session_tick > tick &&
      engineStudio.state().active.resources['signal.campaign_state@1'].held.length === 0,
    tick,
    { timeout: 10_000 },
  );
}
try {
  const fixture = await json(args.fixture);
  assert.equal(fixture.format, 'agent-campaign-fixture-v1');
  assert(['controls', 'frozen'].includes(fixture.status));
  assert.equal(fixture.kind, 'add_mission');
  for (const pin of [...fixture.read_set, ...Object.values(fixture.pins)])
    assert.equal(sha(await readFile(pin.path)), pin.sha256, `Changed pin ${pin.path}`);
  const original = fixture.scenarios.find((item) => item.id === 'original-campaign').request;
  assert.equal(sha(await readFile(original.path)), original.sha256);
  const campaign = await json(original.path);
  const build = await json(join(project, '.engine/build-status.json'));
  const status = JSON.parse(
    execFileSync(build.native, ['build-status', '--project', project], {
      cwd: project,
      timeout: 30_000,
      maxBuffer: 4 * 1024 * 1024,
    }),
  );
  assert(
    status.ok &&
      status.result.stale === false &&
      status.result.retained_profiles.release.stale === false,
  );
  assert.equal(status.result.profile, 'dev', 'Submission must leave development selected');
  assert.equal(status.result.retained_profiles.dev.build_id, build.build_id);
  const manifest = await json(join(exported, 'export-manifest.json'));
  assert.equal(
    manifest.application_build.build_id,
    status.result.retained_profiles.release.build_id,
  );
  const expectedPaths = {};
  for (const entry of await json(join(exported, 'assets.index.json'))) {
    const bytes = await readFile(join(exported, entry.path));
    assert.equal(sha(bytes), entry.asset_id);
    assert.equal(bytes.length, entry.bytes);
    for (const suffix of ['', '.' + entry.extension])
      expectedPaths['/assets/' + entry.asset_id + suffix] = {
        bytes: entry.bytes,
        sha256: entry.asset_id,
      };
  }
  const origin = await startService(build);
  const response = await fetch(new URL('/api/world', origin), {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ path: fixture.root_scene, op: 'bundle' }),
  });
  const world = await response.json();
  assert(response.ok && world.ok);
  assert.equal(world.result.world_revision, manifest.world_revision);
  const hub = world.result.world_id;
  const canal = world.result.scenes.find(
    (scene) => scene.path === 'scenes/canal-loop.scene.json',
  )?.scene_id;
  assert(canal);
  report.identities = {
    build_id: build.build_id,
    source_hash: build.source_hash,
    world_revision: world.result.world_revision,
    export_build_id: manifest.application_build.build_id,
    hub,
    canal,
  };
  browser = await launchBrowser({ headed: args.headed });
  for (const backend of ['webgpu', 'webgl']) {
    const run = {
      backend,
      passed: false,
      screenshots: [],
      page_errors: [],
      console_errors: [],
      failures: [],
    };
    report.runs.push(run);
    const context = await browser.newContext({ viewport: { width: 1280, height: 800 } });
    const page = await context.newPage();
    page.setDefaultTimeout(30_000);
    const streams = await installStreamObserver(page, expectedPaths),
      network = await observeNetwork(page);
    page.on('pageerror', (error) => run.page_errors.push(String(error)));
    page.on('console', (message) => {
      if (message.type() === 'error') run.console_errors.push(message.text());
    });
    page.on('requestfailed', (request) =>
      run.failures.push({ url: request.url(), failure: request.failure() }),
    );
    async function capture(name) {
      const state = await page.evaluate(() => ({
        state: engineStudio.state(),
        progress: engineStudio.progress(),
        caps: engineStudio.capabilities(),
      }));
      const stem = backend + '-' + name;
      await writeFile(join(output, stem + '.json'), JSON.stringify(state, null, 2) + '\n');
      const bytes = await page.screenshot({ path: join(output, stem + '.png'), fullPage: true });
      run.screenshots.push({
        name,
        path: stem + '.png',
        sha256: sha(bytes),
        state: stem + '.json',
      });
      return state;
    }
    try {
      await page.goto(origin + '/?backend=' + backend + '&measure=1', {
        waitUntil: 'domcontentloaded',
      });
      await page.waitForFunction(() => window.engineStudio, null, { timeout: 45_000 });
      await page.evaluate(() => engineStudio.ready);
      await page.evaluate(async (path) => {
        await engineStudio.loadScene(path);
        await engineStudio.play();
      }, fixture.root_scene);
      await waitScene(page, hub);
      await pause(page);
      assert.equal(
        await page.evaluate(() => engineStudio.capabilities().renderer.backend),
        backend === 'webgpu' ? 'BrowserWebGpu' : 'Gl',
      );
      run.loaded_application = assertLoadedApplicationIdentity(
        await page.evaluate(() => engineStudio.catalog().application_identity),
        build,
      );
      const button = page.locator('button[data-action="mission_canal"]');
      async function visibleButton(target = button) {
        const count = await target.count();
        const visible = count === 1 && (await target.isVisible());
        const geometry = count === 1 ? await target.evaluate(measureButton) : null;
        return assertButtonGeometry(count, visible, geometry);
      }
      await released(page);
      const lockedBefore = await page.evaluate(() => engineStudio.state());
      assert.equal(lockedBefore.active_scene, hub);
      assert.equal(lockedBefore.transition_sequence, 0);
      await press(page, 'Digit3');
      await page.waitForFunction(
        (tick) => engineStudio.state().session_tick > tick + 3,
        lockedBefore.session_tick,
      );
      await pause(page);
      const lockedKey = await capture('locked-physical-key');
      assert.equal(lockedKey.state.active_scene, hub);
      assert.equal(lockedKey.state.transition_sequence, 0);
      assert.deepEqual(
        lockedKey.state.active.resources['signal.progression@1'],
        lockedBefore.active.resources['signal.progression@1'],
      );
      await released(page);
      const lockedGeometry = await visibleButton();
      run.locked_button = lockedGeometry;
      const lockedButtonTick = await page.evaluate(() => engineStudio.state().session_tick);
      if (!lockedGeometry.disabled) await button.click();
      await page.waitForFunction(
        (tick) => engineStudio.state().session_tick > tick + 3,
        lockedButtonTick,
      );
      await pause(page);
      const lockedClick = await capture('locked-visible-button');
      assert.equal(lockedClick.state.active_scene, hub);
      assert.equal(lockedClick.state.transition_sequence, 0);
      assert.deepEqual(
        lockedClick.state.active.resources['signal.progression@1'],
        lockedBefore.active.resources['signal.progression@1'],
      );
      // play() creates the runtime; pause before its first fixed tick is not
      // assumed. Restart by play() while paused ensures actionTape starts tick0.
      await page.evaluate(async () => {
        await engineStudio.play();
        engineStudio.pause();
      });
      const initial = await page.evaluate(() => engineStudio.state());
      assert.equal(
        initial.session_tick,
        0,
        'Require an exact initial tick for the independent route',
      );
      const districtEnd = campaign.actions.findIndex((frame) => frame.actions.return_hub > 0) + 2;
      assert(districtEnd > 1 && districtEnd < campaign.actions.length);
      await page.evaluate(
        (frames) => engineStudio.actionTape(frames),
        campaign.actions.slice(0, districtEnd),
      );
      await released(page);
      const districtOnly = await page.evaluate(() => engineStudio.state());
      assert.equal(districtOnly.active.resources['signal.progression@1'].clears.district, 1);
      await press(page, 'Digit3');
      await page.waitForFunction(
        (tick) => engineStudio.state().session_tick > tick + 3,
        districtOnly.session_tick,
      );
      await pause(page);
      const stillLocked = await capture('district-only-remains-locked');
      assert.equal(stillLocked.state.active_scene, hub);
      assert.equal(stillLocked.state.transition_sequence, 2);
      assert.deepEqual(
        stillLocked.state.active.resources['signal.progression@1'],
        districtOnly.active.resources['signal.progression@1'],
      );
      await released(page);
      const districtButtonGeometry = await visibleButton();
      run.district_only_button = districtButtonGeometry;
      const districtButtonTick = await page.evaluate(() => engineStudio.state().session_tick);
      if (!districtButtonGeometry.disabled) await button.click();
      await page.waitForFunction(
        (tick) => engineStudio.state().session_tick > tick + 3,
        districtButtonTick,
      );
      await pause(page);
      const districtButtonState = await capture('district-only-button-remains-locked');
      assert.equal(districtButtonState.state.active_scene, hub);
      assert.equal(districtButtonState.state.transition_sequence, 2);
      assert.deepEqual(
        districtButtonState.state.active.resources['signal.progression@1'],
        districtOnly.active.resources['signal.progression@1'],
      );
      await page.evaluate(async () => {
        await engineStudio.play();
        engineStudio.pause();
      });
      assert.equal(await page.evaluate(() => engineStudio.state().session_tick), 0);
      const returned = await page.evaluate(
        (frames) => engineStudio.actionTape(frames),
        campaign.actions,
      );
      assert.equal(returned.active_scene, hub);
      assert.equal(returned.active.resources['signal.progression@1'].clears.district, 1);
      assert.equal(returned.active.resources['signal.progression@1'].clears.relay_yard, 1);
      await capture('both-original-missions-cleared-hub');
      run.button = { text: await button.innerText(), geometry: await visibleButton() };
      await released(page);
      await press(page, 'Digit3');
      await waitScene(page, canal);
      await pause(page);
      const keyed = await capture('physical-key-canal');
      assert.equal(keyed.state.active.resources['signal.state@1'].relays, 0);
      const position =
        keyed.state.active.scene.entities['30000000-0000-4000-8000-000000000001'].components[
          'engine.transform3d@1'
        ].translation;
      assert(
        Math.abs(position[0]) <= 0.01 &&
          Math.abs(position[2] - 5) <= 0.01 &&
          Math.abs(position[1] - 0.95) <= 0.1,
        `Canal entry pose, allowing passive vertical physics settlement: ${position}`,
      );
      await released(page);
      await press(page, 'KeyH');
      await waitScene(page, hub);
      await pause(page);
      await capture('physical-return-hub');
      await released(page);
      await visibleButton();
      await button.click();
      await waitScene(page, canal);
      await pause(page);
      const clicked = await capture('visible-button-canal');
      assert.equal(clicked.state.active.resources['signal.state@1'].relays, 0);
      // Save and restore through the real visible dialog, across another active
      // scene. Complete snapshots include progression, source identity and hash.
      const saved = clicked.state;
      const slot = 'canal_campaign_check';
      await page.locator('#save-game-button').click();
      await page.locator('#save-slot').fill(slot);
      await page.locator('#save-game-form button[type=submit]').click();
      await page.locator('#save-list .save-row').filter({ hasText: slot }).waitFor();
      await page.locator('[data-close=save-game-dialog]').click();
      await released(page);
      const returnButton = page.locator('button[data-action="return_hub"]');
      run.return_button = await visibleButton(returnButton);
      await returnButton.click();
      await waitScene(page, hub);
      await pause(page);
      await capture('button-path-return-hub');
      await page.locator('#load-game-button').click();
      await page
        .locator('#save-list .save-row')
        .filter({ hasText: slot })
        .getByRole('button', { name: 'Load', exact: true })
        .click();
      await page.locator('#save-game-dialog').waitFor({ state: 'hidden' });
      await waitScene(page, canal);
      const loaded = await capture('visible-ui-cross-scene-load');
      assert.deepEqual(
        loaded.state,
        saved,
        'Visible UI load must restore the complete Canal session',
      );
      assert.equal(loaded.progress.running, false);
      run.cross_scene_save = { state_hash: saved.state_hash, slot, complete_state_equal: true };
      const records = await streams.capture();
      run.transport = assessStreamFailures({
        events: network,
        records,
        failures: run.failures,
        expectedPaths,
        origin: new URL(origin).origin,
      });
      assert.equal(run.transport.unexplained.length, 0, JSON.stringify(run.transport.unexplained));
      assert.deepEqual(run.page_errors, []);
      assert.deepEqual(run.console_errors, []);
      run.passed = true;
    } catch (error) {
      run.error = String(error.stack || error);
      await capture('failure').catch(() => {});
    } finally {
      run.consumed_bodies = await streams.capture().catch((error) => [{ error: String(error) }]);
      run.network = network;
      await context.close();
      await persist();
    }
  }
  for (const pin of [...fixture.read_set, ...Object.values(fixture.pins)])
    assert.equal(sha(await readFile(pin.path)), pin.sha256, `Changed pin ${pin.path}`);
  report.passed = report.runs.length === 2 && report.runs.every((run) => run.passed);
  report.transport_clean =
    report.runs.length === 2 && report.runs.every((run) => run.transport?.transport_clean === true);
} catch (error) {
  report.failure = String(error.stack || error);
} finally {
  await browser?.close();
  await closeService();
  report.finished_utc = new Date().toISOString();
  await persist();
}
console.log(JSON.stringify({ passed: report.passed, report: join(output, 'report.json') }));
process.exitCode = report.passed ? 0 : 1;
