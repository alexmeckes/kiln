// Exercise shipped games exclusively through physical input and the player save
// UI. enginePlayer supplies observations; it exposes no gameplay mutation hook.
import assert from 'node:assert/strict';
import { createHash, randomUUID } from 'node:crypto';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { argumentsMap, launchBrowser, staticServer, withTimeout } from './performance-browser.mjs';

const root = fileURLToPath(new URL('../', import.meta.url));
const options = argumentsMap();
assert(
  options.has('package') && options.has('output'),
  'Use --package EXPORT --game lab|tactics --output NEW_DIRECTORY',
);
const game = String(options.get('game') || 'lab');
assert(['lab', 'tactics'].includes(game));
const directory = resolve(String(options.get('package')));
const output = resolve(String(options.get('output')));
await mkdir(dirname(output), { recursive: true });
await mkdir(output);
const manifest = JSON.parse(await readFile(resolve(directory, 'export-manifest.json'), 'utf8'));
assert.equal(manifest.package_kind, 'standalone_player');
const hero = '89000000-0000-4000-8000-000000000002';
const ranger = '20000000-0000-4000-8000-000000000101';
const active = (snapshot) => snapshot.active || snapshot;
const snapshot = (page) => page.evaluate(() => window.enginePlayer.snapshot());
const stateOf = (complete) =>
  active(complete).resources[game === 'lab' ? 'lab.course_state@1' : 'tactics.state@1'];
const animationOf = (complete, entity = game === 'lab' ? hero : ranger) =>
  active(complete).scene.entities[entity]?.components['engine.sprite_animation_state@1'];
const report = {
  format: 'content2d-export-browser-v1',
  game,
  package: directory,
  build_id: manifest.application_build?.build_id,
  scene_revision: manifest.scene_revision,
  scope:
    'Physical keyboard gameplay, real renderer, UI save/load, exact snapshots and IndexedDB reload; no gameplay mutation bridge',
  passed: false,
  runs: [],
};
const record = async (name, value) =>
  writeFile(resolve(output, name), `${JSON.stringify(value, null, 2)}\n`);
let browser, server;

async function ready(page) {
  await page.waitForFunction(() => Boolean(window.enginePlayer), null, { timeout: 120000 });
  await withTimeout(
    page.evaluate(() => window.enginePlayer.ready),
    120000,
    'Exported game ready',
  );
}
async function ticks(page, count) {
  const before = await page.evaluate(() => window.enginePlayer.progress().tick);
  await page.waitForFunction(
    ({ before, count }) => window.enginePlayer.progress().tick >= before + count,
    { before, count },
    { timeout: 20000 },
  );
}
async function press(page, key) {
  await page.keyboard.down(key);
  try {
    await ticks(page, 2);
  } finally {
    await page.keyboard.up(key);
  }
  await ticks(page, 2);
}
async function resume(page) {
  if ((await page.locator('#pause').textContent()) === 'Resume')
    await page.locator('#pause').click();
  await page.locator('#canvas').focus();
}
async function pause(page) {
  if ((await page.locator('#pause').textContent()) === 'Pause')
    await page.locator('#pause').click();
  assert.equal(await page.locator('#pause').textContent(), 'Resume');
}
async function waitForClip(page, entity, clip) {
  await page.waitForFunction(
    ({ entity, clip }) => {
      const complete = window.enginePlayer.snapshot();
      const state = complete.active || complete;
      return (
        state.scene.entities[entity]?.components['engine.sprite_animation_state@1']?.clip === clip
      );
    },
    { entity, clip },
    { timeout: 15000, polling: 'raf' },
  );
}
async function screenshot(page, backend, name) {
  await page.evaluate(
    () => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))),
  );
  await page.screenshot({ path: resolve(output, `${backend}-${name}.png`), fullPage: true });
}

async function captureCourier(page, run, backend) {
  await page.locator('#canvas').focus();
  await page.keyboard.down('ArrowRight');
  try {
    await waitForClip(page, hero, 'walk');
    run.walking = {
      tick: active(await snapshot(page)).tick,
      animation: animationOf(await snapshot(page)),
    };
    await page.waitForFunction(
      (hero) => {
        const state = window.enginePlayer.snapshot();
        return state.scene.entities[hero].components['engine.transform3d@1'].translation[0] > -6.2;
      },
      hero,
      { polling: 'raf', timeout: 15000 },
    );
    await page.keyboard.down('Space');
    try {
      await waitForClip(page, hero, 'jump');
      await pause(page);
    } finally {
      await page.keyboard.up('Space');
    }
  } finally {
    await page.keyboard.up('ArrowRight');
  }
  const saved = await snapshot(page);
  assert.equal(animationOf(saved).clip, 'jump');
  assert.equal(
    active(saved).scene.entities[hero].components['engine.character_motor2d@1'].grounded,
    false,
  );
  assert.equal(stateOf(saved).collected.length, 1);
  await screenshot(page, backend, 'airborne-save');
  return saved;
}

async function captureTactics(page, run, backend) {
  await page.locator('#canvas').focus();
  await press(page, 'q');
  assert.equal(stateOf(await snapshot(page)).selected, ranger);
  for (let count = 0; count < 2; count++) await press(page, 'ArrowRight');
  await page.keyboard.down('Enter');
  try {
    await waitForClip(page, ranger, 'walk');
    await pause(page);
  } finally {
    await page.keyboard.up('Enter');
  }
  const walking = await snapshot(page);
  assert.equal(animationOf(walking).clip, 'walk');
  assert.deepEqual(
    active(walking).scene.entities[ranger].components['engine.grid_occupant@1'].cell,
    [4, 6],
  );
  run.walking = { tick: active(walking).tick, animation: animationOf(walking) };
  await screenshot(page, backend, 'walking');
  await resume(page);
  for (let count = 0; count < 3; count++) await press(page, 'ArrowRight');
  await page.keyboard.down('Enter');
  try {
    await waitForClip(page, ranger, 'attack');
    await pause(page);
  } finally {
    await page.keyboard.up('Enter');
  }
  const saved = await snapshot(page);
  assert.equal(animationOf(saved).clip, 'attack');
  assert.equal(animationOf(saved).playing, true);
  assert(stateOf(saved).attacks > 0);
  await screenshot(page, backend, 'attack-save');
  return saved;
}

async function load(page, slot) {
  await page.locator('#save-slot').fill(slot);
  await page.locator('#load').click();
  await page.waitForFunction(
    () => document.querySelector('#save-status').textContent.startsWith('Loaded'),
    null,
    { timeout: 15000 },
  );
  assert.equal(await page.locator('#pause').textContent(), 'Resume');
  assert.equal(await page.locator('#save-status').getAttribute('data-error'), 'false');
}
async function verifySave(page, run, backend, saved) {
  const slot = `sprite_${game}_${randomUUID().slice(0, 8)}`;
  await record(`${backend}-saved-state.json`, saved);
  await page.locator('#save-slot').fill(slot);
  await page.locator('#save').click();
  await page.waitForFunction(
    () => document.querySelector('#save-status').textContent.startsWith('Saved'),
    null,
    { timeout: 15000 },
  );
  assert.deepEqual(await snapshot(page), saved, 'Save preserves every state field');
  await resume(page);
  await ticks(page, 90);
  await pause(page);
  assert.notDeepEqual(await snapshot(page), saved, 'The game advanced before loading');
  await load(page, slot);
  assert.deepEqual(
    await snapshot(page),
    saved,
    'UI load restores complete active sprite, game and physics state',
  );
  await page.reload({ waitUntil: 'domcontentloaded' });
  await ready(page);
  await load(page, slot);
  const restored = await snapshot(page);
  assert.deepEqual(restored, saved, 'IndexedDB reload restores every snapshot field exactly');
  await record(`${backend}-reloaded-state.json`, restored);
  await screenshot(page, backend, 'reloaded-save');
  run.save = {
    tick: active(saved).tick,
    state_hash: active(saved).state_hash,
    animation: animationOf(saved),
    exact_snapshot_reload: true,
  };
}

async function finishCourier(page, run, backend) {
  // Feedback chooses physical controls from observed game state. This is test
  // policy, not a second physics implementation or privileged simulation input.
  await resume(page);
  const held = new Set();
  const history = [];
  const clips = new Set();
  const started = Date.now();
  try {
    for (let iteration = 0; iteration < 1500; iteration++) {
      const complete = await snapshot(page),
        state = active(complete),
        course = stateOf(complete);
      const components = state.scene.entities[hero].components;
      const [x, y] = components['engine.transform3d@1'].translation;
      const clip = animationOf(complete).clip;
      clips.add(clip);
      history.push({
        tick: state.tick,
        x,
        y,
        clip,
        collected: course.collected.length,
        deaths: course.deaths,
      });
      if (course.won) {
        await pause(page);
        const final = await snapshot(page);
        assert.equal(stateOf(final).collected.length, 3);
        assert.equal(stateOf(final).deaths, 0);
        assert.equal(animationOf(final).clip, 'cheer');
        run.completion = {
          tick: active(final).tick,
          course: stateOf(final),
          clips: [...clips].sort(),
        };
        await record(`${backend}-complete-state.json`, final);
        await screenshot(page, backend, 'complete');
        return;
      }
      assert.equal(course.deaths, 0, 'Physical course traversal must avoid hazards');
      assert(Date.now() - started < 60000, 'Physical courier traversal deadline');
      const target = [-9, -3.5, 8, 12.5][Math.min(course.collected.length, 3)];
      const keys = new Set();
      if (x < target - 0.2) keys.add('ArrowRight');
      else if (x > target + 0.2) keys.add('ArrowLeft');
      if (
        components['engine.character_motor2d@1'].grounded &&
        ((x > -6.2 && x < -4.8) || (x > 1.1 && x < 3.1))
      )
        keys.add('Space');
      for (const key of held)
        if (!keys.has(key)) {
          await page.keyboard.up(key);
          held.delete(key);
        }
      for (const key of keys)
        if (!held.has(key)) {
          await page.keyboard.down(key);
          held.add(key);
        }
      await ticks(page, 1);
    }
    throw new Error('Courier course did not complete');
  } finally {
    for (const key of held) await page.keyboard.up(key);
    await record(`${backend}-courier-physical-trace.json`, history);
  }
}

async function finishTactics(page, run, backend) {
  // Re-express the committed campaign's decisions with cursor keys and Enter.
  // Physical input runs at browser speed; native/Wasm tick parity is checked by
  // check-content2d-games.mjs, not inferred from this timing-independent run.
  const bytes = await readFile(resolve(root, 'examples/tactics-game/tests/campaign.scenario.json'));
  const tape = JSON.parse(bytes);
  run.decision_source_sha256 = createHash('sha256').update(bytes).digest('hex');
  await page.locator('#restart').click();
  await resume(page);
  const history = [];
  const keys = { next_mission: 'n', end_turn: 'e', next_unit: 'q', confirm: 'Enter' };
  for (let index = 0; index < tape.actions.length; index++) {
    const actions = tape.actions[index].actions || {};
    if (!Object.keys(actions).length) continue;
    await page.waitForFunction(
      () => {
        const complete = window.enginePlayer.snapshot();
        const state = (complete.active || complete).resources['tactics.state@1'];
        return state.phase !== 'enemy';
      },
      null,
      { timeout: 20000 },
    );
    if (actions.pointer_press) {
      const target = [
        Math.floor(actions.pointer_x * 16 + 5),
        Math.floor(4 - actions.pointer_y * 16),
      ];
      for (let step = 0; step < 24; step++) {
        const cursor = stateOf(await snapshot(page)).cursor;
        if (cursor[0] === target[0] && cursor[1] === target[1]) break;
        const key =
          cursor[0] < target[0]
            ? 'ArrowRight'
            : cursor[0] > target[0]
              ? 'ArrowLeft'
              : cursor[1] < target[1]
                ? 'ArrowDown'
                : 'ArrowUp';
        await press(page, key);
      }
      assert.deepEqual(
        stateOf(await snapshot(page)).cursor,
        target,
        `Decision ${index}: physical cursor`,
      );
      await press(page, 'Enter');
    } else {
      for (const [action, key] of Object.entries(keys)) if (actions[action]) await press(page, key);
    }
    const state = stateOf(await snapshot(page));
    assert.notEqual(state.phase, 'defeat', `Decision ${index}: physical campaign`);
    history.push({
      decision: index,
      tick: active(await snapshot(page)).tick,
      phase: state.phase,
      level: state.level,
      missions_completed: state.missions_completed,
      attacks: state.attacks,
    });
  }
  await pause(page);
  const final = await snapshot(page);
  assert.equal(stateOf(final).phase, 'complete');
  assert.equal(stateOf(final).missions_completed, 3);
  run.completion = {
    tick: active(final).tick,
    phase: stateOf(final).phase,
    missions_completed: stateOf(final).missions_completed,
    decisions: history.length,
  };
  await record(`${backend}-tactics-physical-trace.json`, history);
  await record(`${backend}-complete-state.json`, final);
  await screenshot(page, backend, 'complete');
}

async function runBackend(backend) {
  const run = { backend, passed: false, errors: [], console_errors: [] };
  report.runs.push(run);
  const context = await browser.newContext({
    viewport: { width: 1440, height: 900 },
    deviceScaleFactor: 1,
  });
  const page = await context.newPage();
  page.on('pageerror', (error) => run.errors.push(error.message));
  page.on('console', (message) => {
    if (message.type() === 'error' && !message.location().url.endsWith('/favicon.ico'))
      run.console_errors.push(message.text());
  });
  try {
    await page.goto(`${server.url}/?backend=${backend}&measure=1`, {
      waitUntil: 'domcontentloaded',
    });
    await ready(page);
    const observed = await page.evaluate(() => window.enginePlayer.report());
    assert.equal(observed.build_id, manifest.application_build.build_id);
    assert.equal(observed.scene_revision, manifest.scene_revision);
    assert.equal(observed.backend.backend, backend === 'webgpu' ? 'BrowserWebGpu' : 'Gl');
    run.renderer = observed.backend;
    const saved = await (game === 'lab'
      ? captureCourier(page, run, backend)
      : captureTactics(page, run, backend));
    const drawn = await page.evaluate(() => window.enginePlayer.report().backend.sprites);
    assert(drawn.quad_count > 0 && drawn.batch_count > 0, 'Shipped renderer draws sprites');
    run.sprite_render = drawn;
    await verifySave(page, run, backend, saved);
    await (game === 'lab' ? finishCourier(page, run, backend) : finishTactics(page, run, backend));
    assert.equal(await page.locator('#error').isVisible(), false);
    assert.deepEqual(run.errors, []);
    assert.deepEqual(run.console_errors, []);
    run.checks = [
      'physical controls trigger sprite clips',
      'shipped renderer draws sprites',
      'active animation UI save/load',
      'exact complete snapshot equality after IndexedDB reload',
      'complete game via physical controls',
      'requested renderer backend',
    ];
    run.passed = true;
  } catch (error) {
    run.failure = String(error.stack || error);
    await page
      .screenshot({ path: resolve(output, `${backend}-failure.png`), fullPage: true })
      .catch(() => {});
    await record(`${backend}-failure-state.json`, await snapshot(page).catch(() => null));
    throw error;
  } finally {
    await context.close();
    await record('report.json', report);
  }
}
try {
  server = await staticServer(directory, { compression: false, verifyAssetHashes: true });
  browser = await launchBrowser({
    executable: options.get('executable'),
    headed: options.has('headed'),
  });
  const selected = String(options.get('backend') || 'all');
  assert(['all', 'webgpu', 'webgl'].includes(selected));
  for (const backend of selected === 'all' ? ['webgpu', 'webgl'] : [selected])
    await runBackend(backend);
  assert.deepEqual(server.integrityErrors, []);
  assert(
    !server.requests.some(({ path }) => /^\/(?:api\/|app\.js|debug-panel\.js)/.test(path)),
    'Exports must not request development services',
  );
  report.requests = server.requests;
  report.passed = report.runs.every((run) => run.passed);
} catch (error) {
  report.failure = String(error.stack || error);
} finally {
  await browser?.close();
  await server?.close();
  await record('report.json', report);
}
console.log(
  JSON.stringify(
    {
      passed: report.passed,
      game,
      output,
      runs: report.runs.map(({ backend, passed }) => ({ backend, passed })),
      failure: report.failure,
    },
    null,
    2,
  ),
);
if (!report.passed) process.exitCode = 1;
