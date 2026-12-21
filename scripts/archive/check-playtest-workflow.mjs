import { PlaytestRecorder } from '../web/playtest-recorder.js';
// Existing Arena fixture: real player keyboard input -> exact replay -> failing
// expectation -> guarded speed repair -> native/Wasm/save-continuation proof.
import assert from 'node:assert/strict';
import { mkdirSync, readFileSync, writeFileSync, copyFileSync, existsSync } from 'node:fs';
import { execFileSync, spawnSync } from 'node:child_process';
import { resolve, join } from 'node:path';
import { createHash } from 'node:crypto';
import { staticServer, launchBrowser } from './performance-browser.mjs';
import { replayCase } from './verify-simulation.mjs';
import { initSync, WasmSimulation } from '../web/pkg/engine_web.js';
const out = resolve(process.argv[2] || '');
assert(process.argv[2], 'Usage: node scripts/check-playtest-workflow.mjs NEW_OUTPUT');
mkdirSync(out);
const project = join(out, 'fixture');
mkdirSync(join(project, 'scenes'), { recursive: true });
copyFileSync('examples/arena.scene.json', join(project, 'scenes/main.scene.json'));
const engine = resolve('target/debug/engine');
const player = 'a0000000-0000-4000-8000-00000000000c';
let serial = 0;
const write = (name, value) => {
  const file = join(out, name);
  writeFileSync(file, JSON.stringify(value, null, 2) + '\n');
  return file;
};
function invoke(args, expectedStatus) {
  const run = spawnSync(engine, args, { encoding: 'utf8', maxBuffer: 32 * 1024 * 1024 });
  if (run.error) throw run.error;
  assert.equal(run.status, expectedStatus, run.stderr || run.stdout.slice(0, 1500));
  return JSON.parse(run.stdout);
}
function call(args, expectedStatus = 0) {
  const envelope = invoke(args, expectedStatus);
  assert.equal(envelope.ok, true, JSON.stringify(envelope));
  return envelope.result;
}
function apply(operations) {
  const observed = call(['inspect', 'scenes/main.scene.json', '--project', project]);
  const request = {
    protocol_version: '1.0',
    request_id: `playtest-fixture-${++serial}`,
    method: 'project.apply',
    params: {
      documents: { [observed.document_id]: observed.document_revision },
      validation_catalog: call(['schema']).validation_catalog,
      operations: operations.map((op) => ({
        ...op,
        document_id: observed.document_id,
        entity_id: player,
      })),
    },
  };
  return call([
    'apply',
    'scenes/main.scene.json',
    '--project',
    project,
    '--request',
    write(`apply-${serial}.json`, request),
  ]);
}
apply([
  { op: 'component.set', component: 'game.player@1', pointer: '/speed', expected: 5, value: 1 },
  {
    op: 'component.add',
    component: 'engine.input_map@1',
    value: { bindings: [{ kind: 'keyboard', code: 'KeyD', action: 'move_x', value: 1 }] },
  },
]);
const exported = call([
  'export',
  '--project',
  project,
  '--scene',
  'scenes/main.scene.json',
  '--web',
  resolve('web'),
  '--output',
  join(out, 'player'),
]);
write('export.json', exported);
const server = await staticServer(join(out, 'player'));
const report = {
  passed: false,
  errors: [],
  browsers: [],
  scope:
    'Existing Arena fixture; physical browser keyboard, recorder UI, exact state replay, guarded authored repair, native/Wasm and save continuation. No subjective game-quality or physical-device claim.',
};
let browser;
try {
  browser = await launchBrowser();
  for (const backend of ['webgpu', 'webgl']) {
    const page = await browser.newPage({
      viewport: { width: 1100, height: 760 },
      acceptDownloads: true,
    });
    page.on('pageerror', (e) => report.errors.push(String(e)));
    const started = performance.now();
    await page.goto(`${server.url}/index.html?backend=${backend}`);
    await page.locator('#pause:enabled').waitFor();
    await page.getByText('Playtest recording', { exact: true }).click();
    await page.getByRole('button', { name: 'Restart & record', exact: true }).click();
    await page
      .getByText('Recording — report the moment when you see an issue.', { exact: true })
      .waitFor();
    await page.locator('#canvas').focus();
    await page.keyboard.down('KeyD');
    await page.waitForTimeout(400);
    await page.keyboard.up('KeyD');
    await page.locator('#pause').click();
    await page.getByLabel('Playtest note').fill('Movement is too slow');
    const downloads = [];
    page.on('download', (d) => downloads.push(d));
    await page.getByRole('button', { name: 'Report this moment', exact: true }).click();
    await page
      .getByText('Downloaded recording and exact replay. Recent copy retained for seven days.', {
        exact: true,
      })
      .waitFor();
    assert.equal(downloads.length, 2);
    for (const d of downloads) await d.saveAs(join(out, `${backend}-${d.suggestedFilename()}`));
    const bundle = JSON.parse(readFileSync(join(out, `${backend}-playtest.json`)));
    assert(
      bundle.actions.some((input) => input.actions.move_x > 0),
      'Real keyboard input must reach the recording',
    );
    assert.equal(bundle.initial_snapshot.tick, 0, 'Restart & record must capture startup');
    assert(bundle.presentation.screenshot_matches_recorded_state);
    assert(bundle.presentation.screenshot.length > 5000, 'Capture must contain rendered pixels');
    await page.screenshot({ path: join(out, `${backend}-player.png`) });
    const exact = JSON.parse(readFileSync(join(out, `${backend}-playtest-exact.scenario.json`)));
    const native = call([
      'scenario',
      '--project',
      project,
      '--request',
      join(out, `${backend}-playtest-exact.scenario.json`),
    ]);
    assert(native.passed && native.continuation.passed, JSON.stringify(native.fault));
    write(`${backend}-exact-native.json`, native);
    report.browsers.push({
      backend,
      passed: true,
      input_frames: bundle.actions.length,
      elapsed_ms: performance.now() - started,
    });
    // Retention survives reload; it is bounded independently from downloaded files.
    await page.reload();
    await page.locator('#pause:enabled').waitFor();
    await page.getByText('Playtest recording', { exact: true }).click();
    const retained = page.waitForEvent('download');
    await page.getByRole('button', { name: 'Download latest report', exact: true }).click();
    await (await retained).saveAs(join(out, `${backend}-retained.json`));
    assert.deepEqual(JSON.parse(readFileSync(join(out, `${backend}-retained.json`))), bundle);
    const retention = await page.evaluate(async (bundle) => {
      const { retainPlaytest } = await import('./playtest-panel.js');
      for (let i = 0; i < 5; i++) await retainPlaytest(bundle, 'none');
      const pruneResult = await retainPlaytest(null, 'none');
      const newest = await retainPlaytest(null, 'latest');
      const db = await new Promise((resolve) => {
        const request = indexedDB.open('engine-playtests', 1);
        request.onsuccess = () => resolve(request.result);
      });
      await new Promise((resolve) => {
        const tx = db.transaction('captures', 'readwrite');
        const store = tx.objectStore('captures');
        store.put({ id: 'expired', time: 0, bundle });
        // A still-open older player writes a UUID key into the same v1 store.
        store.put({ id: '79648e89-0be3-4bf0-9348-88a9bd69db47', time: Date.now() + 1000, bundle });
        tx.oncomplete = resolve;
      });
      db.close();
      const legacyNewest = await retainPlaytest(null, 'latest');
      const rows = await retainPlaytest();
      return {
        count: rows.length,
        expired: rows.some((row) => row.id === 'expired'),
        prunedWithoutResults: pruneResult.length === 0,
        newestOnly:
          newest.length === 1 &&
          newest[0].bundle.final_snapshot.state_hash === bundle.final_snapshot.state_hash,
        legacyNewest:
          legacyNewest.length === 1 &&
          legacyNewest[0].id === '79648e89-0be3-4bf0-9348-88a9bd69db47',
      };
    }, bundle);
    assert.equal(retention.count, 3);
    assert.equal(retention.expired, false);
    assert(retention.prunedWithoutResults && retention.newestOnly && retention.legacyNewest);
    report.browsers.at(-1).retention = retention;
    await page.close();
  }
  const studioServer = await staticServer(resolve('web'), {
    routes: new Map([
      [
        '/scene.json',
        { body: readFileSync(join(project, 'scenes/main.scene.json')), type: 'application/json' },
      ],
    ]),
  });
  try {
    const page = await browser.newPage({
      viewport: { width: 1440, height: 1000 },
      acceptDownloads: true,
    });
    page.on('pageerror', (error) => report.errors.push(String(error)));
    await page.goto(`${studioServer.url}/index.html?backend=webgpu`);
    await page.evaluate(() => window.engineStudio.ready);
    await page.getByText('Playtest recording', { exact: true }).click();
    await page.getByRole('button', { name: 'Restart & record', exact: true }).click();
    await page
      .getByText('Recording — report the moment when you see an issue.', { exact: true })
      .waitFor();
    await page.locator('#canvas').focus();
    await page.keyboard.down('KeyD');
    await page.waitForTimeout(250);
    await page.keyboard.up('KeyD');
    await page.locator('#pause-button').click();
    const downloads = [];
    page.on('download', (d) => downloads.push(d));
    await page.getByRole('button', { name: 'Report this moment', exact: true }).click();
    await page
      .getByText('Downloaded recording and exact replay. Recent copy retained for seven days.', {
        exact: true,
      })
      .waitFor();
    for (const d of downloads) await d.saveAs(join(out, `studio-${d.suggestedFilename()}`));
    const request = JSON.parse(readFileSync(join(out, 'studio-playtest-exact.scenario.json')));
    request.path = 'scenes/main.scene.json';
    const native = call([
      'scenario',
      '--project',
      project,
      '--request',
      write('studio-exact.json', request),
    ]);
    assert(native.passed && native.continuation.passed);
    report.studio = { passed: true, input_frames: request.ticks };
    await page.screenshot({ path: join(out, 'studio.png') });
    await page.close();
  } finally {
    await studioServer.close();
  }
  initSync({ module: readFileSync('web/pkg/engine_web_bg.wasm') });
  const tape = JSON.parse(readFileSync(join(out, 'webgpu-playtest.json')));
  const pointer = `/scene/entities/${player}/components/engine.transform3d@1/translation/0`;
  const observed =
    tape.final_snapshot.scene.entities[player].components['engine.transform3d@1'].translation[0];
  const initial =
    tape.initial_snapshot.scene.entities[player].components['engine.transform3d@1'].translation[0];
  assert(observed > initial, 'Recorded input must actually move the character');
  const assertions = [{ path: pointer, op: 'gt', value: initial + (observed - initial) * 2 }];
  const regression = join(out, 'movement.scenario.json');
  execFileSync(
    process.execPath,
    [
      'scripts/playtest-regression.mjs',
      '--recording',
      join(out, 'webgpu-playtest.json'),
      '--path',
      'scenes/main.scene.json',
      '--assertions',
      write('expectation.json', assertions),
      '--start',
      'fresh',
      '--output',
      regression,
    ],
    { stdio: 'pipe' },
  );
  const mid = new WasmSimulation(JSON.stringify(tape.scene), tape.checkpoint.seed);
  const recorder = new PlaytestRecorder();
  let midTape, failureTape;
  try {
    mid.action_step(5, '{"actions":{}}');
    recorder.start(mid);
    recorder.step(mid, { actions: {} });
    midTape = recorder.capture('Mid-session');
    assert.throws(() => recorder.step(mid, { actions: { move_x: 2 } }));
    failureTape = recorder.capture('Failed movement input');
  } finally {
    mid.free();
  }
  const midFile = write('mid-playtest.json', midTape);
  const midArgs = [
    'scripts/playtest-regression.mjs',
    '--recording',
    midFile,
    '--path',
    'scenes/main.scene.json',
    '--assertions',
    write('mid-expectation.json', [{ path: '/tick', op: 'eq', value: 6 }]),
    '--start',
    'fresh',
    '--output',
    join(out, 'invalid-fresh.scenario.json'),
  ];
  assert.throws(
    () => execFileSync(process.execPath, midArgs, { stdio: 'pipe' }),
    (error) => {
      const diagnostic = error.stderr.toString();
      assert.match(diagnostic, /Fresh regression requires/);
      assert.match(diagnostic, /exact_snapshot_mismatch/);
      assert.ok(error.stderr.length < 4096, 'Mid-session rejection dumped a full snapshot');
      return true;
    },
  );
  midArgs[midArgs.indexOf('fresh')] = 'checkpoint';
  midArgs[midArgs.length - 1] = join(out, 'mid.scenario.json');
  execFileSync(process.execPath, midArgs, { stdio: 'pipe' });
  const midResult = call(['scenario', '--project', project, '--request', midArgs.at(-1)]);
  assert(midResult.passed && midResult.continuation.passed);
  assert.throws(() => execFileSync(process.execPath, midArgs, { stdio: 'pipe' }), /EEXIST/);
  const promoteFailure = (bundle, output) => {
    const args = [...midArgs];
    args[args.indexOf('--recording') + 1] = write('failure-playtest.json', bundle);
    args[args.indexOf('--output') + 1] = output;
    execFileSync(process.execPath, args, { stdio: 'pipe' });
  };
  const genuine = join(out, 'failed-movement.scenario.json');
  promoteFailure(failureTape, genuine);
  assert.deepEqual(JSON.parse(readFileSync(genuine)).actions.at(-1), failureTape.failure.input);
  const rejected = join(out, 'unconfirmed.scenario.json');
  for (const [change, reason] of [
    [{ input: { actions: {} } }, /Recorded failed input succeeded/],
    [{ error: 'Different cause' }, /Recorded failure differed/],
  ]) {
    const altered = { ...failureTape, failure: { ...failureTape.failure, ...change } };
    assert.throws(() => promoteFailure(altered, rejected), reason);
    assert.equal(existsSync(rejected), false);
  }
  // A bad promotion request must report its own error even without any Wasm build.
  const invalidArgs = [...midArgs, '--pkg', join(out, 'absent-package')];
  invalidArgs[invalidArgs.indexOf('--assertions') + 1] = write('empty-assertions.json', []);
  invalidArgs[invalidArgs.indexOf('--output') + 1] = rejected;
  assert.throws(
    () => execFileSync(process.execPath, invalidArgs, { stdio: 'pipe' }),
    /explicit expected assertions/,
  );
  assert.equal(existsSync(rejected), false);
  report.promotion_guards = {
    invalid_request_rejected_before_runtime: true,
    confirmed_failed_input: true,
    unconfirmed_failed_input_rejected: true,
    mid_session_fresh_rejected: true,
    compatible_checkpoint_passed: true,
    existing_output_preserved: true,
  };
  const before = call(['scenario', '--project', project, '--request', regression], 1);
  assert.equal(before.passed, false, 'Expectation must detect the injected slow movement');
  write('before.json', before);
  const repairedAt = performance.now();
  apply([
    { op: 'component.set', component: 'game.player@1', pointer: '/speed', expected: 1, value: 5 },
  ]);
  const after = call(['scenario', '--project', project, '--request', regression]);
  assert(after.passed && after.continuation.passed);
  write('after.json', after);
  const request = JSON.parse(readFileSync(regression));
  report.parity = replayCase(
    WasmSimulation,
    readFileSync(join(project, request.path), 'utf8'),
    request,
    after,
    (name, value) => write(name + '.json', value),
  );
  report.repair_to_verified_ms = performance.now() - repairedAt;
  report.regression = {
    failed_before: !before.passed,
    passed_after: after.passed,
    assertion: assertions[0],
  };
  // An old exact checkpoint must not be repinned onto changed authored content.
  const stale = invoke(
    [
      'scenario',
      '--project',
      project,
      '--request',
      join(out, 'webgpu-playtest-exact.scenario.json'),
    ],
    1,
  );
  assert.equal(stale.ok, false);
  assert.equal(stale.error.code, 'simulation_error');
  assert.match(
    stale.error.message,
    /Checkpoint scene or registration\/schedule fingerprint mismatch/,
  );
  report.source_sha256 = Object.fromEntries(
    ['web/playtest-recorder.js', 'web/playtest-panel.js', 'crates/engine_cli/src/scenario.rs'].map(
      (p) => [p, createHash('sha256').update(readFileSync(p)).digest('hex')],
    ),
  );
  report.wasm_sha256 = createHash('sha256')
    .update(readFileSync('web/pkg/engine_web_bg.wasm'))
    .digest('hex');
  assert.deepEqual(report.errors, []);
  report.passed = true;
} catch (error) {
  report.error = String(error);
  throw error;
} finally {
  if (browser) await browser.close();
  await server.close();
  write('report.json', report);
}
console.log(JSON.stringify(report));
