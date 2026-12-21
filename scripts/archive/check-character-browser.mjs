// Real browser acceptance for Signal Run and character-authoring submissions.
// Studio's development action API drives the mission tape. Standalone gameplay
// uses only physical keys and visible controls; enginePlayer is observation only.
import assert from 'node:assert/strict';
import { readFile, writeFile, mkdir, realpath, readdir } from 'node:fs/promises';
import { resolve, join, relative, isAbsolute, dirname } from 'node:path';
import { randomUUID } from 'node:crypto';
import { parseArgs } from 'node:util';
import { launchBrowser, staticServer, withTimeout } from './performance-browser.mjs';
import {
  PLAYER,
  RIG,
  TRANSFORM,
  MACHINE,
  SKIN,
  MESH,
  digest,
  readGlb,
  weightedCharacter,
} from './character-evaluation-helpers.mjs';

const { values: args } = parseArgs({
  options: {
    project: { type: 'string' },
    url: { type: 'string' },
    export: { type: 'string' },
    output: { type: 'string' },
    'pulse-cost': { type: 'string', default: '15' },
    executable: { type: 'string' },
    headed: { type: 'boolean', default: false },
  },
});
for (const name of ['project', 'url', 'export', 'output']) {
  assert.ok(args[name], `Required --${name}; see script header for scope`);
}
const pulseCost = Number(args['pulse-cost']);
assert.ok(Number.isInteger(pulseCost) && pulseCost > 0 && pulseCost <= 100);
const project = await realpath(args.project);
const exported = await realpath(args.export);
const output = resolve(args.output);
const studioUrl = new URL(args.url);
assert.ok(
  ['127.0.0.1', 'localhost', '[::1]'].includes(studioUrl.hostname),
  'Use a local Studio service',
);
assert.equal(studioUrl.protocol, 'http:');
await mkdir(dirname(output), { recursive: true });
await mkdir(output, { recursive: false }); // Retain earlier evidence; never replace a prior run.
const json = async (path) => JSON.parse(await readFile(path, 'utf8'));
const report = {
  format: 'engine-character-browser-acceptance',
  version: 1,
  started_at: new Date().toISOString(),
  project,
  export: exported,
  studio_url: studioUrl.href,
  pulse_cost: pulseCost,
  passed: false,
  checks: [],
  runs: [],
  scope: {
    studio:
      'Real keyboard/UI, then paused named-action probes and unchanged mission tape via the development actionStep API',
    player:
      'Real keyboard/UI only; existing measure=1 enginePlayer methods read state and renderer diagnostics',
    visual_limit:
      'Screenshots and GPU capabilities are retained; automated checks do not grade artistic quality, feet alignment, or every visible pixel',
    performance: 'No performance claim; these checks may run alongside compilation',
  },
};
let browser, server, scene, projectInfo, manifest, mission;
async function persist() {
  await writeFile(join(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
}
async function check(name, fn, run = null) {
  const entry = { name, passed: false, started_at: new Date().toISOString() };
  (run?.checks || report.checks).push(entry);
  try {
    entry.evidence = (await fn()) ?? null;
    entry.passed = true;
  } catch (error) {
    entry.error = String(error.stack || error).slice(0, 16000);
    throw error;
  } finally {
    entry.completed_at = new Date().toISOString();
    await persist();
  }
}
async function api(path) {
  const response = await fetch(new URL(path, studioUrl));
  const envelope = await response.json();
  assert.equal(response.ok, true, JSON.stringify(envelope));
  assert.equal(envelope.ok, true, JSON.stringify(envelope));
  return envelope.result;
}
function within(root, path) {
  const part = relative(root, path);
  return part === '' || (!part.startsWith('..') && !isAbsolute(part));
}
function brief(state) {
  const entities = state.scene.entities;
  const rig = entities[RIG]?.components || {};
  const machine = rig['engine.animation_machine_state@1'];
  const playback = rig['engine.rig_state@1'];
  return {
    tick: state.tick,
    state_hash: state.state_hash,
    scene_revision: state.scene_revision,
    mission: state.resources['signal.state@1'],
    position: entities[PLAYER].components[TRANSFORM].translation,
    motor: entities[PLAYER].components['engine.character_motor@1'],
    machine,
    playback,
    camera: Object.values(entities)
      .map((entity) => entity.components['engine.follow_camera_state@1'])
      .find(Boolean),
  };
}
function verifyMachine(state, expected) {
  const rig = state.scene.entities[RIG].components;
  const selected = rig['engine.animation_machine_state@1'];
  assert.ok(
    selected && typeof selected.reason === 'string',
    'Missing observable animation decision',
  );
  assert.equal(rig['engine.animation_parameters@1'].values.motion, expected);
  assert.equal(selected.state, expected, `Animation state must select ${expected}`);
  assert.equal(rig['engine.rig_state@1'].clip, rig[MACHINE].states[selected.state].clip);
  return brief(state);
}
async function snapshot(page, surface) {
  return page.evaluate(
    (kind) => (kind === 'studio' ? window.engineStudio.state() : window.enginePlayer.snapshot()),
    surface,
  );
}
async function drawBoundary(page) {
  await page.evaluate(
    () => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))),
  );
}
async function evidence(page, surface, run, name, state = null) {
  await drawBoundary(page);
  const observed = state ? brief(state) : null;
  state = await snapshot(page, surface);
  const stem = `${run.name}-${name}`;
  await writeFile(join(output, `${stem}.json`), JSON.stringify(state, null, 2) + '\n');
  await page.screenshot({ path: join(output, `${stem}.png`), fullPage: true });
  return {
    ...brief(state),
    observed_before_pause: observed,
    snapshot: `${stem}.json`,
    screenshot: `${stem}.png`,
  };
}
// Evaluate predicates in the browser's animation loop so short jump/pulse states
// cannot be lost between coarse Node polling intervals. This never writes state.
async function observe(page, surface, condition, baseline = null) {
  return withTimeout(
    page.evaluate(
      ({ surface, condition, baseline }) =>
        new Promise((resolve, reject) => {
          const start = performance.now();
          function poll() {
            try {
              const state =
                surface === 'studio' ? window.engineStudio.state() : window.enginePlayer.snapshot();
              const player =
                state.scene.entities['30000000-0000-4000-8000-000000000001'].components;
              const rig = state.scene.entities['30000000-0000-4000-8000-000000000002'].components;
              const mission = state.resources['signal.state@1'];
              const camera = Object.values(state.scene.entities)
                .map((entity) => entity.components['engine.follow_camera_state@1'])
                .find(Boolean);
              const position = player['engine.transform3d@1'].translation;
              const passed = {
                settled:
                  player['engine.character_motor@1'].grounded &&
                  rig['engine.animation_machine_state@1']?.state === 'idle',
                movement:
                  baseline &&
                  Math.hypot(
                    position[0] - baseline.position[0],
                    position[2] - baseline.position[2],
                  ) > 0.2,
                orbit: baseline && Math.abs(camera.yaw - baseline.camera.yaw) > 0.1,
                jump:
                  baseline &&
                  mission.jumps > baseline.mission.jumps &&
                  !player['engine.character_motor@1'].grounded,
                full_energy: mission.stamina === 100 && mission.pulse_cooldown === 0,
                pulse:
                  baseline && mission.attacks > baseline.mission.attacks && mission.pulse_ticks > 0,
                tick: baseline && state.tick >= baseline.tick + 4,
              }[condition];
              if (passed) return resolve(state);
              if (performance.now() - start > 10000)
                throw new Error(`Timed out observing ${condition} at tick ${state.tick}`);
              requestAnimationFrame(poll);
            } catch (error) {
              reject(error);
            }
          }
          poll();
        }),
      { surface, condition, baseline },
    ),
    12000,
    `Observe ${condition}`,
  );
}
async function pause(page, surface) {
  if (surface === 'studio') await page.evaluate(() => window.engineStudio.pause());
  else if ((await page.locator('#pause').textContent()).trim() === 'Pause')
    await page.locator('#pause').click();
}
async function resume(page, surface) {
  if (surface === 'studio') {
    if (!(await page.evaluate(() => window.engineStudio.progress().running)))
      await page.locator('#pause-button').click();
  } else if ((await page.locator('#pause').textContent()).trim() === 'Resume')
    await page.locator('#pause').click();
  await page.locator('#canvas').focus();
}
async function physicalKey(page, surface, key, condition, before) {
  await resume(page, surface);
  await page.keyboard.down(key);
  try {
    return await observe(page, surface, condition, brief(before));
  } finally {
    await page.keyboard.up(key);
  }
}
async function physicalGameplay(page, surface, run) {
  await check(
    'physical movement, camera orbit, grounded jump and pulse energy',
    async () => {
      let state = await observe(page, surface, 'settled');
      const initial = brief(state);
      state = await physicalKey(page, surface, 'KeyA', 'movement', state);
      verifyMachine(state, 'run');
      await pause(page, surface);
      const moving = await evidence(page, surface, run, 'physical-run', state);
      state = await physicalKey(page, surface, 'KeyE', 'orbit', await snapshot(page, surface));
      await pause(page, surface);
      const orbit = brief(state);
      await resume(page, surface);
      state = await observe(page, surface, 'settled');
      state = await physicalKey(page, surface, 'Space', 'jump', state);
      verifyMachine(state, 'jump');
      await pause(page, surface);
      const jumping = await evidence(page, surface, run, 'physical-jump', state);
      await resume(page, surface);
      await observe(page, surface, 'settled');
      state = await observe(page, surface, 'full_energy');
      const beforePulse = brief(state);
      state = await physicalKey(page, surface, 'KeyF', 'pulse', state);
      const pulse = verifyMachine(state, 'pulse');
      assert.equal(pulse.mission.attacks, beforePulse.mission.attacks + 1);
      const elapsedSincePulse = 45 - pulse.mission.pulse_cooldown;
      assert.ok(elapsedSincePulse >= 0 && elapsedSincePulse < 12);
      const attackTick = pulse.tick - elapsedSincePulse;
      const regenerated = Math.floor((pulse.tick - 1) / 2) - Math.floor((attackTick - 1) / 2);
      const observedCost = 100 - pulse.mission.stamina + regenerated;
      assert.equal(
        observedCost,
        pulseCost,
        'Pulse energy including observed even-tick regeneration',
      );
      await pause(page, surface);
      const pulsing = await evidence(page, surface, run, 'physical-pulse', state);
      return {
        initial,
        moving,
        orbit,
        jumping,
        pulsing,
        observed_pulse_cost: observedCost,
        regenerated_ticks: regenerated,
      };
    },
    run,
  );
}
async function studioChecks(page, run) {
  await physicalGameplay(page, 'studio', run);
  await check(
    'four paused machine states and imported skin GPU submission',
    async () => {
      const captures = {};
      await page.evaluate(async () => {
        await window.engineStudio.play();
        window.engineStudio.pause();
      });
      for (const [name, ticks, actions] of [
        ['idle', 8, {}],
        ['run', 8, { move_x: 1 }],
        ['jump', 1, { jump: 1 }],
        ['pulse', 1, { attack: 1 }],
      ]) {
        const state = await page.evaluate(
          ({ ticks, actions }) => window.engineStudio.actionStep(ticks, actions),
          { ticks, actions },
        );
        verifyMachine(state, name);
        captures[name] = await evidence(page, 'studio', run, `machine-${name}`, state);
      }
      const caps = await page.evaluate(() => window.engineStudio.capabilities().renderer);
      assert.equal(caps.skinning.gpu, true);
      assert.ok(
        caps.skinning.last_draws > 0 && caps.skinning.last_vertices > 0,
        'No imported skin was submitted',
      );
      return { captures, skinning: caps.skinning };
    },
    run,
  );
  await check(
    'original full mission through development named actions',
    async () => {
      const state = await page.evaluate(async (tape) => {
        await window.engineStudio.play();
        window.engineStudio.pause();
        let result;
        for (const frame of tape) result = window.engineStudio.actionStep(1, frame.actions);
        return result;
      }, mission.actions);
      const completed = brief(state);
      assert.equal(completed.tick, mission.ticks);
      assert.equal(completed.mission.phase, 'complete');
      assert.equal(completed.mission.relays, 3);
      assert.ok(completed.mission.jumps >= 1, 'The original mission requires a jump');
      return evidence(page, 'studio', run, 'mission-complete', state);
    },
    run,
  );
}
async function standaloneChecks(page, run) {
  await physicalGameplay(page, 'player', run);
  await check(
    'UI save, restart, reload and exact paused load',
    async () => {
      await pause(page, 'player');
      const saved = await snapshot(page, 'player');
      const slot = `browser_${randomUUID().slice(0, 8)}`;
      await page.locator('#save-slot').fill(slot);
      await page.locator('#save').click();
      await page.waitForFunction(() =>
        /saved/i.test(document.getElementById('save-status').textContent),
      );
      const savedStatus = await page.locator('#save-status').textContent();
      await page.locator('#restart').click();
      await observe(page, 'player', 'settled');
      const restarted = await snapshot(page, 'player');
      assert.equal(restarted.resources['signal.state@1'].attacks, 0);
      assert.equal(restarted.resources['signal.state@1'].jumps, 0);
      assert.notEqual(restarted.state_hash, saved.state_hash);
      await page.reload({ waitUntil: 'domcontentloaded' });
      await withTimeout(
        page.evaluate(() => window.enginePlayer.ready),
        120000,
        'Reloaded player startup',
      );
      await page.locator('#save-slot').fill(slot);
      await page.locator('#load').click();
      await page.waitForFunction(() =>
        /loaded/i.test(document.getElementById('save-status').textContent),
      );
      const restored = await snapshot(page, 'player');
      assert.deepEqual(restored, saved, 'Reloaded IndexedDB save must restore every state field');
      assert.equal((await page.locator('#pause').textContent()).trim(), 'Resume');
      return {
        slot,
        saved_status: savedStatus,
        load_status: await page.locator('#save-status').textContent(),
        restarted: brief(restarted),
        restored: await evidence(page, 'player', run, 'save-restored', restored),
      };
    },
    run,
  );
}
async function browserRun(surface, backend) {
  const run = {
    name: `${surface}-${backend}`,
    surface,
    requested_backend: backend,
    passed: false,
    checks: [],
    errors: [],
    console_errors: [],
    ignored_favicon_errors: [],
    network: [],
  };
  report.runs.push(run);
  const context = await browser.newContext({
    viewport: { width: 1280, height: 800 },
    deviceScaleFactor: 1,
  });
  const page = await context.newPage();
  page.on('pageerror', (error) => run.errors.push(error.message));
  page.on('console', (message) => {
    if (message.type() !== 'error') return;
    const entry = { text: message.text(), location: message.location() };
    if (new URL(entry.location.url || page.url()).pathname === '/favicon.ico') {
      run.ignored_favicon_errors.push(entry);
    } else run.console_errors.push(entry);
  });
  page.on('request', (request) =>
    run.network.push({ url: request.url(), method: request.method() }),
  );
  page.on('requestfailed', (request) =>
    run.errors.push(`${request.url()}: ${request.failure()?.errorText}`),
  );
  try {
    const url = new URL(surface === 'studio' ? studioUrl : server.url);
    url.searchParams.set('backend', backend);
    if (surface === 'player') url.searchParams.set('measure', '1');
    else url.searchParams.delete('play');
    await page.goto(url.href, { waitUntil: 'domcontentloaded' });
    await withTimeout(
      page.evaluate(
        (surface) => (surface === 'studio' ? window.engineStudio.ready : window.enginePlayer.ready),
        surface,
      ),
      120000,
      `${run.name} startup`,
    );
    await check(
      'matching application, authored scene and requested real backend',
      async () => {
        let caps, identity;
        if (surface === 'studio') {
          const observed = await page.evaluate(() => ({
            progress: window.engineStudio.progress(),
            scene: window.engineStudio.scene(),
            catalog: window.engineStudio.catalog(),
            capabilities: window.engineStudio.capabilities(),
          }));
          assert.deepEqual(observed.scene, scene);
          assert.equal(
            observed.catalog.application_identity,
            projectInfo.build.identities?.simulation ?? projectInfo.build.source_hash,
          );
          identity = {
            ...observed.progress,
            catalog_identity: observed.catalog.application_identity,
          };
          caps = observed.capabilities.renderer;
          await page.locator('#play-button').click();
        } else {
          const observed = await page.evaluate(() => ({
            report: window.enginePlayer.report(),
            studio: typeof window.engineStudio,
            api: Object.keys(window.enginePlayer).sort(),
          }));
          assert.equal(observed.studio, 'undefined');
          assert.deepEqual(observed.api, ['progress', 'ready', 'report', 'snapshot']);
          assert.equal(observed.report.build_id, manifest.application_build.build_id);
          assert.equal(observed.report.scene_revision, manifest.scene_revision);
          caps = observed.report.backend;
          identity = {
            build_id: observed.report.build_id,
            scene_revision: observed.report.scene_revision,
            application_identity:
              manifest.application_build.identities?.simulation ??
              manifest.application_build.source_hash,
          };
        }
        assert.equal(caps.backend, backend === 'webgpu' ? 'BrowserWebGpu' : 'Gl');
        return { identity, renderer: caps, browser: browser.version() };
      },
      run,
    );
    if (surface === 'studio') await studioChecks(page, run);
    else await standaloneChecks(page, run);
    await check(
      'no browser errors or standalone development requests',
      async () => {
        assert.deepEqual(run.errors, []);
        assert.deepEqual(run.console_errors, []);
        if (surface === 'player') {
          assert.ok(
            !run.network.some(({ url }) =>
              /\/(?:api\/|app\.js|debug-panel\.js)/.test(new URL(url).pathname),
            ),
          );
          assert.equal(await page.locator('#error').isVisible(), false);
        }
        return {
          page_errors: run.errors,
          console_errors: run.console_errors,
          requests: run.network.length,
        };
      },
      run,
    );
    run.passed = true;
  } catch (error) {
    run.failure = String(error.stack || error).slice(0, 16000);
    await page
      .screenshot({ path: join(output, `${run.name}-failure.png`), fullPage: true })
      .catch(() => {});
    try {
      await writeFile(
        join(output, `${run.name}-failure-state.json`),
        JSON.stringify(await snapshot(page, surface), null, 2),
      );
    } catch {
      /* Startup may fail before a runtime exists. */
    }
  } finally {
    await persist();
    await context.close();
  }
  console.error(`${run.name}: ${run.passed ? 'PASS' : 'FAIL'}`);
}

try {
  await check('matching project/export and real imported weights', async () => {
    projectInfo = await api('/api/project');
    assert.equal(
      projectInfo.project_id,
      digest(Buffer.from(project)),
      'Studio serves a different project',
    );
    const localBuild = await json(join(project, '.engine/build-status.json'));
    assert.equal(projectInfo.build.build_id, localBuild.build_id);
    assert.equal(projectInfo.build.stale, false);
    assert.equal(projectInfo.build.status, 'ready');
    scene = await json(join(project, projectInfo.entry_scene));
    manifest = await json(join(exported, 'export-manifest.json'));
    assert.equal(manifest.package_kind, 'standalone_player');
    assert.equal(manifest.studio_included, false);
    assert.equal(manifest.development_service_required, false);
    assert.deepEqual(manifest.service_routes, []);
    assert.equal(manifest.application_build.provenance.profile, 'release');
    const release = projectInfo.build.retained_profiles.release;
    assert.equal(release.stale, false, 'Retained release differs from current source');
    assert.equal(release.status, 'ready');
    assert.equal(release.build_id, manifest.application_build.build_id);
    assert.equal(release.source_hash, manifest.application_build.source_hash);
    assert.equal(
      manifest.game_module_bindings.catalog.application_identity,
      manifest.application_build.identities?.simulation ?? manifest.application_build.source_hash,
    );
    assert.deepEqual(await json(join(exported, 'scene.json')), scene);
    for (const payload of manifest.payloads) {
      const path = await realpath(resolve(exported, payload.path));
      assert.ok(within(exported, path));
      const bytes = await readFile(path);
      assert.equal(bytes.length, payload.bytes);
      assert.equal(digest(bytes), payload.sha256, `Changed export payload ${payload.path}`);
    }
    const files = await readdir(exported);
    assert.ok(
      !files.some((file) => ['app.js', 'debug-panel.js', 'engine.toml', 'game'].includes(file)),
    );
    const assetIds = [
      ...new Set(
        Object.values(scene.entities)
          .filter((entity) => entity.components[SKIN])
          .map((entity) => entity.components[MESH].asset),
      ),
    ];
    assert.ok(assetIds.length > 0, 'No imported skin in the scene');
    const assets = [];
    for (const id of assetIds) {
      const bytes = await readFile(join(project, 'assets', `${id}.glb`));
      assert.equal(digest(bytes), id);
      const character = weightedCharacter(scene, readGlb(bytes), id);
      assets.push({
        id,
        weighted_vertices: character.weightedVertices,
        mixed_vertices: character.mixedVertices,
        mesh_entities: character.bindings.map((binding) => binding.id),
      });
    }
    mission = await json(join(project, 'tests/mission.scenario.json'));
    assert.equal(mission.actions.length, mission.ticks);
    return {
      studio_build: projectInfo.build.build_id,
      studio_source: projectInfo.build.source_hash,
      release_build: manifest.application_build.build_id,
      release_source: manifest.application_build.source_hash,
      scene_revision: manifest.scene_revision,
      assets,
      mission_ticks: mission.ticks,
    };
  });
  server = await staticServer(exported, { compression: false, verifyAssetHashes: true });
  browser = await launchBrowser({ executable: args.executable, headed: args.headed });
  for (const surface of ['studio', 'player']) {
    for (const backend of ['webgpu', 'webgl']) await browserRun(surface, backend);
  }
  report.passed =
    report.checks.every((item) => item.passed) &&
    report.runs.length === 4 &&
    report.runs.every((run) => run.passed);
} catch (error) {
  report.failure = String(error.stack || error).slice(0, 16000);
} finally {
  await browser?.close();
  await server?.close();
  report.completed_at = new Date().toISOString();
  await persist();
}
console.log(
  JSON.stringify(
    {
      passed: report.passed,
      report: join(output, 'report.json'),
      runs: report.runs.map(({ name, passed }) => ({ name, passed })),
    },
    null,
    2,
  ),
);
if (!report.passed) process.exitCode = 1;
